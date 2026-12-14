//! SQLite storage for fetched items, their groups with the user's state for
//! each, and source status.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::{FromRow, SqlitePool};

use crate::groups::{self, GroupState};
use crate::sources::references::{Described, Reference};
use crate::sources::{ItemKind, QuickAction, SourceItem, SummarizableString};

pub async fn connect(path: &Path) -> anyhow::Result<SqlitePool> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal);
    let pool = SqlitePoolOptions::new().connect_with(options).await?;
    sqlx::migrate!().run(&pool).await?;
    Ok(pool)
}

/// An in-memory database, used for tests.
pub async fn connect_in_memory() -> anyhow::Result<SqlitePool> {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .idle_timeout(None)
        .max_lifetime(None)
        .connect("sqlite::memory:")
        .await?;
    sqlx::migrate!().run(&pool).await?;
    Ok(pool)
}

fn to_ms(time: DateTime<Utc>) -> i64 {
    time.timestamp_millis()
}

fn from_ms(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(ms).unwrap_or_default()
}

/// A stored item.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Item {
    pub source_id: String,
    pub id: String,
    pub kind: ItemKind,
    pub title: String,
    pub url: String,
    /// What to link to instead of `url`, which identifies the item.
    pub link: Option<String>,
    pub icon: Option<String>,
    pub description: Option<String>,
    pub modified: DateTime<Utc>,
    /// The due date reported by the source.
    pub due: Option<DateTime<Utc>>,
    /// Whether `due` is the source's default rather than the item's own.
    pub due_is_default: bool,
    pub actions: Vec<QuickAction>,
    pub references: Vec<Described>,
    /// Whether the user grouped the item with others by hand.
    pub manually_grouped: bool,
    /// The description as the user edits it, if its source can change it.
    pub editable_description: Option<String>,
}

/// Items that share references (see [`groups`]), along with the user's state
/// for them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Group {
    pub id: i64,
    /// The group's items in the listed sources, the lead first, then the rest
    /// in list order.
    pub items: Vec<Item>,
    /// The earliest due date of its items.
    pub due: Option<DateTime<Utc>>,
    /// Whether `due` is a source's default rather than the item's own.
    pub due_is_default: bool,
    /// The title generated for the group from its items (see
    /// [`crate::summaries`]), if it has several.
    pub summary: Option<String>,
    #[serde(flatten)]
    pub state: GroupState,
}

impl Group {
    /// The override if there is one, otherwise the earliest of its items'.
    fn effective_due(&self) -> Option<DateTime<Utc>> {
        match self.state.due_override {
            Some(due) if due == groups::NO_DUE => None,
            Some(due) => Some(due),
            None => self.due,
        }
    }
}

#[derive(FromRow)]
struct ItemRow {
    source_id: String,
    item_id: String,
    kind: String,
    title: String,
    url: String,
    link: Option<String>,
    icon: Option<String>,
    description: Option<String>,
    modified: i64,
    due: Option<i64>,
    due_is_default: bool,
    actions: String,
    refs: String,
    manually_grouped: bool,
    editable_description: Option<String>,
    group_id: i64,
    snoozed_until: Option<i64>,
    snoozed_forever: bool,
    due_override: Option<i64>,
    queued_for: Option<i64>,
    group_title: Option<String>,
    summary: Option<String>,
}

impl ItemRow {
    fn state(&self) -> GroupState {
        GroupState {
            snoozed_until: self.snoozed_until.map(from_ms),
            snoozed_forever: self.snoozed_forever,
            due_override: self.due_override.map(from_ms),
            queued_for: self.queued_for.map(from_ms),
            title: self.group_title.clone(),
        }
    }

    /// The item, describing references to Drive files with what's known
    /// about them in `files`.
    fn into_item(self, files: &HashMap<String, DriveFile>) -> Item {
        let row = self;
        Item {
            source_id: row.source_id,
            id: row.item_id,
            kind: ItemKind::parse(&row.kind).unwrap_or(ItemKind::Task),
            title: row.title,
            url: row.url,
            link: row.link,
            icon: row.icon,
            description: row.description,
            modified: from_ms(row.modified),
            due: row.due.map(from_ms),
            due_is_default: row.due_is_default,
            actions: parse_actions(&row.actions),
            // Rows from before references were structured don't parse; the
            // next poll rewrites them.
            references: parse_references(&row.refs)
                .into_iter()
                .map(|reference| {
                    let file = reference.drive_file().and_then(|id| files.get(id));
                    let mut described = reference.describe();
                    if let Some(file) = file {
                        described.name = Some(file.name.clone());
                        described.url = file.url.clone().or(described.url);
                        described.icon = file.icon.clone().or(described.icon);
                    }
                    described
                })
                .collect(),
            manually_grouped: row.manually_grouped,
            editable_description: row.editable_description,
        }
    }
}

fn parse_references(json: &str) -> Vec<Reference> {
    serde_json::from_str(json).unwrap_or_default()
}

/// What's known about a Google Drive file.
#[derive(Debug, Clone, PartialEq)]
pub struct DriveFile {
    pub name: String,
    pub url: Option<String>,
    pub icon: Option<String>,
}

/// Which of the Drive files `ids` were looked up after `since`, whether or
/// not they were found.
pub async fn drive_files_checked_since(
    pool: &SqlitePool,
    ids: &[&str],
    since: DateTime<Utc>,
) -> sqlx::Result<HashSet<String>> {
    let ids = serde_json::to_string(ids).expect("ids serialize");
    let checked: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM drive_files
         WHERE id IN (SELECT value FROM json_each(?1)) AND checked > ?2",
    )
    .bind(ids)
    .bind(to_ms(since))
    .fetch_all(pool)
    .await?;
    Ok(checked.into_iter().collect())
}

/// Records what a lookup of the Drive file `id` found: `None` if no account
/// could see it.
pub async fn save_drive_file(
    pool: &SqlitePool,
    id: &str,
    file: Option<&DriveFile>,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT OR REPLACE INTO drive_files (id, name, url, icon, checked)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )
    .bind(id)
    .bind(file.map(|f| &f.name))
    .bind(file.and_then(|f| f.url.as_ref()))
    .bind(file.and_then(|f| f.icon.as_ref()))
    .bind(to_ms(now))
    .execute(pool)
    .await?;
    Ok(())
}

/// Which of the short links `urls` were resolved after `since`.
pub async fn short_links_checked_since(
    pool: &SqlitePool,
    urls: &[&str],
    since: DateTime<Utc>,
) -> sqlx::Result<HashSet<String>> {
    let urls = serde_json::to_string(urls).expect("urls serialize");
    let checked: Vec<String> = sqlx::query_scalar(
        "SELECT url FROM short_links
         WHERE url IN (SELECT value FROM json_each(?1)) AND checked > ?2",
    )
    .bind(urls)
    .bind(to_ms(since))
    .fetch_all(pool)
    .await?;
    Ok(checked.into_iter().collect())
}

/// Records where the short link `url` leads: `None` if it didn't redirect.
pub async fn save_short_link(
    pool: &SqlitePool,
    url: &str,
    target: Option<&str>,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query("INSERT OR REPLACE INTO short_links (url, target, checked) VALUES (?1, ?2, ?3)")
        .bind(url)
        .bind(target)
        .bind(to_ms(now))
        .execute(pool)
        .await?;
    Ok(())
}

/// Where the short links among `urls` that were resolved lead.
pub async fn short_link_targets(
    pool: &SqlitePool,
    urls: &[&str],
) -> sqlx::Result<HashMap<String, Option<String>>> {
    let urls = serde_json::to_string(urls).expect("urls serialize");
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT url, target FROM short_links WHERE url IN (SELECT value FROM json_each(?1))",
    )
    .bind(urls)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

/// The Drive files among `ids` that were found.
async fn drive_files(pool: &SqlitePool, ids: &[&str]) -> sqlx::Result<HashMap<String, DriveFile>> {
    let ids = serde_json::to_string(ids).expect("ids serialize");
    let rows: Vec<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT id, name, url, icon FROM drive_files
         WHERE id IN (SELECT value FROM json_each(?1)) AND name IS NOT NULL",
    )
    .bind(ids)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name, url, icon)| (id, DriveFile { name, url, icon }))
        .collect())
}

fn parse_actions(json: &str) -> Vec<QuickAction> {
    serde_json::from_str(json).unwrap_or_default()
}

/// Which groups to list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    /// Groups that are not currently snoozed.
    Active,
    /// Groups that are currently snoozed.
    Snoozed,
}

/// Lists the groups of items from the given sources, with only those items.
///
/// Groups with a due date (the override if set, otherwise the earliest of
/// their items') come first, earliest first: overdue ones, longest overdue
/// first, then upcoming ones, soonest first. Then come groups without a due
/// date, most recently modified first. A group's items are ordered the same
/// way by their own due dates, after its lead (see [`groups::lead_rank`]).
///
/// Items are identified by their URL: when several sources yield the same
/// one, only the copy that would be listed first is.
pub async fn list_groups(
    pool: &SqlitePool,
    source_ids: &[&str],
    filter: Filter,
    now: DateTime<Utc>,
) -> sqlx::Result<Vec<Group>> {
    let source_ids = serde_json::to_string(source_ids).expect("ids serialize");
    let rows: Vec<ItemRow> = sqlx::query_as(
        r#"
        SELECT i.source_id, i.item_id, i.kind, i.title, i.url, i.link, i.icon, i.description,
               i.modified, i.due, i.due_is_default, i.actions, i.refs,
               EXISTS (
                   SELECT 1 FROM manual_links l WHERE l.a = i.url OR l.b = i.url
               ) AS manually_grouped,
               i.editable_description,
               m.group_id,
               g.snoozed_until, g.snoozed_forever, g.due_override, g.queued_for,
               g.title AS group_title, g.summary
        FROM (
            SELECT *, ROW_NUMBER() OVER (
                PARTITION BY url
                ORDER BY due IS NULL, due, modified DESC, source_id, item_id
            ) AS copy
            FROM items
            WHERE source_id IN (SELECT value FROM json_each(?1))
        ) i
        JOIN group_members m ON m.url = i.url
        JOIN groups g ON g.id = m.group_id
        WHERE i.copy = 1
        ORDER BY i.due IS NULL, i.due, i.modified DESC, i.source_id, i.item_id
        "#,
    )
    .bind(source_ids)
    .fetch_all(pool)
    .await?;
    let references: Vec<Reference> = rows
        .iter()
        .flat_map(|row| parse_references(&row.refs))
        .collect();
    let file_ids: Vec<&str> = references
        .iter()
        .filter_map(Reference::drive_file)
        .collect();
    let files = if file_ids.is_empty() {
        HashMap::new()
    } else {
        drive_files(pool, &file_ids).await?
    };

    // Rows are in list order, so each group's first is its earliest due.
    let mut groups: Vec<Group> = Vec::new();
    let mut positions: HashMap<i64, usize> = HashMap::new();
    for row in rows {
        let id = row.group_id;
        let state = row.state();
        let summary = row.summary.clone();
        let item = row.into_item(&files);
        match positions.get(&id) {
            Some(&position) => groups[position].items.push(item),
            None => {
                positions.insert(id, groups.len());
                groups.push(Group {
                    id,
                    due: item.due,
                    due_is_default: item.due_is_default,
                    items: vec![item],
                    summary,
                    state,
                });
            }
        }
    }
    groups.retain(|group| group.state.is_snoozed(now) == (filter == Filter::Snoozed));
    for group in &mut groups {
        // The first of the best kind leads.
        let lead = (0..group.items.len())
            .min_by_key(|&index| groups::lead_rank(group.items[index].kind))
            .expect("groups have items");
        let lead = group.items.remove(lead);
        group.items.insert(0, lead);
    }
    let modified = |group: &Group| group.items.iter().map(|item| item.modified).max();
    groups.sort_by(|a, b| {
        let (due_a, due_b) = (a.effective_due(), b.effective_due());
        due_a
            .is_none()
            .cmp(&due_b.is_none())
            .then(due_a.cmp(&due_b))
            .then(modified(b).cmp(&modified(a)))
            .then_with(|| a.items[0].source_id.cmp(&b.items[0].source_id))
            .then_with(|| a.items[0].id.cmp(&b.items[0].id))
    });
    Ok(groups)
}

/// Groups every stored item again, as after a fetch.
pub async fn regroup(pool: &SqlitePool, now: DateTime<Utc>) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    groups::regroup(&mut tx, now).await?;
    tx.commit().await
}

/// Groups two groups' items together by hand (see [`groups::join`]).
pub async fn join_groups(
    pool: &SqlitePool,
    group: i64,
    other: i64,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    groups::join(&mut tx, group, other, now).await?;
    tx.commit().await
}

/// Takes an item out of the group it was put in by hand (see
/// [`groups::ungroup`]). Returns its group afterwards, or None if there is
/// no such item.
pub async fn remove_from_group(
    pool: &SqlitePool,
    source_id: &str,
    item_id: &str,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<i64>> {
    let mut tx = pool.begin().await?;
    let url: Option<String> =
        sqlx::query_scalar("SELECT url FROM items WHERE source_id = ?1 AND item_id = ?2")
            .bind(source_id)
            .bind(item_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(url) = url else {
        return Ok(None);
    };
    groups::ungroup(&mut tx, &url, now).await?;
    let group = sqlx::query_scalar("SELECT group_id FROM group_members WHERE url = ?1")
        .bind(&url)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Some(group))
}

/// Whether there's a group with the id.
pub async fn group_exists(pool: &SqlitePool, id: i64) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM groups WHERE id = ?1)")
        .bind(id)
        .fetch_one(pool)
        .await
}

/// The items (`source_id`, `item_id`) in a group, from every source.
pub async fn group_items(pool: &SqlitePool, id: i64) -> sqlx::Result<Vec<(String, String)>> {
    sqlx::query_as(
        "SELECT i.source_id, i.item_id FROM items i
         JOIN group_members m ON m.url = i.url
         WHERE m.group_id = ?1
         ORDER BY i.source_id, i.item_id",
    )
    .bind(id)
    .fetch_all(pool)
    .await
}

/// The quick actions a stored item offers, or None if there is no such item.
pub async fn item_actions(
    pool: &SqlitePool,
    source_id: &str,
    item_id: &str,
) -> sqlx::Result<Option<Vec<QuickAction>>> {
    let actions: Option<String> =
        sqlx::query_scalar("SELECT actions FROM items WHERE source_id = ?1 AND item_id = ?2")
            .bind(source_id)
            .bind(item_id)
            .fetch_optional(pool)
            .await?;
    Ok(actions.as_deref().map(parse_actions))
}

/// An item's stored title and description, which a fetch may keep.
#[derive(FromRow)]
struct StoredText {
    item_id: String,
    title: String,
    title_summarizable: bool,
    description: Option<String>,
    description_summarizable: bool,
}

/// What to show for `text` as fetched: what was shown for the item before
/// (`stored`) if both are to be summarized, so the model's text stays until
/// [`crate::summaries`] replaces it, otherwise the source's.
fn shown<'a>(text: &'a SummarizableString, stored: Option<(&'a str, bool)>) -> &'a str {
    match stored {
        Some((shown, true)) if text.needs_summarizing => shown,
        _ => &text.summarized,
    }
}

/// Replaces all stored items for a source, groups them again with every
/// other source's and records a successful fetch. `defaulted` holds the ids
/// of items whose due date is the source's default.
pub async fn replace_items(
    pool: &SqlitePool,
    source_id: &str,
    items: &[SourceItem],
    defaulted: &HashSet<String>,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    let stored: Vec<StoredText> = sqlx::query_as(
        "SELECT item_id, title, title_summarizable, description, description_summarizable
         FROM items WHERE source_id = ?1",
    )
    .bind(source_id)
    .fetch_all(&mut *tx)
    .await?;
    let stored: HashMap<String, StoredText> = stored
        .into_iter()
        .map(|row| (row.item_id.clone(), row))
        .collect();
    sqlx::query("DELETE FROM items WHERE source_id = ?1")
        .bind(source_id)
        .execute(&mut *tx)
        .await?;
    for item in items {
        let stored = stored.get(&item.id);
        let title = shown(
            &item.title,
            stored.map(|s| (s.title.as_str(), s.title_summarizable)),
        );
        let description = item.description.as_ref().map(|description| {
            shown(
                description,
                stored.and_then(|s| Some((s.description.as_deref()?, s.description_summarizable))),
            )
        });
        sqlx::query(
            r#"
            INSERT OR REPLACE INTO items
                (source_id, item_id, kind, title, url, link, icon, description, modified, due,
                 actions, refs, due_is_default, context, title_original, title_summarizable,
                 description_original, description_summarizable, editable_description)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                    ?18, ?19)
            "#,
        )
        .bind(source_id)
        .bind(&item.id)
        .bind(item.kind.as_str())
        .bind(title)
        .bind(&item.url)
        .bind(&item.link)
        .bind(&item.icon)
        .bind(description)
        .bind(to_ms(item.modified))
        .bind(item.due.map(to_ms))
        .bind(serde_json::to_string(&item.actions).expect("actions serialize"))
        .bind(serde_json::to_string(&item.references).expect("references serialize"))
        .bind(defaulted.contains(&item.id))
        .bind(&item.context)
        .bind(&item.title.original)
        .bind(item.title.needs_summarizing)
        .bind(item.description.as_ref().map(|d| &d.original))
        .bind(
            item.description
                .as_ref()
                .is_some_and(|d| d.needs_summarizing),
        )
        .bind(&item.editable_description)
        .execute(&mut *tx)
        .await?;
    }
    groups::regroup(&mut tx, now).await?;
    sqlx::query(
        r#"
        INSERT INTO source_status (source_id, last_attempt, last_success, last_error)
        VALUES (?1, ?2, ?2, NULL)
        ON CONFLICT (source_id) DO UPDATE SET
            last_attempt = excluded.last_attempt,
            last_success = excluded.last_success,
            last_error = NULL
        "#,
    )
    .bind(source_id)
    .bind(to_ms(now))
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// Records a failed fetch. Previously fetched items are kept.
pub async fn record_failure(
    pool: &SqlitePool,
    source_id: &str,
    error: &str,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO source_status (source_id, last_attempt, last_error)
        VALUES (?1, ?2, ?3)
        ON CONFLICT (source_id) DO UPDATE SET
            last_attempt = excluded.last_attempt,
            last_error = excluded.last_error
        "#,
    )
    .bind(source_id)
    .bind(to_ms(now))
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SourceStatus {
    pub last_attempt: Option<DateTime<Utc>>,
    pub last_success: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
}

#[derive(FromRow)]
struct SourceStatusRow {
    source_id: String,
    last_attempt: Option<i64>,
    last_success: Option<i64>,
    last_error: Option<String>,
}

pub async fn source_statuses(pool: &SqlitePool) -> sqlx::Result<HashMap<String, SourceStatus>> {
    let rows: Vec<SourceStatusRow> = sqlx::query_as(
        "SELECT source_id, last_attempt, last_success, last_error FROM source_status",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            (
                row.source_id,
                SourceStatus {
                    last_attempt: row.last_attempt.map(from_ms),
                    last_success: row.last_success.map(from_ms),
                    last_error: row.last_error,
                },
            )
        })
        .collect())
}

// The user's state is kept per group.

/// Snoozes a group until the given time, or forever if `until` is `None`.
/// This takes it out of the today/tomorrow queue.
pub async fn set_snooze(
    pool: &SqlitePool,
    group: i64,
    until: Option<DateTime<Utc>>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE groups SET snoozed_until = ?2, snoozed_forever = ?3, queued_for = NULL
         WHERE id = ?1",
    )
    .bind(group)
    .bind(until.map(to_ms))
    .bind(until.is_none())
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn clear_snooze(pool: &SqlitePool, group: i64) -> sqlx::Result<()> {
    sqlx::query("UPDATE groups SET snoozed_until = NULL, snoozed_forever = 0 WHERE id = ?1")
        .bind(group)
        .execute(pool)
        .await?;
    Ok(())
}

/// Sets (or with `None` clears) the user's override of a group's due date
/// ([`groups::NO_DUE`] for none).
pub async fn set_due_override(
    pool: &SqlitePool,
    group: i64,
    due: Option<DateTime<Utc>>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE groups SET due_override = ?2 WHERE id = ?1")
        .bind(group)
        .bind(due.map(to_ms))
        .execute(pool)
        .await?;
    Ok(())
}

/// Queues a group for the day starting at `day`, or with `None` takes it out
/// of the queue.
pub async fn set_queued_for(
    pool: &SqlitePool,
    group: i64,
    day: Option<DateTime<Utc>>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE groups SET queued_for = ?2 WHERE id = ?1")
        .bind(group)
        .bind(day.map(to_ms))
        .execute(pool)
        .await?;
    Ok(())
}

/// Sets (or with `None` clears) the title the user gave a group.
pub async fn set_title(pool: &SqlitePool, group: i64, title: Option<&str>) -> sqlx::Result<()> {
    sqlx::query("UPDATE groups SET title = ?2 WHERE id = ?1")
        .bind(group)
        .bind(title)
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone};

    use super::*;

    fn time(day: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, day, 0, 0, 0).unwrap()
    }

    fn url(id: &str) -> String {
        format!("https://example.com/{id}")
    }

    fn item(id: &str, modified: u32, due: Option<u32>) -> SourceItem {
        SourceItem {
            editable_description: None,
            id: id.to_string(),
            kind: ItemKind::Task,
            title: format!("Item {id}").into(),
            url: url(id),
            icon: None,
            modified: time(modified),
            created: None,
            description: None,
            due: due.map(time),
            actions: Vec::new(),
            due_from: None,
            references: Vec::new(),
            link: None,
            context: None,
        }
    }

    /// Every listed group's items, in order.
    async fn items(pool: &SqlitePool, sources: &[&str], filter: Filter, now: u32) -> Vec<Item> {
        list_groups(pool, sources, filter, time(now))
            .await
            .unwrap()
            .into_iter()
            .flat_map(|group| group.items)
            .collect()
    }

    async fn ids(pool: &SqlitePool, sources: &[&str], filter: Filter, now: u32) -> Vec<String> {
        items(pool, sources, filter, now)
            .await
            .into_iter()
            .map(|i| format!("{}/{}", i.source_id, i.id))
            .collect()
    }

    /// The id of the group of the item with id `id` (and its URL).
    async fn group(pool: &SqlitePool, id: &str) -> i64 {
        sqlx::query_scalar("SELECT group_id FROM group_members WHERE url = ?1")
            .bind(url(id))
            .fetch_one(pool)
            .await
            .unwrap()
    }

    /// The listed groups' state, by the id of their lead.
    async fn states(pool: &SqlitePool, now: u32) -> Vec<(String, GroupState)> {
        let mut groups = list_groups(pool, &["a", "b"], Filter::Active, time(now))
            .await
            .unwrap();
        groups.extend(
            list_groups(pool, &["a", "b"], Filter::Snoozed, time(now))
                .await
                .unwrap(),
        );
        groups
            .into_iter()
            .map(|group| (group.items[0].id.clone(), group.state))
            .collect()
    }

    #[tokio::test]
    async fn stores_quick_actions() {
        let pool = connect_in_memory().await.unwrap();
        let action = QuickAction {
            id: "complete".into(),
            label: "Mark complete".into(),
            icon: "symbol:check_circle".into(),
            url: None,
        };
        let with_action = SourceItem {
            actions: vec![action.clone()],
            ..item("1", 2, None)
        };
        replace_items(
            &pool,
            "a",
            &[with_action, item("2", 1, None)],
            &HashSet::new(),
            time(1),
        )
        .await
        .unwrap();

        let items = items(&pool, &["a"], Filter::Active, 1).await;
        assert_eq!(items[0].actions, std::slice::from_ref(&action));
        assert!(items[1].actions.is_empty());
        assert_eq!(
            item_actions(&pool, "a", "1").await.unwrap(),
            Some(vec![action])
        );
        assert_eq!(item_actions(&pool, "a", "2").await.unwrap(), Some(vec![]));
        assert_eq!(item_actions(&pool, "a", "3").await.unwrap(), None);
    }

    #[tokio::test]
    async fn sorts_by_due_date_then_newest_modified() {
        let pool = connect_in_memory().await.unwrap();
        replace_items(
            &pool,
            "a",
            &[
                item("new", 20, None),
                item("old", 2, None),
                item("due-late", 25, Some(28)),
                item("overdue", 3, Some(12)),
            ],
            &HashSet::new(),
            time(1),
        )
        .await
        .unwrap();
        replace_items(
            &pool,
            "b",
            &[
                item("due-soon", 1, Some(18)),
                item("long-overdue", 9, Some(5)),
            ],
            &HashSet::new(),
            time(1),
        )
        .await
        .unwrap();

        // On the 15th: overdue items, longest overdue first, then upcoming
        // ones, soonest first, then the rest, most recently modified first.
        assert_eq!(
            ids(&pool, &["a", "b"], Filter::Active, 15).await,
            [
                "b/long-overdue",
                "a/overdue",
                "b/due-soon",
                "a/due-late",
                "a/new",
                "a/old"
            ]
        );
    }

    #[tokio::test]
    async fn filters_by_source() {
        let pool = connect_in_memory().await.unwrap();
        replace_items(&pool, "a", &[item("1", 1, None)], &HashSet::new(), time(1))
            .await
            .unwrap();
        replace_items(&pool, "b", &[item("2", 1, None)], &HashSet::new(), time(1))
            .await
            .unwrap();
        assert_eq!(ids(&pool, &["b"], Filter::Active, 1).await, ["b/2"]);
        assert!(ids(&pool, &[], Filter::Active, 1).await.is_empty());
    }

    #[tokio::test]
    async fn lists_items_several_sources_yield_once() {
        let pool = connect_in_memory().await.unwrap();
        let described = |description: &str, due| SourceItem {
            description: Some(description.into()),
            ..item("bug", 1, due)
        };
        replace_items(
            &pool,
            "a",
            &[described("Assigned", None)],
            &HashSet::new(),
            time(1),
        )
        .await
        .unwrap();
        replace_items(
            &pool,
            "b",
            &[described("Needinfo", Some(10)), item("other", 1, None)],
            &HashSet::new(),
            time(1),
        )
        .await
        .unwrap();

        // The copy listed first, the one due, stands for both.
        let items = items(&pool, &["a", "b"], Filter::Active, 1).await;
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].source_id, "b");
        assert_eq!(items[0].description.as_deref(), Some("Needinfo"));
        // Either source alone still lists its copy.
        assert_eq!(ids(&pool, &["a"], Filter::Active, 1).await, ["a/bug"]);

        // The copies are one item in one group, so snoozing it snoozes both.
        set_snooze(&pool, group(&pool, "bug").await, None)
            .await
            .unwrap();
        assert_eq!(
            ids(&pool, &["a", "b"], Filter::Active, 1).await,
            ["b/other"]
        );
        assert_eq!(ids(&pool, &["a", "b"], Filter::Snoozed, 1).await, ["b/bug"]);
        assert!(ids(&pool, &["a"], Filter::Active, 1).await.is_empty());
    }

    #[tokio::test]
    async fn due_override_changes_order() {
        let pool = connect_in_memory().await.unwrap();
        replace_items(
            &pool,
            "a",
            &[item("1", 1, Some(10)), item("2", 1, None)],
            &HashSet::new(),
            time(1),
        )
        .await
        .unwrap();
        let two = group(&pool, "2").await;
        set_due_override(&pool, two, Some(time(5))).await.unwrap();
        assert_eq!(ids(&pool, &["a"], Filter::Active, 1).await, ["a/2", "a/1"]);

        let groups = list_groups(&pool, &["a"], Filter::Active, time(1))
            .await
            .unwrap();
        assert_eq!(groups[0].due, None);
        assert_eq!(groups[0].state.due_override, Some(time(5)));

        set_due_override(&pool, two, None).await.unwrap();
        assert_eq!(ids(&pool, &["a"], Filter::Active, 1).await, ["a/1", "a/2"]);
    }

    #[tokio::test]
    async fn queues_items() {
        let pool = connect_in_memory().await.unwrap();
        replace_items(&pool, "a", &[item("1", 1, None)], &HashSet::new(), time(1))
            .await
            .unwrap();
        let one = group(&pool, "1").await;
        let queued_for = async || {
            list_groups(&pool, &["a"], Filter::Active, time(1))
                .await
                .unwrap()[0]
                .state
                .queued_for
        };
        assert_eq!(queued_for().await, None);

        set_queued_for(&pool, one, Some(time(2))).await.unwrap();
        assert_eq!(queued_for().await, Some(time(2)));
        // Other state is kept.
        set_due_override(&pool, one, Some(time(5))).await.unwrap();
        assert_eq!(queued_for().await, Some(time(2)));

        set_queued_for(&pool, one, None).await.unwrap();
        assert_eq!(queued_for().await, None);
    }

    #[tokio::test]
    async fn snoozing_clears_the_queue() {
        let pool = connect_in_memory().await.unwrap();
        replace_items(&pool, "a", &[item("1", 1, None)], &HashSet::new(), time(1))
            .await
            .unwrap();
        let one = group(&pool, "1").await;
        for until in [Some(time(5)), None] {
            set_queued_for(&pool, one, Some(time(1))).await.unwrap();
            set_snooze(&pool, one, until).await.unwrap();
            let snoozed = list_groups(&pool, &["a"], Filter::Snoozed, time(2))
                .await
                .unwrap();
            assert_eq!(snoozed[0].state.queued_for, None, "snoozed until {until:?}");
            // Unsnoozing doesn't queue it again.
            clear_snooze(&pool, one).await.unwrap();
            let active = list_groups(&pool, &["a"], Filter::Active, time(2))
                .await
                .unwrap();
            assert_eq!(active[0].state.queued_for, None);
        }
    }

    #[tokio::test]
    async fn snooze_until_expires() {
        let pool = connect_in_memory().await.unwrap();
        replace_items(
            &pool,
            "a",
            &[item("1", 1, None), item("2", 1, None)],
            &HashSet::new(),
            time(1),
        )
        .await
        .unwrap();
        set_snooze(&pool, group(&pool, "1").await, Some(time(5)))
            .await
            .unwrap();

        assert_eq!(ids(&pool, &["a"], Filter::Active, 4).await, ["a/2"]);
        assert_eq!(ids(&pool, &["a"], Filter::Snoozed, 4).await, ["a/1"]);

        let snoozed = list_groups(&pool, &["a"], Filter::Snoozed, time(4))
            .await
            .unwrap();
        assert_eq!(snoozed[0].state.snoozed_until, Some(time(5)));
        assert!(!snoozed[0].state.snoozed_forever);

        let at_expiry = time(5);
        assert_eq!(
            list_groups(&pool, &["a"], Filter::Active, at_expiry)
                .await
                .unwrap()
                .len(),
            2
        );
        assert!(
            list_groups(
                &pool,
                &["a"],
                Filter::Snoozed,
                at_expiry - Duration::milliseconds(1)
            )
            .await
            .unwrap()
            .len()
                == 1
        );
    }

    #[tokio::test]
    async fn snooze_forever_and_unsnooze() {
        let pool = connect_in_memory().await.unwrap();
        replace_items(&pool, "a", &[item("1", 1, None)], &HashSet::new(), time(1))
            .await
            .unwrap();
        let one = group(&pool, "1").await;
        set_snooze(&pool, one, None).await.unwrap();
        assert!(ids(&pool, &["a"], Filter::Active, 30).await.is_empty());
        let snoozed = list_groups(&pool, &["a"], Filter::Snoozed, time(30))
            .await
            .unwrap();
        assert!(snoozed[0].state.snoozed_forever);

        clear_snooze(&pool, one).await.unwrap();
        assert_eq!(ids(&pool, &["a"], Filter::Active, 30).await, ["a/1"]);
        assert!(ids(&pool, &["a"], Filter::Snoozed, 30).await.is_empty());
    }

    #[tokio::test]
    async fn refetch_keeps_summarized_text() {
        let pool = connect_in_memory().await.unwrap();
        let fetched = |title: &str| SourceItem {
            title: SummarizableString::summarize(title, "First line"),
            description: Some(SummarizableString::summarize("Body", "Snippet")),
            ..item("1", 1, None)
        };
        let replace = |items: Vec<SourceItem>| {
            let pool = pool.clone();
            async move {
                replace_items(&pool, "a", &items, &HashSet::new(), time(1))
                    .await
                    .unwrap();
            }
        };
        let shown = || async {
            let item = &items(&pool, &["a"], Filter::Active, 1).await[0];
            (item.title.clone(), item.description.clone())
        };

        // The source's text is shown until the model writes some.
        replace(vec![fetched("Whole message")]).await;
        assert_eq!(shown().await, ("First line".into(), Some("Snippet".into())));
        let stored: (String, bool, String, bool) = sqlx::query_as(
            "SELECT title_original, title_summarizable,
                    description_original, description_summarizable FROM items",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(stored, ("Whole message".into(), true, "Body".into(), true));

        // As the summarizer stores it.
        sqlx::query("UPDATE items SET title = 'Summary', description = 'Described'")
            .execute(&pool)
            .await
            .unwrap();

        // Refetching keeps it, even with changed text, until the
        // summarizer replaces it.
        replace(vec![fetched("Edited message")]).await;
        assert_eq!(shown().await, ("Summary".into(), Some("Described".into())));

        // Text that isn't summarized any more is the source's.
        replace(vec![SourceItem {
            title: "Plain".into(),
            description: None,
            ..item("1", 1, None)
        }])
        .await;
        assert_eq!(shown().await, ("Plain".into(), None));
    }

    #[tokio::test]
    async fn refetch_replaces_items_but_keeps_state() {
        let pool = connect_in_memory().await.unwrap();
        replace_items(
            &pool,
            "a",
            &[item("1", 1, None), item("2", 1, None)],
            &HashSet::new(),
            time(1),
        )
        .await
        .unwrap();
        set_snooze(&pool, group(&pool, "1").await, None)
            .await
            .unwrap();
        let two = group(&pool, "2").await;
        set_due_override(&pool, two, Some(time(9))).await.unwrap();

        let mut updated = item("2", 3, None);
        updated.title = "Updated".into();
        replace_items(
            &pool,
            "a",
            &[item("1", 2, None), updated, item("3", 1, None)],
            &HashSet::new(),
            time(2),
        )
        .await
        .unwrap();

        let active = list_groups(&pool, &["a"], Filter::Active, time(2))
            .await
            .unwrap();
        assert_eq!(active.len(), 2);
        assert_eq!(active[0].id, two);
        assert_eq!(active[0].items[0].title, "Updated");
        assert_eq!(active[0].state.due_override, Some(time(9)));
        assert_eq!(ids(&pool, &["a"], Filter::Snoozed, 2).await, ["a/1"]);

        // Groups go with their items.
        replace_items(&pool, "a", &[], &HashSet::new(), time(3))
            .await
            .unwrap();
        assert!(ids(&pool, &["a"], Filter::Active, 3).await.is_empty());
        assert!(!group_exists(&pool, two).await.unwrap());
    }

    fn referring(id: &str, modified: u32, due: Option<u32>, bugs: &[u32]) -> SourceItem {
        let mut references = vec![crate::sources::references::web(&url(id)).unwrap()];
        references.extend(bugs.iter().map(crate::sources::references::bugzilla));
        SourceItem {
            references,
            ..item(id, modified, due)
        }
    }

    #[tokio::test]
    async fn lists_items_sharing_references_as_groups() {
        let pool = connect_in_memory().await.unwrap();
        let bug = SourceItem {
            kind: ItemKind::Issue,
            ..referring("bug", 1, Some(20), &[1])
        };
        replace_items(
            &pool,
            "a",
            &[
                SourceItem {
                    kind: ItemKind::Patch,
                    ..referring("patch", 5, Some(10), &[1])
                },
                referring("alone", 3, Some(15), &[]),
                bug,
            ],
            &HashSet::new(),
            time(1),
        )
        .await
        .unwrap();
        // Through another source's item too.
        replace_items(
            &pool,
            "b",
            &[referring("task", 9, None, &[1])],
            &HashSet::new(),
            time(1),
        )
        .await
        .unwrap();

        let groups = list_groups(&pool, &["a", "b"], Filter::Active, time(1))
            .await
            .unwrap();
        let members: Vec<Vec<&str>> = groups
            .iter()
            .map(|g| g.items.iter().map(|i| i.id.as_str()).collect())
            .collect();
        // Due on the earliest item's date; the task leads.
        assert_eq!(members, [vec!["task", "patch", "bug"], vec!["alone"]]);
        assert_eq!(groups[0].due, Some(time(10)));

        // An override applies to the group.
        set_due_override(&pool, groups[0].id, Some(time(18)))
            .await
            .unwrap();
        assert_eq!(
            ids(&pool, &["a", "b"], Filter::Active, 1).await,
            ["a/alone", "b/task", "a/patch", "a/bug"]
        );

        // Only the listed sources' items are shown.
        let groups = list_groups(&pool, &["b"], Filter::Active, time(1))
            .await
            .unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].items.len(), 1);
        assert_eq!(groups[0].due, None);
    }

    #[tokio::test]
    async fn new_items_join_a_group_and_its_state() {
        let pool = connect_in_memory().await.unwrap();
        replace_items(
            &pool,
            "a",
            &[referring("bug", 1, None, &[1])],
            &HashSet::new(),
            time(1),
        )
        .await
        .unwrap();
        let id = group(&pool, "bug").await;
        set_snooze(&pool, id, None).await.unwrap();

        replace_items(
            &pool,
            "b",
            &[referring("patch", 1, None, &[1])],
            &HashSet::new(),
            time(2),
        )
        .await
        .unwrap();
        assert_eq!(group(&pool, "patch").await, id);
        assert!(ids(&pool, &["a", "b"], Filter::Active, 2).await.is_empty());
    }

    #[tokio::test]
    async fn merged_groups_combine_their_state() {
        let pool = connect_in_memory().await.unwrap();
        replace_items(
            &pool,
            "a",
            &[
                referring("one", 1, None, &[1]),
                referring("two", 1, None, &[2]),
            ],
            &HashSet::new(),
            time(1),
        )
        .await
        .unwrap();
        let (one, two) = (group(&pool, "one").await, group(&pool, "two").await);
        set_snooze(&pool, one, Some(time(9))).await.unwrap();
        set_due_override(&pool, one, Some(time(20))).await.unwrap();
        set_snooze(&pool, two, None).await.unwrap();
        set_due_override(&pool, two, Some(time(15))).await.unwrap();

        // A patch for both bugs joins them.
        replace_items(
            &pool,
            "b",
            &[referring("patch", 1, None, &[1, 2])],
            &HashSet::new(),
            time(2),
        )
        .await
        .unwrap();
        let merged = group(&pool, "patch").await;
        assert_eq!(group(&pool, "one").await, merged);
        assert_eq!(group(&pool, "two").await, merged);
        assert!(merged != one && merged != two);
        assert!(!group_exists(&pool, one).await.unwrap());
        assert_eq!(
            states(&pool, 2).await,
            [(
                "one".to_string(),
                GroupState {
                    snoozed_until: Some(time(9)),
                    due_override: Some(time(15)),
                    ..GroupState::default()
                }
            )]
        );
    }

    #[tokio::test]
    async fn split_groups_keep_their_state() {
        let pool = connect_in_memory().await.unwrap();
        let items = |patch: &[u32]| {
            [
                referring("one", 1, None, &[1]),
                referring("two", 1, None, &[2]),
                referring("three", 1, None, &[2]),
                referring("four", 1, None, &[2]),
                referring("patch", 1, None, patch),
            ]
        };
        replace_items(&pool, "a", &items(&[1, 2]), &HashSet::new(), time(1))
            .await
            .unwrap();
        let id = group(&pool, "one").await;
        set_snooze(&pool, id, None).await.unwrap();

        // The patch no longer names bug 2: the larger part keeps the group.
        replace_items(&pool, "a", &items(&[1]), &HashSet::new(), time(2))
            .await
            .unwrap();
        assert_eq!(group(&pool, "two").await, id);
        assert_eq!(group(&pool, "three").await, id);
        let split = group(&pool, "one").await;
        assert!(split != id);
        assert_eq!(group(&pool, "patch").await, split);
        // Both are still snoozed.
        assert!(ids(&pool, &["a"], Filter::Active, 2).await.is_empty());
    }

    #[tokio::test]
    async fn groups_items_by_hand() {
        let pool = connect_in_memory().await.unwrap();
        let items = [
            item("one", 1, None),
            item("two", 2, None),
            item("three", 3, None),
        ];
        replace_items(&pool, "a", &items, &HashSet::new(), time(1))
            .await
            .unwrap();
        let (one, two, three) = (
            group(&pool, "one").await,
            group(&pool, "two").await,
            group(&pool, "three").await,
        );
        join_groups(&pool, one, two, time(1)).await.unwrap();
        let joined = group(&pool, "one").await;
        join_groups(&pool, joined, three, time(1)).await.unwrap();
        let joined = group(&pool, "one").await;
        assert_eq!(group(&pool, "two").await, joined);
        assert_eq!(group(&pool, "three").await, joined);
        assert!(
            items_flagged(&pool).await.iter().all(|(_, manual)| *manual),
            "every item is grouped by hand"
        );

        // A refetch keeps them together.
        replace_items(&pool, "a", &items, &HashSet::new(), time(2))
            .await
            .unwrap();
        assert_eq!(group(&pool, "three").await, joined);

        // Removing one leaves the others together.
        let removed = remove_from_group(&pool, "a", "one", time(2)).await.unwrap();
        assert_eq!(removed, Some(group(&pool, "one").await));
        assert!(group(&pool, "one").await != joined);
        assert_eq!(group(&pool, "two").await, group(&pool, "three").await);
        assert_eq!(
            items_flagged(&pool).await,
            [
                ("one".to_string(), false),
                ("three".to_string(), true),
                ("two".to_string(), true)
            ]
        );
        assert_eq!(
            remove_from_group(&pool, "a", "missing", time(2))
                .await
                .unwrap(),
            None
        );

        // An item that's no longer fetched loses its links.
        replace_items(&pool, "a", &items[..2], &HashSet::new(), time(3))
            .await
            .unwrap();
        assert!(group(&pool, "one").await != group(&pool, "two").await);
        assert_eq!(
            items_flagged(&pool).await,
            [("one".to_string(), false), ("two".to_string(), false)]
        );
    }

    #[tokio::test]
    async fn joined_groups_are_queued_as_the_one_joined() {
        let pool = connect_in_memory().await.unwrap();
        let items = [
            item("today", 1, None),
            item("rest", 1, None),
            item("other", 1, None),
        ];
        replace_items(&pool, "a", &items, &HashSet::new(), time(1))
            .await
            .unwrap();
        let today = group(&pool, "today").await;
        set_queued_for(&pool, today, Some(time(1))).await.unwrap();
        let queued = |state: &GroupState| state.queued_for;

        // Today's item dropped on one that isn't: the group isn't queued.
        join_groups(&pool, group(&pool, "rest").await, today, time(1))
            .await
            .unwrap();
        let joined = states(&pool, 1).await;
        let joined = joined.iter().find(|(id, _)| id == "rest").unwrap();
        assert_eq!(queued(&joined.1), None);

        // Dropped on today's group: it's queued for today.
        let today = group(&pool, "today").await;
        set_queued_for(&pool, today, Some(time(1))).await.unwrap();
        join_groups(&pool, today, group(&pool, "other").await, time(1))
            .await
            .unwrap();
        assert_eq!(
            states(&pool, 1)
                .await
                .into_iter()
                .map(|(_, state)| state.queued_for)
                .collect::<Vec<_>>(),
            [Some(time(1))]
        );
    }

    #[tokio::test]
    async fn joined_groups_keep_a_title() {
        let pool = connect_in_memory().await.unwrap();
        let items = [
            item("one", 1, None),
            item("two", 1, None),
            item("three", 1, None),
        ];
        replace_items(&pool, "a", &items, &HashSet::new(), time(1))
            .await
            .unwrap();
        let title = async |id: &str| {
            states(&pool, 1)
                .await
                .into_iter()
                .find(|(lead, _)| lead == id)
                .unwrap()
                .1
                .title
        };
        set_title(&pool, group(&pool, "two").await, Some("Two"))
            .await
            .unwrap();
        set_title(&pool, group(&pool, "three").await, Some("Three"))
            .await
            .unwrap();

        // Dropped on a group without a title: the other's is kept.
        join_groups(
            &pool,
            group(&pool, "one").await,
            group(&pool, "two").await,
            time(1),
        )
        .await
        .unwrap();
        assert_eq!(title("one").await.as_deref(), Some("Two"));

        // Dropped on a group with one: it keeps its own.
        join_groups(
            &pool,
            group(&pool, "three").await,
            group(&pool, "one").await,
            time(1),
        )
        .await
        .unwrap();
        assert_eq!(title("one").await.as_deref(), Some("Three"));

        set_title(&pool, group(&pool, "one").await, None)
            .await
            .unwrap();
        assert_eq!(title("one").await, None);
    }

    /// Every item's id and whether it's grouped by hand, by id.
    async fn items_flagged(pool: &SqlitePool) -> Vec<(String, bool)> {
        let mut flagged: Vec<(String, bool)> = items(pool, &["a"], Filter::Active, 1)
            .await
            .into_iter()
            .map(|item| (item.id, item.manually_grouped))
            .collect();
        flagged.sort();
        flagged
    }

    #[tokio::test]
    async fn records_status() {
        let pool = connect_in_memory().await.unwrap();
        record_failure(&pool, "a", "boom", time(1)).await.unwrap();
        let status = &source_statuses(&pool).await.unwrap()["a"];
        assert_eq!(status.last_attempt, Some(time(1)));
        assert_eq!(status.last_success, None);
        assert_eq!(status.last_error.as_deref(), Some("boom"));

        replace_items(&pool, "a", &[], &HashSet::new(), time(2))
            .await
            .unwrap();
        let status = &source_statuses(&pool).await.unwrap()["a"];
        assert_eq!(status.last_success, Some(time(2)));
        assert_eq!(status.last_error, None);

        record_failure(&pool, "a", "again", time(3)).await.unwrap();
        let status = &source_statuses(&pool).await.unwrap()["a"];
        assert_eq!(status.last_attempt, Some(time(3)));
        assert_eq!(status.last_success, Some(time(2)));
        assert_eq!(status.last_error.as_deref(), Some("again"));
    }
}
