//! Jobs the user is waiting on (e.g. CI runs), stored per source with the
//! user's state for them.
//!
//! Each successful fetch updates its source's jobs, keeping the user's state,
//! and deletes those it no longer returns, state and all; a failed one keeps
//! them. Finished jobs whose [`keep_finished`](SourceJob::keep_finished) has
//! passed are deleted too, at the first successful fetch after, though the
//! source still returns them. Jobs aren't items: they aren't grouped and have no dates. While a
//! job is in progress and not hidden, the items referring to what it refers
//! to are left out of the dashboard's list (see [`suppressing_references`]).

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{FromRow, SqlitePool};

use crate::db;
use crate::notifications::{self, Happened};
use crate::sources::references::{Described, Reference};
use crate::sources::{JobStatus, SourceJob};

/// A stored job, with the source it came from and the user's state.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Job {
    pub source_id: String,
    /// `finished` is when it ended as stored (see [`replace_jobs`]).
    #[serde(flatten)]
    pub job: SourceJob,
    /// The job's references, described for the API.
    pub references: Vec<Described>,
    /// Whether the user snoozed it: until `snoozed_until`, or with none until
    /// its status changes.
    pub snoozed: bool,
    pub snoozed_until: Option<DateTime<Utc>>,
}

/// How long the user snoozes a job for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Snooze {
    Until(DateTime<Utc>),
    /// Until a fetch brings a different status.
    UntilStatusChanges,
}

fn to_ms(time: DateTime<Utc>) -> i64 {
    time.timestamp_millis()
}

fn from_ms(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(ms).unwrap_or_default()
}

#[derive(FromRow)]
struct JobRow {
    source_id: String,
    job_id: String,
    name: String,
    url: String,
    icon: Option<String>,
    status: String,
    started: i64,
    finished: Option<i64>,
    refs: String,
    snoozed_until: Option<i64>,
    snoozed_status: Option<String>,
}

/// What [`replace_jobs`] needs of a stored job.
#[derive(FromRow)]
struct StoredJob {
    job_id: String,
    status: String,
    finished: Option<i64>,
    hidden: bool,
    snoozed_until: Option<i64>,
    snoozed_status: Option<String>,
    notified_status: Option<String>,
}

/// The latest time a job can have finished at to be deleted at `now` for its
/// [`keep_finished`](SourceJob::keep_finished) having passed. None if it's in
/// progress or kept for as long as it's returned.
fn expired_by(job: &SourceJob, now: DateTime<Utc>) -> Option<i64> {
    match job.status {
        JobStatus::InProgress => None,
        _ => job.keep_finished.map(|keep| to_ms(now - keep)),
    }
}

/// Stores a fetch's jobs for a source: updating those already stored,
/// keeping the user's state for them, and deleting those not fetched.
///
/// A job's stored `finished` is none while it's in progress, else the
/// source's if it gave one, else what was stored, else `now` if it was
/// stored in progress (it was seen finishing), else (first seen finished) its
/// start. A job kept for a limited time after that
/// ([`keep_finished`](SourceJob::keep_finished)) that has passed is treated
/// as if it wasn't fetched. A source that still returns it doesn't bring it
/// back: it's then first seen finished, and its start is longer ago still.
///
/// A snooze until the status changes ends when the status differs
/// from the one it was snoozed in.
///
/// If the source notifies, and unless `quiet` or it's been made quiet since
/// that was read, jobs whose status isn't what
/// the user was last told (new ones included) are logged to notify them of,
/// except hidden and snoozed ones. The status counts as told either way,
/// except for snoozed jobs, whose snooze ending compares it, so turning
/// notifications on doesn't bring up the past.
pub async fn replace_jobs(
    pool: &SqlitePool,
    source_id: &str,
    jobs: &[SourceJob],
    quiet: bool,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let notify: bool =
        sqlx::query_scalar("SELECT notify AND NOT notify_quiet FROM sources WHERE id = ?1")
            .bind(source_id)
            .fetch_one(&mut *tx)
            .await?;
    let stored: Vec<StoredJob> = sqlx::query_as(
        "SELECT job_id, status, finished, hidden, snoozed_until, snoozed_status, notified_status
         FROM jobs WHERE source_id = ?1",
    )
    .bind(source_id)
    .fetch_all(&mut *tx)
    .await?;
    let stored: HashMap<String, StoredJob> = stored
        .into_iter()
        .map(|job| (job.job_id.clone(), job))
        .collect();

    let in_progress = JobStatus::InProgress.as_str();
    // Each job to store and when it finished.
    let jobs: Vec<(&SourceJob, Option<i64>)> = jobs
        .iter()
        .map(|job| {
            let finished = if job.status == JobStatus::InProgress {
                None
            } else if let Some(finished) = job.finished {
                Some(to_ms(finished))
            } else {
                match stored.get(&job.id) {
                    Some(StoredJob {
                        status,
                        finished: Some(finished),
                        ..
                    }) if status != in_progress => Some(*finished),
                    Some(StoredJob { status, .. }) if status == in_progress => Some(to_ms(now)),
                    _ => Some(to_ms(job.started)),
                }
            };
            (job, finished)
        })
        .filter(|(job, finished)| {
            !finished
                .zip(expired_by(job, now))
                .is_some_and(|(finished, expired)| finished <= expired)
        })
        .collect();

    let ids: Vec<&str> = jobs.iter().map(|(job, _)| job.id.as_str()).collect();
    sqlx::query(
        "DELETE FROM jobs
         WHERE source_id = ?1 AND job_id NOT IN (SELECT value FROM json_each(?2))",
    )
    .bind(source_id)
    .bind(serde_json::to_string(&ids).expect("ids serialize"))
    .execute(&mut *tx)
    .await?;

    for (job, finished) in jobs {
        let previous = stored.get(&job.id);
        let snoozed_status = previous
            .and_then(|previous| previous.snoozed_status.as_deref())
            .filter(|status| *status == job.status.as_str());
        let snoozed = snoozed_status.is_some()
            || previous
                .and_then(|previous| previous.snoozed_until)
                .is_some_and(|until| until > to_ms(now));
        let told = previous.and_then(|previous| previous.notified_status.as_deref());
        let notified_status = if snoozed {
            told
        } else {
            Some(job.status.as_str())
        };
        sqlx::query(
            r#"
            INSERT INTO jobs
                (source_id, job_id, name, url, icon, status, started, finished, refs, snoozed_status,
                 notified_status)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
            ON CONFLICT (source_id, job_id) DO UPDATE SET
                name = excluded.name,
                url = excluded.url,
                icon = excluded.icon,
                status = excluded.status,
                started = excluded.started,
                finished = excluded.finished,
                refs = excluded.refs,
                snoozed_status = excluded.snoozed_status,
                notified_status = excluded.notified_status
            "#,
        )
        .bind(source_id)
        .bind(&job.id)
        .bind(&job.name)
        .bind(&job.url)
        .bind(&job.icon)
        .bind(job.status.as_str())
        .bind(to_ms(job.started))
        .bind(finished)
        .bind(serde_json::to_string(&job.references).expect("references serialize"))
        .bind(snoozed_status)
        .bind(notified_status)
        .execute(&mut *tx)
        .await?;
        let hidden = previous.is_some_and(|previous| previous.hidden);
        if notify && !quiet && !hidden && notified_status != told {
            let happened = Happened::JobStatus {
                source_id,
                job_id: &job.id,
            };
            notifications::log(&mut tx, happened, now).await?;
        }
    }
    tx.commit().await
}

/// Deletes a source's stored jobs that finished longer ago than their
/// [`keep_finished`](SourceJob::keep_finished), returning whether there were
/// any. `jobs` are those last stored: this is for a fetch that returns them
/// unchanged, which [`replace_jobs`] isn't called for.
pub async fn prune_finished(
    pool: &SqlitePool,
    source_id: &str,
    jobs: &[SourceJob],
    now: DateTime<Utc>,
) -> sqlx::Result<bool> {
    let mut pruned = false;
    for job in jobs {
        let Some(expired) = expired_by(job, now) else {
            continue;
        };
        let deleted =
            sqlx::query("DELETE FROM jobs WHERE source_id = ?1 AND job_id = ?2 AND finished <= ?3")
                .bind(source_id)
                .bind(&job.id)
                .bind(expired)
                .execute(pool)
                .await?;
        pruned |= deleted.rows_affected() > 0;
    }
    Ok(pruned)
}

/// Whether a source has a job stored.
pub async fn has_job(pool: &SqlitePool, source_id: &str, job_id: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM jobs WHERE source_id = ?1 AND job_id = ?2)")
        .bind(source_id)
        .bind(job_id)
        .fetch_one(pool)
        .await
}

/// Snoozes a job, replacing any snooze it had.
pub async fn snooze(
    pool: &SqlitePool,
    source_id: &str,
    job_id: &str,
    snooze: Snooze,
) -> sqlx::Result<()> {
    let query = match snooze {
        Snooze::Until(until) => sqlx::query(
            "UPDATE jobs SET snoozed_until = ?3, snoozed_status = NULL
             WHERE source_id = ?1 AND job_id = ?2",
        )
        .bind(source_id)
        .bind(job_id)
        .bind(to_ms(until)),
        Snooze::UntilStatusChanges => sqlx::query(
            "UPDATE jobs SET snoozed_until = NULL, snoozed_status = status
             WHERE source_id = ?1 AND job_id = ?2",
        )
        .bind(source_id)
        .bind(job_id),
    };
    query.execute(pool).await?;
    Ok(())
}

/// Ends a job's snooze. The user did it, so they've seen its status.
pub async fn unsnooze(pool: &SqlitePool, source_id: &str, job_id: &str) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE jobs SET snoozed_until = NULL, snoozed_status = NULL, notified_status = status
         WHERE source_id = ?1 AND job_id = ?2",
    )
    .bind(source_id)
    .bind(job_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Hides a job for good: it's never listed again, nor hides any items.
pub async fn hide(pool: &SqlitePool, source_id: &str, job_id: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE jobs SET hidden = 1 WHERE source_id = ?1 AND job_id = ?2")
        .bind(source_id)
        .bind(job_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// The jobs of the given sources that aren't hidden, finished or not, most
/// recently started first, with their references described as items' are
/// (without link labels). `now` decides which snoozes have ended.
pub async fn list_jobs(
    pool: &SqlitePool,
    source_ids: &[&str],
    now: DateTime<Utc>,
) -> sqlx::Result<Vec<Job>> {
    let ids = serde_json::to_string(source_ids).expect("ids serialize");
    let rows: Vec<JobRow> = sqlx::query_as(
        r#"
        SELECT source_id, job_id, name, url, icon, status, started, finished, refs, snoozed_until,
               snoozed_status
        FROM jobs
        WHERE source_id IN (SELECT value FROM json_each(?1))
          AND NOT hidden
        ORDER BY started DESC, source_id, job_id
        "#,
    )
    .bind(ids)
    .fetch_all(pool)
    .await?;
    let jobs: Vec<SourceJob> = rows
        .iter()
        .map(|row| SourceJob {
            id: row.job_id.clone(),
            name: row.name.clone(),
            url: row.url.clone(),
            icon: row.icon.clone(),
            status: JobStatus::parse(&row.status).unwrap_or(JobStatus::Complete),
            started: from_ms(row.started),
            finished: row.finished.map(from_ms),
            // Only for storing them.
            keep_finished: None,
            references: serde_json::from_str(&row.refs).unwrap_or_default(),
        })
        .collect();
    let files = db::referenced_drive_files(pool, jobs.iter().flat_map(|j| &j.references)).await?;
    Ok(rows
        .into_iter()
        .zip(jobs)
        .map(|(row, job)| {
            let snoozed_until = row.snoozed_until.map(from_ms).filter(|until| *until > now);
            Job {
                source_id: row.source_id,
                references: job
                    .references
                    .iter()
                    .map(|reference| db::describe(reference.clone(), &files, None))
                    .collect(),
                job,
                snoozed: snoozed_until.is_some() || row.snoozed_status.is_some(),
                snoozed_until,
            }
        })
        .collect())
}

/// The keys (see [`Reference::key`]) of the references of the given
/// sources' jobs that are in progress and not hidden (snoozed or not): items
/// referring to any of the same things are left out of the dashboard's list.
pub async fn suppressing_references(
    pool: &SqlitePool,
    source_ids: &[&str],
) -> sqlx::Result<HashSet<String>> {
    let ids = serde_json::to_string(source_ids).expect("ids serialize");
    let refs: Vec<String> = sqlx::query_scalar(
        "SELECT refs FROM jobs
         WHERE source_id IN (SELECT value FROM json_each(?1))
           AND status = 'in_progress' AND NOT hidden",
    )
    .bind(ids)
    .fetch_all(pool)
    .await?;
    Ok(refs
        .iter()
        .flat_map(|refs| serde_json::from_str::<Vec<Reference>>(refs).unwrap_or_default())
        .map(|reference| reference.key())
        .collect())
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone};

    use super::*;
    use crate::db::connect_in_memory;
    use crate::sources::references::bugzilla;

    fn time(hour: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 5, 0, 0, 0).unwrap() + Duration::hours(hour)
    }

    fn job(id: &str, status: JobStatus, finished: Option<i64>) -> SourceJob {
        SourceJob {
            id: id.to_string(),
            name: format!("Job {id}"),
            url: format!("https://ci.example/{id}"),
            icon: None,
            status,
            started: time(0),
            finished: finished.map(time),
            keep_finished: None,
            references: vec![bugzilla(1)],
        }
    }

    /// A database with the source "s", which jobs must belong to.
    async fn pool() -> SqlitePool {
        let pool = connect_in_memory().await.unwrap();
        sqlx::query("INSERT INTO contexts (id, name, position) VALUES ('c', 'C', 0)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO sources (id, type, name) VALUES ('s', 's', 's')")
            .execute(&pool)
            .await
            .unwrap();
        pool
    }

    async fn finished(pool: &SqlitePool, id: &str) -> Option<DateTime<Utc>> {
        let ms: Option<i64> = sqlx::query_scalar("SELECT finished FROM jobs WHERE job_id = ?1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap();
        ms.map(from_ms)
    }

    #[tokio::test]
    async fn works_out_when_jobs_finished() {
        let pool = pool().await;
        replace_jobs(
            &pool,
            "s",
            &[
                job("running", JobStatus::InProgress, None),
                job("given", JobStatus::Failed, Some(2)),
                job("seen-finished", JobStatus::Complete, None),
            ],
            false,
            time(3),
        )
        .await
        .unwrap();
        assert_eq!(finished(&pool, "running").await, None);
        assert_eq!(finished(&pool, "given").await, Some(time(2)));
        // First seen finished: its start.
        assert_eq!(finished(&pool, "seen-finished").await, Some(time(0)));

        replace_jobs(
            &pool,
            "s",
            &[
                job("running", JobStatus::Complete, None),
                job("given", JobStatus::Failed, None),
                job("seen-finished", JobStatus::Complete, None),
            ],
            false,
            time(5),
        )
        .await
        .unwrap();
        // Seen finishing: when.
        assert_eq!(finished(&pool, "running").await, Some(time(5)));
        // What was stored is kept.
        assert_eq!(finished(&pool, "given").await, Some(time(2)));
        assert_eq!(finished(&pool, "seen-finished").await, Some(time(0)));

        replace_jobs(
            &pool,
            "s",
            &[job("running", JobStatus::Complete, None)],
            false,
            time(7),
        )
        .await
        .unwrap();
        assert_eq!(finished(&pool, "running").await, Some(time(5)));
        assert!(!has_job(&pool, "s", "given").await.unwrap());
    }

    /// A job without a finish time from its source, kept for a day after.
    fn kept_a_day(id: &str, status: JobStatus) -> SourceJob {
        SourceJob {
            keep_finished: Some(Duration::days(1)),
            ..job(id, status, None)
        }
    }

    async fn stored_ids(pool: &SqlitePool) -> Vec<String> {
        sqlx::query_scalar("SELECT job_id FROM jobs ORDER BY job_id")
            .fetch_all(pool)
            .await
            .unwrap()
    }

    /// The ids of the jobs logged to notify of, clearing the log.
    async fn logged(pool: &SqlitePool) -> Vec<String> {
        sqlx::query_scalar("DELETE FROM notifications RETURNING thing_id")
            .fetch_all(pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn finished_jobs_go_once_kept_long_enough() {
        let pool = pool().await;
        sqlx::query("UPDATE sources SET notify = 1, notify_quiet = 0")
            .execute(&pool)
            .await
            .unwrap();
        let store = async |status, hour| {
            let jobs = [kept_a_day("day", status), job("always", status, None)];
            replace_jobs(&pool, "s", &jobs, false, time(hour))
                .await
                .unwrap();
            (stored_ids(&pool).await, logged(&pool).await.len())
        };
        let both = vec!["always".to_string(), "day".to_string()];
        // However long it runs for.
        assert_eq!(store(JobStatus::InProgress, 0).await, (both.clone(), 2));
        assert_eq!(store(JobStatus::InProgress, 50).await, (both.clone(), 0));
        // Seen finishing at 60.
        assert_eq!(store(JobStatus::Complete, 60).await, (both.clone(), 2));
        assert_eq!(store(JobStatus::Complete, 83).await, (both, 0));
        let always = vec!["always".to_string()];
        assert_eq!(store(JobStatus::Complete, 84).await, (always.clone(), 0));
        // Still returned, but not brought back.
        assert_eq!(store(JobStatus::Complete, 85).await, (always, 0));
    }

    #[tokio::test]
    async fn a_source_made_quiet_meanwhile_logs_nothing() {
        let pool = pool().await;
        sqlx::query("UPDATE sources SET notify = 1, notify_quiet = 1")
            .execute(&pool)
            .await
            .unwrap();
        let jobs = [job("j", JobStatus::Failed, None)];
        replace_jobs(&pool, "s", &jobs, false, time(1))
            .await
            .unwrap();
        assert_eq!(stored_ids(&pool).await, ["j"]);
        assert!(logged(&pool).await.is_empty());
    }

    #[tokio::test]
    async fn jobs_first_seen_finished_are_kept_from_their_start() {
        let pool = pool().await;
        sqlx::query("UPDATE sources SET notify = 1, notify_quiet = 0")
            .execute(&pool)
            .await
            .unwrap();
        let old = kept_a_day("old", JobStatus::Complete);
        let recent = SourceJob {
            started: time(20),
            ..kept_a_day("recent", JobStatus::Complete)
        };
        replace_jobs(&pool, "s", &[old, recent], false, time(30))
            .await
            .unwrap();
        assert_eq!(stored_ids(&pool).await, ["recent"]);
        assert_eq!(logged(&pool).await, ["recent"]);
    }

    #[tokio::test]
    async fn lists_jobs_however_long_ago_they_finished() {
        let pool = pool().await;
        replace_jobs(
            &pool,
            "s",
            &[
                job("running", JobStatus::InProgress, None),
                job("recent", JobStatus::Complete, Some(10)),
                job("old", JobStatus::Complete, Some(1)),
            ],
            false,
            time(12),
        )
        .await
        .unwrap();
        hide(&pool, "s", "recent").await.unwrap();
        let listed: Vec<String> = list_jobs(&pool, &["s"], time(24 * 30))
            .await
            .unwrap()
            .into_iter()
            .map(|job| job.job.id)
            .collect();
        // All started together, so in id order.
        assert_eq!(listed, ["old", "running"]);
        assert!(
            list_jobs(&pool, &["other"], time(24))
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn snoozes_until_the_status_changes() {
        let pool = pool().await;
        let fetch = |status| {
            let pool = pool.clone();
            async move {
                replace_jobs(&pool, "s", &[job("j", status, None)], false, time(1))
                    .await
                    .unwrap()
            }
        };
        let snoozed = || {
            let pool = pool.clone();
            async move { list_jobs(&pool, &["s"], time(2)).await.unwrap()[0].snoozed }
        };
        fetch(JobStatus::InProgress).await;
        snooze(&pool, "s", "j", Snooze::UntilStatusChanges)
            .await
            .unwrap();
        fetch(JobStatus::InProgress).await;
        assert!(snoozed().await);
        fetch(JobStatus::Failed).await;
        assert!(!snoozed().await);
    }
}
