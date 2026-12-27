//! SQLite storage for fetched items, the user's dates, snoozes and names for
//! them, their groups with the titles the user gave them, and source status.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::{FromRow, SqliteConnection, SqlitePool};
use tracing::info;

use crate::groups::{self, GroupState};
use crate::notifications::{self, Happened, Quiet};
use crate::sources::references::{Described, Reference};
use crate::sources::{ItemKind, QuickAction, SourceItem, SummarizableString};

/// Opens the database at `path`, creating it if needed. It holds account
/// tokens in plain text, so on Unix the file and its `-wal` and `-shm` files
/// are made owner-only on every start, and any directories created for it
/// are too.
pub async fn connect(path: &Path) -> anyhow::Result<SqlitePool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

        if let Some(parent) = path.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)?;
        }
        // Create the file before SQLite does, as SQLite gives the `-wal` and
        // `-shm` files it creates the database file's mode.
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)?;
        let mut paths = vec![path.to_path_buf()];
        for suffix in ["-wal", "-shm"] {
            let mut side = path.as_os_str().to_owned();
            side.push(suffix);
            paths.push(side.into());
        }
        for path in paths {
            if path.exists() {
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            }
        }
    }
    #[cfg(not(unix))]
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
    /// The user's name for it if they gave it one, else `source_title`.
    pub title: String,
    /// Its title from its source, or written by the model for it.
    pub source_title: String,
    pub url: String,
    /// What to link to instead of `url`, which identifies the item.
    pub link: Option<String>,
    pub icon: Option<String>,
    pub description: Option<String>,
    pub modified: DateTime<Utc>,
    /// Its due date: its sources' own, from any context, else the one the
    /// user gave it, else its source's default unless the user cleared it.
    pub due: Option<NaiveDate>,
    /// Whether `due` is the source's default.
    pub due_is_default: bool,
    /// The date it's scheduled for: its sources', from any context, else the
    /// user's.
    pub scheduled: Option<NaiveDate>,
    pub actions: Vec<QuickAction>,
    pub references: Vec<Described>,
    /// Whether the user grouped the item with others by hand.
    pub manually_grouped: bool,
    /// The description as the user edits it, if its source can change it.
    pub editable_description: Option<String>,
    /// When the author of a patch under review last acted on it, if its
    /// source says: its group can be snoozed until they reply.
    pub author_active: Option<DateTime<Utc>>,
}

/// Items that share references (see [`groups`]), along with the user's state
/// for them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Group {
    pub id: i64,
    /// The group's items in the listed sources, the lead first, then the rest
    /// in list order.
    pub items: Vec<Item>,
    /// The earliest of its listed items' due dates.
    pub due: Option<NaiveDate>,
    /// Whether its earliest due item's date is a source's default.
    pub due_is_default: bool,
    /// The earliest of its listed items' scheduled dates.
    pub scheduled: Option<NaiveDate>,
    /// The title generated for the group from its items (see
    /// [`crate::summaries`]), if it has several.
    pub summary: Option<String>,
    #[serde(flatten)]
    pub state: GroupState,
}

/// The earlier of two dates, or the one there is.
fn earliest(a: Option<NaiveDate>, b: Option<NaiveDate>) -> Option<NaiveDate> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

#[derive(FromRow)]
struct ItemRow {
    source_id: String,
    item_id: String,
    kind: String,
    title: String,
    source_title: String,
    url: String,
    link: Option<String>,
    icon: Option<String>,
    description: Option<String>,
    modified: i64,
    #[sqlx(rename = "item_due")]
    due: Option<NaiveDate>,
    due_is_default: bool,
    scheduled: Option<NaiveDate>,
    actions: String,
    refs: String,
    manually_grouped: bool,
    editable_description: Option<String>,
    author_active: Option<i64>,
    group_id: i64,
    snoozed_until: Option<i64>,
    snoozed_forever: bool,
    snoozed_reply: Option<i64>,
    group_title: Option<String>,
    summary: Option<String>,
}

impl ItemRow {
    fn state(&self) -> GroupState {
        GroupState {
            snoozed_until: self.snoozed_until.map(from_ms),
            snoozed_forever: self.snoozed_forever,
            snoozed_reply: self.snoozed_reply.map(from_ms),
            title: self.group_title.clone(),
        }
    }

    /// The item, describing references to Drive files with what's known
    /// about them in `files`, and links with their `labels`.
    fn into_item(self, files: &HashMap<String, DriveFile>, labels: &LinkLabels) -> Item {
        let row = self;
        let owner = (row.source_id.clone(), row.item_id.clone());
        Item {
            source_id: row.source_id,
            id: row.item_id,
            kind: ItemKind::parse(&row.kind).unwrap_or(ItemKind::Task),
            title: row.title,
            source_title: row.source_title,
            url: row.url,
            link: row.link,
            icon: row.icon,
            description: row.description,
            modified: from_ms(row.modified),
            due: row.due,
            due_is_default: row.due_is_default,
            scheduled: row.scheduled,
            actions: parse_actions(&row.actions),
            // Rows from before references were structured don't parse; the
            // next poll rewrites them.
            references: parse_references(&row.refs)
                .into_iter()
                .map(|reference| {
                    let label = labels.get(&(owner.0.clone(), owner.1.clone(), reference.clone()));
                    describe(reference, files, label)
                })
                .collect(),
            manually_grouped: row.manually_grouped,
            editable_description: row.editable_description,
            author_active: row.author_active.map(from_ms),
        }
    }
}

fn parse_references(json: &str) -> Vec<Reference> {
    serde_json::from_str(json).unwrap_or_default()
}

/// `reference` described, with what's known about it in `files` if it's a
/// Drive file (see [`referenced_drive_files`]), else with the `label` the
/// model gave it, if any.
pub(crate) fn describe(
    reference: Reference,
    files: &HashMap<String, DriveFile>,
    label: Option<&String>,
) -> Described {
    let file = reference.drive_file().and_then(|id| files.get(id));
    let mut described = reference.describe();
    match file {
        Some(file) => {
            described.name = Some(file.name.clone());
            described.url = file.url.clone().or(described.url);
            described.icon = file.icon.clone().or(described.icon);
        }
        None => described.label = label.cloned(),
    }
    described
}

/// Labels the model gave links, by their owner's source and id and the
/// reference.
pub(crate) type LinkLabels = HashMap<(String, String, Reference), String>;

/// The labels of the links of `owner`s (`item` or `event`) from the given
/// sources.
pub(crate) async fn link_labels(
    pool: &SqlitePool,
    owner: &str,
    source_ids: &[&str],
) -> sqlx::Result<LinkLabels> {
    let source_ids = serde_json::to_string(source_ids).expect("ids serialize");
    let rows: Vec<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT source_id, owner_id, ref_source, ref_id, label FROM link_labels
         WHERE owner = ?1 AND source_id IN (SELECT value FROM json_each(?2))",
    )
    .bind(owner)
    .bind(source_ids)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(source_id, owner_id, source, id, label)| {
            ((source_id, owner_id, Reference { source, id }), label)
        })
        .collect())
}

/// What's known about the Drive files `references` refer to, by id.
pub(crate) async fn referenced_drive_files<'a>(
    pool: &SqlitePool,
    references: impl IntoIterator<Item = &'a Reference>,
) -> sqlx::Result<HashMap<String, DriveFile>> {
    let file_ids: Vec<&str> = references
        .into_iter()
        .filter_map(Reference::drive_file)
        .collect();
    if file_ids.is_empty() {
        return Ok(HashMap::new());
    }
    drive_files(pool, &file_ids).await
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

/// Lists the groups in `context` of items from the given sources (which
/// should be in it), with only those items.
///
/// A group is snoozed while all of its items are, until the earliest of their
/// ends. It's only until a reply if they all are, from the latest time:
/// otherwise a snooze until a reply counts as forever.
///
/// Groups with a due or scheduled date (see [`Group`]) come first, by the later of the two (or the
/// one they have), earliest first: overdue ones, longest overdue first, then
/// upcoming ones, soonest first. Then come groups with neither, most
/// recently modified first. A group's items are ordered by their own due
/// dates, after its lead (see [`groups::lead_rank`]).
///
/// Items are identified by their URL: when several sources of a context
/// yield the same one, only one copy is: the earliest due by its source's own
/// date, else by a default one, else the most recently modified. An item's own
/// dates are the earliest of all of its copies', including those only other
/// contexts list; only a default due date has to be from this one's.
///
/// Active groups any of whose items refers to something an in-progress job
/// of the given sources refers to (see [`crate::jobs`]) are left out.
pub async fn list_groups(
    pool: &SqlitePool,
    context: &str,
    source_ids: &[&str],
    filter: Filter,
    now: DateTime<Utc>,
) -> sqlx::Result<Vec<Group>> {
    let labels = link_labels(pool, "item", source_ids).await?;
    let suppressing = match filter {
        Filter::Active => crate::jobs::suppressing_references(pool, source_ids).await?,
        Filter::Snoozed => HashSet::new(),
    };
    let source_ids = serde_json::to_string(source_ids).expect("ids serialize");
    let rows: Vec<ItemRow> = sqlx::query_as(
        r#"
        SELECT i.source_id, i.item_id, i.kind, COALESCE(t.title, i.title) AS title,
               i.title AS source_title, i.url, i.link, i.icon, i.description, i.modified,
               COALESCE(own.due, d.due,
                        CASE WHEN d.due_cleared IS NOT TRUE THEN i.due END) AS item_due,
               i.due_is_default AND own.due IS NULL AND d.due IS NULL
                   AND d.due_cleared IS NOT TRUE AS due_is_default,
               COALESCE(own.scheduled, d.scheduled) AS scheduled, i.actions, i.refs,
               EXISTS (
                   SELECT 1 FROM manual_links l
                   WHERE l.context_id = i.context_id AND (l.a = i.url OR l.b = i.url)
               ) AS manually_grouped,
               i.editable_description, i.author_active,
               m.group_id,
               CASE WHEN g.all_snoozed THEN g.until END AS snoozed_until,
               g.all_snoozed AND g.until IS NULL AND g.reply IS NULL AS snoozed_forever,
               g.reply AS snoozed_reply, g.title AS group_title, g.summary
        FROM (
            SELECT items.*, sc.context_id, ROW_NUMBER() OVER (
                PARTITION BY url
                ORDER BY due IS NULL, due_is_default, due, modified DESC, items.source_id, item_id
            ) AS copy
            FROM items JOIN source_contexts sc ON sc.source_id = items.source_id
            WHERE sc.context_id = ?2 AND items.source_id IN (SELECT value FROM json_each(?1))
        ) i
        JOIN group_members m ON m.context_id = i.context_id AND m.url = i.url
        JOIN (
            SELECT groups.id, groups.title, groups.summary,
                   COUNT(s.url) = COUNT(*) AS all_snoozed, MIN(s.until) AS until,
                   CASE WHEN COUNT(s.reply) = COUNT(*) THEN MAX(s.reply) END AS reply
            FROM groups
            JOIN group_members ON group_members.group_id = groups.id
            LEFT JOIN item_snoozes s ON s.url = group_members.url
            WHERE group_members.context_id = ?2
            GROUP BY groups.id
        ) g ON g.id = m.group_id
        JOIN (
            SELECT url, MIN(CASE WHEN NOT due_is_default THEN due END) AS due,
                   MIN(scheduled) AS scheduled
            FROM items GROUP BY url
        ) own ON own.url = i.url
        LEFT JOIN item_dates d ON d.url = i.url
        LEFT JOIN item_titles t ON t.url = i.url
        WHERE i.copy = 1
        ORDER BY item_due IS NULL, item_due, i.modified DESC, i.source_id, i.item_id
        "#,
    )
    .bind(source_ids)
    .bind(context)
    .fetch_all(pool)
    .await?;
    let references: Vec<Reference> = rows
        .iter()
        .flat_map(|row| parse_references(&row.refs))
        .collect();
    let files = referenced_drive_files(pool, &references).await?;

    // Rows are in list order, so each group's first is its earliest due.
    let mut groups: Vec<Group> = Vec::new();
    let mut positions: HashMap<i64, usize> = HashMap::new();
    // Groups with an item an in-progress job refers to.
    let mut suppressed: HashSet<i64> = HashSet::new();
    for row in rows {
        let id = row.group_id;
        if !suppressing.is_empty()
            && parse_references(&row.refs)
                .iter()
                .any(|reference| suppressing.contains(&reference.key()))
        {
            suppressed.insert(id);
        }
        let state = row.state();
        let summary = row.summary.clone();
        let item = row.into_item(&files, &labels);
        let position = *positions.entry(id).or_insert_with(|| {
            groups.push(Group {
                id,
                due: item.due,
                due_is_default: item.due_is_default,
                scheduled: None,
                items: Vec::new(),
                summary,
                state,
            });
            groups.len() - 1
        });
        let group = &mut groups[position];
        group.scheduled = earliest(group.scheduled, item.scheduled);
        group.items.push(item);
    }
    groups.retain(|group| group.state.is_snoozed(now) == (filter == Filter::Snoozed));
    groups.retain(|group| !suppressed.contains(&group.id));
    for group in &mut groups {
        // The first of the best kind leads.
        let lead = (0..group.items.len())
            .min_by_key(|&index| groups::lead_rank(group.items[index].kind))
            .expect("groups have items");
        let lead = group.items.remove(lead);
        group.items.insert(0, lead);
    }
    let modified = |group: &Group| group.items.iter().map(|item| item.modified).max();
    // The later of the two dates, or the one there is: `None` is less than
    // any date.
    let date = |group: &Group| group.scheduled.max(group.due);
    groups.sort_by(|a, b| {
        let (date_a, date_b) = (date(a), date(b));
        date_a
            .is_none()
            .cmp(&date_b.is_none())
            .then(date_a.cmp(&date_b))
            .then(modified(b).cmp(&modified(a)))
            .then_with(|| a.items[0].source_id.cmp(&b.items[0].source_id))
            .then_with(|| a.items[0].id.cmp(&b.items[0].id))
    });
    Ok(groups)
}

/// Groups every stored item again, as after a fetch.
pub async fn regroup(pool: &SqlitePool, now: DateTime<Utc>) -> sqlx::Result<()> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    groups::regroup(&mut tx, false, now).await?;
    tx.commit().await
}

/// Groups two groups' items together by hand (see [`groups::join`]).
/// Returns false, joining nothing, if they're in different contexts, and
/// None if either group is gone (or has no members, which a regroup
/// deletes).
pub async fn join_groups(
    pool: &SqlitePool,
    group: i64,
    other: i64,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<bool>> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let (Some(context), Some(other_context)) = (
        groups::context(&mut tx, group).await?,
        groups::context(&mut tx, other).await?,
    ) else {
        return Ok(None);
    };
    if context != other_context {
        return Ok(Some(false));
    }
    groups::join(&mut tx, group, other, now).await?;
    tx.commit().await?;
    Ok(Some(true))
}

/// Takes an item out of the group in `context` it was put in by hand (see
/// [`groups::ungroup`]). Returns its group afterwards, or None if there is
/// no such item in the context.
pub async fn remove_from_group(
    pool: &SqlitePool,
    context: &str,
    source_id: &str,
    item_id: &str,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<i64>> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let url: Option<String> = sqlx::query_scalar(
        "SELECT i.url FROM items i JOIN source_contexts sc ON sc.source_id = i.source_id
         WHERE sc.context_id = ?1 AND i.source_id = ?2 AND i.item_id = ?3",
    )
    .bind(context)
    .bind(source_id)
    .bind(item_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(url) = url else {
        return Ok(None);
    };
    groups::ungroup(&mut tx, context, &url, now).await?;
    let group =
        sqlx::query_scalar("SELECT group_id FROM group_members WHERE context_id = ?1 AND url = ?2")
            .bind(context)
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

/// A stored copy of an item in a group.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct GroupItem {
    pub source_id: String,
    pub item_id: String,
    /// Identifies the item: copies from several sources have the same.
    pub url: String,
    /// The user's name for it if they gave it one, else its source's title.
    pub title: String,
}

/// The items in a group, from every source of its context (see
/// [`group_item_copies`] for other contexts' too). There are none if the group
/// is gone.
pub async fn group_items(pool: &SqlitePool, id: i64) -> sqlx::Result<Vec<GroupItem>> {
    sqlx::query_as(
        "SELECT i.source_id, i.item_id, i.url, COALESCE(t.title, i.title) AS title
         FROM items i
         JOIN source_contexts sc ON sc.source_id = i.source_id
         JOIN group_members m ON m.context_id = sc.context_id AND m.url = i.url
         LEFT JOIN item_titles t ON t.url = i.url
         WHERE m.group_id = ?1
         ORDER BY i.source_id, i.item_id",
    )
    .bind(id)
    .fetch_all(pool)
    .await
}

/// Every stored copy of the items in a group, whichever contexts their sources
/// are in, for changing what contexts share. There are none if the group is
/// gone.
pub async fn group_item_copies(pool: &SqlitePool, id: i64) -> sqlx::Result<Vec<GroupItem>> {
    sqlx::query_as(
        "SELECT i.source_id, i.item_id, i.url, COALESCE(t.title, i.title) AS title
         FROM items i
         JOIN group_members m ON m.url = i.url
         LEFT JOIN item_titles t ON t.url = i.url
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

/// A group's due and scheduled dates, with one of its items' URLs to tell
/// which group it is.
type GroupDates = (String, Option<NaiveDate>, Option<NaiveDate>);

/// Every group's dates, to log how a fetch changes them.
async fn group_dates(conn: &mut SqliteConnection) -> sqlx::Result<HashMap<i64, GroupDates>> {
    type Row = (i64, String, Option<NaiveDate>, Option<NaiveDate>);
    // Each item's dates as `list_groups` works them out: without one of its
    // own, any due dates its copies have are defaults.
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT group_id, MIN(url), MIN(due), MIN(scheduled)
         FROM (
             SELECT m.group_id, m.url,
                    COALESCE(own.due, d.due,
                             CASE WHEN d.due_cleared IS NOT TRUE THEN MIN(i.due) END) AS due,
                    COALESCE(own.scheduled, d.scheduled) AS scheduled
             FROM group_members m
             JOIN source_contexts sc ON sc.context_id = m.context_id
             JOIN items i ON i.source_id = sc.source_id AND i.url = m.url
             JOIN (
                 SELECT url, MIN(CASE WHEN NOT due_is_default THEN due END) AS due,
                        MIN(scheduled) AS scheduled
                 FROM items GROUP BY url
             ) own ON own.url = m.url
             LEFT JOIN item_dates d ON d.url = m.url
             GROUP BY m.context_id, m.url
         )
         GROUP BY group_id",
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, url, due, scheduled)| (id, (url, due, scheduled)))
        .collect())
}

/// Logs the groups whose dates a fetch from `source_id` changed. Groups new
/// since `before` (new items, or others merged or split) changed from none.
fn log_date_changes(
    source_id: &str,
    before: &HashMap<i64, GroupDates>,
    after: &HashMap<i64, GroupDates>,
) {
    for (&group, (url, due, scheduled)) in after {
        let (old_due, old_scheduled) = match before.get(&group) {
            Some((_, due, scheduled)) => (*due, *scheduled),
            None => (None, None),
        };
        if old_due != *due {
            info!(group, item = %url, source = source_id, from = ?old_due, to = ?due,
                "group's due date changed");
        }
        if old_scheduled != *scheduled {
            info!(group, item = %url, source = source_id, from = ?old_scheduled,
                to = ?scheduled, "group's scheduled date changed");
        }
    }
}

/// An item's stored title and description, which a fetch may keep, and its
/// dates, which a fetch may change.
#[derive(FromRow)]
struct StoredText {
    item_id: String,
    due: Option<NaiveDate>,
    scheduled: Option<NaiveDate>,
    title: String,
    title_original: Option<String>,
    title_summarizable: bool,
    description: Option<String>,
    description_original: Option<String>,
    description_summarizable: bool,
}

/// What to show for `text` as fetched, given what was shown for the item
/// before, its original text and whether it was to be summarized
/// (`stored`): what was shown if both are to be summarized from the same
/// original, so the model's text stays, otherwise the source's, until
/// [`crate::summaries`] writes text for the new original.
fn shown<'a>(
    text: &'a SummarizableString,
    stored: Option<(&'a str, Option<&str>, bool)>,
) -> &'a str {
    match stored {
        Some((shown, Some(original), true))
            if text.needs_summarizing && original == text.original =>
        {
            shown
        }
        _ => &text.summarized,
    }
}

/// Replaces all stored items for a source, groups them again with the
/// other sources' of its contexts and records a successful fetch with its
/// `warning`. `defaulted` holds the ids of items whose due date is the
/// source's default; any other date an item has replaces the user's. If the
/// source notifies, items it didn't have before are logged to notify the user
/// of, except as `quiet` says, or if the source has been made quiet since that
/// was read. Then it stays quiet for the next store too, as this one may not
/// have what was missed.
pub async fn replace_items(
    pool: &SqlitePool,
    source_id: &str,
    items: &[SourceItem],
    defaulted: &HashSet<String>,
    warning: Option<&str>,
    quiet: &Quiet,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let (notify, made_quiet): (bool, bool) =
        sqlx::query_as("SELECT notify, notify_quiet FROM sources WHERE id = ?1")
            .bind(source_id)
            .fetch_one(&mut *tx)
            .await?;
    let silent = quiet.all || made_quiet;
    let before = group_dates(&mut tx).await?;
    let stored: Vec<StoredText> = sqlx::query_as(
        "SELECT item_id, due, scheduled, title, title_original, title_summarizable,
                description, description_original, description_summarizable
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
            stored.map(|s| {
                (
                    s.title.as_str(),
                    s.title_original.as_deref(),
                    s.title_summarizable,
                )
            }),
        );
        let description = item.description.as_ref().map(|description| {
            shown(
                description,
                stored.and_then(|s| {
                    Some((
                        s.description.as_deref()?,
                        s.description_original.as_deref(),
                        s.description_summarizable,
                    ))
                }),
            )
        });
        sqlx::query(
            r#"
            INSERT OR REPLACE INTO items
                (source_id, item_id, kind, title, url, link, icon, description, modified, due,
                 actions, refs, due_is_default, context, title_original, title_summarizable,
                 description_original, description_summarizable, editable_description,
                 scheduled, links_text, author_active)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                    ?18, ?19, ?20, ?21, ?22)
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
        .bind(item.due)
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
        .bind(item.scheduled)
        .bind(&item.links_text)
        .bind(item.author_active.map(to_ms))
        .execute(&mut *tx)
        .await?;
        if notify && !silent && stored.is_none() && !quiet.items.contains(&item.id) {
            let happened = Happened::NewItem {
                source_id,
                item_id: &item.id,
            };
            notifications::log(&mut tx, happened, now).await?;
        }
    }
    // The source's own dates are the latest word, so the user's go: kept,
    // they'd come back once the source's were removed.
    sqlx::query(
        "UPDATE item_dates SET due = NULL, due_cleared = FALSE
         WHERE url IN (SELECT url FROM items
                       WHERE source_id = ?1 AND due IS NOT NULL AND NOT due_is_default)",
    )
    .bind(source_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE item_dates SET scheduled = NULL
         WHERE url IN (SELECT url FROM items WHERE source_id = ?1 AND scheduled IS NOT NULL)",
    )
    .bind(source_id)
    .execute(&mut *tx)
    .await?;
    groups::regroup(&mut tx, silent, now).await?;
    if quiet.all {
        sqlx::query("UPDATE sources SET notify_quiet = FALSE WHERE id = ?1")
            .bind(source_id)
            .execute(&mut *tx)
            .await?;
    }
    for item in items {
        let Some(stored) = stored.get(&item.id) else {
            if item.due.is_some() || item.scheduled.is_some() {
                info!(source = source_id, item = %item.url, due = ?item.due,
                    scheduled = ?item.scheduled, "new item with dates");
            }
            continue;
        };
        if stored.due != item.due {
            info!(source = source_id, item = %item.url, from = ?stored.due,
                to = ?item.due, "item's due date changed");
        }
        if stored.scheduled != item.scheduled {
            info!(source = source_id, item = %item.url,
                from = ?stored.scheduled, to = ?item.scheduled,
                "item's scheduled date changed");
        }
    }
    let fetched: HashSet<&str> = items.iter().map(|item| item.id.as_str()).collect();
    for gone in stored.values() {
        let dated = gone.due.is_some() || gone.scheduled.is_some();
        if dated && !fetched.contains(gone.item_id.as_str()) {
            info!(source = source_id, item = %gone.item_id, due = ?gone.due,
                scheduled = ?gone.scheduled, "item with dates is gone");
        }
    }
    log_date_changes(source_id, &before, &group_dates(&mut tx).await?);
    save_success(&mut *tx, source_id, warning, now).await?;
    tx.commit().await
}

/// Records a successful fetch whose results needn't be stored, as they're
/// what was stored before, with its `warning`. It ends the source's quiet
/// like a store does, or the next fetch to bring something new would be
/// kept quiet instead.
pub async fn record_success(
    pool: &SqlitePool,
    source_id: &str,
    warning: Option<&str>,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE sources SET notify_quiet = FALSE WHERE id = ?1")
        .bind(source_id)
        .execute(pool)
        .await?;
    save_success(pool, source_id, warning, now).await
}

/// Clears the error and replaces the warning.
async fn save_success<'e>(
    executor: impl sqlx::SqliteExecutor<'e>,
    source_id: &str,
    warning: Option<&str>,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO source_status (source_id, last_attempt, last_success, last_error, warning)
        VALUES (?1, ?2, ?2, NULL, ?3)
        ON CONFLICT (source_id) DO UPDATE SET
            last_attempt = excluded.last_attempt,
            last_success = excluded.last_success,
            last_error = NULL,
            warning = excluded.warning
        "#,
    )
    .bind(source_id)
    .bind(to_ms(now))
    .bind(warning)
    .execute(executor)
    .await?;
    Ok(())
}

/// Records a failed fetch. Previously fetched items, and the last successful
/// fetch's warning, are kept.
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
    /// What the last successful fetch knowingly left out, and why.
    pub warning: Option<String>,
}

#[derive(FromRow)]
struct SourceStatusRow {
    source_id: String,
    last_attempt: Option<i64>,
    last_success: Option<i64>,
    last_error: Option<String>,
    warning: Option<String>,
}

pub async fn source_statuses(pool: &SqlitePool) -> sqlx::Result<HashMap<String, SourceStatus>> {
    let rows: Vec<SourceStatusRow> = sqlx::query_as(
        "SELECT source_id, last_attempt, last_success, last_error, warning FROM source_status",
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
                    warning: row.warning,
                },
            )
        })
        .collect())
}

// Setters for a group return whether it was there: a regroup may have deleted
// it since the browser was given its id.

/// Snoozes a group's items until the given time, or forever if `until` is
/// `None`, replacing any snoozes they had.
pub async fn set_snooze(
    pool: &SqlitePool,
    group: i64,
    until: Option<DateTime<Utc>>,
) -> sqlx::Result<bool> {
    let result = sqlx::query(
        "INSERT INTO item_snoozes (url, until)
         SELECT url, ?2 FROM group_members WHERE group_id = ?1
         ON CONFLICT (url) DO UPDATE SET until = excluded.until, reply = NULL",
    )
    .bind(group)
    .bind(until.map(to_ms))
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Snoozes a group's items until the author of one of its patches replies (see
/// [`groups::regroup`]), from the latest its items say their authors were
/// active. Returns None if the group is gone, and false, snoozing nothing,
/// if none of its items says.
pub async fn set_reply_snooze(pool: &SqlitePool, group: i64) -> sqlx::Result<Option<bool>> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let latest: Option<Option<i64>> = sqlx::query_scalar(
        "SELECT (SELECT MAX(i.author_active) FROM items i
                 JOIN source_contexts sc ON sc.source_id = i.source_id
                 JOIN group_members m ON m.context_id = sc.context_id AND m.url = i.url
                 WHERE m.group_id = g.id)
         FROM groups g WHERE g.id = ?1",
    )
    .bind(group)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(latest) = latest else {
        return Ok(None);
    };
    let Some(latest) = latest else {
        return Ok(Some(false));
    };
    sqlx::query(
        "INSERT INTO item_snoozes (url, reply)
         SELECT url, ?2 FROM group_members WHERE group_id = ?1
         ON CONFLICT (url) DO UPDATE SET until = NULL, reply = excluded.reply",
    )
    .bind(group)
    .bind(latest)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(true))
}

/// Ends the snoozes of a group's items, which can bring back groups in other
/// contexts too (see [`groups::unsnooze`]). The user did it, so none of them
/// are notified of.
pub async fn clear_snooze(pool: &SqlitePool, group: i64) -> sqlx::Result<bool> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let urls: Vec<String> = sqlx::query_scalar("SELECT url FROM group_members WHERE group_id = ?1")
        .bind(group)
        .fetch_all(&mut *tx)
        .await?;
    if urls.is_empty() {
        return Ok(false);
    }
    groups::unsnooze(&mut tx, &urls).await?;
    tx.commit().await?;
    Ok(true)
}

/// Sets or, with `None`, removes the due date the user gave the item with this
/// URL. `cleared` is whether the user said it has none, which leaves out its
/// source's default too.
pub async fn set_user_due(
    pool: &SqlitePool,
    url: &str,
    due: Option<NaiveDate>,
    cleared: bool,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO item_dates (url, due, due_cleared) VALUES (?1, ?2, ?3)
         ON CONFLICT (url) DO UPDATE SET due = excluded.due, due_cleared = excluded.due_cleared",
    )
    .bind(url)
    .bind(due)
    .bind(cleared)
    .execute(pool)
    .await?;
    Ok(())
}

/// Notes again that the user said the item with this URL has no due date, once
/// its sources that took that have been fetched: a fetch already in progress
/// then can have stored the old date since, which drops the note (see
/// [`replace_items`]).
///
/// If a source gives it a date of its own after all, the note goes instead, as
/// it would hide the default once that date is removed. A date from a source
/// whose last fetch failed may be the old one, so it doesn't count: the next
/// fetch to succeed is always stored, and drops the note if the date is still
/// there.
pub async fn confirm_due_cleared(pool: &SqlitePool, url: &str) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO item_dates (url, due_cleared)
         SELECT i.url, COUNT(CASE WHEN NOT i.due_is_default AND s.last_error IS NULL
                                  THEN i.due END) = 0
         FROM items i LEFT JOIN source_status s ON s.source_id = i.source_id
         WHERE i.url = ?1
         GROUP BY i.url
         ON CONFLICT (url) DO UPDATE SET due_cleared = excluded.due_cleared
         WHERE due IS NULL",
    )
    .bind(url)
    .execute(pool)
    .await?;
    Ok(())
}

/// Sets or, with `None`, removes the date the user scheduled the item with
/// this URL for.
pub async fn set_user_scheduled(
    pool: &SqlitePool,
    url: &str,
    scheduled: Option<NaiveDate>,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO item_dates (url, scheduled) VALUES (?1, ?2)
         ON CONFLICT (url) DO UPDATE SET scheduled = excluded.scheduled",
    )
    .bind(url)
    .bind(scheduled)
    .execute(pool)
    .await?;
    Ok(())
}

/// Sets (or with `None` clears) the title the user gave a group. That of a
/// group of one item is the item's, in every context.
pub async fn set_title(pool: &SqlitePool, group: i64, title: Option<&str>) -> sqlx::Result<bool> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let urls: Vec<String> = sqlx::query_scalar("SELECT url FROM group_members WHERE group_id = ?1")
        .bind(group)
        .fetch_all(&mut *tx)
        .await?;
    match (urls.as_slice(), title) {
        ([], _) => return Ok(false),
        ([url], Some(title)) => {
            sqlx::query(
                "INSERT INTO item_titles (url, title) VALUES (?1, ?2)
                 ON CONFLICT (url) DO UPDATE SET title = excluded.title",
            )
            .bind(url)
            .bind(title)
            .execute(&mut *tx)
            .await?;
        }
        ([url], None) => {
            sqlx::query("DELETE FROM item_titles WHERE url = ?1")
                .bind(url)
                .execute(&mut *tx)
                .await?;
        }
        _ => {
            sqlx::query("UPDATE groups SET title = ?2 WHERE id = ?1")
                .bind(group)
                .bind(title)
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await?;
    Ok(true)
}

/// Removes the user's name for a source's item, as once it's renamed in the
/// source, whose title it would hide.
pub(crate) async fn clear_item_title(
    pool: &SqlitePool,
    source_id: &str,
    item_id: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM item_titles
         WHERE url = (SELECT url FROM items WHERE source_id = ?1 AND item_id = ?2)",
    )
    .bind(source_id)
    .bind(item_id)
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

    fn date(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 1, day).unwrap()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn database_files_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let set_mode = |path: &Path, mode: u32| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap()
        };

        let dir = tempfile::tempdir().unwrap();
        set_mode(dir.path(), 0o755);
        let path = dir.path().join("new/data/tributary.sqlite");
        let wal = dir.path().join("new/data/tributary.sqlite-wal");
        let shm = dir.path().join("new/data/tributary.sqlite-shm");

        let pool = connect(&path).await.unwrap();
        add_sources(&pool, &["a"]).await;
        for file in [&path, &wal, &shm] {
            assert_eq!(mode(file), 0o600, "{}", file.display());
        }
        assert_eq!(mode(&dir.path().join("new")), 0o700);
        assert_eq!(mode(&dir.path().join("new/data")), 0o700);
        // Not created by the server, so left alone.
        assert_eq!(mode(dir.path()), 0o755);

        // A database from before files were made owner-only is tightened.
        for file in [&path, &wal, &shm] {
            set_mode(file, 0o644);
        }
        let reopened = connect(&path).await.unwrap();
        for file in [&path, &wal, &shm] {
            assert_eq!(mode(file), 0o600, "{}", file.display());
        }
        reopened.close().await;
        pool.close().await;
    }

    fn url(id: &str) -> String {
        format!("https://example.com/{id}")
    }

    /// Replaces a source's items with nothing to be quiet about.
    async fn replace_items(
        pool: &SqlitePool,
        source_id: &str,
        items: &[SourceItem],
        defaulted: &HashSet<String>,
        warning: Option<&str>,
        now: DateTime<Utc>,
    ) -> sqlx::Result<()> {
        let quiet = Quiet::default();
        super::replace_items(pool, source_id, items, defaulted, warning, &quiet, now).await
    }

    /// Adds sources with these ids, which items must belong to.
    async fn add_sources(pool: &SqlitePool, ids: &[&str]) {
        sqlx::query("INSERT OR IGNORE INTO contexts (id, name, position) VALUES ('c', 'C', 0)")
            .execute(pool)
            .await
            .unwrap();
        for id in ids {
            for query in [
                "INSERT INTO sources (id, type, name) VALUES (?1, 's', ?1)",
                "INSERT INTO source_contexts (source_id, context_id) VALUES (?1, 'c')",
            ] {
                sqlx::query(query).bind(id).execute(pool).await.unwrap();
            }
        }
    }

    /// A database with the sources "a", "b" and "s".
    async fn pool() -> SqlitePool {
        let pool = connect_in_memory().await.unwrap();
        add_sources(&pool, &["a", "b", "s"]).await;
        pool
    }

    fn item(id: &str, modified: u32, due: Option<u32>) -> SourceItem {
        SourceItem {
            editable_description: None,
            links_text: None,
            id: id.to_string(),
            kind: ItemKind::Task,
            title: format!("Item {id}").into(),
            url: url(id),
            icon: None,
            modified: time(modified),
            created: None,
            description: None,
            due: due.map(date),
            scheduled: None,
            actions: Vec::new(),
            due_from: None,
            author_active: None,
            references: Vec::new(),
            link: None,
            context: None,
        }
    }

    /// Every listed group's items, in order.
    async fn items(pool: &SqlitePool, sources: &[&str], filter: Filter, now: u32) -> Vec<Item> {
        list_groups(pool, "c", sources, filter, time(now))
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

    /// The user's dates stored for the item with id `id` (and its URL): its due
    /// date, whether that's cleared, and its scheduled date.
    async fn user_dates(
        pool: &SqlitePool,
        id: &str,
    ) -> Option<(Option<NaiveDate>, bool, Option<NaiveDate>)> {
        sqlx::query_as("SELECT due, due_cleared, scheduled FROM item_dates WHERE url = ?1")
            .bind(url(id))
            .fetch_optional(pool)
            .await
            .unwrap()
    }

    /// The listed groups' state, by the id of their lead.
    async fn states(pool: &SqlitePool, now: u32) -> Vec<(String, GroupState)> {
        let mut groups = list_groups(pool, "c", &["a", "b"], Filter::Active, time(now))
            .await
            .unwrap();
        groups.extend(
            list_groups(pool, "c", &["a", "b"], Filter::Snoozed, time(now))
                .await
                .unwrap(),
        );
        groups
            .into_iter()
            .map(|group| (group.items[0].id.clone(), group.state))
            .collect()
    }

    /// Several connections replacing items at once: with deferred
    /// transactions, upgrading from a read to a write fails at once with
    /// "database is locked" rather than waiting for the busy timeout.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_stores_wait_for_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let pool = connect(&dir.path().join("tributary.db")).await.unwrap();
        add_sources(&pool, &["a", "b", "c", "d"]).await;
        let stores = ["a", "b", "c", "d"].map(|source| {
            let pool = pool.clone();
            tokio::spawn(async move {
                for round in 0..20 {
                    let items: Vec<SourceItem> = (0..10)
                        .map(|n| item(&format!("{source}{round}-{n}"), 1, Some(2)))
                        .collect();
                    replace_items(&pool, source, &items, &HashSet::new(), None, time(1))
                        .await
                        .unwrap();
                }
            })
        });
        for result in futures::future::join_all(stores).await {
            result.unwrap();
        }
        let sources = ["a", "b", "c", "d"];
        assert_eq!(ids(&pool, &sources, Filter::Active, 1).await.len(), 40);
    }

    #[tokio::test]
    async fn stores_quick_actions() {
        let pool = pool().await;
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
            None,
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
        let pool = pool().await;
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
            None,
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
            None,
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
        let pool = pool().await;
        replace_items(
            &pool,
            "a",
            &[item("1", 1, None)],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        replace_items(
            &pool,
            "b",
            &[item("2", 1, None)],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        assert_eq!(ids(&pool, &["b"], Filter::Active, 1).await, ["b/2"]);
        assert!(ids(&pool, &[], Filter::Active, 1).await.is_empty());
    }

    #[tokio::test]
    async fn lists_items_several_sources_yield_once() {
        let pool = pool().await;
        let described = |description: &str, due| SourceItem {
            description: Some(description.into()),
            ..item("bug", 1, due)
        };
        replace_items(
            &pool,
            "a",
            &[described("Assigned", None)],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        replace_items(
            &pool,
            "b",
            &[described("Needinfo", Some(10)), item("other", 1, None)],
            &HashSet::new(),
            None,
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

    /// An item scheduled for `scheduled` (a day) by its source.
    fn scheduled(id: &str, due: Option<u32>, scheduled: Option<u32>) -> SourceItem {
        SourceItem {
            scheduled: scheduled.map(date),
            ..item(id, 1, due)
        }
    }

    #[tokio::test]
    async fn sorts_by_the_later_of_scheduled_and_due() {
        let pool = pool().await;
        replace_items(
            &pool,
            "a",
            &[
                // Sorted on the 20th, when it's due.
                scheduled("scheduled-before-due", Some(20), Some(5)),
                // On the 15th, when it's scheduled.
                scheduled("scheduled-after-due", Some(10), Some(15)),
                scheduled("only-scheduled", None, Some(12)),
                scheduled("only-due", Some(18), None),
                scheduled("neither", None, None),
            ],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        assert_eq!(
            ids(&pool, &["a"], Filter::Active, 1).await,
            [
                "a/only-scheduled",
                "a/scheduled-after-due",
                "a/only-due",
                "a/scheduled-before-due",
                "a/neither"
            ]
        );
        let groups = list_groups(&pool, "c", &["a"], Filter::Active, time(1))
            .await
            .unwrap();
        assert_eq!(groups[0].scheduled, Some(date(12)));
        assert_eq!(groups[0].items[0].scheduled, Some(date(12)));

        // Dates the user gave items count too.
        set_user_scheduled(&pool, &url("only-due"), Some(date(25)))
            .await
            .unwrap();
        set_user_due(&pool, &url("neither"), Some(date(1)), false)
            .await
            .unwrap();
        assert_eq!(
            ids(&pool, &["a"], Filter::Active, 1).await,
            [
                "a/neither",
                "a/only-scheduled",
                "a/scheduled-after-due",
                "a/scheduled-before-due",
                "a/only-due"
            ]
        );
    }

    #[tokio::test]
    async fn snoozing_keeps_the_scheduled_date() {
        let pool = pool().await;
        replace_items(
            &pool,
            "a",
            &[item("1", 1, None)],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        let one = group(&pool, "1").await;
        set_user_scheduled(&pool, &url("1"), Some(date(1)))
            .await
            .unwrap();
        for until in [Some(time(5)), None] {
            set_snooze(&pool, one, until).await.unwrap();
            let snoozed = list_groups(&pool, "c", &["a"], Filter::Snoozed, time(2))
                .await
                .unwrap();
            assert_eq!(
                snoozed[0].scheduled,
                Some(date(1)),
                "snoozed until {until:?}"
            );
            clear_snooze(&pool, one).await.unwrap();
            let active = list_groups(&pool, "c", &["a"], Filter::Active, time(2))
                .await
                .unwrap();
            assert_eq!(active[0].scheduled, Some(date(1)));
        }
    }

    #[tokio::test]
    async fn migration_leaves_queued_groups_unscheduled() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let migrator = sqlx::migrate!();
        migrator.run_to(22, &pool).await.unwrap();
        sqlx::query("INSERT INTO groups (id, queued_for) VALUES (1, ?1), (2, NULL)")
            .bind(to_ms(time(5)))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE groups SET due_override = ?1 WHERE id = 1")
            .bind(to_ms(time(9)))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO group_members (url, group_id) VALUES ('a', 1), ('b', 1), ('c', 2)",
        )
        .execute(&pool)
        .await
        .unwrap();
        migrator.run_to(23, &pool).await.unwrap();
        let scheduled: Vec<Option<i64>> =
            sqlx::query_scalar("SELECT scheduled_override FROM groups ORDER BY id")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(scheduled, [None, None]);
        // Members of groups with a due override were overridden.
        let marks: Vec<(String, bool, bool)> = sqlx::query_as(
            "SELECT url, due_overridden, scheduled_overridden FROM group_members ORDER BY url",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            marks,
            [
                ("a".into(), true, false),
                ("b".into(), true, false),
                ("c".into(), false, false)
            ]
        );
    }

    #[tokio::test]
    async fn migration_makes_dates_plain() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let migrator = sqlx::migrate!();
        migrator.run_to(23, &pool).await.unwrap();
        let midday = |day| to_ms(time(day) + Duration::hours(12));
        sqlx::query(
            "INSERT INTO items (source_id, item_id, title, url, modified, due, scheduled)
             VALUES ('a', '1', 'One', 'u1', 0, ?1, ?2), ('a', '2', 'Two', 'u2', 0, NULL, NULL)",
        )
        .bind(midday(5))
        .bind(to_ms(time(6) + Duration::hours(23)))
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO groups (id, due_override, scheduled_override)
             VALUES (1, ?1, 0), (2, 0, NULL)",
        )
        .bind(midday(9))
        .execute(&pool)
        .await
        .unwrap();
        migrator.run_to(24, &pool).await.unwrap();
        let items: Vec<(Option<NaiveDate>, Option<NaiveDate>)> =
            sqlx::query_as("SELECT due, scheduled FROM items ORDER BY item_id")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(items, [(Some(date(5)), Some(date(6))), (None, None)]);
        // The "no date" override, 0, becomes 1970-01-01.
        let groups: Vec<(Option<NaiveDate>, Option<NaiveDate>)> =
            sqlx::query_as("SELECT due_override, scheduled_override FROM groups ORDER BY id")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            groups,
            [
                (Some(date(9)), NaiveDate::from_ymd_opt(1970, 1, 1)),
                (NaiveDate::from_ymd_opt(1970, 1, 1), None)
            ]
        );
    }

    #[tokio::test]
    async fn migration_drops_rows_of_missing_sources() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let migrator = sqlx::migrate!();
        migrator.run_to(31, &pool).await.unwrap();
        for query in [
            "INSERT INTO contexts (id, name, position) VALUES ('c', 'C', 0)",
            "INSERT INTO sources (id, type, name, context_id) VALUES ('a', 's', 'A', 'c')",
            // Every column has a value other than its default.
            "INSERT INTO items
                 (source_id, item_id, title, url, icon, description, modified, actions, kind,
                  refs, link, due_is_default, context, title_original, title_summarizable,
                  description_original, description_summarizable, editable_description, due,
                  scheduled, links_text)
             VALUES
                 ('a', '1', 'One', 'u1', 'i', 'd', 5, '[1]', 'issue', '[2]', 'l', 1, 'c', 'to',
                  1, 'do', 1, 'ed', '2026-01-02', '2026-01-03', 'lt'),
                 ('gone', '1', 'One', 'u2', 'i', 'd', 5, '[1]', 'issue', '[2]', 'l', 1, 'c',
                  'to', 1, 'do', 1, 'ed', '2026-01-02', '2026-01-03', 'lt')",
            "INSERT INTO agenda_events
                 (source_id, event_id, title, url, link, color, ical_uid, response, all_day,
                  start_time, end_time, start_date, end_date, conference_url, refs, recurring,
                  links_text, attachments)
             VALUES
                 ('a', 'e', 'E', 'u', 'l', 'red', 'ic', 'accepted', 1, 1, 2, '2026-01-02',
                  '2026-01-03', 'cu', '[1]', 1, 'lt', '{\"f\": 1}'),
                 ('gone', 'e', 'E', 'u', 'l', 'red', 'ic', 'accepted', 1, 1, 2, '2026-01-02',
                  '2026-01-03', 'cu', '[1]', 1, 'lt', '{\"f\": 1}')",
            "INSERT INTO jobs
                 (source_id, job_id, name, url, status, started, finished, refs, hidden,
                  snoozed_until, snoozed_status)
             VALUES ('a', 'j', 'J', 'u', 'failed', 1, 2, '[1]', 1, 3, 'running'),
                    ('gone', 'j', 'J', 'u', 'failed', 1, 2, '[1]', 1, 3, 'running')",
            "INSERT INTO source_status (source_id, last_attempt, last_success, last_error)
             VALUES ('a', 1, 2, 'e'), ('gone', 1, 2, 'e')",
            "INSERT INTO link_labels (owner, source_id, owner_id, ref_source, ref_id, label)
             VALUES ('item', 'a', '1', 'bugzilla', '1', 'L'),
                    ('item', 'gone', '1', 'bugzilla', '1', 'L')",
        ] {
            sqlx::query(query).execute(&pool).await.unwrap();
        }
        // What each table holds for the source that exists, to compare with.
        for query in [
            "CREATE TABLE before_items AS SELECT * FROM items WHERE source_id = 'a'",
            "CREATE TABLE before_events AS SELECT * FROM agenda_events WHERE source_id = 'a'",
            "CREATE TABLE before_jobs AS SELECT * FROM jobs WHERE source_id = 'a'",
            "CREATE TABLE before_status AS SELECT * FROM source_status WHERE source_id = 'a'",
            "CREATE TABLE before_labels AS SELECT * FROM link_labels WHERE source_id = 'a'",
        ] {
            sqlx::query(query).execute(&pool).await.unwrap();
        }
        migrator.run_to(32, &pool).await.unwrap();
        let sources: (String, String, String, String, String) = sqlx::query_as(
            "SELECT (SELECT group_concat(source_id) FROM items),
                    (SELECT group_concat(source_id) FROM agenda_events),
                    (SELECT group_concat(source_id) FROM jobs),
                    (SELECT group_concat(source_id) FROM source_status),
                    (SELECT group_concat(source_id) FROM link_labels)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let a = || "a".to_string();
        assert_eq!(sources, (a(), a(), a(), a(), a()));
        // The rows kept are as they were, column for column.
        let differing: (i64, i64, i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM (SELECT * FROM items EXCEPT SELECT * FROM before_items)),
                    (SELECT count(*) FROM
                        (SELECT * FROM agenda_events EXCEPT SELECT * FROM before_events)),
                    (SELECT count(*) FROM (SELECT * FROM jobs EXCEPT SELECT * FROM before_jobs)),
                    (SELECT count(*) FROM
                        (SELECT * FROM source_status EXCEPT SELECT * FROM before_status)),
                    (SELECT count(*) FROM
                        (SELECT * FROM link_labels EXCEPT SELECT * FROM before_labels))",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(differing, (0, 0, 0, 0, 0));
        // And what's stored for a source now goes with it.
        sqlx::query("DELETE FROM sources")
            .execute(&pool)
            .await
            .unwrap();
        let left: i64 = sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM items) + (SELECT count(*) FROM agenda_events)
                    + (SELECT count(*) FROM jobs) + (SELECT count(*) FROM source_status)
                    + (SELECT count(*) FROM link_labels)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(left, 0);
    }

    #[tokio::test]
    async fn snooze_until_expires() {
        let pool = pool().await;
        replace_items(
            &pool,
            "a",
            &[item("1", 1, None), item("2", 1, None)],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        set_snooze(&pool, group(&pool, "1").await, Some(time(5)))
            .await
            .unwrap();

        assert_eq!(ids(&pool, &["a"], Filter::Active, 4).await, ["a/2"]);
        assert_eq!(ids(&pool, &["a"], Filter::Snoozed, 4).await, ["a/1"]);

        let snoozed = list_groups(&pool, "c", &["a"], Filter::Snoozed, time(4))
            .await
            .unwrap();
        assert_eq!(snoozed[0].state.snoozed_until, Some(time(5)));
        assert!(!snoozed[0].state.snoozed_forever);

        let at_expiry = time(5);
        assert_eq!(
            list_groups(&pool, "c", &["a"], Filter::Active, at_expiry)
                .await
                .unwrap()
                .len(),
            2
        );
        assert!(
            list_groups(
                &pool,
                "c",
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
        let pool = pool().await;
        replace_items(
            &pool,
            "a",
            &[item("1", 1, None)],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        let one = group(&pool, "1").await;
        set_snooze(&pool, one, None).await.unwrap();
        assert!(ids(&pool, &["a"], Filter::Active, 30).await.is_empty());
        let snoozed = list_groups(&pool, "c", &["a"], Filter::Snoozed, time(30))
            .await
            .unwrap();
        assert!(snoozed[0].state.snoozed_forever);

        clear_snooze(&pool, one).await.unwrap();
        assert_eq!(ids(&pool, &["a"], Filter::Active, 30).await, ["a/1"]);
        assert!(ids(&pool, &["a"], Filter::Snoozed, 30).await.is_empty());
    }

    #[tokio::test]
    async fn refetch_keeps_summarized_text() {
        let pool = pool().await;
        let fetched = |title: &str| SourceItem {
            title: SummarizableString::summarize(title, "First line"),
            description: Some(SummarizableString::summarize("Body", "Snippet")),
            ..item("1", 1, None)
        };
        let replace = |items: Vec<SourceItem>| {
            let pool = pool.clone();
            async move {
                replace_items(&pool, "a", &items, &HashSet::new(), None, time(1))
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

        // Refetching the same text keeps it.
        replace(vec![fetched("Whole message")]).await;
        assert_eq!(shown().await, ("Summary".into(), Some("Described".into())));

        // Changed text shows the source's until the summarizer writes some
        // for it, and only where it changed.
        replace(vec![fetched("Edited message")]).await;
        assert_eq!(
            shown().await,
            ("First line".into(), Some("Described".into()))
        );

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
        let pool = pool().await;
        replace_items(
            &pool,
            "a",
            &[item("1", 1, None), item("2", 1, None)],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        set_snooze(&pool, group(&pool, "1").await, None)
            .await
            .unwrap();
        let two = group(&pool, "2").await;
        set_user_due(&pool, &url("2"), Some(date(9)), false)
            .await
            .unwrap();

        let mut updated = item("2", 3, None);
        updated.title = "Updated".into();
        replace_items(
            &pool,
            "a",
            &[item("1", 2, None), updated, item("3", 1, None)],
            &HashSet::new(),
            None,
            time(2),
        )
        .await
        .unwrap();

        let active = list_groups(&pool, "c", &["a"], Filter::Active, time(2))
            .await
            .unwrap();
        assert_eq!(active.len(), 2);
        assert_eq!(active[0].id, two);
        assert_eq!(active[0].items[0].title, "Updated");
        assert_eq!(active[0].due, Some(date(9)));
        assert_eq!(ids(&pool, &["a"], Filter::Snoozed, 2).await, ["a/1"]);

        // Groups and the user's dates go with their items.
        replace_items(&pool, "a", &[], &HashSet::new(), None, time(3))
            .await
            .unwrap();
        assert!(ids(&pool, &["a"], Filter::Active, 3).await.is_empty());
        assert!(!group_exists(&pool, two).await.unwrap());
        assert_eq!(user_dates(&pool, "2").await, None);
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
        let pool = pool().await;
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
            None,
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
            None,
            time(1),
        )
        .await
        .unwrap();

        let groups = list_groups(&pool, "c", &["a", "b"], Filter::Active, time(1))
            .await
            .unwrap();
        let members: Vec<Vec<&str>> = groups
            .iter()
            .map(|g| g.items.iter().map(|i| i.id.as_str()).collect())
            .collect();
        // Due on the earliest item's date; the task leads.
        assert_eq!(members, [vec!["task", "patch", "bug"], vec!["alone"]]);
        assert_eq!(groups[0].due, Some(date(10)));

        // A date the user gave one counts.
        set_user_due(&pool, &url("task"), Some(date(8)), false)
            .await
            .unwrap();
        // Only the listed sources' items are shown.
        let groups = list_groups(&pool, "c", &["b"], Filter::Active, time(1))
            .await
            .unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].items.len(), 1);
        // Nor do the others' dates count.
        assert_eq!(groups[0].due, Some(date(8)));
    }

    /// The listed groups' members' ids.
    async fn members(pool: &SqlitePool) -> Vec<Vec<String>> {
        list_groups(pool, "c", &["a", "b"], Filter::Active, time(1))
            .await
            .unwrap()
            .into_iter()
            .map(|g| g.items.into_iter().map(|i| i.id).collect())
            .collect()
    }

    #[tokio::test]
    async fn groups_a_github_pull_request_with_its_issue_number() {
        use crate::sources::references::{github_issue, github_pr};
        let pool = pool().await;
        let with = |id: &str, modified: u32, reference| SourceItem {
            references: vec![reference],
            ..item(id, modified, None)
        };
        replace_items(
            &pool,
            "a",
            &[
                with("pr", 3, github_pr("Owner/Repo", 5)),
                with("other", 1, github_issue("owner/repo", 6)),
            ],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        replace_items(
            &pool,
            "b",
            &[with("mention", 2, github_issue("owner/REPO", 5))],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        assert_eq!(members(&pool).await, [vec!["pr", "mention"], vec!["other"]]);
    }

    #[tokio::test]
    async fn groups_web_app_links_by_their_page() {
        let pool = pool().await;
        let linking = |id: &str, modified: u32, link: &str| SourceItem {
            references: vec![crate::sources::references::web(link).unwrap()],
            ..item(id, modified, None)
        };
        replace_items(
            &pool,
            "a",
            &[
                linking("mail1", 4, "https://mail.google.com/mail/u/0/#inbox/1"),
                linking("mail2", 3, "https://mail.google.com/mail/u/0/#inbox/2"),
                linking("doc1", 2, "https://example.com/doc#intro"),
                linking("doc2", 1, "https://example.com/doc#usage"),
            ],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        assert_eq!(
            members(&pool).await,
            [vec!["mail1"], vec!["mail2"], vec!["doc1", "doc2"]]
        );
    }

    #[tokio::test]
    async fn new_items_join_a_group_and_its_state() {
        let pool = pool().await;
        replace_items(
            &pool,
            "a",
            &[
                referring("bug", 1, None, &[1]),
                referring("task", 1, None, &[1]),
            ],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        let id = group(&pool, "bug").await;
        set_title(&pool, id, Some("Bug")).await.unwrap();

        replace_items(
            &pool,
            "b",
            &[referring("patch", 1, None, &[1])],
            &HashSet::new(),
            None,
            time(2),
        )
        .await
        .unwrap();
        assert_eq!(group(&pool, "patch").await, id);
        assert_eq!(
            states(&pool, 2).await,
            [(
                "bug".to_string(),
                GroupState {
                    title: Some("Bug".into()),
                    ..GroupState::default()
                }
            )]
        );
    }

    #[tokio::test]
    async fn new_items_wake_a_snoozed_group() {
        let pool = pool().await;
        let fetch = async |items: &[SourceItem], now: u32| {
            replace_items(&pool, "a", items, &HashSet::new(), None, time(now))
                .await
                .unwrap();
        };
        let bug = || referring("bug", 1, None, &[1]);
        let patch = |id: &str| referring(id, 1, None, &[1]);
        fetch(&[bug(), patch("one"), patch("two")], 1).await;
        let id = group(&pool, "bug").await;

        for until in [Some(time(9)), None] {
            set_snooze(&pool, id, until).await.unwrap();
            set_title(&pool, id, Some("Bug")).await.unwrap();

            // Refetched unchanged, or losing an item, it stays snoozed.
            fetch(&[bug(), patch("one"), patch("two")], 2).await;
            fetch(&[bug(), patch("two")], 2).await;
            assert!(ids(&pool, &["a"], Filter::Active, 2).await.is_empty());

            // A new item wakes it, keeping the rest of its state.
            fetch(&[bug(), patch("one"), patch("two")], 2).await;
            assert_eq!(group(&pool, "one").await, id);
            assert_eq!(
                states(&pool, 2).await,
                [(
                    "bug".to_string(),
                    GroupState {
                        title: Some("Bug".into()),
                        ..GroupState::default()
                    }
                )],
                "snoozed until {until:?}"
            );
        }
    }

    #[tokio::test]
    async fn merged_groups_combine_their_state() {
        let pool = pool().await;
        replace_items(
            &pool,
            "a",
            &[
                referring("one", 1, None, &[1]),
                referring("two", 1, None, &[2]),
                referring("two more", 1, None, &[2]),
            ],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        let (one, two) = (group(&pool, "one").await, group(&pool, "two").await);
        // A patch for one bug, so that it isn't new when it names both.
        replace_items(
            &pool,
            "b",
            &[referring("patch", 1, None, &[1])],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        assert_eq!(group(&pool, "patch").await, one);
        set_snooze(&pool, one, Some(time(9))).await.unwrap();
        set_snooze(&pool, two, None).await.unwrap();
        set_title(&pool, two, Some("Two")).await.unwrap();

        // A patch for both bugs joins them.
        replace_items(
            &pool,
            "b",
            &[referring("patch", 1, None, &[1, 2])],
            &HashSet::new(),
            None,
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
                    title: Some("Two".into()),
                    ..GroupState::default()
                }
            )]
        );
    }

    #[tokio::test]
    async fn a_new_item_merging_snoozed_groups_wakes_them() {
        let pool = pool().await;
        replace_items(
            &pool,
            "a",
            &[
                referring("one", 1, None, &[1]),
                referring("two", 1, None, &[2]),
                referring("two more", 1, None, &[2]),
            ],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        let (one, two) = (group(&pool, "one").await, group(&pool, "two").await);
        set_snooze(&pool, one, Some(time(9))).await.unwrap();
        set_snooze(&pool, two, None).await.unwrap();
        set_title(&pool, two, Some("Two")).await.unwrap();

        // A new patch for both bugs joins them.
        replace_items(
            &pool,
            "b",
            &[referring("patch", 1, None, &[1, 2])],
            &HashSet::new(),
            None,
            time(2),
        )
        .await
        .unwrap();
        let merged = group(&pool, "patch").await;
        assert!(merged != one && merged != two);
        assert_eq!(group(&pool, "two").await, merged);
        assert_eq!(
            states(&pool, 2).await,
            [(
                "one".to_string(),
                GroupState {
                    title: Some("Two".into()),
                    ..GroupState::default()
                }
            )]
        );
    }

    /// A review of bug 1 whose author was last active on `active`.
    fn review(id: &str, active: Option<u32>) -> SourceItem {
        SourceItem {
            kind: ItemKind::Review,
            author_active: active.map(time),
            ..referring(id, 1, None, &[1])
        }
    }

    /// Whether the item `id` is snoozed until a reply, and whether its group is
    /// listed as snoozed at `now`.
    async fn reply_snoozed(pool: &SqlitePool, id: &str, now: u32) -> (bool, bool) {
        let groups = list_groups(pool, "c", &["a", "b"], Filter::Snoozed, time(now))
            .await
            .unwrap();
        let listed = groups
            .iter()
            .any(|group| group.items.iter().any(|item| item.id == id));
        let reply =
            sqlx::query_scalar::<_, Option<i64>>("SELECT reply FROM item_snoozes WHERE url = ?1")
                .bind(url(id))
                .fetch_optional(pool)
                .await
                .unwrap()
                .flatten();
        (reply.is_some(), listed)
    }

    #[tokio::test]
    async fn snoozes_until_a_reply_wake_on_the_authors_activity() {
        let pool = pool().await;
        let fetch = async |items: &[SourceItem], now: u32| {
            replace_items(&pool, "a", items, &HashSet::new(), None, time(now))
                .await
                .unwrap();
        };
        let bug = || referring("bug", 1, None, &[1]);
        fetch(&[bug(), review("review", Some(3))], 4).await;
        let id = group(&pool, "bug").await;
        assert_eq!(set_reply_snooze(&pool, id).await.unwrap(), Some(true));
        assert_eq!(reply_snoozed(&pool, "bug", 4).await, (true, true));
        assert_eq!(
            list_groups(&pool, "c", &["a"], Filter::Snoozed, time(4))
                .await
                .unwrap()[0]
                .state
                .snoozed_reply,
            Some(time(3))
        );

        // Refetched unchanged, or with other changes, it stays snoozed,
        // however long it's been.
        fetch(&[bug(), review("review", Some(3))], 5).await;
        let changed = SourceItem {
            title: "Changed".into(),
            modified: time(6),
            ..review("review", Some(3))
        };
        fetch(&[bug(), changed], 6).await;
        assert_eq!(reply_snoozed(&pool, "bug", 30).await, (true, true));

        // The author replying wakes it.
        fetch(&[bug(), review("review", Some(7))], 8).await;
        assert_eq!(group(&pool, "bug").await, id);
        assert_eq!(reply_snoozed(&pool, "bug", 8).await, (false, false));
    }

    #[tokio::test]
    async fn a_reply_the_last_fetch_missed_wakes_a_snooze_until_a_reply() {
        let pool = pool().await;
        let fetch = async |items: &[SourceItem], now: u32| {
            replace_items(&pool, "a", items, &HashSet::new(), None, time(now))
                .await
                .unwrap();
        };
        fetch(&[review("review", Some(3))], 4).await;
        // The author replied on the 5th, which the dashboard hasn't fetched
        // when the user snoozes on the 6th.
        let id = group(&pool, "review").await;
        set_reply_snooze(&pool, id).await.unwrap();
        fetch(&[review("review", Some(5))], 7).await;
        assert_eq!(reply_snoozed(&pool, "review", 7).await, (false, false));
    }

    #[tokio::test]
    async fn snoozes_until_a_reply_wake_when_nothing_can_say() {
        let pool = pool().await;
        let fetch = async |items: &[SourceItem], now: u32| {
            replace_items(&pool, "a", items, &HashSet::new(), None, time(now))
                .await
                .unwrap();
        };
        let bug = || referring("bug", 1, None, &[1]);
        // The review leaving, or no longer saying when its author was active.
        for rest in [vec![bug()], vec![bug(), review("review", None)]] {
            fetch(&[bug(), review("review", Some(3))], 4).await;
            set_reply_snooze(&pool, group(&pool, "bug").await)
                .await
                .unwrap();
            fetch(&rest, 5).await;
            assert_eq!(reply_snoozed(&pool, "bug", 5).await, (false, false));
        }
    }

    #[tokio::test]
    async fn new_items_wake_a_snooze_until_a_reply() {
        let pool = pool().await;
        let fetch = async |items: &[SourceItem], now: u32| {
            replace_items(&pool, "a", items, &HashSet::new(), None, time(now))
                .await
                .unwrap();
        };
        let bug = || referring("bug", 1, None, &[1]);
        fetch(&[bug(), review("review", Some(3))], 4).await;
        set_reply_snooze(&pool, group(&pool, "bug").await)
            .await
            .unwrap();
        fetch(
            &[
                bug(),
                review("review", Some(3)),
                referring("new", 1, None, &[1]),
            ],
            5,
        )
        .await;
        assert_eq!(reply_snoozed(&pool, "bug", 5).await, (false, false));
    }

    #[tokio::test]
    async fn snoozing_until_a_reply_needs_an_item_to_say() {
        let pool = pool().await;
        replace_items(
            &pool,
            "a",
            &[item("task", 1, None), review("review", Some(3))],
            &HashSet::new(),
            None,
            time(4),
        )
        .await
        .unwrap();
        let (task, review) = (group(&pool, "task").await, group(&pool, "review").await);
        assert_eq!(set_reply_snooze(&pool, task).await.unwrap(), Some(false));
        assert_eq!(reply_snoozed(&pool, "task", 4).await, (false, false));
        assert_eq!(
            set_reply_snooze(&pool, review + task + 1).await.unwrap(),
            None
        );

        // It replaces the other snoozes, and they replace it.
        for until in [Some(time(9)), None] {
            set_snooze(&pool, review, until).await.unwrap();
            set_reply_snooze(&pool, review).await.unwrap();
            let state = &list_groups(&pool, "c", &["a"], Filter::Snoozed, time(4))
                .await
                .unwrap()[0]
                .state;
            assert_eq!((state.snoozed_until, state.snoozed_forever), (None, false));
            set_snooze(&pool, review, until).await.unwrap();
            assert_eq!(reply_snoozed(&pool, "review", 4).await, (false, true));
        }
        set_reply_snooze(&pool, review).await.unwrap();
        clear_snooze(&pool, review).await.unwrap();
        assert_eq!(reply_snoozed(&pool, "review", 4).await, (false, false));
    }

    #[tokio::test]
    async fn merged_snoozes_until_a_reply() {
        let pool = pool().await;
        let two = |id: &str, active: u32| SourceItem {
            kind: ItemKind::Review,
            author_active: Some(time(active)),
            ..referring(id, 1, None, &[2])
        };
        // Each other snooze with a snooze until a reply.
        for (until, expected) in [
            (Some(Some(time(9))), (Some(time(9)), false, None)),
            (Some(None), (None, true, None)),
            (None, (None, false, Some(time(3)))),
        ] {
            replace_items(
                &pool,
                "a",
                &[review("one", Some(3)), two("two", 3)],
                &HashSet::new(),
                None,
                time(4),
            )
            .await
            .unwrap();
            replace_items(
                &pool,
                "b",
                &[referring("patch", 1, None, &[1])],
                &HashSet::new(),
                None,
                time(4),
            )
            .await
            .unwrap();
            let (one, other) = (group(&pool, "one").await, group(&pool, "two").await);
            set_reply_snooze(&pool, one).await.unwrap();
            match until {
                Some(until) => set_snooze(&pool, other, until).await.unwrap(),
                None => set_reply_snooze(&pool, other).await.unwrap().unwrap(),
            };

            // The patch, not new, joins them.
            replace_items(
                &pool,
                "b",
                &[referring("patch", 1, None, &[1, 2])],
                &HashSet::new(),
                None,
                time(5),
            )
            .await
            .unwrap();
            let merged = group(&pool, "patch").await;
            assert!(merged != one && merged != other);
            let state = list_groups(&pool, "c", &["a", "b"], Filter::Snoozed, time(5))
                .await
                .unwrap()
                .remove(0)
                .state;
            assert_eq!(
                (
                    state.snoozed_until,
                    state.snoozed_forever,
                    state.snoozed_reply
                ),
                expected,
                "{until:?}"
            );
            // Back to two groups for the next case.
            replace_items(&pool, "b", &[], &HashSet::new(), None, time(5))
                .await
                .unwrap();
            replace_items(&pool, "a", &[], &HashSet::new(), None, time(5))
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn a_split_snooze_until_a_reply_wakes_the_part_that_cant_say() {
        let pool = pool().await;
        let items = |patch: &[u32]| {
            [
                review("review", Some(3)),
                referring("two", 1, None, &[2]),
                referring("patch", 1, None, patch),
            ]
        };
        replace_items(&pool, "a", &items(&[1, 2]), &HashSet::new(), None, time(4))
            .await
            .unwrap();
        let id = group(&pool, "review").await;
        set_reply_snooze(&pool, id).await.unwrap();

        // The patch no longer names bug 1: the larger part, with nothing
        // saying when an author replies, keeps the group and wakes.
        replace_items(&pool, "a", &items(&[2]), &HashSet::new(), None, time(5))
            .await
            .unwrap();
        assert_eq!(group(&pool, "patch").await, id);
        assert_eq!(group(&pool, "two").await, id);
        assert_eq!(reply_snoozed(&pool, "two", 5).await, (false, false));
        // The review's part is new, and still snoozed until a reply.
        assert!(group(&pool, "review").await != id);
        assert_eq!(reply_snoozed(&pool, "review", 5).await, (true, true));
    }

    #[tokio::test]
    async fn merging_snoozes_until_a_reply_keeps_the_latest_unless_replied() {
        let pool = pool().await;
        let two = |active: u32| SourceItem {
            kind: ItemKind::Review,
            author_active: Some(time(active)),
            ..referring("two", 1, None, &[2])
        };
        // With no later activity, the merged group stays snoozed from the
        // latest marker; with the first review's author active later than
        // that in the same fetch, it wakes.
        for (one_after, expected) in [(3, Some(time(5))), (6, None)] {
            replace_items(
                &pool,
                "a",
                &[
                    review("one", Some(3)),
                    two(5),
                    referring("patch", 1, None, &[1]),
                ],
                &HashSet::new(),
                None,
                time(6),
            )
            .await
            .unwrap();
            let (first, second) = (group(&pool, "one").await, group(&pool, "two").await);
            set_reply_snooze(&pool, first).await.unwrap();
            set_reply_snooze(&pool, second).await.unwrap();

            // The patch, not new, joins them.
            replace_items(
                &pool,
                "a",
                &[
                    review("one", Some(one_after)),
                    two(5),
                    referring("patch", 1, None, &[1, 2]),
                ],
                &HashSet::new(),
                None,
                time(7),
            )
            .await
            .unwrap();
            let merged = group(&pool, "patch").await;
            assert!(merged != first && merged != second);
            assert_eq!(group(&pool, "two").await, merged);
            assert_eq!(
                states(&pool, 7).await[0].1.snoozed_reply,
                expected,
                "one active on {one_after}"
            );
            assert_eq!(
                reply_snoozed(&pool, "patch", 7).await,
                (expected.is_some(), expected.is_some()),
                "one active on {one_after}"
            );

            // Back to separate groups for the next case.
            replace_items(&pool, "a", &[], &HashSet::new(), None, time(7))
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn split_groups_keep_their_state() {
        let pool = pool().await;
        let items = |patch: &[u32]| {
            [
                referring("one", 1, None, &[1]),
                referring("two", 1, None, &[2]),
                referring("three", 1, None, &[2]),
                referring("four", 1, None, &[2]),
                referring("patch", 1, None, patch),
            ]
        };
        replace_items(&pool, "a", &items(&[1, 2]), &HashSet::new(), None, time(1))
            .await
            .unwrap();
        let id = group(&pool, "one").await;
        set_snooze(&pool, id, None).await.unwrap();

        // The patch no longer names bug 2: the larger part keeps the group.
        replace_items(&pool, "a", &items(&[1]), &HashSet::new(), None, time(2))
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
        let pool = pool().await;
        let items = [
            item("one", 1, None),
            item("two", 2, None),
            item("three", 3, None),
        ];
        replace_items(&pool, "a", &items, &HashSet::new(), None, time(1))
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
        replace_items(&pool, "a", &items, &HashSet::new(), None, time(2))
            .await
            .unwrap();
        assert_eq!(group(&pool, "three").await, joined);

        // Removing one leaves the others together.
        let removed = remove_from_group(&pool, "c", "a", "one", time(2))
            .await
            .unwrap();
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
            remove_from_group(&pool, "c", "a", "missing", time(2))
                .await
                .unwrap(),
            None
        );

        // An item that's no longer fetched loses its links.
        replace_items(&pool, "a", &items[..2], &HashSet::new(), None, time(3))
            .await
            .unwrap();
        assert!(group(&pool, "one").await != group(&pool, "two").await);
        assert_eq!(
            items_flagged(&pool).await,
            [("one".to_string(), false), ("two".to_string(), false)]
        );
    }

    #[tokio::test]
    async fn joined_groups_keep_a_title() {
        let pool = pool().await;
        let items = [
            item("one", 1, None),
            referring("two", 1, None, &[2]),
            referring("two more", 1, None, &[2]),
            referring("three", 1, None, &[3]),
            referring("three more", 1, None, &[3]),
        ];
        replace_items(&pool, "a", &items, &HashSet::new(), None, time(1))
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

    #[tokio::test]
    async fn a_part_split_off_a_group_takes_no_title() {
        let pool = pool().await;
        let items = |patch: &[u32]| {
            [
                referring("one", 1, None, &[1]),
                referring("two", 1, None, &[2]),
                referring("three", 1, None, &[2]),
                referring("four", 1, None, &[2]),
                referring("patch", 1, None, patch),
                item("solo", 1, None),
            ]
        };
        replace_items(&pool, "a", &items(&[1, 2]), &HashSet::new(), None, time(1))
            .await
            .unwrap();
        let id = group(&pool, "one").await;
        set_title(&pool, id, Some("Bugs")).await.unwrap();
        // The title of the group of the item `id`.
        let title = async |id: &str| -> Option<String> {
            sqlx::query_scalar("SELECT title FROM groups WHERE id = ?1")
                .bind(group(&pool, id).await)
                .fetch_one(&pool)
                .await
                .unwrap()
        };

        // The part that keeps the group keeps its title; the other doesn't.
        replace_items(&pool, "a", &items(&[1]), &HashSet::new(), None, time(1))
            .await
            .unwrap();
        assert_eq!(group(&pool, "two").await, id);
        assert_eq!(title("two").await.as_deref(), Some("Bugs"));
        assert_eq!(title("one").await, None);

        // Likewise an item taken out of a group joined by hand.
        join_groups(
            &pool,
            group(&pool, "two").await,
            group(&pool, "solo").await,
            time(1),
        )
        .await
        .unwrap();
        assert_eq!(group(&pool, "solo").await, group(&pool, "two").await);
        assert_eq!(title("solo").await.as_deref(), Some("Bugs"));
        remove_from_group(&pool, "c", "a", "solo", time(1))
            .await
            .unwrap();
        assert_eq!(title("two").await.as_deref(), Some("Bugs"));
        assert_eq!(title("solo").await, None);
    }

    /// The listed group with the item `id`.
    async fn group_of(pool: &SqlitePool, id: &str) -> Group {
        list_groups(pool, "c", &["a", "b"], Filter::Active, time(1))
            .await
            .unwrap()
            .into_iter()
            .find(|group| group.items.iter().any(|item| item.id == id))
            .unwrap()
    }

    /// Stores source `a`'s items, all referring to bug 1 so they're one
    /// group, each `(id, due)`.
    async fn fetch_group(pool: &SqlitePool, items: &[(&str, Option<u32>)]) {
        let items: Vec<SourceItem> = items
            .iter()
            .map(|(id, due)| referring(id, 1, *due, &[1]))
            .collect();
        replace_items(pool, "a", &items, &HashSet::new(), None, time(1))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn groups_are_due_with_their_earliest_item() {
        let pool = pool().await;
        fetch_group(&pool, &[("x", Some(10)), ("y", Some(15))]).await;
        assert_eq!(group_of(&pool, "x").await.due, Some(date(10)));
        // It follows its items, later or earlier.
        fetch_group(&pool, &[("x", Some(20)), ("y", Some(15))]).await;
        assert_eq!(group_of(&pool, "x").await.due, Some(date(15)));
        fetch_group(&pool, &[("x", Some(5)), ("y", Some(15))]).await;
        assert_eq!(group_of(&pool, "x").await.due, Some(date(5)));
        // The earliest leaving leaves the next earliest.
        fetch_group(&pool, &[("y", Some(15))]).await;
        assert_eq!(group_of(&pool, "y").await.due, Some(date(15)));
    }

    /// Stores source `a`'s only item, `x`: its due date, whether that's the
    /// source's default, and its scheduled date.
    async fn fetch_x(pool: &SqlitePool, due: Option<u32>, default: bool, on: Option<u32>) {
        let defaulted = HashSet::from_iter(default.then(|| "x".to_string()));
        replace_items(
            pool,
            "a",
            &[scheduled("x", due, on)],
            &defaulted,
            None,
            time(1),
        )
        .await
        .unwrap();
    }

    /// The due date of `x`, and whether it's a default one, checking its group
    /// agrees.
    async fn due_x(pool: &SqlitePool) -> (Option<NaiveDate>, bool) {
        let group = group_of(pool, "x").await;
        let item = &group.items[0];
        assert_eq!(
            (group.due, group.due_is_default),
            (item.due, item.due_is_default)
        );
        (item.due, item.due_is_default)
    }

    #[tokio::test]
    async fn the_sources_due_date_wins_then_the_users_then_the_default() {
        let pool = pool().await;
        fetch_x(&pool, Some(3), true, None).await;
        assert_eq!(due_x(&pool).await, (Some(date(3)), true));

        set_user_due(&pool, &url("x"), Some(date(9)), false)
            .await
            .unwrap();
        assert_eq!(due_x(&pool).await, (Some(date(9)), false));
        // Whatever the default moves to, or without one.
        fetch_x(&pool, Some(4), true, None).await;
        assert_eq!(due_x(&pool).await, (Some(date(9)), false));
        fetch_x(&pool, None, false, None).await;
        assert_eq!(due_x(&pool).await, (Some(date(9)), false));

        // The source's own, even a later one, replaces the user's for good.
        fetch_x(&pool, Some(12), false, None).await;
        assert_eq!(due_x(&pool).await, (Some(date(12)), false));
        assert_eq!(user_dates(&pool, "x").await, None);
        fetch_x(&pool, Some(4), true, None).await;
        assert_eq!(due_x(&pool).await, (Some(date(4)), true));
    }

    #[tokio::test]
    async fn a_cleared_due_date_leaves_out_the_default() {
        let pool = pool().await;
        fetch_x(&pool, Some(3), true, None).await;
        set_user_due(&pool, &url("x"), None, true).await.unwrap();
        assert_eq!(due_x(&pool).await, (None, false));
        fetch_x(&pool, Some(4), true, None).await;
        assert_eq!(due_x(&pool).await, (None, false));

        // Until the source gives one of its own.
        fetch_x(&pool, Some(5), false, None).await;
        assert_eq!(due_x(&pool).await, (Some(date(5)), false));
        fetch_x(&pool, Some(6), true, None).await;
        assert_eq!(due_x(&pool).await, (Some(date(6)), true));
    }

    #[tokio::test]
    async fn the_sources_scheduled_date_wins_then_the_users() {
        let pool = pool().await;
        fetch_x(&pool, None, false, None).await;
        set_user_scheduled(&pool, &url("x"), Some(date(9)))
            .await
            .unwrap();
        // Its due date is apart from it.
        set_user_due(&pool, &url("x"), Some(date(20)), false)
            .await
            .unwrap();
        assert_eq!(group_of(&pool, "x").await.scheduled, Some(date(9)));
        assert_eq!(group_of(&pool, "x").await.items[0].scheduled, Some(date(9)));

        fetch_x(&pool, None, false, Some(12)).await;
        assert_eq!(group_of(&pool, "x").await.scheduled, Some(date(12)));
        fetch_x(&pool, None, false, None).await;
        assert_eq!(group_of(&pool, "x").await.scheduled, None);
        assert_eq!(due_x(&pool).await, (Some(date(20)), false));

        set_user_scheduled(&pool, &url("x"), Some(date(9)))
            .await
            .unwrap();
        set_user_scheduled(&pool, &url("x"), None).await.unwrap();
        assert_eq!(group_of(&pool, "x").await.scheduled, None);
    }

    #[tokio::test]
    async fn an_items_own_date_from_any_source_beats_a_default() {
        let pool = pool().await;
        fetch_x(&pool, Some(3), true, None).await;
        replace_items(
            &pool,
            "b",
            &[scheduled("x", Some(10), Some(8))],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        assert_eq!(due_x(&pool).await, (Some(date(10)), false));
        let group = group_of(&pool, "x").await;
        assert_eq!(group.items.len(), 1);
        assert_eq!(group.scheduled, Some(date(8)));
    }

    #[tokio::test]
    async fn groups_dates_are_the_earliest_of_their_items() {
        let pool = pool().await;
        fetch_group(&pool, &[("x", Some(10)), ("y", None), ("z", None)]).await;
        set_user_due(&pool, &url("y"), Some(date(5)), false)
            .await
            .unwrap();
        set_user_scheduled(&pool, &url("y"), Some(date(4)))
            .await
            .unwrap();
        set_user_scheduled(&pool, &url("z"), Some(date(3)))
            .await
            .unwrap();
        let group = group_of(&pool, "x").await;
        assert_eq!(group.due, Some(date(5)));
        assert_eq!(group.scheduled, Some(date(3)));
        // Its items are in the order of their dates, after the lead.
        let ids: Vec<&str> = group.items.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, ["y", "x", "z"]);
    }

    #[tokio::test]
    async fn joining_and_splitting_groups_changes_no_dates() {
        let pool = pool().await;
        let fetched = [
            item("today", 1, None),
            item("rest", 1, None),
            item("due", 1, Some(9)),
        ];
        replace_items(&pool, "a", &fetched, &HashSet::new(), None, time(1))
            .await
            .unwrap();
        set_user_scheduled(&pool, &url("today"), Some(date(1)))
            .await
            .unwrap();
        set_user_due(&pool, &url("rest"), Some(date(5)), false)
            .await
            .unwrap();
        let dates = async || {
            let mut dates: Vec<_> = items(&pool, &["a"], Filter::Active, 1)
                .await
                .into_iter()
                .map(|item| (item.id, item.due, item.scheduled))
                .collect();
            dates.sort();
            dates
        };
        let before = dates().await;

        for (onto, dropped) in [("rest", "today"), ("due", "rest")] {
            join_groups(
                &pool,
                group(&pool, onto).await,
                group(&pool, dropped).await,
                time(1),
            )
            .await
            .unwrap();
        }
        let joined = group_of(&pool, "rest").await;
        assert_eq!(joined.items.len(), 3);
        assert_eq!(joined.scheduled, Some(date(1)));
        assert_eq!(joined.due, Some(date(5)));
        assert_eq!(dates().await, before);

        remove_from_group(&pool, "c", "a", "today", time(1))
            .await
            .unwrap();
        assert_eq!(group_of(&pool, "today").await.scheduled, Some(date(1)));
        assert_eq!(group_of(&pool, "rest").await.scheduled, None);
        assert_eq!(dates().await, before);
    }

    #[tokio::test]
    async fn dates_are_shared_by_every_context_and_go_with_the_last_copy() {
        let pool = pool().await;
        add_other_context(&pool).await;
        let fetch = async |source: &str, items: &[SourceItem]| {
            replace_items(&pool, source, items, &HashSet::new(), None, time(1))
                .await
                .unwrap();
        };
        let bug = || item("bug", 1, None);
        fetch("a", &[bug()]).await;
        fetch("x", &[bug()]).await;
        set_user_due(&pool, &url("bug"), Some(date(5)), false)
            .await
            .unwrap();
        for (context, source) in [("c", "a"), ("d", "x")] {
            let groups = list_groups(&pool, context, &[source], Filter::Active, time(1))
                .await
                .unwrap();
            assert_eq!(groups[0].due, Some(date(5)), "in {context}");
            assert_eq!(groups[0].items[0].due, Some(date(5)), "in {context}");
        }

        fetch("a", &[]).await;
        assert_eq!(
            user_dates(&pool, "bug").await,
            Some((Some(date(5)), false, None))
        );
        fetch("x", &[]).await;
        assert_eq!(user_dates(&pool, "bug").await, None);
    }

    #[tokio::test]
    async fn an_items_own_dates_come_from_every_contexts_sources() {
        let pool = pool().await;
        add_other_context(&pool).await;
        // Its due date in each context and whether it's a default one, and its
        // scheduled date, checking `group_dates` agrees.
        let dates = async || {
            let logged = group_dates(&mut pool.acquire().await.unwrap())
                .await
                .unwrap();
            let mut dates = Vec::new();
            for (context, source) in [("c", "a"), ("d", "x")] {
                let groups = list_groups(&pool, context, &[source], Filter::Active, time(1))
                    .await
                    .unwrap();
                let [group] = groups.as_slice() else {
                    panic!("expected one group, got {groups:?}");
                };
                assert_eq!(
                    logged[&group.id],
                    (url("x"), group.due, group.scheduled),
                    "in {context}"
                );
                dates.push((group.due, group.due_is_default, group.scheduled));
            }
            dates
        };
        let store = async |source: &str, due: u32, default: bool, on: Option<u32>| {
            let defaulted = HashSet::from_iter(default.then(|| "x".to_string()));
            let items = [scheduled("x", Some(due), on)];
            replace_items(&pool, source, &items, &defaulted, None, time(1))
                .await
                .unwrap();
        };

        store("a", 3, true, None).await;
        store("x", 10, false, Some(8)).await;
        let own = (Some(date(10)), false, Some(date(8)));
        assert_eq!(dates().await, [own, own]);
        // The earliest of several.
        store("a", 9, false, Some(9)).await;
        let earliest = (Some(date(9)), false, Some(date(8)));
        assert_eq!(dates().await, [earliest, earliest]);

        // Defaults aren't shared.
        store("a", 3, true, None).await;
        store("x", 6, true, None).await;
        assert_eq!(
            dates().await,
            [(Some(date(3)), true, None), (Some(date(6)), true, None)]
        );
    }

    /// Adds context "d" with source "x".
    async fn add_other_context(pool: &SqlitePool) {
        for query in [
            "INSERT INTO contexts (id, name, position) VALUES ('d', 'D', 1)",
            "INSERT INTO sources (id, type, name) VALUES ('x', 's', 'x')",
            "INSERT INTO source_contexts (source_id, context_id) VALUES ('x', 'd')",
        ] {
            sqlx::query(query).execute(pool).await.unwrap();
        }
    }

    /// The id of the group of the item `id` (and its URL) in `context`.
    async fn group_in(pool: &SqlitePool, context: &str, id: &str) -> i64 {
        sqlx::query_scalar("SELECT group_id FROM group_members WHERE context_id = ?1 AND url = ?2")
            .bind(context)
            .bind(url(id))
            .fetch_one(pool)
            .await
            .unwrap()
    }

    /// The source and id of each item in a group.
    async fn members_of(pool: &SqlitePool, group: i64) -> Vec<(String, String)> {
        group_items(pool, group)
            .await
            .unwrap()
            .into_iter()
            .map(|item| (item.source_id, item.item_id))
            .collect()
    }

    /// The state of the only group listed (snoozed or not) in `context` for
    /// `source`.
    async fn state_of(pool: &SqlitePool, context: &str, source: &str) -> GroupState {
        let mut groups = list_groups(pool, context, &[source], Filter::Active, time(1))
            .await
            .unwrap();
        groups.extend(
            list_groups(pool, context, &[source], Filter::Snoozed, time(1))
                .await
                .unwrap(),
        );
        assert_eq!(groups.len(), 1);
        groups.remove(0).state
    }

    #[tokio::test]
    async fn an_item_in_two_contexts_is_in_a_group_in_each() {
        let pool = pool().await;
        add_other_context(&pool).await;
        for source in ["a", "x"] {
            replace_items(
                &pool,
                source,
                &[item("bug", 1, None)],
                &HashSet::new(),
                None,
                time(1),
            )
            .await
            .unwrap();
        }
        let (c, d) = (
            group_in(&pool, "c", "bug").await,
            group_in(&pool, "d", "bug").await,
        );
        assert!(c != d);
        assert_eq!(members_of(&pool, c).await, [("a".into(), "bug".into())]);
        assert_eq!(members_of(&pool, d).await, [("x".into(), "bug".into())]);

        // The snooze is the item's.
        set_snooze(&pool, c, None).await.unwrap();
        assert_eq!(
            state_of(&pool, "c", "a").await,
            GroupState {
                snoozed_forever: true,
                ..GroupState::default()
            }
        );
        assert_eq!(
            state_of(&pool, "d", "x").await,
            GroupState {
                snoozed_forever: true,
                ..GroupState::default()
            }
        );
    }

    /// Adds context "e" with source "y", as well as "d" with "x".
    async fn add_other_contexts(pool: &SqlitePool) {
        add_other_context(pool).await;
        for query in [
            "INSERT INTO contexts (id, name, position) VALUES ('e', 'E', 2)",
            "INSERT INTO sources (id, type, name) VALUES ('y', 's', 'y')",
            "INSERT INTO source_contexts (source_id, context_id) VALUES ('y', 'e')",
        ] {
            sqlx::query(query).execute(pool).await.unwrap();
        }
    }

    /// Replaces a source's items on day 4.
    async fn fetch(pool: &SqlitePool, source: &str, items: &[SourceItem]) {
        replace_items(pool, source, items, &HashSet::new(), None, time(4))
            .await
            .unwrap();
    }

    /// The ids of the items that are snoozed.
    async fn snoozed_items(pool: &SqlitePool) -> Vec<String> {
        let urls: Vec<String> = sqlx::query_scalar("SELECT url FROM item_snoozes ORDER BY url")
            .fetch_all(pool)
            .await
            .unwrap();
        urls.iter().map(|item| item.replace(&url(""), "")).collect()
    }

    #[tokio::test]
    async fn snoozes_are_shared_by_every_context_and_go_with_the_last_copy() {
        let pool = pool().await;
        add_other_context(&pool).await;
        let bug = || item("bug", 1, None);
        fetch(&pool, "a", &[bug()]).await;
        fetch(&pool, "x", &[bug()]).await;
        let c = group_in(&pool, "c", "bug").await;
        set_snooze(&pool, c, Some(time(9))).await.unwrap();
        for (context, source) in [("c", "a"), ("d", "x")] {
            assert_eq!(
                state_of(&pool, context, source).await.snoozed_until,
                Some(time(9)),
                "in {context}"
            );
        }

        // One already snoozed isn't new to a context it's added to.
        fetch(&pool, "a", &[]).await;
        fetch(&pool, "a", &[bug()]).await;
        assert_eq!(ids(&pool, &["a"], Filter::Snoozed, 4).await, ["a/bug"]);

        fetch(&pool, "a", &[]).await;
        assert_eq!(snoozed_items(&pool).await, ["bug"]);
        fetch(&pool, "x", &[]).await;
        assert!(snoozed_items(&pool).await.is_empty());
        fetch(&pool, "a", &[bug()]).await;
        assert_eq!(ids(&pool, &["a"], Filter::Active, 4).await, ["a/bug"]);
    }

    #[tokio::test]
    async fn a_group_coming_back_brings_back_others_with_its_items() {
        let pool = pool().await;
        add_other_contexts(&pool).await;
        let one = || referring("one", 1, None, &[1]);
        let two = || referring("two", 1, None, &[1, 2]);
        let three = || referring("three", 1, None, &[2]);
        fetch(&pool, "a", &[one(), two()]).await;
        fetch(&pool, "x", &[two(), three()]).await;
        fetch(&pool, "y", &[three(), item("other", 1, None)]).await;
        // Its context is only reached through the one between them.
        let snooze = async || {
            for (context, id) in [("c", "one"), ("d", "three"), ("e", "other")] {
                let group = group_in(&pool, context, id).await;
                set_snooze(&pool, group, None).await.unwrap();
            }
            assert_eq!(snoozed_items(&pool).await, ["one", "other", "three", "two"]);
        };

        snooze().await;
        fetch(&pool, "b", &[referring("new", 1, None, &[1])]).await;
        assert_eq!(snoozed_items(&pool).await, ["other"]);
        // Finishing what brought it back doesn't snooze it again.
        fetch(&pool, "b", &[]).await;
        assert_eq!(ids(&pool, &["a"], Filter::Active, 4).await.len(), 2);

        // By hand, and by its time running out.
        snooze().await;
        let e = group_in(&pool, "e", "three").await;
        clear_snooze(&pool, e).await.unwrap();
        assert_eq!(snoozed_items(&pool).await, ["other"]);
        snooze().await;
        set_snooze(&pool, e, Some(time(5))).await.unwrap();
        crate::notifications::sweep(&pool, time(5)).await.unwrap();
        assert_eq!(snoozed_items(&pool).await, ["other"]);
    }

    #[tokio::test]
    async fn a_group_never_snoozed_keeps_its_items_snoozes() {
        let pool = pool().await;
        add_other_context(&pool).await;
        let bug = || referring("bug", 1, None, &[1]);
        let task = |id: &str| referring(id, 1, None, &[1]);
        fetch(&pool, "a", &[bug()]).await;
        fetch(&pool, "x", &[bug(), task("task")]).await;
        let c = group_in(&pool, "c", "bug").await;
        set_snooze(&pool, c, Some(time(9))).await.unwrap();

        // Whatever else joins it.
        fetch(&pool, "x", &[bug(), task("task"), task("new")]).await;
        assert_eq!(state_of(&pool, "d", "x").await, GroupState::default());
        assert_eq!(ids(&pool, &["a"], Filter::Snoozed, 4).await, ["a/bug"]);

        // Only the snoozed one is left.
        fetch(&pool, "x", &[bug()]).await;
        assert_eq!(state_of(&pool, "d", "x").await.snoozed_until, Some(time(9)));
    }

    #[tokio::test]
    async fn merging_with_a_group_that_isnt_snoozed_ends_the_snooze() {
        let pool = pool().await;
        let one = || referring("one", 1, None, &[1]);
        let patch = |bugs: &[u32]| referring("patch", 1, None, bugs);
        fetch(&pool, "a", &[one(), patch(&[1])]).await;
        fetch(&pool, "b", &[referring("two", 1, None, &[2])]).await;
        set_snooze(&pool, group(&pool, "one").await, None)
            .await
            .unwrap();

        fetch(&pool, "a", &[one(), patch(&[1, 2])]).await;
        assert_eq!(group(&pool, "one").await, group(&pool, "two").await);
        assert!(snoozed_items(&pool).await.is_empty());
        fetch(&pool, "b", &[]).await;
        assert_eq!(ids(&pool, &["a"], Filter::Active, 4).await.len(), 2);

        // One leaving a snoozed group for another only ends its own.
        set_snooze(&pool, group(&pool, "one").await, None)
            .await
            .unwrap();
        fetch(&pool, "b", &[referring("two", 1, None, &[2])]).await;
        assert!(snoozed_items(&pool).await.is_empty());
        fetch(&pool, "a", &[one(), patch(&[1])]).await;
        set_snooze(&pool, group(&pool, "one").await, None)
            .await
            .unwrap();
        fetch(&pool, "a", &[one(), patch(&[2])]).await;
        assert_eq!(snoozed_items(&pool).await, ["one"]);
    }

    #[tokio::test]
    async fn a_groups_snooze_is_its_items_combined() {
        let pool = pool().await;
        add_other_context(&pool).await;
        // Separate in one context, so they can be snoozed differently, and
        // grouped in the other.
        let review = |id: &str, active: u32, bugs: &[u32]| SourceItem {
            author_active: Some(time(active)),
            ..referring(id, 1, None, bugs)
        };
        fetch(&pool, "a", &[review("one", 3, &[]), review("two", 2, &[])]).await;
        fetch(
            &pool,
            "x",
            &[review("one", 3, &[1]), review("two", 2, &[1])],
        )
        .await;
        let (one, two) = (
            group_in(&pool, "c", "one").await,
            group_in(&pool, "c", "two").await,
        );

        #[derive(Debug, Clone, Copy)]
        enum Snooze {
            No,
            Until(u32),
            Forever,
            Reply,
        }
        use Snooze::*;
        let set = async |group: i64, snooze: Snooze| {
            match snooze {
                No => clear_snooze(&pool, group).await.unwrap(),
                Until(day) => set_snooze(&pool, group, Some(time(day))).await.unwrap(),
                Forever => set_snooze(&pool, group, None).await.unwrap(),
                Reply => set_reply_snooze(&pool, group).await.unwrap().unwrap(),
            };
        };
        let until = |day: u32| GroupState {
            snoozed_until: Some(time(day)),
            ..GroupState::default()
        };
        let forever = || GroupState {
            snoozed_forever: true,
            ..GroupState::default()
        };
        let reply = |day: u32| GroupState {
            snoozed_reply: Some(time(day)),
            ..GroupState::default()
        };
        for (a, b, expected) in [
            // The earliest end.
            (Until(9), Until(7), until(7)),
            (Until(9), Forever, until(9)),
            (Forever, Forever, forever()),
            // Until a reply only if both are, from the latest time.
            (Reply, Reply, reply(3)),
            (Reply, Until(9), until(9)),
            (Reply, Forever, forever()),
        ] {
            for (first, second) in [(a, b), (b, a)] {
                set(one, first).await;
                set(two, second).await;
                assert_eq!(
                    state_of(&pool, "d", "x").await,
                    expected,
                    "{first:?}, {second:?}"
                );
            }
        }
        for snooze in [Until(9), Forever, Reply] {
            set(one, No).await;
            set(two, snooze).await;
            assert_eq!(state_of(&pool, "d", "x").await, GroupState::default());
        }

        // It ends for both with the first.
        set(one, Until(9)).await;
        set(two, Until(7)).await;
        crate::notifications::sweep(&pool, time(7)).await.unwrap();
        assert!(snoozed_items(&pool).await.is_empty());
    }

    #[tokio::test]
    async fn a_reply_ends_the_snooze_of_a_bug_alone_in_another_context() {
        let pool = pool().await;
        add_other_context(&pool).await;
        let bug = || referring("bug", 1, None, &[1]);
        // The author replying, the review leaving, and it no longer saying.
        for after in [
            vec![bug(), review("review", Some(5))],
            vec![bug()],
            vec![bug(), review("review", None)],
        ] {
            fetch(&pool, "a", &[bug(), review("review", Some(3))]).await;
            fetch(&pool, "x", &[bug()]).await;
            let c = group_in(&pool, "c", "bug").await;
            set_reply_snooze(&pool, c).await.unwrap();

            // Nothing in its group there says when the author replies.
            fetch(&pool, "x", &[bug()]).await;
            assert_eq!(state_of(&pool, "d", "x").await.snoozed_reply, Some(time(3)));
            assert_eq!(reply_snoozed(&pool, "bug", 4).await, (true, true));

            fetch(&pool, "a", &after).await;
            assert!(snoozed_items(&pool).await.is_empty(), "after {after:?}");
        }
    }

    #[tokio::test]
    async fn items_are_only_grouped_within_a_context() {
        let pool = pool().await;
        add_other_context(&pool).await;
        replace_items(
            &pool,
            "a",
            &[referring("bug", 1, None, &[1])],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        replace_items(
            &pool,
            "b",
            &[referring("patch", 1, None, &[1])],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        replace_items(
            &pool,
            "x",
            &[referring("task", 1, None, &[1])],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        let bug = group_in(&pool, "c", "bug").await;
        assert_eq!(group_in(&pool, "c", "patch").await, bug);
        let task = group_in(&pool, "d", "task").await;
        assert!(task != bug);
        assert_eq!(
            members_of(&pool, bug).await,
            [("a".into(), "bug".into()), ("b".into(), "patch".into())]
        );

        // Nor are they joined by hand.
        assert_eq!(
            join_groups(&pool, bug, task, time(1)).await.unwrap(),
            Some(false)
        );
        assert_eq!(
            join_groups(&pool, task, bug, time(1)).await.unwrap(),
            Some(false)
        );
        let links: i64 = sqlx::query_scalar("SELECT count(*) FROM manual_links")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(links, 0);
        assert_eq!(group_in(&pool, "d", "task").await, task);
    }

    #[tokio::test]
    async fn moved_items_take_their_groups_state() {
        let pool = pool().await;
        add_other_context(&pool).await;
        replace_items(
            &pool,
            "a",
            &[
                referring("one", 1, None, &[1]),
                referring("two", 1, None, &[2]),
                referring("two more", 1, None, &[2]),
            ],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        replace_items(
            &pool,
            "x",
            &[referring("three", 1, None, &[2])],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        let (one, two) = (
            group_in(&pool, "c", "one").await,
            group_in(&pool, "c", "two").await,
        );
        set_snooze(&pool, one, Some(time(9))).await.unwrap();
        set_title(&pool, two, Some("Two")).await.unwrap();
        set_user_due(&pool, &url("two"), Some(date(5)), false)
            .await
            .unwrap();

        sqlx::query("UPDATE source_contexts SET context_id = 'd' WHERE source_id = 'a'")
            .execute(&pool)
            .await
            .unwrap();
        regroup(&pool, time(1)).await.unwrap();
        let left: i64 =
            sqlx::query_scalar("SELECT count(*) FROM group_members WHERE context_id = 'c'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(left, 0);
        assert!(!group_exists(&pool, one).await.unwrap());
        assert!(!group_exists(&pool, two).await.unwrap());
        // "one" keeps its snooze, and "two" takes its group's title to the
        // one it joins "three" in.
        let groups = list_groups(&pool, "d", &["a", "x"], Filter::Snoozed, time(1))
            .await
            .unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].items[0].id, "one");
        assert_eq!(groups[0].state.snoozed_until, Some(time(9)));
        let merged = group_in(&pool, "d", "two").await;
        assert_eq!(group_in(&pool, "d", "three").await, merged);
        let groups = list_groups(&pool, "d", &["a", "x"], Filter::Active, time(1))
            .await
            .unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].id, merged);
        assert_eq!(groups[0].state.title.as_deref(), Some("Two"));
        assert_eq!(groups[0].due, Some(date(5)));
    }

    #[tokio::test]
    async fn moved_items_take_a_snooze_until_a_reply() {
        let pool = pool().await;
        add_other_context(&pool).await;
        replace_items(
            &pool,
            "a",
            &[review("review", Some(3))],
            &HashSet::new(),
            None,
            time(4),
        )
        .await
        .unwrap();
        let id = group_in(&pool, "c", "review").await;
        set_reply_snooze(&pool, id).await.unwrap();

        sqlx::query("UPDATE source_contexts SET context_id = 'd' WHERE source_id = 'a'")
            .execute(&pool)
            .await
            .unwrap();
        regroup(&pool, time(5)).await.unwrap();
        assert!(!group_exists(&pool, id).await.unwrap());
        let groups = list_groups(&pool, "d", &["a", "x"], Filter::Snoozed, time(5))
            .await
            .unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].items[0].id, "review");
        assert_eq!(groups[0].state.snoozed_reply, Some(time(3)));
    }

    #[tokio::test]
    async fn items_leaving_two_contexts_for_a_third_take_the_firsts_title() {
        let pool = pool().await;
        add_other_context(&pool).await;
        for query in [
            "INSERT INTO contexts (id, name, position) VALUES ('e', 'E', 2)",
            "INSERT INTO source_contexts (source_id, context_id) VALUES ('a', 'd')",
        ] {
            sqlx::query(query).execute(&pool).await.unwrap();
        }
        replace_items(
            &pool,
            "a",
            &[
                referring("bug", 1, None, &[1]),
                referring("patch", 1, None, &[1]),
            ],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        for (context, title) in [("c", "C"), ("d", "D")] {
            let group = group_in(&pool, context, "bug").await;
            set_title(&pool, group, Some(title)).await.unwrap();
        }
        set_snooze(&pool, group_in(&pool, "d", "bug").await, Some(time(9)))
            .await
            .unwrap();

        sqlx::query("DELETE FROM source_contexts WHERE source_id = 'a'")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO source_contexts (source_id, context_id) VALUES ('a', 'e')")
            .execute(&pool)
            .await
            .unwrap();
        regroup(&pool, time(1)).await.unwrap();
        assert_eq!(
            state_of(&pool, "e", "a").await,
            GroupState {
                snoozed_until: Some(time(9)),
                title: Some("C".into()),
                ..GroupState::default()
            }
        );
    }

    #[tokio::test]
    async fn a_part_moved_to_another_context_takes_no_title() {
        let pool = pool().await;
        add_other_context(&pool).await;
        let about = |id: &str| referring(id, 1, None, &[1]);
        fetch(&pool, "a", &[about("bug")]).await;
        fetch(&pool, "b", &[about("patch"), about("review")]).await;
        let id = group_in(&pool, "c", "bug").await;
        set_title(&pool, id, Some("Bug")).await.unwrap();
        set_snooze(&pool, id, None).await.unwrap();

        sqlx::query("UPDATE source_contexts SET context_id = 'd' WHERE source_id = 'a'")
            .execute(&pool)
            .await
            .unwrap();
        regroup(&pool, time(1)).await.unwrap();
        // The rest keeps the group and its title; the moved item keeps the
        // snooze, not being new, but not the title.
        assert_eq!(group_in(&pool, "c", "patch").await, id);
        assert_eq!(
            state_of(&pool, "c", "b").await,
            GroupState {
                snoozed_forever: true,
                title: Some("Bug".into()),
                ..GroupState::default()
            }
        );
        assert_eq!(
            state_of(&pool, "d", "a").await,
            GroupState {
                snoozed_forever: true,
                ..GroupState::default()
            }
        );
    }

    #[tokio::test]
    async fn migration_splits_groups_across_contexts() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let migrator = sqlx::migrate!();
        migrator.run_to(32, &pool).await.unwrap();
        for query in [
            "INSERT INTO contexts (id, name, position) VALUES ('c', 'C', 0), ('d', 'D', 1)",
            "INSERT INTO sources (id, type, name, context_id)
             VALUES ('a', 's', 'A', 'c'), ('b', 's', 'B', 'c'), ('x', 's', 'X', 'd')",
            // u1 is in both contexts, twice in c.
            "INSERT INTO items (source_id, item_id, title, url, modified)
             VALUES ('a', '1', 'One', 'u1', 0), ('b', '1', 'One', 'u1', 0),
                    ('x', '1', 'One', 'u1', 0), ('a', '2', 'Two', 'u2', 0),
                    ('x', '3', 'Three', 'u3', 0), ('a', '5', 'Five', 'u5', 0)",
            "INSERT INTO groups
                 (id, snoozed_until, snoozed_forever, title, summary, due_override,
                  scheduled_override)
             VALUES (1, 7, 1, 'T', 'S', '2026-01-05', '2026-01-06'),
                    (2, NULL, 0, NULL, 'Kept', NULL, NULL),
                    (3, NULL, 0, 'Gone', NULL, NULL, NULL)",
            // u4 has no items.
            "INSERT INTO group_members (url, group_id, due_overridden, scheduled_overridden)
             VALUES ('u1', 1, 1, 0), ('u2', 1, 0, 1), ('u3', 1, 0, 0), ('u5', 2, 0, 0),
                    ('u4', 3, 0, 0)",
            "INSERT INTO manual_links (a, b) VALUES ('u1', 'u2'), ('u1', 'u3'), ('u2', 'u3')",
        ] {
            sqlx::query(query).execute(&pool).await.unwrap();
        }
        migrator.run_to(33, &pool).await.unwrap();

        let members: Vec<(String, String, i64, bool, bool)> = sqlx::query_as(
            "SELECT context_id, url, group_id, due_overridden, scheduled_overridden
             FROM group_members ORDER BY context_id, url",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let member = |context: &str, url: &str, group, due, scheduled| {
            (context.to_string(), url.to_string(), group, due, scheduled)
        };
        // c's part keeps group 1; d's gets a new group, 4.
        assert_eq!(
            members,
            [
                member("c", "u1", 1, true, false),
                member("c", "u2", 1, false, true),
                member("c", "u5", 2, false, false),
                member("d", "u1", 4, true, false),
                member("d", "u3", 4, false, false),
            ]
        );
        type Row = (
            i64,
            Option<i64>,
            bool,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let groups: Vec<Row> = sqlx::query_as(
            "SELECT id, snoozed_until, snoozed_forever, title, summary, due_override,
                    scheduled_override
             FROM groups ORDER BY id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let split = |id| {
            (
                id,
                Some(7),
                true,
                Some("T".to_string()),
                None,
                Some("2026-01-05".to_string()),
                Some("2026-01-06".to_string()),
            )
        };
        assert_eq!(
            groups,
            [
                // The split group's summary is dropped; others' are kept.
                split(1),
                (2, None, false, None, Some("Kept".into()), None, None),
                // Left for the next regroup.
                (3, None, false, Some("Gone".into()), None, None, None),
                split(4),
            ]
        );
        // Links within a context are kept, in each context they're in.
        let links: Vec<(String, String, String)> =
            sqlx::query_as("SELECT context_id, a, b FROM manual_links ORDER BY context_id")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            links,
            [
                ("c".into(), "u1".into(), "u2".into()),
                ("d".into(), "u1".into(), "u3".into())
            ]
        );
    }

    #[tokio::test]
    async fn migration_stops_group_ids_being_reused() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let migrator = sqlx::migrate!();
        migrator.run_to(33, &pool).await.unwrap();
        for query in [
            "INSERT INTO contexts (id, name, position) VALUES ('c', 'C', 0)",
            "INSERT INTO groups
                 (id, snoozed_until, snoozed_forever, title, summary, due_override,
                  scheduled_override)
             VALUES (3, 7, 1, 'T', 'S', '2026-01-05', '2026-01-06'),
                    (9, NULL, 0, NULL, NULL, NULL, NULL)",
            "INSERT INTO group_members
                 (context_id, url, group_id, due_overridden, scheduled_overridden)
             VALUES ('c', 'u1', 3, 1, 0), ('c', 'u2', 3, 0, 1), ('c', 'u3', 9, 0, 0)",
        ] {
            sqlx::query(query).execute(&pool).await.unwrap();
        }
        migrator.run_to(34, &pool).await.unwrap();

        let members: Vec<(String, String, i64, bool, bool)> = sqlx::query_as(
            "SELECT context_id, url, group_id, due_overridden, scheduled_overridden
             FROM group_members ORDER BY url",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let member = |url: &str, group, due, scheduled| {
            ("c".to_string(), url.to_string(), group, due, scheduled)
        };
        assert_eq!(
            members,
            [
                member("u1", 3, true, false),
                member("u2", 3, false, true),
                member("u3", 9, false, false),
            ]
        );
        type Row = (
            i64,
            Option<i64>,
            bool,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let groups: Vec<Row> = sqlx::query_as(
            "SELECT id, snoozed_until, snoozed_forever, title, summary, due_override,
                    scheduled_override
             FROM groups ORDER BY id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            groups,
            [
                (
                    3,
                    Some(7),
                    true,
                    Some("T".into()),
                    Some("S".into()),
                    Some("2026-01-05".into()),
                    Some("2026-01-06".into()),
                ),
                (9, None, false, None, None, None, None),
            ]
        );
        let index: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master
                            WHERE type = 'index' AND name = 'group_members_group')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(index);
        // The highest id is never handed out again, even once its group goes.
        let sequence: i64 =
            sqlx::query_scalar("SELECT seq FROM sqlite_sequence WHERE name = 'groups'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(sequence, 9);
        sqlx::query("DELETE FROM groups WHERE id = 9")
            .execute(&pool)
            .await
            .unwrap();
        let next: i64 = sqlx::query_scalar("INSERT INTO groups DEFAULT VALUES RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(next, 10);
        // Deleting a group still takes its members with it.
        sqlx::query("DELETE FROM groups WHERE id = 3")
            .execute(&pool)
            .await
            .unwrap();
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM group_members")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(left, 0);
    }

    #[tokio::test]
    async fn migration_merges_phabricator_lists_into_my_patches() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let migrator = sqlx::migrate!();
        migrator.run_to(35, &pool).await.unwrap();
        for query in [
            "INSERT INTO contexts (id, name, position)
             VALUES ('c1', 'C1', 0), ('c2', 'C2', 1), ('c3', 'C3', 2)",
            "INSERT INTO sources (id, type, name, config, due_days, context_id) VALUES
                 ('work', 'phabricator', 'Work', '{\"account\":\"a\",\"list\":\"work\"}', NULL, 'c1'),
                 ('land', 'phabricator', 'Land', '{\"account\":\"a\",\"list\":\"land\"}', 2, 'c1'),
                 ('other-account', 'phabricator', 'B', '{\"account\":\"b\",\"list\":\"land\"}', NULL, 'c1'),
                 ('review', 'phabricator', 'Review', '{\"account\":\"a\",\"list\":\"review\"}', NULL, 'c1'),
                 ('stub', 'stub', 'Stub', '{\"account\":\"a\",\"list\":\"land\"}', NULL, 'c1'),
                 ('land-alone', 'phabricator', 'Land', '{\"account\":\"a\",\"list\":\"land\"}', NULL, 'c2'),
                 ('work-alone', 'phabricator', 'Work', '{\"account\":\"a\",\"list\":\"work\"}', NULL, 'c3')",
            "INSERT INTO items (source_id, item_id, title, url, modified) VALUES
                 ('work', 'D1', 'One', 'u1', 1),
                 ('land', 'D2', 'Two', 'u2', 2),
                 ('land', 'D1', 'One again', 'u1', 3),
                 ('other-account', 'D3', 'Three', 'u3', 4)",
            "INSERT INTO jobs (source_id, job_id, name, url, status, started, refs, hidden)
             VALUES ('land', '50', 'Landing', 'u', 'complete', 1, '[]', 1)",
            "INSERT INTO agenda_events (source_id, event_id, title, url, response, all_day)
             VALUES ('land', 'e', 'E', 'u', 'accepted', 0)",
            "INSERT INTO source_status (source_id, last_attempt) VALUES ('land', 1), ('work', 1)",
            "INSERT INTO link_labels (owner, source_id, owner_id, ref_source, ref_id, label)
             VALUES ('item', 'land', 'D2', 'web', 'x', 'L')",
            // The user's state for the accepted patch's group.
            "INSERT INTO groups (id, title, due_override) VALUES (7, 'Kept', '2026-01-20')",
            "INSERT INTO group_members (context_id, url, group_id, due_overridden)
             VALUES ('c1', 'u2', 7, 1)",
        ] {
            sqlx::query(query).execute(&pool).await.unwrap();
        }
        migrator.run(&pool).await.unwrap();

        let sources: Vec<(String, String, Option<i64>)> =
            sqlx::query_as("SELECT id, config, due_days FROM sources ORDER BY id")
                .fetch_all(&pool)
                .await
                .unwrap();
        let source = |id: &str, account: &str, list: &str| {
            (
                id.to_string(),
                format!("{{\"account\":\"{account}\",\"list\":\"{list}\"}}"),
                None,
            )
        };
        assert_eq!(
            sources,
            [
                source("land-alone", "a", "mine"),
                source("other-account", "b", "mine"),
                source("review", "a", "review"),
                source("stub", "a", "land"),
                source("work", "a", "mine"),
                source("work-alone", "a", "mine"),
            ]
        );
        let items: Vec<(String, String, String)> =
            sqlx::query_as("SELECT source_id, item_id, title FROM items ORDER BY item_id")
                .fetch_all(&pool)
                .await
                .unwrap();
        let item = |source: &str, id: &str, title: &str| {
            (source.to_string(), id.to_string(), title.to_string())
        };
        assert_eq!(
            items,
            [
                item("work", "D1", "One"),
                item("work", "D2", "Two"),
                item("other-account", "D3", "Three"),
            ]
        );
        let jobs: Vec<(String, String, bool)> =
            sqlx::query_as("SELECT source_id, job_id, hidden FROM jobs")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(jobs, [("work".to_string(), "50".to_string(), true)]);
        let left: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM agenda_events),
                    (SELECT count(*) FROM link_labels),
                    (SELECT count(*) FROM source_status WHERE source_id = 'land')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(left, (0, 0, 0));

        // The regroup on startup keeps the moved patch's group and its state.
        regroup(&pool, Utc::now()).await.unwrap();
        let group: (i64, Option<String>, Option<String>) = sqlx::query_as(
            "SELECT g.id, t.title, d.due FROM group_members m
             JOIN groups g ON g.id = m.group_id
             JOIN item_dates d ON d.url = m.url
             JOIN item_titles t ON t.url = m.url
             WHERE m.context_id = 'c1' AND m.url = 'u2'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            group,
            (7, Some("Kept".to_string()), Some("2026-01-20".to_string()))
        );
    }

    #[tokio::test]
    async fn migration_moves_sources_contexts_to_memberships() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let migrator = sqlx::migrate!();
        migrator.run_to(37, &pool).await.unwrap();
        for query in [
            "INSERT INTO contexts (id, name, position) VALUES ('c', 'C', 0), ('d', 'D', 1)",
            "INSERT INTO sources (id, type, name, context_id)
             VALUES ('a', 's', 'A', 'c'), ('x', 's', 'X', 'd')",
            "INSERT INTO items (source_id, item_id, title, url, modified)
             VALUES ('a', '1', 'One', 'u1', 0), ('x', '2', 'Two', 'u2', 0)",
            "INSERT INTO jobs (source_id, job_id, name, url, status, started, refs, hidden)
             VALUES ('x', 'j', 'Job', 'u', 'complete', 1, '[]', 1)",
            "INSERT INTO groups (id, snoozed_forever, title, due_override)
             VALUES (5, 1, 'T', '2026-01-05')",
            "INSERT INTO group_members (context_id, url, group_id, due_overridden)
             VALUES ('c', 'u1', 5, 1)",
        ] {
            sqlx::query(query).execute(&pool).await.unwrap();
        }
        migrator.run(&pool).await.unwrap();

        let memberships: Vec<(String, String)> =
            sqlx::query_as("SELECT source_id, context_id FROM source_contexts ORDER BY source_id")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            memberships,
            [
                ("a".to_string(), "c".to_string()),
                ("x".to_string(), "d".to_string())
            ]
        );
        let left: (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM items), (SELECT count(*) FROM jobs WHERE hidden)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(left, (2, 1));

        // The regroup on startup keeps the group and its state.
        regroup(&pool, Utc::now()).await.unwrap();
        let group: (i64, bool, Option<String>) = sqlx::query_as(
            "SELECT g.id, s.url IS NOT NULL, t.title FROM group_members m
             JOIN groups g ON g.id = m.group_id
             LEFT JOIN item_snoozes s ON s.url = m.url
             LEFT JOIN item_titles t ON t.url = m.url
             WHERE m.context_id = 'c' AND m.url = 'u1'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(group, (5, true, Some("T".to_string())));
    }

    #[tokio::test]
    async fn migration_counts_stored_jobs_as_notified() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let migrator = sqlx::migrate!();
        migrator.run_to(40, &pool).await.unwrap();
        for query in [
            "INSERT INTO sources (id, type, name) VALUES ('a', 's', 'A')",
            "INSERT INTO jobs (source_id, job_id, name, url, status, started, refs)
             VALUES ('a', 'j', 'J', 'u', 'complete', 1, '[]'),
                    ('a', 'k', 'K', 'v', 'in_progress', 1, '[]')",
        ] {
            sqlx::query(query).execute(&pool).await.unwrap();
        }
        migrator.run(&pool).await.unwrap();

        let told: Vec<(String, Option<String>)> =
            sqlx::query_as("SELECT job_id, notified_status FROM jobs ORDER BY job_id")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            told,
            [
                ("j".to_string(), Some("complete".to_string())),
                ("k".to_string(), Some("in_progress".to_string()))
            ]
        );
        let source: (bool, bool) = sqlx::query_as("SELECT notify, notify_quiet FROM sources")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(source, (false, true));
    }

    #[tokio::test]
    async fn migration_moves_dates_from_groups_to_items() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let migrator = sqlx::migrate!();
        migrator.run_to(42, &pool).await.unwrap();
        for query in [
            "INSERT INTO contexts (id, name, position)
             VALUES ('c', 'C', 0), ('d', 'D', 1), ('e', 'E', 2)",
            "INSERT INTO groups
                 (id, snoozed_forever, title, summary, due_override, scheduled_override)
             VALUES (1, 1, 'T', 'S', '2026-01-09', '2026-01-08'),
                    (2, 0, NULL, NULL, '2026-01-05', '1970-01-01'),
                    (3, 0, NULL, NULL, '1970-01-01', '2026-01-07'),
                    (4, 0, NULL, NULL, '1970-01-01', '1970-01-01'),
                    (5, 0, NULL, NULL, NULL, NULL),
                    (9, 0, NULL, NULL, NULL, NULL)",
            "INSERT INTO group_members
                 (context_id, url, group_id, due_overridden, scheduled_overridden)
             VALUES ('c', 'both', 1, 1, 1),
                    -- Joined after the group was given its dates.
                    ('c', 'unmarked', 1, 0, 0),
                    ('c', 'due only', 1, 1, 0),
                    -- In several contexts, which disagree.
                    ('c', 'dates', 1, 1, 1),
                    ('d', 'dates', 2, 1, 1),
                    ('e', 'dates', 3, 1, 1),
                    -- No date in one context, and nothing said in another.
                    ('d', 'cleared', 4, 1, 1),
                    ('e', 'cleared', 5, 0, 0),
                    ('d', 'unscheduled', 4, 0, 1)",
            "DELETE FROM groups WHERE id = 9",
        ] {
            sqlx::query(query).execute(&pool).await.unwrap();
        }
        migrator.run_to(43, &pool).await.unwrap();

        type Row = (String, Option<NaiveDate>, bool, Option<NaiveDate>);
        let dates: Vec<Row> =
            sqlx::query_as("SELECT url, due, due_cleared, scheduled FROM item_dates ORDER BY url")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            dates,
            [
                ("both".into(), Some(date(9)), false, Some(date(8))),
                ("cleared".into(), None, true, None),
                ("dates".into(), Some(date(5)), false, Some(date(7))),
                ("due only".into(), Some(date(9)), false, None),
            ]
        );

        // Groups keep the rest of their state and their members, and their
        // ids still aren't used again.
        let group: (bool, String, String) =
            sqlx::query_as("SELECT snoozed_forever, title, summary FROM groups WHERE id = 1")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(group, (true, "T".into(), "S".into()));
        let members: i64 = sqlx::query_scalar("SELECT count(*) FROM group_members")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(members, 9);
        let next: i64 = sqlx::query_scalar("INSERT INTO groups DEFAULT VALUES RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(next, 10);
    }

    #[tokio::test]
    async fn migration_keeps_dates_of_groups_with_no_items_marked() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let migrator = sqlx::migrate!();
        migrator.run_to(42, &pool).await.unwrap();
        for query in [
            "INSERT INTO contexts (id, name, position) VALUES ('c', 'C', 0), ('d', 'D', 1)",
            "INSERT INTO sources (id, type, name) VALUES ('a', 's', 'A'), ('x', 's', 'X')",
            "INSERT INTO items
                 (source_id, item_id, title, url, modified, due, due_is_default, scheduled)
             VALUES ('a', '1', '', 'none', 0, NULL, 0, NULL),
                    ('a', '2', '', 'own', 0, '2026-01-20', 0, '2026-01-21'),
                    ('a', '3', '', 'default', 0, '2026-01-22', 1, NULL),
                    ('a', '4', '', 'own elsewhere', 0, NULL, 0, NULL),
                    ('x', '4', '', 'own elsewhere', 0, '2026-01-23', 0, '2026-01-24'),
                    ('a', '5', '', 'marked', 0, NULL, 0, NULL),
                    ('a', '6', '', 'unmarked', 0, NULL, 0, NULL),
                    ('a', '7', '', 'cleared', 0, NULL, 0, NULL)",
            "INSERT INTO groups (id, due_override, scheduled_override)
             VALUES (1, '2026-01-09', '2026-01-08'), (2, '2026-01-07', '2026-01-06'),
                    (3, '1970-01-01', '1970-01-01')",
            "INSERT INTO group_members
                 (context_id, url, group_id, due_overridden, scheduled_overridden)
             VALUES ('c', 'none', 1, 0, 0), ('c', 'own', 1, 0, 0), ('c', 'default', 1, 0, 0),
                    ('c', 'own elsewhere', 1, 0, 0),
                    -- Another is marked, for one date each.
                    ('c', 'marked', 2, 1, 0), ('c', 'unmarked', 2, 0, 1),
                    ('c', 'cleared', 3, 0, 0)",
        ] {
            sqlx::query(query).execute(&pool).await.unwrap();
        }
        migrator.run_to(43, &pool).await.unwrap();

        type Row = (String, Option<NaiveDate>, bool, Option<NaiveDate>);
        let dates: Vec<Row> =
            sqlx::query_as("SELECT url, due, due_cleared, scheduled FROM item_dates ORDER BY url")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            dates,
            [
                ("default".into(), None, false, Some(date(8))),
                ("marked".into(), Some(date(7)), false, None),
                ("none".into(), Some(date(9)), false, Some(date(8))),
                ("unmarked".into(), None, false, Some(date(6))),
            ]
        );
    }

    #[tokio::test]
    async fn migration_moves_snoozes_from_groups_to_items() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let migrator = sqlx::migrate!();
        migrator.run_to(43, &pool).await.unwrap();
        for query in [
            "INSERT INTO contexts (id, name, position) VALUES ('c', 'C', 0), ('d', 'D', 1)",
            "INSERT INTO groups
                 (id, snoozed_until, snoozed_forever, snoozed_reply, title, summary)
             VALUES (1, 9, 0, NULL, 'T', 'S'), (2, 7, 0, NULL, NULL, NULL),
                    (3, NULL, 1, NULL, NULL, NULL), (4, NULL, 0, 3, NULL, NULL),
                    (5, NULL, 0, 5, NULL, NULL), (6, NULL, 0, NULL, NULL, NULL),
                    (7, 9, 0, NULL, NULL, NULL), (8, NULL, 0, 3, NULL, NULL),
                    (9, NULL, 0, NULL, NULL, NULL)",
            "INSERT INTO group_members (context_id, url, group_id)
             VALUES ('c', 'until', 1), ('c', 'forever', 3), ('c', 'reply', 4),
                    ('c', 'awake', 6),
                    -- In both contexts, which disagree.
                    ('c', 'earliest', 1), ('d', 'earliest', 2),
                    ('c', 'until or forever', 1), ('d', 'until or forever', 3),
                    ('c', 'latest reply', 4), ('d', 'latest reply', 5),
                    ('c', 'reply or until', 4), ('d', 'reply or until', 2),
                    ('c', 'reply or forever', 4), ('d', 'reply or forever', 3),
                    ('c', 'until or awake', 7), ('d', 'until or awake', 6),
                    ('c', 'reply or awake', 8), ('d', 'reply or awake', 6)",
            "DELETE FROM groups WHERE id = 9",
        ] {
            sqlx::query(query).execute(&pool).await.unwrap();
        }
        migrator.run_to(44, &pool).await.unwrap();

        let snoozes: Vec<(String, Option<i64>, Option<i64>)> =
            sqlx::query_as("SELECT url, until, reply FROM item_snoozes ORDER BY url")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            snoozes,
            [
                ("earliest".into(), Some(7), None),
                ("forever".into(), None, None),
                ("latest reply".into(), None, Some(5)),
                ("reply".into(), None, Some(3)),
                ("reply or forever".into(), None, None),
                ("reply or until".into(), Some(7), None),
                ("until".into(), Some(9), None),
                ("until or forever".into(), Some(9), None),
            ]
        );

        // Groups keep their titles and members, and their ids still aren't
        // used again.
        let group: (String, String) =
            sqlx::query_as("SELECT title, summary FROM groups WHERE id = 1")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(group, ("T".into(), "S".into()));
        let members: i64 = sqlx::query_scalar("SELECT count(*) FROM group_members")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(members, 18);
        let next: i64 = sqlx::query_scalar("INSERT INTO groups DEFAULT VALUES RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(next, 10);
    }

    #[tokio::test]
    async fn migration_wakes_the_rest_of_groups_with_an_item_awake() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let migrator = sqlx::migrate!();
        migrator.run_to(43, &pool).await.unwrap();
        for query in [
            "INSERT INTO contexts (id, name, position)
             VALUES ('c', 'C', 0), ('d', 'D', 1), ('e', 'E', 2)",
            "INSERT INTO groups (id, snoozed_until, snoozed_forever)
             VALUES (1, 9, 0), (2, NULL, 0), (3, NULL, 1), (4, 9, 0)",
            "INSERT INTO group_members (context_id, url, group_id)
             VALUES ('c', 'awake in d', 1), ('c', 'with it', 1),
                    ('d', 'awake in d', 2),
                    -- Through the other in its group.
                    ('e', 'with it', 3), ('e', 'further', 3),
                    ('c', 'apart', 4), ('c', 'apart too', 4)",
        ] {
            sqlx::query(query).execute(&pool).await.unwrap();
        }
        migrator.run_to(44, &pool).await.unwrap();

        let snoozed: Vec<String> = sqlx::query_scalar("SELECT url FROM item_snoozes ORDER BY url")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(snoozed, ["apart", "apart too"]);
    }

    /// The user's names for items, by URL.
    async fn item_titles(pool: &SqlitePool) -> Vec<(String, String)> {
        sqlx::query_as("SELECT url, title FROM item_titles ORDER BY url")
            .fetch_all(pool)
            .await
            .unwrap()
    }

    /// The title of the group in `context` of the item `id`.
    async fn title_in(pool: &SqlitePool, context: &str, id: &str) -> Option<String> {
        sqlx::query_scalar("SELECT title FROM groups WHERE id = ?1")
            .bind(group_in(pool, context, id).await)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn names_are_shared_by_every_context_and_go_with_the_last_copy() {
        let pool = pool().await;
        add_other_context(&pool).await;
        let bug = || item("bug", 1, None);
        fetch(&pool, "a", &[bug()]).await;
        fetch(&pool, "x", &[bug()]).await;
        let c = group_in(&pool, "c", "bug").await;
        assert!(set_title(&pool, c, Some("Mine")).await.unwrap());
        for (context, source) in [("c", "a"), ("d", "x")] {
            let groups = list_groups(&pool, context, &[source], Filter::Active, time(4))
                .await
                .unwrap();
            assert_eq!(groups[0].state.title, None, "in {context}");
            assert_eq!(groups[0].items[0].title, "Mine", "in {context}");
            assert_eq!(groups[0].items[0].source_title, "Item bug", "in {context}");
        }

        fetch(&pool, "a", &[]).await;
        assert_eq!(item_titles(&pool).await, [(url("bug"), "Mine".into())]);
        fetch(&pool, "x", &[]).await;
        assert!(item_titles(&pool).await.is_empty());

        // Cleared from the other context.
        fetch(&pool, "a", &[bug()]).await;
        fetch(&pool, "x", &[bug()]).await;
        let (c, d) = (
            group_in(&pool, "c", "bug").await,
            group_in(&pool, "d", "bug").await,
        );
        set_title(&pool, c, Some("Mine")).await.unwrap();
        set_title(&pool, d, None).await.unwrap();
        assert!(item_titles(&pool).await.is_empty());
    }

    #[tokio::test]
    async fn an_item_several_sources_list_is_named_as_one() {
        let pool = pool().await;
        fetch(&pool, "a", &[item("bug", 1, None)]).await;
        fetch(&pool, "b", &[item("bug", 1, None)]).await;
        let bug = group(&pool, "bug").await;
        set_title(&pool, bug, Some("Mine")).await.unwrap();
        assert_eq!(item_titles(&pool).await, [(url("bug"), "Mine".into())]);
        assert_eq!(title_in(&pool, "c", "bug").await, None);
    }

    #[tokio::test]
    async fn a_group_down_to_one_item_loses_its_title() {
        let pool = pool().await;
        add_other_context(&pool).await;
        let about = |id: &str, bugs: &[u32]| referring(id, 1, None, bugs);
        let title = async || {
            let id = group_in(&pool, "c", "bug").await;
            set_title(&pool, id, Some("Both")).await.unwrap();
        };

        // The other is finished, then something else joins.
        fetch(&pool, "a", &[about("bug", &[1]), about("patch", &[1])]).await;
        title().await;
        let id = group_in(&pool, "c", "bug").await;
        fetch(&pool, "a", &[about("bug", &[1])]).await;
        assert_eq!(group_in(&pool, "c", "bug").await, id);
        assert_eq!(title_in(&pool, "c", "bug").await, None);
        fetch(&pool, "a", &[about("bug", &[1]), about("patch", &[1])]).await;
        assert_eq!(group_in(&pool, "c", "patch").await, id);
        assert_eq!(title_in(&pool, "c", "bug").await, None);

        // They no longer refer to the same thing.
        title().await;
        fetch(&pool, "a", &[about("bug", &[1]), about("patch", &[2])]).await;
        assert_eq!(title_in(&pool, "c", "bug").await, None);
        assert_eq!(title_in(&pool, "c", "patch").await, None);

        // One is taken out by hand.
        let (bug, patch) = (
            group_in(&pool, "c", "bug").await,
            group_in(&pool, "c", "patch").await,
        );
        join_groups(&pool, bug, patch, time(4)).await.unwrap();
        title().await;
        remove_from_group(&pool, "c", "a", "patch", time(4))
            .await
            .unwrap();
        assert_eq!(title_in(&pool, "c", "bug").await, None);
        assert_eq!(title_in(&pool, "c", "patch").await, None);

        // One's source moves to another context.
        fetch(&pool, "a", &[about("bug", &[1])]).await;
        fetch(&pool, "b", &[about("patch", &[1])]).await;
        title().await;
        sqlx::query("UPDATE source_contexts SET context_id = 'd' WHERE source_id = 'b'")
            .execute(&pool)
            .await
            .unwrap();
        regroup(&pool, time(4)).await.unwrap();
        assert_eq!(title_in(&pool, "c", "bug").await, None);
        assert_eq!(title_in(&pool, "d", "patch").await, None);
        assert!(item_titles(&pool).await.is_empty());
    }

    #[tokio::test]
    async fn an_items_name_doesnt_become_its_groups() {
        let pool = pool().await;
        let bug = || referring("bug", 1, None, &[1]);
        fetch(&pool, "a", &[bug(), item("other", 1, None)]).await;
        let id = group(&pool, "bug").await;
        set_title(&pool, id, Some("Mine")).await.unwrap();
        let bugs_group = async || group_of(&pool, "bug").await;
        let title = |group: &Group, id: &str| {
            let item = group.items.iter().find(|item| item.id == id).unwrap();
            item.title.clone()
        };

        // Something joins it.
        fetch(&pool, "b", &[referring("patch", 1, None, &[1])]).await;
        let joined = bugs_group().await;
        assert_eq!(joined.items.len(), 2);
        assert_eq!(joined.state.title, None);
        assert_eq!(title(&joined, "bug"), "Mine");
        assert_eq!(title(&joined, "patch"), "Item patch");
        fetch(&pool, "b", &[]).await;

        // It's dragged onto another, and another onto it.
        for onto_other in [true, false] {
            let (bug, other) = (group(&pool, "bug").await, group(&pool, "other").await);
            let (group, dragged) = if onto_other {
                (other, bug)
            } else {
                (bug, other)
            };
            join_groups(&pool, group, dragged, time(4)).await.unwrap();
            let joined = bugs_group().await;
            assert_eq!(joined.items.len(), 2);
            assert_eq!(joined.state.title, None);
            assert_eq!(title(&joined, "bug"), "Mine");
            remove_from_group(&pool, "c", "a", "bug", time(4))
                .await
                .unwrap();
        }

        // Titling the group leaves the item's name alone.
        fetch(&pool, "b", &[referring("patch", 1, None, &[1])]).await;
        let id = group(&pool, "bug").await;
        set_title(&pool, id, Some("Both")).await.unwrap();
        let titled = bugs_group().await;
        assert_eq!(titled.state.title.as_deref(), Some("Both"));
        assert_eq!(title(&titled, "bug"), "Mine");
        set_title(&pool, id, None).await.unwrap();
        assert_eq!(item_titles(&pool).await, [(url("bug"), "Mine".into())]);
    }

    #[tokio::test]
    async fn migration_moves_titles_from_groups_of_one_to_items() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let migrator = sqlx::migrate!();
        migrator.run_to(44, &pool).await.unwrap();
        for query in [
            "INSERT INTO contexts (id, name, position) VALUES ('c', 'C', 0), ('d', 'D', 1)",
            "INSERT INTO sources (id, type, name)
             VALUES ('gh', 'github', 'G'), ('tasks', 'google_tasks', 'T')",
            "INSERT INTO items (source_id, item_id, title, url, modified)
             VALUES ('gh', '1', 'One', 'alone', 0), ('tasks', '2', 'Task', 'task', 0),
                    -- Listed by both.
                    ('gh', '3', 'Copy', 'task copy', 0), ('tasks', '3', 'Copy', 'task copy', 0)",
            "INSERT INTO groups (id, title, summary)
             VALUES (1, 'Alone', NULL), (2, 'Lowest id', NULL), (3, 'Higher id', NULL),
                    (4, 'Several', 'S'), (5, 'Task', NULL), (6, 'Copy', NULL), (7, NULL, NULL),
                    (8, 'In d only', NULL), (9, NULL, NULL)",
            "INSERT INTO group_members (context_id, url, group_id)
             VALUES ('c', 'alone', 1),
                    -- In both contexts, which disagree.
                    ('c', 'both', 3), ('d', 'both', 2),
                    ('c', 'several 1', 4), ('c', 'several 2', 4),
                    ('d', 'several 1', 8),
                    ('c', 'task', 5), ('c', 'task copy', 6), ('d', 'alone', 7)",
            "DELETE FROM groups WHERE id = 9",
        ] {
            sqlx::query(query).execute(&pool).await.unwrap();
        }
        migrator.run_to(45, &pool).await.unwrap();

        assert_eq!(
            item_titles(&pool).await,
            [
                ("alone".into(), "Alone".into()),
                ("both".into(), "Lowest id".into()),
                ("several 1".into(), "In d only".into()),
            ]
        );
        let titled: Vec<(i64, String, String)> =
            sqlx::query_as("SELECT id, title, summary FROM groups WHERE title IS NOT NULL")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(titled, [(4, "Several".into(), "S".into())]);
        let members: i64 = sqlx::query_scalar("SELECT count(*) FROM group_members")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(members, 9);
    }

    #[tokio::test]
    async fn a_source_made_quiet_meanwhile_logs_nothing() {
        let pool = pool().await;
        sqlx::query("UPDATE sources SET notify = 1, notify_quiet = (id = 'a')")
            .execute(&pool)
            .await
            .unwrap();
        let about = |id: &str| SourceItem {
            references: vec![crate::sources::references::bugzilla(1)],
            ..item(id, 1, None)
        };
        let store = async |source, id| {
            replace_items(&pool, source, &[about(id)], &HashSet::new(), None, time(1))
                .await
                .unwrap();
            sqlx::query_scalar::<_, String>("DELETE FROM notifications RETURNING thing_id")
                .fetch_all(&pool)
                .await
                .unwrap()
        };
        assert_eq!(store("b", "one").await, ["one"]);
        let one = group(&pool, "one").await;
        set_snooze(&pool, one, None).await.unwrap();
        // Neither the new item nor the group it wakes.
        assert!(store("a", "two").await.is_empty());
        assert_eq!(ids(&pool, &["a", "b"], Filter::Active, 1).await.len(), 2);
        // Still quiet for the next store.
        assert!(crate::notifications::is_quiet(&pool, "a").await.unwrap());

        // A snooze that ran out meanwhile isn't what the store brought.
        set_snooze(&pool, one, Some(time(1))).await.unwrap();
        assert_eq!(store("a", "two").await, ["two"]);
    }

    #[tokio::test]
    async fn group_ids_are_not_reused() {
        let pool = pool().await;
        let (one, two) = (item("one", 1, None), item("two", 2, None));
        replace_items(
            &pool,
            "a",
            &[one.clone(), two.clone()],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        let (first, second) = (group(&pool, "one").await, group(&pool, "two").await);
        let (kept, highest) = if first < second {
            (one, second)
        } else {
            (two, first)
        };
        replace_items(
            &pool,
            "a",
            std::slice::from_ref(&kept),
            &HashSet::new(),
            None,
            time(2),
        )
        .await
        .unwrap();
        assert!(!group_exists(&pool, highest).await.unwrap());
        replace_items(
            &pool,
            "a",
            &[kept, item("three", 3, None)],
            &HashSet::new(),
            None,
            time(3),
        )
        .await
        .unwrap();
        assert!(group(&pool, "three").await > highest);
    }

    #[tokio::test]
    async fn writes_to_a_missing_group_report_it() {
        let pool = pool().await;
        replace_items(
            &pool,
            "a",
            &[item("one", 1, None)],
            &HashSet::new(),
            None,
            time(1),
        )
        .await
        .unwrap();
        let one = group(&pool, "one").await;
        let gone = one + 1;
        assert!(set_snooze(&pool, one, None).await.unwrap());
        assert!(!set_snooze(&pool, gone, None).await.unwrap());
        assert!(clear_snooze(&pool, one).await.unwrap());
        assert!(!clear_snooze(&pool, gone).await.unwrap());
        assert!(set_title(&pool, one, Some("T")).await.unwrap());
        assert!(!set_title(&pool, gone, Some("T")).await.unwrap());
        assert_eq!(join_groups(&pool, one, gone, time(1)).await.unwrap(), None);
        assert_eq!(join_groups(&pool, gone, one, time(1)).await.unwrap(), None);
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
        let pool = pool().await;
        record_failure(&pool, "a", "boom", time(1)).await.unwrap();
        let status = &source_statuses(&pool).await.unwrap()["a"];
        assert_eq!(status.last_attempt, Some(time(1)));
        assert_eq!(status.last_success, None);
        assert_eq!(status.last_error.as_deref(), Some("boom"));

        replace_items(&pool, "a", &[], &HashSet::new(), None, time(2))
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

        record_success(&pool, "a", None, time(4)).await.unwrap();
        let status = &source_statuses(&pool).await.unwrap()["a"];
        assert_eq!(status.last_attempt, Some(time(4)));
        assert_eq!(status.last_success, Some(time(4)));
        assert_eq!(status.last_error, None);
    }

    #[tokio::test]
    async fn successes_replace_warnings_and_failures_keep_them() {
        let pool = pool().await;
        async fn warning(pool: &SqlitePool) -> Option<String> {
            source_statuses(pool).await.unwrap()["a"].warning.clone()
        }
        replace_items(&pool, "a", &[], &HashSet::new(), Some("hidden"), time(1))
            .await
            .unwrap();
        assert_eq!(warning(&pool).await.as_deref(), Some("hidden"));

        record_failure(&pool, "a", "boom", time(2)).await.unwrap();
        assert_eq!(warning(&pool).await.as_deref(), Some("hidden"));

        record_success(&pool, "a", Some("still hidden"), time(3))
            .await
            .unwrap();
        assert_eq!(warning(&pool).await.as_deref(), Some("still hidden"));

        record_success(&pool, "a", None, time(4)).await.unwrap();
        assert_eq!(warning(&pool).await, None);

        replace_items(&pool, "a", &[], &HashSet::new(), Some("hidden"), time(5))
            .await
            .unwrap();
        replace_items(&pool, "a", &[], &HashSet::new(), None, time(6))
            .await
            .unwrap();
        assert_eq!(warning(&pool).await, None);
    }
}
