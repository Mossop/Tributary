//! A source with fixed items, events and jobs, given in its config as
//! `items`, `events` and `jobs` arrays. Not offered in the settings UI; useful for tests and
//! development. Answers to events' invitations are kept in memory and
//! applied to its events, until it's rebuilt.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::Deserialize;

use super::{
    EventResponse, Source, SourceEntry, SourceError, SourceEvent, SourceItem, SourceJob, SourceType,
};

#[derive(Debug, Clone, Default, Deserialize)]
pub struct StubConfig {
    #[serde(default)]
    pub items: Vec<SourceItem>,
    #[serde(default)]
    pub events: Vec<SourceEvent>,
    #[serde(default)]
    pub jobs: Vec<SourceJob>,
}

pub fn source_type() -> SourceType {
    SourceType::new("stub", "Stub", Vec::new(), |config, _| {
        let config: StubConfig = serde_json::from_value(config.clone())?;
        Ok(Arc::new(
            StubSource::new(config.items)
                .with_events(config.events)
                .with_jobs(config.jobs),
        ))
    })
    .unlisted()
}

pub struct StubSource {
    items: Vec<SourceItem>,
    events: Vec<SourceEvent>,
    jobs: Vec<SourceJob>,
    /// The user's answers to events' invitations, by event id.
    responses: Mutex<HashMap<String, EventResponse>>,
}

impl StubSource {
    pub fn new(items: Vec<SourceItem>) -> Self {
        Self {
            items,
            events: Vec::new(),
            jobs: Vec::new(),
            responses: Mutex::new(HashMap::new()),
        }
    }

    fn with_events(mut self, events: Vec<SourceEvent>) -> Self {
        self.events = events;
        self
    }

    fn with_jobs(mut self, jobs: Vec<SourceJob>) -> Self {
        self.jobs = jobs;
        self
    }
}

#[async_trait]
impl Source for StubSource {
    fn icon(&self) -> String {
        "symbol:checklist".to_string()
    }

    async fn fetch(&self) -> Result<Vec<SourceEntry>, SourceError> {
        let items = self.items.iter().cloned().map(SourceEntry::Item);
        let responses = self.responses.lock().unwrap().clone();
        let events = self.events.iter().cloned().map(|mut event| {
            if let Some(response) = responses.get(&event.id) {
                event.response = *response;
            }
            SourceEntry::Event(event)
        });
        let jobs = self.jobs.iter().cloned().map(SourceEntry::Job);
        Ok(items.chain(events).chain(jobs).collect())
    }

    async fn respond(
        &self,
        event_id: &str,
        response: EventResponse,
        _note: Option<&str>,
    ) -> Result<(), SourceError> {
        self.responses
            .lock()
            .unwrap()
            .insert(event_id.to_string(), response);
        Ok(())
    }
}
