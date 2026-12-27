//! Change notifications pushed to connected clients.

use serde::Serialize;
use tokio::sync::broadcast;

use crate::settings::Section;
use crate::sources::ItemKind;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Event {
    /// A source finished a fetch, so its items and/or status may have
    /// changed, or the user changed their state for its jobs or for the
    /// events hidden from it.
    SourceUpdated { source_id: String },
    /// The user's state for a group (its snooze or title), or the dates of
    /// its items, changed. Other groups' may have too: items' dates are the
    /// same in every context.
    GroupStateChanged { group_id: i64 },
    /// Contexts or sources were added, changed or removed.
    SettingsChanged,
    /// A context's hidden kinds or collapsed sections changed, or it was
    /// muted or unmuted. Sent instead of `SettingsChanged` with the new
    /// values, so browsers can apply them without loading the settings and
    /// items again.
    PreferencesChanged {
        context: String,
        hidden_kinds: Vec<ItemKind>,
        collapsed_sections: Vec<Section>,
        muted: bool,
    },
    /// There are notifications for a browser to claim and show, in whichever
    /// context.
    NotificationsWaiting,
}

pub type Events = broadcast::Sender<Event>;

pub fn channel() -> Events {
    broadcast::channel(256).0
}
