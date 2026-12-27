//! Periodic polling of sources.
//!
//! Each running source gets its own task which fetches immediately on start,
//! storing the items, events and jobs it returns,
//! then waits for the source's `interval` (while the dashboard is active) or
//! `idle_interval` (while idle) before fetching again. A fetch can be forced
//! at any time through the source's [`SourceHandle`], or asked for only if
//! the last one is stale: older than half of `interval`. Asking while the
//! dashboard is active, when the last fetch isn't stale, brings the next
//! fetch forward to `interval` after the last, so a source waiting out
//! `idle_interval` catches up when the dashboard becomes active.
//! [`SourceHandle::stop`] stops the task straight away, even in the middle of
//! a fetch, so a source that was removed or replaced stores nothing more.
//! Dropping every handle also stops it, once any fetch in progress is done,
//! without storing that fetch. A fetch that takes longer than `fetch_timeout`
//! fails, so a request that never finishes doesn't stop the polling, and a
//! panic while fetching or storing counts as a failed fetch.
//!
//! The task remembers what it last stored. A successful fetch returning the
//! same items, events, jobs and default due dates, after a fetch that
//! succeeded, only records the success (which also ends the source's quiet,
//! see [`Quiet`]): nothing is stored, regrouped or broadcast. (So a job's
//! status change, which makes the fetch differ, is always stored.)
//! The memory isn't kept across restarts of the task, so the first fetch
//! after starting, or after a source is edited, always stores. Every
//! successful fetch, changed or not, drops the source's hidden events that
//! are over ([`agenda::prune_hidden`]), and one that isn't stored drops its
//! finished jobs that have been kept long enough ([`jobs::prune_finished`]),
//! as storing does; it broadcasts if either dropped any.

use std::collections::HashSet;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use chrono_tz::Tz;
use futures::FutureExt as _;
use sqlx::SqlitePool;
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;
use tokio::time::Instant;
use tracing::{debug, error, warn};

use crate::activity::Activity;
use crate::drive::Drive;
use crate::due::DefaultDue;
use crate::events::{Event, Events};
use crate::notifications::{self, Quiet};
use crate::short_links::ShortLinks;
use crate::sources::{Source, SourceEntry, SourceEvent, SourceItem, SourceJob};
use crate::{agenda, db, jobs};

struct Request {
    /// Told when the fetch is done, or straight away if none is needed.
    done: Option<oneshot::Sender<()>>,
    /// Only fetch if the last fetch is stale.
    if_stale: bool,
}

/// Allows refreshing and stopping a running source.
#[derive(Clone)]
pub struct SourceHandle {
    tx: mpsc::UnboundedSender<Request>,
    task: AbortHandle,
    /// Ids of items created from the dashboard that haven't been stored yet.
    created: Arc<Mutex<HashSet<String>>>,
}

impl SourceHandle {
    /// Says an item was created from the dashboard, so the fetch that brings
    /// it doesn't notify the user of it. Call it before asking for that
    /// fetch.
    pub fn created(&self, item_id: String) {
        self.created.lock().unwrap().insert(item_id);
    }

    /// Stops the task at once, abandoning a fetch in progress (and so
    /// storing nothing more). Requests waiting for a fetch return.
    pub fn stop(&self) {
        self.task.abort();
    }

    /// Requests a fetch without waiting for it.
    pub fn wake(&self) {
        self.send(false);
    }

    /// Requests a fetch, if the last one is stale, without waiting for it.
    pub fn wake_if_stale(&self) {
        self.send(true);
    }

    fn send(&self, if_stale: bool) {
        let _ = self.tx.send(Request {
            done: None,
            if_stale,
        });
    }

    /// Requests a fetch and waits for it to complete.
    pub async fn refresh(&self) {
        self.request(false).await;
    }

    /// Requests a fetch if the last one is stale, waiting for it to
    /// complete.
    pub async fn refresh_if_stale(&self) {
        self.request(true).await;
    }

    async fn request(&self, if_stale: bool) {
        let (tx, rx) = oneshot::channel();
        let request = Request {
            done: Some(tx),
            if_stale,
        };
        if self.tx.send(request).is_ok() {
            let _ = rx.await;
        }
    }
}

pub struct Schedule {
    pub source_id: String,
    pub interval: Duration,
    pub idle_interval: Duration,
    /// How long fetching may take, with the links' and Drive files'
    /// lookups, before it counts as failed.
    pub fetch_timeout: Duration,
    /// Given to items without a due date.
    pub default_due: Option<DefaultDue>,
    /// The time zone whose dates default due dates count from.
    pub timezone: Tz,
}

/// Spawns the polling task for a source. Links to shorteners in its items'
/// and events' references are resolved before they're stored, and with
/// `drive`, the Drive files they refer to are looked up.
pub fn spawn(
    schedule: Schedule,
    source: Arc<dyn Source>,
    pool: SqlitePool,
    events: Events,
    activity: Arc<Activity>,
    drive: Option<Arc<Drive>>,
    short_links: Arc<ShortLinks>,
) -> SourceHandle {
    let (tx, mut rx) = mpsc::unbounded_channel::<Request>();
    let created = Arc::new(Mutex::new(HashSet::new()));

    let task_created = created.clone();
    let task = tokio::spawn(async move {
        let id = schedule.source_id.as_str();
        let stale_after = schedule.interval / 2;
        let mut waiters = Vec::new();
        // What was last stored, and whether the last fetch succeeded.
        let mut stored: Option<Fetched> = None;
        let mut succeeded = false;
        'poll: loop {
            // Coalesce any requests that arrived while waiting.
            while let Ok(request) = rx.try_recv() {
                waiters.extend(request.done);
            }

            // A panic anywhere in a poll is recorded as a failed fetch, so it
            // doesn't stop the source polling.
            let poll = async {
                let fetching = async {
                    let mut result = fetch(id, source.as_ref()).await;
                    // First, as links may lead to Drive files.
                    if let Ok((items, agenda_events, _, _)) = &mut result {
                        let lists = items
                            .iter_mut()
                            .map(|item| &mut item.references)
                            .chain(agenda_events.iter_mut().map(|event| &mut event.references))
                            .collect();
                        short_links.resolve(lists, Utc::now()).await;
                    }
                    if let (Ok((items, agenda_events, _, _)), Some(drive)) = (&result, &drive) {
                        let references = items
                            .iter()
                            .flat_map(|item| &item.references)
                            .chain(agenda_events.iter().flat_map(|event| &event.references))
                            .collect();
                        drive
                            .look_up(references, source.google_account(), Utc::now())
                            .await;
                    }
                    result
                };
                // A request that never finishes mustn't stop the source polling.
                let mut result = tokio::time::timeout(schedule.fetch_timeout, fetching)
                    .await
                    .unwrap_or_else(|_| {
                        warn!(source = id, "fetch timed out");
                        Err(format!(
                            "Fetching didn't finish within {}",
                            humantime_serde::re::humantime::format_duration(schedule.fetch_timeout)
                        ))
                    });
                let mut defaulted = HashSet::new();
                if let (Ok((items, _, _, _)), Some(default_due)) =
                    (&mut result, schedule.default_due)
                {
                    defaulted = apply_default_due(items, default_due, schedule.timezone);
                }
                // Every handle was dropped (with the workspace) while
                // fetching; don't store the results.
                if rx.is_closed() {
                    return true;
                }
                match result {
                    Ok((items, agenda_events, jobs, warning)) => {
                        // Even when nothing changed, as one-off events end
                        // with time alone.
                        let pruned = agenda::prune_hidden(
                            &pool,
                            id,
                            source.as_ref(),
                            &agenda_events,
                            schedule.timezone,
                            Utc::now(),
                        )
                        .await
                        .unwrap_or_else(|error| {
                            warn!(source = id, %error, "failed to drop hidden events that are over");
                            false
                        });
                        let fetched = (items, agenda_events, jobs, defaulted, warning);
                        if succeeded && stored.as_ref() == Some(&fetched) {
                            debug!(source = id, "unchanged");
                            let warning = fetched.4.as_deref();
                            if let Err(error) =
                                db::record_success(&pool, id, warning, Utc::now()).await
                            {
                                warn!(source = id, %error, "failed to record fetch");
                            }
                            let jobs_pruned =
                                jobs::prune_finished(&pool, id, &fetched.2, Utc::now())
                                    .await
                                    .unwrap_or_else(|error| {
                                        warn!(source = id, %error, "failed to drop finished jobs");
                                        false
                                    });
                            if pruned || jobs_pruned {
                                let _ = events.send(Event::SourceUpdated {
                                    source_id: id.to_string(),
                                });
                            }
                        } else if store(id, &fetched, &task_created, &pool, &events).await {
                            stored = Some(fetched);
                        } else {
                            // Try again next time.
                            stored = None;
                        }
                        succeeded = true;
                    }
                    Err(error) => {
                        // The stored items are kept, but the next success
                        // stores again to clear the error.
                        if let Err(error) = db::record_failure(&pool, id, &error, Utc::now()).await
                        {
                            warn!(source = id, %error, "failed to record fetch failure");
                        }
                        let _ = events.send(Event::SourceUpdated {
                            source_id: id.to_string(),
                        });
                        succeeded = false;
                    }
                }
                false
            };
            match AssertUnwindSafe(poll).catch_unwind().await {
                // Every handle was dropped while fetching.
                Ok(true) => break,
                Ok(false) => {}
                Err(panic) => {
                    if rx.is_closed() {
                        break;
                    }
                    let detail = panic
                        .downcast_ref::<&str>()
                        .copied()
                        .or_else(|| panic.downcast_ref::<String>().map(String::as_str));
                    error!(source = id, panic = detail, "fetch panicked");
                    let message = match detail {
                        Some(detail) => format!("The source hit an internal error: {detail}"),
                        None => "The source hit an internal error".to_string(),
                    };
                    if let Err(error) = db::record_failure(&pool, id, &message, Utc::now()).await {
                        warn!(source = id, %error, "failed to record fetch failure");
                    }
                    let _ = events.send(Event::SourceUpdated {
                        source_id: id.to_string(),
                    });
                    succeeded = false;
                }
            }
            for waiter in waiters.drain(..) {
                let _ = waiter.send(());
            }
            let fetched = Instant::now();

            let wait = if activity.is_active() {
                schedule.interval
            } else {
                schedule.idle_interval
            };
            let sleep = tokio::time::sleep_until(fetched + wait);
            tokio::pin!(sleep);
            loop {
                tokio::select! {
                    _ = &mut sleep => break,
                    request = rx.recv() => match request {
                        // The last fetch is recent enough; keep waiting.
                        Some(Request { done, if_stale: true })
                            if fetched.elapsed() < stale_after =>
                        {
                            if let Some(done) = done {
                                let _ = done.send(());
                            }
                            // The dashboard may have become active since the
                            // fetch (its first ping asks for one like this),
                            // so the next one is due sooner.
                            if activity.is_active() {
                                sleep.as_mut().reset(fetched + schedule.interval);
                            }
                        }
                        Some(request) => {
                            waiters.extend(request.done);
                            break;
                        }
                        None => break 'poll,
                    },
                }
            }
        }
        debug!(source = id, "stopped");
    });

    SourceHandle {
        tx,
        task: task.abort_handle(),
        created,
    }
}

/// Gives items without a due date one counted from the date (in `timezone`)
/// of the time `default_due` says, returning the ids of those items. They're
/// never written to the source: writing is a change, so one counted from the
/// last change would move each time it was written, and be written again.
fn apply_default_due(
    items: &mut [SourceItem],
    default_due: DefaultDue,
    timezone: Tz,
) -> HashSet<String> {
    let mut defaulted = HashSet::new();
    for item in items {
        if item.due.is_none() {
            item.due = default_due.due(item, timezone);
            if item.due.is_some() {
                defaulted.insert(item.id.clone());
            }
        }
    }
    defaulted
}

/// Fetches a source's items, events and jobs, and its warnings joined into
/// one.
async fn fetch(
    id: &str,
    source: &dyn Source,
) -> Result<
    (
        Vec<SourceItem>,
        Vec<SourceEvent>,
        Vec<SourceJob>,
        Option<String>,
    ),
    String,
> {
    debug!(source = id, "fetching");
    let entries = source.fetch().await.map_err(|error| {
        warn!(source = id, %error, "fetch failed");
        error.to_string()
    })?;
    let mut items = Vec::new();
    let mut events = Vec::new();
    let mut jobs = Vec::new();
    let mut warnings = Vec::new();
    for entry in entries {
        match entry {
            SourceEntry::Item(item) => items.push(item),
            SourceEntry::Event(event) => events.push(event),
            SourceEntry::Job(job) => jobs.push(job),
            SourceEntry::Warning(warning) => warnings.push(warning),
        }
    }
    let warning = (!warnings.is_empty()).then(|| warnings.join("\n"));
    Ok((items, events, jobs, warning))
}

/// A successful fetch's items, events and jobs, the ids of the items given
/// default due dates, and its warnings. A change in the warnings alone is
/// stored and announced like any other.
type Fetched = (
    Vec<SourceItem>,
    Vec<SourceEvent>,
    Vec<SourceJob>,
    HashSet<String>,
    Option<String>,
);

/// Stores a successful fetch's results and announces them, returning
/// whether they were stored. `created` holds the ids of items created from
/// the dashboard, which are forgotten once stored.
async fn store(
    id: &str,
    fetched: &Fetched,
    created: &Mutex<HashSet<String>>,
    pool: &SqlitePool,
    events: &Events,
) -> bool {
    let (items, agenda_events, fetched_jobs, defaulted, warning) = fetched;
    debug!(
        source = id,
        items = items.len(),
        events = agenda_events.len(),
        jobs = fetched_jobs.len(),
        "fetched"
    );
    let now = Utc::now();
    let stored = async {
        // Read once, so it's the same for the jobs and the items, and a save
        // or a claim meanwhile keeps its own quiet for the next store. Each
        // also looks for one meanwhile, to log nothing then.
        let quiet = Quiet {
            all: notifications::is_quiet(pool, id).await?,
            items: created.lock().unwrap().clone(),
        };
        agenda::replace_events(pool, id, agenda_events).await?;
        jobs::replace_jobs(pool, id, fetched_jobs, quiet.all, now).await?;
        db::replace_items(pool, id, items, defaulted, warning.as_deref(), &quiet, now).await
    }
    .await;
    if stored.is_ok() {
        let mut created = created.lock().unwrap();
        for item in items {
            created.remove(&item.id);
        }
    }
    if let Err(error) = &stored {
        warn!(source = id, %error, "failed to store fetch result");
        let message = format!("Couldn't store the fetched results: {error}");
        if let Err(error) = db::record_failure(pool, id, &message, now).await {
            warn!(source = id, %error, "failed to record store failure");
        }
    }
    let _ = events.send(Event::SourceUpdated {
        source_id: id.to_string(),
    });
    notifications::announce(pool, events).await;
    stored.is_ok()
}
