//! SQLite storage for fetched items, per-item user state and source status.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::{FromRow, SqlitePool};

use crate::sources::references::{Described, Reference};
use crate::sources::{ItemKind, QuickAction, SourceItem};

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

/// An item along with the user's state for it.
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
    /// The user's override of the due date.
    pub due_override: Option<DateTime<Utc>>,
    /// The start of the day the item is queued for. From then on it's one of
    /// today's items until the queue is cleared.
    pub queued_for: Option<DateTime<Utc>>,
    pub snoozed_until: Option<DateTime<Utc>>,
    pub snoozed_forever: bool,
    pub actions: Vec<QuickAction>,
    pub references: Vec<Described>,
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
    due_override: Option<i64>,
    queued_for: Option<i64>,
    snoozed_until: Option<i64>,
    snoozed_forever: bool,
    actions: String,
    refs: String,
}

impl ItemRow {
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
            due_override: row.due_override.map(from_ms),
            queued_for: row.queued_for.map(from_ms),
            snoozed_until: row.snoozed_until.map(from_ms),
            snoozed_forever: row.snoozed_forever,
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

/// Which items to list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    /// Items that are not currently snoozed.
    Active,
    /// Items that are currently snoozed.
    Snoozed,
}

/// Lists items from the given sources.
///
/// Items with a due date (the override if set, otherwise the source's) come
/// first, earliest first: overdue ones, longest overdue first, then upcoming
/// ones, soonest first. Then come items without a due date, most recently
/// modified first.
///
/// Items are identified by their URL: when several sources yield the same
/// one, only the copy that would be listed first is.
pub async fn list_items(
    pool: &SqlitePool,
    source_ids: &[&str],
    filter: Filter,
    now: DateTime<Utc>,
) -> sqlx::Result<Vec<Item>> {
    let source_ids = serde_json::to_string(source_ids).expect("ids serialize");
    let rows: Vec<ItemRow> = sqlx::query_as(
        r#"
        SELECT i.source_id, i.item_id, i.kind, i.title, i.url, i.link, i.icon, i.description,
               i.modified, i.due, i.due_is_default, s.due_override, s.queued_for, s.snoozed_until,
               COALESCE(s.snoozed_forever, 0) AS snoozed_forever, i.actions, i.refs
        FROM (
            SELECT *, ROW_NUMBER() OVER (
                PARTITION BY url
                ORDER BY due IS NULL, due, modified DESC, source_id, item_id
            ) AS copy
            FROM items
            WHERE source_id IN (SELECT value FROM json_each(?1))
        ) i
        LEFT JOIN item_state s ON s.url = i.url
        WHERE i.copy = 1
          AND (COALESCE(s.snoozed_forever, 0) = 1 OR COALESCE(s.snoozed_until, 0) > ?2) = ?3
        ORDER BY COALESCE(s.due_override, i.due) IS NULL,
                 COALESCE(s.due_override, i.due),
                 i.modified DESC,
                 i.source_id,
                 i.item_id
        "#,
    )
    .bind(source_ids)
    .bind(to_ms(now))
    .bind(filter == Filter::Snoozed)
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
    Ok(rows.into_iter().map(|row| row.into_item(&files)).collect())
}

/// The URL of a stored item, which its state is kept by, or None if there is
/// no such item.
pub async fn item_url(
    pool: &SqlitePool,
    source_id: &str,
    item_id: &str,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT url FROM items WHERE source_id = ?1 AND item_id = ?2")
        .bind(source_id)
        .bind(item_id)
        .fetch_optional(pool)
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

/// Replaces all stored items for a source and records a successful fetch.
/// `defaulted` holds the ids of items whose due date is the source's default.
pub async fn replace_items(
    pool: &SqlitePool,
    source_id: &str,
    items: &[SourceItem],
    defaulted: &HashSet<String>,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM items WHERE source_id = ?1")
        .bind(source_id)
        .execute(&mut *tx)
        .await?;
    for item in items {
        sqlx::query(
            r#"
            INSERT OR REPLACE INTO items
                (source_id, item_id, kind, title, url, link, icon, description, modified, due,
                 actions, refs, due_is_default)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
            "#,
        )
        .bind(source_id)
        .bind(&item.id)
        .bind(item.kind.as_str())
        .bind(&item.title)
        .bind(&item.url)
        .bind(&item.link)
        .bind(&item.icon)
        .bind(&item.description)
        .bind(to_ms(item.modified))
        .bind(item.due.map(to_ms))
        .bind(serde_json::to_string(&item.actions).expect("actions serialize"))
        .bind(serde_json::to_string(&item.references).expect("references serialize"))
        .bind(defaulted.contains(&item.id))
        .execute(&mut *tx)
        .await?;
    }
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

// The user's state for items is kept by the item's URL, shared by every
// source that yields it.

/// Snoozes the item at `url` until the given time, or forever if `until` is
/// `None`. This takes it out of the today/tomorrow queue.
pub async fn set_snooze(
    pool: &SqlitePool,
    url: &str,
    until: Option<DateTime<Utc>>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO item_state (url, snoozed_until, snoozed_forever)
        VALUES (?1, ?2, ?3)
        ON CONFLICT (url) DO UPDATE SET
            snoozed_until = excluded.snoozed_until,
            snoozed_forever = excluded.snoozed_forever,
            queued_for = NULL
        "#,
    )
    .bind(url)
    .bind(until.map(to_ms))
    .bind(until.is_none())
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn clear_snooze(pool: &SqlitePool, url: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE item_state SET snoozed_until = NULL, snoozed_forever = 0 WHERE url = ?1")
        .bind(url)
        .execute(pool)
        .await?;
    Ok(())
}

/// Sets (or with `None` clears) the user's override of the due date of the
/// item at `url`.
pub async fn set_due_override(
    pool: &SqlitePool,
    url: &str,
    due: Option<DateTime<Utc>>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO item_state (url, due_override)
        VALUES (?1, ?2)
        ON CONFLICT (url) DO UPDATE SET
            due_override = excluded.due_override
        "#,
    )
    .bind(url)
    .bind(due.map(to_ms))
    .execute(pool)
    .await?;
    Ok(())
}

/// Queues the item at `url` for the day starting at `day`, or with `None`
/// takes it out of the queue.
pub async fn set_queued_for(
    pool: &SqlitePool,
    url: &str,
    day: Option<DateTime<Utc>>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO item_state (url, queued_for)
        VALUES (?1, ?2)
        ON CONFLICT (url) DO UPDATE SET
            queued_for = excluded.queued_for
        "#,
    )
    .bind(url)
    .bind(day.map(to_ms))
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
            id: id.to_string(),
            kind: ItemKind::Task,
            title: format!("Item {id}"),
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
        }
    }

    async fn ids(pool: &SqlitePool, sources: &[&str], filter: Filter, now: u32) -> Vec<String> {
        list_items(pool, sources, filter, time(now))
            .await
            .unwrap()
            .into_iter()
            .map(|i| format!("{}/{}", i.source_id, i.id))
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

        let items = list_items(&pool, &["a"], Filter::Active, time(1))
            .await
            .unwrap();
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
            description: Some(description.to_string()),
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
        let items = list_items(&pool, &["a", "b"], Filter::Active, time(1))
            .await
            .unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].source_id, "b");
        assert_eq!(items[0].description.as_deref(), Some("Needinfo"));
        // Either source alone still lists its copy.
        assert_eq!(ids(&pool, &["a"], Filter::Active, 1).await, ["a/bug"]);

        // State is shared, so snoozing one copy snoozes both.
        set_snooze(&pool, &url("bug"), None).await.unwrap();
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
        set_due_override(&pool, &url("2"), Some(time(5)))
            .await
            .unwrap();
        assert_eq!(ids(&pool, &["a"], Filter::Active, 1).await, ["a/2", "a/1"]);

        let items = list_items(&pool, &["a"], Filter::Active, time(1))
            .await
            .unwrap();
        assert_eq!(items[0].due, None);
        assert_eq!(items[0].due_override, Some(time(5)));

        set_due_override(&pool, &url("2"), None).await.unwrap();
        assert_eq!(ids(&pool, &["a"], Filter::Active, 1).await, ["a/1", "a/2"]);
    }

    #[tokio::test]
    async fn queues_items() {
        let pool = connect_in_memory().await.unwrap();
        replace_items(&pool, "a", &[item("1", 1, None)], &HashSet::new(), time(1))
            .await
            .unwrap();
        let queued_for = async || {
            list_items(&pool, &["a"], Filter::Active, time(1))
                .await
                .unwrap()[0]
                .queued_for
        };
        assert_eq!(queued_for().await, None);

        set_queued_for(&pool, &url("1"), Some(time(2)))
            .await
            .unwrap();
        assert_eq!(queued_for().await, Some(time(2)));
        // Other state is kept.
        set_due_override(&pool, &url("1"), Some(time(5)))
            .await
            .unwrap();
        assert_eq!(queued_for().await, Some(time(2)));

        set_queued_for(&pool, &url("1"), None).await.unwrap();
        assert_eq!(queued_for().await, None);
    }

    #[tokio::test]
    async fn snoozing_clears_the_queue() {
        let pool = connect_in_memory().await.unwrap();
        replace_items(&pool, "a", &[item("1", 1, None)], &HashSet::new(), time(1))
            .await
            .unwrap();
        for until in [Some(time(5)), None] {
            set_queued_for(&pool, &url("1"), Some(time(1)))
                .await
                .unwrap();
            set_snooze(&pool, &url("1"), until).await.unwrap();
            let snoozed = list_items(&pool, &["a"], Filter::Snoozed, time(2))
                .await
                .unwrap();
            assert_eq!(snoozed[0].queued_for, None, "snoozed until {until:?}");
            // Unsnoozing doesn't queue it again.
            clear_snooze(&pool, &url("1")).await.unwrap();
            let active = list_items(&pool, &["a"], Filter::Active, time(2))
                .await
                .unwrap();
            assert_eq!(active[0].queued_for, None);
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
        set_snooze(&pool, &url("1"), Some(time(5))).await.unwrap();

        assert_eq!(ids(&pool, &["a"], Filter::Active, 4).await, ["a/2"]);
        assert_eq!(ids(&pool, &["a"], Filter::Snoozed, 4).await, ["a/1"]);

        let snoozed = list_items(&pool, &["a"], Filter::Snoozed, time(4))
            .await
            .unwrap();
        assert_eq!(snoozed[0].snoozed_until, Some(time(5)));
        assert!(!snoozed[0].snoozed_forever);

        let at_expiry = time(5);
        assert_eq!(
            list_items(&pool, &["a"], Filter::Active, at_expiry)
                .await
                .unwrap()
                .len(),
            2
        );
        assert!(
            list_items(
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
        set_snooze(&pool, &url("1"), None).await.unwrap();
        assert!(ids(&pool, &["a"], Filter::Active, 30).await.is_empty());
        let snoozed = list_items(&pool, &["a"], Filter::Snoozed, time(30))
            .await
            .unwrap();
        assert!(snoozed[0].snoozed_forever);

        clear_snooze(&pool, &url("1")).await.unwrap();
        assert_eq!(ids(&pool, &["a"], Filter::Active, 30).await, ["a/1"]);
        assert!(ids(&pool, &["a"], Filter::Snoozed, 30).await.is_empty());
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
        set_snooze(&pool, &url("1"), None).await.unwrap();
        set_due_override(&pool, &url("2"), Some(time(9)))
            .await
            .unwrap();

        let mut updated = item("2", 3, None);
        updated.title = "Updated".to_string();
        replace_items(
            &pool,
            "a",
            &[item("1", 2, None), updated, item("3", 1, None)],
            &HashSet::new(),
            time(2),
        )
        .await
        .unwrap();

        let active = list_items(&pool, &["a"], Filter::Active, time(2))
            .await
            .unwrap();
        assert_eq!(active.len(), 2);
        assert_eq!(active[0].id, "2");
        assert_eq!(active[0].title, "Updated");
        assert_eq!(active[0].due_override, Some(time(9)));
        assert_eq!(ids(&pool, &["a"], Filter::Snoozed, 2).await, ["a/1"]);

        replace_items(&pool, "a", &[], &HashSet::new(), time(3))
            .await
            .unwrap();
        assert!(ids(&pool, &["a"], Filter::Active, 3).await.is_empty());
        assert_eq!(item_url(&pool, "a", "2").await.unwrap(), None);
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
