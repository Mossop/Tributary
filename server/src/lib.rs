//! Tributary: unified task dashboard server.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use chrono::Utc;
use sqlx::SqlitePool;
use tokio::sync::watch;
use tokio::task::AbortHandle;
use tracing::warn;

use crate::accounts::Accounts;
use crate::activity::Activity;
use crate::config::Config;
use crate::drive::Drive;
use crate::events::Events;
use crate::google::GoogleClient;
use crate::scheduler::{Schedule, SourceHandle};
use crate::settings::SourceRecord;
use crate::short_links::ShortLinks;
use crate::sources::{Capabilities, Registry, Source, SourceContext};

pub mod accounts;
pub mod activity;
mod agenda;
pub mod api;
pub mod config;
pub mod db;
pub mod drive;
pub mod due;
pub mod events;
pub mod google;
pub mod groups;
mod jobs;
pub mod mcp;
pub mod notifications;
pub mod scheduler;
pub mod settings;
pub mod short_links;
pub mod sources;
pub mod summaries;

/// A source that is being polled.
#[derive(Clone)]
pub struct RunningSource {
    pub icon: String,
    pub source: Arc<dyn Source>,
    pub handle: SourceHandle,
}

/// Everything the API needs: configuration, storage, the available source
/// types and the running sources.
///
/// There is currently a single workspace. When user accounts are added each
/// user would get their own.
pub struct Workspace {
    pub config: Config,
    pub pool: SqlitePool,
    pub events: Events,
    pub activity: Arc<Activity>,
    pub registry: Registry,
    pub accounts: Arc<Accounts>,
    /// Looks up Drive files items refer to, if Google is configured.
    drive: Option<Arc<Drive>>,
    /// Resolves links to link shorteners in items' references.
    short_links: Arc<ShortLinks>,
    running: Mutex<HashMap<String, RunningSource>>,
    /// Set to true when the server is shutting down.
    shutdown: watch::Sender<bool>,
    /// The task writing summaries, if they're configured.
    summaries: Option<AbortHandle>,
    /// The task noticing snoozes running out.
    notifications: AbortHandle,
}

impl Drop for Workspace {
    /// Stops writing summaries and noticing snoozes running out. A summaries
    /// pass under way would otherwise carry on writing to the database after
    /// the workspace has gone, over what another started on the same
    /// database has stored since.
    fn drop(&mut self) {
        self.notifications.abort();
        if let Some(summaries) = &self.summaries {
            summaries.abort();
        }
    }
}

impl Workspace {
    /// Creates the default context if needed and starts polling every stored
    /// source. Must be called within a tokio runtime. Polling stops when the
    /// workspace is dropped.
    pub async fn start(
        config: Config,
        pool: SqlitePool,
        registry: Registry,
    ) -> anyhow::Result<Arc<Self>> {
        settings::ensure_default_context(&pool).await?;
        // Items stored before groups were don't have one until their next
        // fetch.
        db::regroup(&pool, Utc::now()).await?;
        let activity = Arc::new(Activity::new(config.polling.active_timeout));
        let google = config
            .google
            .clone()
            .map(|google| GoogleClient::new(google, config.server.public_url.as_deref()));
        let events = events::channel();
        let summaries = if let Some(summaries) = config.summaries.clone() {
            Some(summaries::spawn(summaries, pool.clone(), &events))
        } else {
            // Nothing the model wrote is shown without it, as it would never
            // be brought up to date.
            summaries::forget(&pool).await?;
            None
        };
        let accounts = Arc::new(Accounts::new(pool.clone(), google, events.clone()));
        let drive = Drive::new(accounts.clone()).map(Arc::new);
        let short_links = Arc::new(ShortLinks::new(pool.clone()));
        let notifications = notifications::spawn(pool.clone(), events.clone());
        let workspace = Arc::new(Self {
            config,
            pool,
            events,
            activity,
            registry,
            accounts,
            drive,
            short_links,
            running: Mutex::new(HashMap::new()),
            shutdown: watch::Sender::new(false),
            summaries,
            notifications,
        });
        for source in settings::list_sources(&workspace.pool).await? {
            workspace.run(&source).await;
        }
        Ok(workspace)
    }

    /// Ends long-lived responses (event streams) so that a graceful server
    /// shutdown doesn't wait for them.
    pub fn shutdown(&self) {
        self.shutdown.send_replace(true);
    }

    /// Resolves once [`Workspace::shutdown`] has been called.
    async fn shutting_down(&self) {
        let _ = self
            .shutdown
            .subscribe()
            .wait_for(|shutdown| *shutdown)
            .await;
    }

    /// What sources get to build and fetch with. `wants_due_from` is
    /// whether the source has a default due date.
    pub fn source_context(&self, wants_due_from: bool) -> SourceContext {
        SourceContext {
            accounts: self.accounts.clone(),
            wants_due_from,
            timezone: self.config.server.timezone,
        }
    }

    /// Starts polling a source, replacing it (and abandoning its fetch in
    /// progress) if it was already running. If the source can't be built the
    /// failure is recorded in its status.
    pub async fn run(&self, record: &SourceRecord) {
        let source_type = self.registry.get(&record.kind);
        let interval = match source_type {
            Some(source_type) if source_type.events_only => self.config.polling.events_active,
            _ => self.config.polling.active,
        };
        let built = match source_type {
            Some(source_type) => source_type.build(
                &record.config,
                &self.source_context(due::counts_from_requested(record.default_due)),
            ),
            None => Err(anyhow::anyhow!("unknown source type `{}`", record.kind)),
        };
        match built {
            Ok(source) => {
                let running = RunningSource {
                    icon: source.icon(),
                    source: source.clone(),
                    handle: scheduler::spawn(
                        Schedule {
                            source_id: record.id.clone(),
                            interval,
                            idle_interval: self.config.polling.idle,
                            fetch_timeout: self.config.polling.fetch_timeout,
                            default_due: record.default_due,
                            timezone: self.config.server.timezone,
                        },
                        source,
                        self.pool.clone(),
                        self.events.clone(),
                        self.activity.clone(),
                        self.drive.clone(),
                        self.short_links.clone(),
                    ),
                };
                let replaced = self
                    .running
                    .lock()
                    .unwrap()
                    .insert(record.id.clone(), running);
                if let Some(replaced) = replaced {
                    replaced.handle.stop();
                }
            }
            Err(error) => {
                warn!(source = record.id, %error, "can't start source");
                self.stop(&record.id);
                let message = format!("{error:#}");
                if let Err(error) =
                    db::record_failure(&self.pool, &record.id, &message, Utc::now()).await
                {
                    warn!(source = record.id, %error, "failed to record status");
                }
            }
        }
    }

    /// Stops polling a source, abandoning any fetch in progress.
    pub fn stop(&self, id: &str) {
        let removed = self.running.lock().unwrap().remove(id);
        if let Some(removed) = removed {
            removed.handle.stop();
        }
    }

    pub fn running(&self, id: &str) -> Option<RunningSource> {
        self.running.lock().unwrap().get(id).cloned()
    }

    /// What a source can do: what the running source says, else what its
    /// type can.
    pub fn capabilities(&self, record: &SourceRecord) -> Capabilities {
        self.running(&record.id)
            .and_then(|running| running.source.capabilities())
            .or_else(|| self.registry.get(&record.kind).map(|t| t.capabilities))
            .unwrap_or_default()
    }

    pub fn all_running(&self) -> Vec<RunningSource> {
        self.running.lock().unwrap().values().cloned().collect()
    }
}
