//! A source with fixed items and events, given in its config as `items` and
//! `events` arrays. Not offered in the settings UI; useful for tests and
//! development.

use std::sync::Arc;

use async_trait::async_trait;
use serde::Deserialize;

use super::{Source, SourceEntry, SourceError, SourceEvent, SourceItem, SourceType};

#[derive(Debug, Clone, Default, Deserialize)]
pub struct StubConfig {
    #[serde(default)]
    pub items: Vec<SourceItem>,
    #[serde(default)]
    pub events: Vec<SourceEvent>,
}

pub fn source_type() -> SourceType {
    SourceType::new("stub", "Stub", Vec::new(), |config, _| {
        let config: StubConfig = serde_json::from_value(config.clone())?;
        Ok(Arc::new(
            StubSource::new(config.items).with_events(config.events),
        ))
    })
    .unlisted()
}

pub struct StubSource {
    items: Vec<SourceItem>,
    events: Vec<SourceEvent>,
}

impl StubSource {
    pub fn new(items: Vec<SourceItem>) -> Self {
        Self {
            items,
            events: Vec::new(),
        }
    }

    fn with_events(mut self, events: Vec<SourceEvent>) -> Self {
        self.events = events;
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
        let events = self.events.iter().cloned().map(SourceEntry::Event);
        Ok(items.chain(events).collect())
    }
}
