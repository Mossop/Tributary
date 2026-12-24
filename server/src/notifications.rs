//! Desktop notifications: what happened that the user should hear about, for
//! the sources they turned them on for.
//!
//! What notices something (a fetch being stored, a group waking, a snooze
//! running out) hands it to [`log`], which keeps it until a browser tab
//! showing a context it's in asks for that context's with [`claim`] and shows
//! it. A context is watched while a browser keeps asking, and what happens
//! while it isn't is never shown. Only what happened is logged: what to say,
//! and whether there's still anything to say, is worked out from what's
//! stored when it's claimed.

use std::collections::HashSet;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use serde::Serialize;
use sqlx::{FromRow, SqliteConnection, SqlitePool};
use tokio::task::AbortHandle;
use tokio::time::MissedTickBehavior;
use tracing::warn;

use crate::db::{self, Filter, Group, Item};
use crate::events::{Event, Events};
use crate::sources::JobStatus;
use crate::{jobs, settings};

/// How long a notification waits to be claimed, and a context counts as
/// watched after a claim. Browsers claim every minute, so this gets one past
/// a restart of the server or a page load.
const KEEP: TimeDelta = TimeDelta::minutes(5);

/// How often to look for snoozes that have run out.
const SWEEP_INTERVAL: Duration = Duration::from_secs(30);

/// Something to notify the user of.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Happened<'a> {
    /// A source has an item it didn't before.
    NewItem {
        source_id: &'a str,
        item_id: &'a str,
    },
    /// A group is no longer snoozed. It's named by one of its items, as its
    /// id may not outlive the next regroup.
    GroupBack {
        context: &'a str,
        source_id: &'a str,
        item_id: &'a str,
    },
    /// A job appeared, or its status isn't what the user was last told.
    JobStatus { source_id: &'a str, job_id: &'a str },
}

/// What a fetch being stored shouldn't notify about.
#[derive(Debug, Clone, Default)]
pub struct Quiet {
    /// Anything: it's the source's first since it was saved, or since a
    /// browser came back to its context (see [`claim`]).
    pub all: bool,
    /// Items created from the dashboard, by id.
    pub items: HashSet<String>,
}

/// A notification as browsers are given it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Notification {
    pub title: String,
    pub body: String,
    /// What clicking it opens; none for a group of several items, which is
    /// shown on the dashboard instead.
    pub url: Option<String>,
    /// The context to show the dashboard at.
    pub context: Option<String>,
    /// The same for every notification about the same thing, so a newer one
    /// replaces it.
    pub tag: String,
}

/// Takes note of something to notify the user of. This is the only thing
/// that detecting something calls, and says nothing of how the user gets to
/// see it, so that delivering notifications another way (such as Web Push)
/// only means changing what's done here and in [`claim`].
pub(crate) async fn log(
    conn: &mut SqliteConnection,
    happened: Happened<'_>,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    let (kind, source_id, thing_id, context) = match happened {
        Happened::NewItem { source_id, item_id } => ("item", source_id, item_id, None),
        Happened::GroupBack {
            context,
            source_id,
            item_id,
        } => ("group", source_id, item_id, Some(context)),
        Happened::JobStatus { source_id, job_id } => ("job", source_id, job_id, None),
    };
    sqlx::query(
        "INSERT INTO notifications (created, kind, source_id, thing_id, context_id)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )
    .bind(now.timestamp_millis())
    .bind(kind)
    .bind(source_id)
    .bind(thing_id)
    .bind(context)
    .execute(conn)
    .await?;
    Ok(())
}

/// Tells browsers if there are notifications waiting. Called after anything
/// that may have logged some, once it's committed; those no browser has
/// claimed yet are announced again.
pub(crate) async fn announce(pool: &SqlitePool, events: &Events) {
    match sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM notifications)")
        .fetch_one(pool)
        .await
    {
        Ok(true) => {
            let _ = events.send(Event::NotificationsWaiting);
        }
        Ok(false) => {}
        Err(error) => warn!(%error, "failed to look for notifications"),
    }
}

/// Whether the source's next store notifies of nothing.
pub(crate) async fn is_quiet(pool: &SqlitePool, source_id: &str) -> sqlx::Result<bool> {
    let quiet: Option<bool> = sqlx::query_scalar("SELECT notify_quiet FROM sources WHERE id = ?1")
        .bind(source_id)
        .fetch_optional(pool)
        .await?;
    Ok(quiet.unwrap_or(true))
}

#[derive(FromRow)]
struct Row {
    id: i64,
    kind: String,
    source_id: String,
    thing_id: String,
    context_id: Option<String>,
}

/// Notes that `context` is being watched and takes its notifications
/// waiting: its groups', and its sources' items' and jobs', whichever other
/// contexts those are in. Nothing if it's muted, which isn't watching it. The
/// first claim in over [`KEEP`] starts afresh: it drops them, and keeps what
/// the next fetch of each source brings quiet, as that's what was missed.
/// Sources in another context being watched are left alone, as they've gone
/// on notifying there.
async fn take(pool: &SqlitePool, context: &str, now: DateTime<Utc>) -> sqlx::Result<Vec<Row>> {
    let watched_since = (now - KEEP).timestamp_millis();
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let unmuted: Option<(Option<i64>,)> =
        sqlx::query_as("SELECT watched FROM contexts WHERE id = ?1 AND NOT muted")
            .bind(context)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((watched,)) = unmuted else {
        return Ok(Vec::new());
    };
    sqlx::query("UPDATE contexts SET watched = ?1 WHERE id = ?2")
        .bind(now.timestamp_millis())
        .bind(context)
        .execute(&mut *tx)
        .await?;
    let rows = if watched.is_some_and(|watched| watched >= watched_since) {
        sqlx::query_as(
            "DELETE FROM notifications
             WHERE context_id = ?1
                OR (context_id IS NULL
                    AND source_id IN (SELECT source_id FROM source_contexts WHERE context_id = ?1))
             RETURNING id, kind, source_id, thing_id, context_id",
        )
        .bind(context)
        .fetch_all(&mut *tx)
        .await?
    } else {
        let quieted: Vec<String> = sqlx::query_scalar(
            "UPDATE sources SET notify_quiet = TRUE
             WHERE id IN (SELECT source_id FROM source_contexts WHERE context_id = ?1)
               AND NOT EXISTS (
                   SELECT 1 FROM source_contexts sc JOIN contexts c ON c.id = sc.context_id
                   WHERE sc.source_id = sources.id AND c.id != ?1
                     AND NOT c.muted AND c.watched >= ?2)
             RETURNING id",
        )
        .bind(context)
        .bind(watched_since)
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query(
            "DELETE FROM notifications
             WHERE context_id = ?1
                OR (context_id IS NULL AND source_id IN (SELECT value FROM json_each(?2)))",
        )
        .bind(context)
        .bind(serde_json::to_string(&quieted).expect("ids serialize"))
        .execute(&mut *tx)
        .await?;
        Vec::new()
    };
    tx.commit().await?;
    Ok(rows)
}

/// Takes the notifications waiting for a context (see [`take`]), so no
/// other claim gets them, and returns those still worth showing as things
/// are now. Left out are anything that's gone, items and groups not in the
/// context's main list (snoozed, or with a job in progress), even if another
/// context lists them, hidden and snoozed jobs, and groups with a new item
/// that's being notified of itself. Each item, group and job is notified of
/// once.
pub async fn claim(
    pool: &SqlitePool,
    context: &str,
    now: DateTime<Utc>,
) -> sqlx::Result<Vec<Notification>> {
    let mut rows = take(pool, context, now).await?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    // Items first, as they decide which groups are left out.
    rows.sort_by_key(|row| (row.kind != "item", row.id));

    let source_ids = settings::context_source_ids(pool, context).await?;
    let source_ids: Vec<&str> = source_ids.iter().map(String::as_str).collect();
    let jobs = jobs::list_jobs(pool, &source_ids, now).await?;
    let groups = db::list_groups(pool, context, &source_ids, Filter::Active, now).await?;
    // By URL, as the list has only one source's copy of an item.
    let group_of = |url: &str| {
        groups
            .iter()
            .find(|group| group.items.iter().any(|item| item.url == url))
    };

    let mut notifications = Vec::new();
    let mut items_seen: HashSet<String> = HashSet::new();
    let mut groups_seen: HashSet<i64> = HashSet::new();
    let mut jobs_seen: HashSet<(String, String)> = HashSet::new();
    for row in rows {
        if row.kind == "job" {
            let job = jobs
                .iter()
                .find(|job| job.source_id == row.source_id && job.job.id == row.thing_id)
                .filter(|job| !job.snoozed);
            if let Some(job) = job
                && jobs_seen.insert((row.source_id.clone(), row.thing_id.clone()))
            {
                let status = match job.job.status {
                    JobStatus::InProgress => "Started",
                    JobStatus::Complete => "Complete",
                    JobStatus::Failed => "Failed",
                    JobStatus::Cancelled => "Cancelled",
                };
                notifications.push(Notification {
                    title: job.job.name.clone(),
                    body: status.to_string(),
                    url: Some(job.job.url.clone()),
                    context: Some(context.to_string()),
                    tag: format!("job:{}:{}", row.source_id, row.thing_id),
                });
            }
            continue;
        }

        let item: Option<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT title, url, link FROM items WHERE source_id = ?1 AND item_id = ?2",
        )
        .bind(&row.source_id)
        .bind(&row.thing_id)
        .fetch_optional(pool)
        .await?;
        let Some((title, url, link)) = item else {
            continue;
        };
        let Some(group) = group_of(&url) else {
            continue;
        };
        if row.context_id.is_some() {
            if groups_seen.insert(group.id) {
                notifications.push(Notification {
                    title: group_title(group).to_string(),
                    body: "Back from snooze".to_string(),
                    url: match group.items.as_slice() {
                        [item] => Some(opens(item)),
                        _ => None,
                    },
                    tag: format!("group:{context}:{}", group.id),
                    context: Some(context.to_string()),
                });
            }
            continue;
        }
        groups_seen.insert(group.id);
        if items_seen.insert(url.clone()) {
            notifications.push(Notification {
                title,
                body: "New".to_string(),
                url: Some(link.unwrap_or(url)),
                context: Some(context.to_string()),
                tag: format!("item:{}:{}", row.source_id, row.thing_id),
            });
        }
    }
    Ok(notifications)
}

/// The title the dashboard shows for a group.
fn group_title(group: &Group) -> &str {
    let summary = group.summary.as_deref().filter(|_| group.items.len() > 1);
    group
        .state
        .title
        .as_deref()
        .or(summary)
        .unwrap_or(&group.items[0].title)
}

/// What the dashboard opens for an item.
fn opens(item: &Item) -> String {
    item.link.clone().unwrap_or_else(|| item.url.clone())
}

/// Ends the snoozes until a time that have run out by `now`, logging the
/// groups and jobs back from them, and drops notifications nothing claimed
/// in time. Returns whether it logged any. An ended snooze is cleared, so
/// it's only announced once.
pub async fn sweep(pool: &SqlitePool, now: DateTime<Utc>) -> sqlx::Result<bool> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let mut logged = false;
    let groups: Vec<i64> = sqlx::query_scalar(
        "UPDATE groups SET snoozed_until = NULL WHERE snoozed_until <= ?1 RETURNING id",
    )
    .bind(now.timestamp_millis())
    .fetch_all(&mut *tx)
    .await?;
    for group in groups {
        let notifying: Option<(String, String, String)> = sqlx::query_as(
            "SELECT m.context_id, i.source_id, i.item_id
             FROM group_members m
             JOIN source_contexts sc ON sc.context_id = m.context_id
             JOIN sources s ON s.id = sc.source_id
             JOIN items i ON i.source_id = s.id AND i.url = m.url
             WHERE m.group_id = ?1 AND s.notify
             ORDER BY i.source_id, i.item_id LIMIT 1",
        )
        .bind(group)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some((context, source_id, item_id)) = &notifying {
            let happened = Happened::GroupBack {
                context,
                source_id,
                item_id,
            };
            log(&mut tx, happened, now).await?;
            logged = true;
        }
    }

    let jobs: Vec<(String, String)> = sqlx::query_as(
        "SELECT j.source_id, j.job_id FROM jobs j JOIN sources s ON s.id = j.source_id
         WHERE j.snoozed_until <= ?1 AND NOT j.hidden AND s.notify
           AND j.status IS NOT j.notified_status",
    )
    .bind(now.timestamp_millis())
    .fetch_all(&mut *tx)
    .await?;
    for (source_id, job_id) in &jobs {
        log(&mut tx, Happened::JobStatus { source_id, job_id }, now).await?;
        logged = true;
    }
    sqlx::query(
        "UPDATE jobs SET snoozed_until = NULL, notified_status = status
         WHERE snoozed_until <= ?1",
    )
    .bind(now.timestamp_millis())
    .execute(&mut *tx)
    .await?;

    sqlx::query("DELETE FROM notifications WHERE created <= ?1")
        .bind((now - KEEP).timestamp_millis())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(logged)
}

/// Starts sweeping (see [`sweep`]) in the background, until the handle
/// returned is aborted.
pub(crate) fn spawn(pool: SqlitePool, events: Events) -> AbortHandle {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(SWEEP_INTERVAL);
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            match sweep(&pool, Utc::now()).await {
                Ok(true) => {
                    let _ = events.send(Event::NotificationsWaiting);
                }
                Ok(false) => {}
                Err(error) => warn!(%error, "failed to look for snoozes that ran out"),
            }
        }
    })
    .abort_handle()
}
