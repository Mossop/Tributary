//! Storage for contexts and sources.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, SqlitePool};

use crate::due::{DefaultDue, DueFrom};
use crate::sources::ItemKind;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, FromRow)]
pub struct Context {
    /// The slug used in URLs.
    pub id: String,
    pub name: String,
    /// Material Symbol name.
    #[serde(default)]
    pub icon: Option<String>,
    /// Item kinds not shown in the context. Changed with
    /// [`set_hidden_kinds`]; ignored when creating or updating a context.
    #[serde(default)]
    #[sqlx(json)]
    pub hidden_kinds: Vec<ItemKind>,
    /// Sections of the items view shown collapsed. Changed with
    /// [`set_collapsed_sections`]; ignored when creating or updating a
    /// context.
    #[serde(default)]
    #[sqlx(json)]
    pub collapsed_sections: Vec<Section>,
    /// Whether the context's notifications are off. Changed with
    /// [`set_muted`]; ignored when creating or updating a context.
    #[serde(default)]
    pub muted: bool,
}

/// A section of a context's items view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Section {
    /// Items scheduled for today or earlier, or due by the end of today if
    /// they aren't scheduled.
    Today,
    /// Everything else, under Today.
    Rest,
}

pub const DEFAULT_CONTEXT: &str = "default";

/// A configured source.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceRecord {
    pub id: String,
    /// The source type id from the registry.
    pub kind: String,
    pub name: String,
    /// Ids of the contexts this source is in, at least one, in the
    /// contexts' order.
    pub contexts: Vec<String>,
    /// Settings specific to the source type.
    pub config: Value,
    /// The due date given to items that don't have one.
    pub default_due: Option<DefaultDue>,
    /// Whether to notify the user of what it brings (see
    /// [`crate::notifications`]).
    pub notify: bool,
}

pub async fn list_contexts(pool: &SqlitePool) -> sqlx::Result<Vec<Context>> {
    sqlx::query_as(
        "SELECT id, name, icon, hidden_kinds, collapsed_sections, muted FROM contexts \
         ORDER BY position, rowid",
    )
    .fetch_all(pool)
    .await
}

pub async fn get_context(pool: &SqlitePool, id: &str) -> sqlx::Result<Option<Context>> {
    sqlx::query_as(
        "SELECT id, name, icon, hidden_kinds, collapsed_sections, muted FROM contexts \
         WHERE id = ?1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// Adds a context after the existing ones.
pub async fn insert_context(pool: &SqlitePool, context: &Context) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO contexts (id, name, icon, position)
        VALUES (?1, ?2, ?3, (SELECT COALESCE(MAX(position), 0) + 1 FROM contexts))
        "#,
    )
    .bind(&context.id)
    .bind(&context.name)
    .bind(&context.icon)
    .execute(pool)
    .await?;
    Ok(())
}

/// Updates a context, possibly changing its id. Returns false if there was
/// no context with `id`.
pub async fn update_context(pool: &SqlitePool, id: &str, context: &Context) -> sqlx::Result<bool> {
    let result = sqlx::query("UPDATE contexts SET id = ?1, name = ?2, icon = ?3 WHERE id = ?4")
        .bind(&context.id)
        .bind(&context.name)
        .bind(&context.icon)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

/// Sets which item kinds a context hides. Returns false if there was no
/// context with `id`.
pub async fn set_hidden_kinds(
    pool: &SqlitePool,
    id: &str,
    kinds: &[ItemKind],
) -> sqlx::Result<bool> {
    let result = sqlx::query("UPDATE contexts SET hidden_kinds = ?1 WHERE id = ?2")
        .bind(serde_json::to_string(kinds).expect("kinds serialize"))
        .bind(id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

/// Sets which sections a context shows collapsed. Returns false if there
/// was no context with `id`.
pub async fn set_collapsed_sections(
    pool: &SqlitePool,
    id: &str,
    sections: &[Section],
) -> sqlx::Result<bool> {
    let result = sqlx::query("UPDATE contexts SET collapsed_sections = ?1 WHERE id = ?2")
        .bind(serde_json::to_string(sections).expect("sections serialize"))
        .bind(id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

/// Turns a context's notifications off or on. Either way it isn't watched
/// until the next claim (see [`crate::notifications::claim`]), which then
/// starts afresh, so what a mute kept quiet doesn't show after it. Returns
/// false if there was no context with `id`.
pub async fn set_muted(pool: &SqlitePool, id: &str, muted: bool) -> sqlx::Result<bool> {
    let result = sqlx::query("UPDATE contexts SET muted = ?1, watched = NULL WHERE id = ?2")
        .bind(muted)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

/// Deletes a context along with (by the foreign keys' cascade) its sources'
/// memberships of it, then groups items again, deleting its groups. Unless
/// some of its sources are in no other context, as they would list their
/// items nowhere: then it deletes nothing and returns their names.
pub async fn delete_context(pool: &SqlitePool, id: &str) -> sqlx::Result<Vec<String>> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT s.name FROM sources s JOIN source_contexts sc ON sc.source_id = s.id
         WHERE sc.context_id = ?1
           AND NOT EXISTS (SELECT 1 FROM source_contexts o
                           WHERE o.source_id = s.id AND o.context_id != ?1)
         ORDER BY s.name, s.id",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    if !rows.is_empty() {
        return Ok(rows.into_iter().map(|(name,)| name).collect());
    }
    sqlx::query("DELETE FROM contexts WHERE id = ?1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    crate::groups::regroup(&mut tx, false, chrono::Utc::now()).await?;
    tx.commit().await?;
    Ok(Vec::new())
}

/// Creates the default context if there are no contexts.
pub async fn ensure_default_context(pool: &SqlitePool) -> sqlx::Result<()> {
    if list_contexts(pool).await?.is_empty() {
        insert_context(
            pool,
            &Context {
                id: DEFAULT_CONTEXT.to_string(),
                name: "Default".to_string(),
                icon: None,
                hidden_kinds: Vec::new(),
                collapsed_sections: Vec::new(),
                muted: false,
            },
        )
        .await?;
    }
    Ok(())
}

#[derive(FromRow)]
struct SourceRow {
    id: String,
    #[sqlx(rename = "type")]
    kind: String,
    name: String,
    config: String,
    /// The contexts' ids as a JSON array.
    contexts: String,
    due_days: Option<u32>,
    due_business_days: bool,
    due_from: Option<String>,
    notify: bool,
}

impl From<SourceRow> for SourceRecord {
    fn from(row: SourceRow) -> Self {
        SourceRecord {
            id: row.id,
            kind: row.kind,
            name: row.name,
            contexts: serde_json::from_str(&row.contexts).unwrap_or_default(),
            config: serde_json::from_str(&row.config).unwrap_or(Value::Null),
            default_due: row.due_days.map(|days| DefaultDue {
                days,
                business_days: row.due_business_days,
                from: row
                    .due_from
                    .as_deref()
                    .and_then(DueFrom::parse)
                    .unwrap_or(DueFrom::Requested),
            }),
            notify: row.notify,
        }
    }
}

macro_rules! select_sources {
    ($rest:literal) => {
        concat!(
            r#"
            SELECT s.id, s.type, s.name, s.config, s.due_days, s.due_business_days, s.due_from,
                   s.notify,
                   (SELECT json_group_array(id) FROM (
                        SELECT c.id FROM source_contexts sc JOIN contexts c ON c.id = sc.context_id
                        WHERE sc.source_id = s.id ORDER BY c.position, c.rowid
                    )) AS contexts
            FROM sources s
            "#,
            $rest
        )
    };
}

pub async fn list_sources(pool: &SqlitePool) -> sqlx::Result<Vec<SourceRecord>> {
    let rows: Vec<SourceRow> = sqlx::query_as(select_sources!("ORDER BY s.name, s.id"))
        .fetch_all(pool)
        .await?;
    Ok(rows.into_iter().map(SourceRecord::from).collect())
}

pub async fn get_source(pool: &SqlitePool, id: &str) -> sqlx::Result<Option<SourceRecord>> {
    let row: Option<SourceRow> = sqlx::query_as(select_sources!("WHERE s.id = ?1"))
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(SourceRecord::from))
}

/// Ids of the sources in a context, by name.
pub async fn context_source_ids(pool: &SqlitePool, context: &str) -> sqlx::Result<Vec<String>> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT s.id FROM sources s JOIN source_contexts sc ON sc.source_id = s.id
         WHERE sc.context_id = ?1 ORDER BY s.name, s.id",
    )
    .bind(context)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|(id,)| id).collect())
}

/// Inserts or updates a source and sets the contexts it's in, then groups
/// items again, as a source joining or leaving a context adds its items to
/// that context's groups or takes them out. The source's next store won't
/// notify of anything, as a change of settings can bring items and jobs that
/// aren't news. Never replace its row (`INSERT
/// OR REPLACE`): deleting it would delete everything stored for it.
pub async fn save_source(pool: &SqlitePool, source: &SourceRecord) -> sqlx::Result<()> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::query(
        r#"
        INSERT INTO sources
            (id, type, name, config, due_days, due_business_days, due_from, notify,
             notify_quiet)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, TRUE)
        ON CONFLICT (id) DO UPDATE SET
            type = excluded.type,
            name = excluded.name,
            config = excluded.config,
            due_days = excluded.due_days,
            due_business_days = excluded.due_business_days,
            due_from = excluded.due_from,
            notify = excluded.notify,
            notify_quiet = TRUE
        "#,
    )
    .bind(&source.id)
    .bind(&source.kind)
    .bind(&source.name)
    .bind(source.config.to_string())
    .bind(source.default_due.map(|d| d.days))
    .bind(source.default_due.is_some_and(|d| d.business_days))
    .bind(source.default_due.map(|d| d.from.as_str()))
    .bind(source.notify)
    .execute(&mut *tx)
    .await?;
    let contexts = serde_json::to_string(&source.contexts).expect("ids serialize");
    sqlx::query(
        "DELETE FROM source_contexts
         WHERE source_id = ?1 AND context_id NOT IN (SELECT value FROM json_each(?2))",
    )
    .bind(&source.id)
    .bind(&contexts)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT OR IGNORE INTO source_contexts (source_id, context_id)
         SELECT ?1, value FROM json_each(?2)",
    )
    .bind(&source.id)
    .bind(&contexts)
    .execute(&mut *tx)
    .await?;
    crate::groups::regroup(&mut tx, false, chrono::Utc::now()).await?;
    tx.commit().await
}

/// Deletes a source along with (by the foreign keys' cascade) its items,
/// events, jobs, their links' labels and status, then groups the remaining
/// items again, deleting the groups only its items were in and the user's
/// state for items no other source has.
pub async fn delete_source(pool: &SqlitePool, id: &str) -> sqlx::Result<bool> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let result = sqlx::query("DELETE FROM sources WHERE id = ?1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    crate::groups::regroup(&mut tx, false, chrono::Utc::now()).await?;
    tx.commit().await?;
    Ok(result.rows_affected() > 0)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use sqlx::sqlite::SqlitePoolOptions;

    use super::*;
    use crate::db::connect_in_memory;

    fn context(id: &str) -> Context {
        Context {
            id: id.to_string(),
            name: id.to_uppercase(),
            icon: None,
            hidden_kinds: Vec::new(),
            collapsed_sections: Vec::new(),
            muted: false,
        }
    }

    fn source(id: &str, context: &str) -> SourceRecord {
        SourceRecord {
            id: id.to_string(),
            kind: "stub".to_string(),
            name: format!("Source {id}"),
            contexts: vec![context.to_string()],
            config: json!({ "x": 1 }),
            default_due: None,
            notify: false,
        }
    }

    #[tokio::test]
    async fn stores_hidden_kinds() {
        let pool = connect_in_memory().await.unwrap();
        insert_context(&pool, &context("work")).await.unwrap();
        assert!(
            set_hidden_kinds(&pool, "work", &[ItemKind::Task, ItemKind::Patch])
                .await
                .unwrap()
        );
        let work = get_context(&pool, "work").await.unwrap().unwrap();
        assert_eq!(work.hidden_kinds, [ItemKind::Task, ItemKind::Patch]);

        // Updating the rest of the context keeps them.
        update_context(&pool, "work", &context("office"))
            .await
            .unwrap();
        let office = get_context(&pool, "office").await.unwrap().unwrap();
        assert_eq!(office.hidden_kinds, [ItemKind::Task, ItemKind::Patch]);

        assert!(!set_hidden_kinds(&pool, "nope", &[]).await.unwrap());
    }

    #[tokio::test]
    async fn stores_whether_muted() {
        let pool = connect_in_memory().await.unwrap();
        insert_context(&pool, &context("work")).await.unwrap();
        assert!(set_muted(&pool, "work", true).await.unwrap());

        // Updating the rest of the context keeps it.
        update_context(&pool, "work", &context("office"))
            .await
            .unwrap();
        assert!(get_context(&pool, "office").await.unwrap().unwrap().muted);

        assert!(!set_muted(&pool, "nope", true).await.unwrap());
    }

    #[tokio::test]
    async fn stores_collapsed_sections() {
        let pool = connect_in_memory().await.unwrap();
        insert_context(&pool, &context("work")).await.unwrap();
        assert!(
            set_collapsed_sections(&pool, "work", &[Section::Rest])
                .await
                .unwrap()
        );

        // Updating the rest of the context keeps them.
        update_context(&pool, "work", &context("office"))
            .await
            .unwrap();
        let office = get_context(&pool, "office").await.unwrap().unwrap();
        assert_eq!(office.collapsed_sections, [Section::Rest]);

        assert!(!set_collapsed_sections(&pool, "nope", &[]).await.unwrap());
    }

    #[tokio::test]
    async fn default_context_created_only_when_empty() {
        let pool = connect_in_memory().await.unwrap();
        ensure_default_context(&pool).await.unwrap();
        ensure_default_context(&pool).await.unwrap();
        let contexts = list_contexts(&pool).await.unwrap();
        assert_eq!(
            contexts,
            [Context {
                id: "default".to_string(),
                name: "Default".to_string(),
                icon: None,
                hidden_kinds: Vec::new(),
                collapsed_sections: Vec::new(),
                muted: false,
            }]
        );
    }

    #[tokio::test]
    async fn contexts_keep_insertion_order() {
        let pool = connect_in_memory().await.unwrap();
        for id in ["b", "a", "c"] {
            insert_context(&pool, &context(id)).await.unwrap();
        }
        let ids: Vec<_> = list_contexts(&pool)
            .await
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, ["b", "a", "c"]);
    }

    #[tokio::test]
    async fn renaming_context_updates_sources() {
        let pool = connect_in_memory().await.unwrap();
        insert_context(&pool, &context("a")).await.unwrap();
        save_source(&pool, &source("s", "a")).await.unwrap();

        assert!(update_context(&pool, "a", &context("z")).await.unwrap());
        assert!(
            !update_context(&pool, "missing", &context("y"))
                .await
                .unwrap()
        );
        assert_eq!(
            get_source(&pool, "s").await.unwrap().unwrap().contexts,
            ["z"]
        );
        assert_eq!(context_source_ids(&pool, "z").await.unwrap(), ["s"]);
    }

    #[tokio::test]
    async fn round_trips_sources() {
        let pool = connect_in_memory().await.unwrap();
        insert_context(&pool, &context("a")).await.unwrap();
        insert_context(&pool, &context("b")).await.unwrap();

        let mut s = source("s", "a");
        save_source(&pool, &s).await.unwrap();
        assert_eq!(get_source(&pool, "s").await.unwrap().unwrap(), s);

        s.name = "Renamed".to_string();
        s.contexts = vec!["b".to_string()];
        s.config = json!({ "y": true });
        save_source(&pool, &s).await.unwrap();
        assert_eq!(list_sources(&pool).await.unwrap(), [s.clone()]);
        assert!(context_source_ids(&pool, "a").await.unwrap().is_empty());

        // In several contexts, listed in the contexts' order.
        s.contexts = vec!["b".to_string(), "a".to_string()];
        save_source(&pool, &s).await.unwrap();
        assert_eq!(
            get_source(&pool, "s").await.unwrap().unwrap().contexts,
            ["a", "b"]
        );
        assert_eq!(context_source_ids(&pool, "a").await.unwrap(), ["s"]);
        assert_eq!(context_source_ids(&pool, "b").await.unwrap(), ["s"]);
    }

    #[tokio::test]
    async fn finds_sources_in_a_context() {
        let pool = connect_in_memory().await.unwrap();
        insert_context(&pool, &context("a")).await.unwrap();
        insert_context(&pool, &context("b")).await.unwrap();
        save_source(&pool, &source("2", "a")).await.unwrap();
        save_source(&pool, &source("1", "a")).await.unwrap();
        save_source(&pool, &source("3", "b")).await.unwrap();
        let mut shared = source("4", "a");
        shared.contexts.push("b".to_string());
        save_source(&pool, &shared).await.unwrap();
        assert_eq!(
            context_source_ids(&pool, "a").await.unwrap(),
            ["1", "2", "4"]
        );
    }

    #[tokio::test]
    async fn a_context_with_sources_in_no_other_is_not_deleted() {
        let pool = connect_in_memory().await.unwrap();
        insert_context(&pool, &context("a")).await.unwrap();
        insert_context(&pool, &context("b")).await.unwrap();
        save_source(&pool, &source("2", "a")).await.unwrap();
        save_source(&pool, &source("1", "a")).await.unwrap();
        save_source(&pool, &source("3", "b")).await.unwrap();
        let mut shared = source("4", "a");
        shared.contexts.push("b".to_string());
        save_source(&pool, &shared).await.unwrap();
        assert_eq!(
            delete_context(&pool, "a").await.unwrap(),
            ["Source 1", "Source 2"]
        );
        assert_eq!(list_contexts(&pool).await.unwrap().len(), 2);
        assert_eq!(
            context_source_ids(&pool, "a").await.unwrap(),
            ["1", "2", "4"]
        );
    }

    #[tokio::test]
    async fn deleting_a_context_leaves_its_sources_other_contexts() {
        let pool = connect_in_memory().await.unwrap();
        insert_context(&pool, &context("a")).await.unwrap();
        insert_context(&pool, &context("b")).await.unwrap();
        let mut s = source("s", "a");
        s.contexts.push("b".to_string());
        save_source(&pool, &s).await.unwrap();
        assert!(delete_context(&pool, "a").await.unwrap().is_empty());
        assert_eq!(list_contexts(&pool).await.unwrap().len(), 1);
        assert_eq!(
            get_source(&pool, "s").await.unwrap().unwrap().contexts,
            ["b"]
        );
    }

    #[tokio::test]
    async fn migration_keeps_each_sources_first_context() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let migrator = sqlx::migrate!();
        migrator.run_to(24, &pool).await.unwrap();
        sqlx::query(
            "INSERT INTO contexts (id, name, position) VALUES ('b', 'B', 2), ('a', 'A', 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO sources (id, type, name, due_days, due_business_days, due_from)
             VALUES ('one', 'stub', 'One', 3, TRUE, 'created'),
                    ('several', 'stub', 'Several', NULL, FALSE, NULL)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO source_contexts (source_id, context_id)
             VALUES ('one', 'b'), ('several', 'b'), ('several', 'a')",
        )
        .execute(&pool)
        .await
        .unwrap();
        migrator.run(&pool).await.unwrap();
        let one = get_source(&pool, "one").await.unwrap().unwrap();
        assert_eq!(one.contexts, ["b"]);
        assert_eq!(
            one.default_due,
            Some(DefaultDue {
                days: 3,
                business_days: true,
                from: DueFrom::Created,
            })
        );
        assert_eq!(
            get_source(&pool, "several")
                .await
                .unwrap()
                .unwrap()
                .contexts,
            ["a"]
        );
    }

    #[tokio::test]
    async fn deleting_source_removes_its_data() {
        let pool = connect_in_memory().await.unwrap();
        insert_context(&pool, &context("a")).await.unwrap();
        save_source(&pool, &source("s", "a")).await.unwrap();
        crate::db::replace_items(
            &pool,
            "s",
            &[],
            &Default::default(),
            None,
            &crate::notifications::Quiet::default(),
            chrono::Utc::now(),
        )
        .await
        .unwrap();

        assert!(delete_source(&pool, "s").await.unwrap());
        assert!(!delete_source(&pool, "s").await.unwrap());
        assert!(get_source(&pool, "s").await.unwrap().is_none());
        assert!(crate::db::source_statuses(&pool).await.unwrap().is_empty());
        assert!(context_source_ids(&pool, "a").await.unwrap().is_empty());
    }
}
