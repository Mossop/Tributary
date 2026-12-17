//! Calendar events for the dashboard's agenda, stored per source.
//!
//! Each successful fetch replaces its source's events; a failed one keeps
//! them. Events aren't items: they aren't grouped and have no user state.
//! Their references are described as items' are, with what's known about
//! the Drive files they refer to.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use sqlx::{FromRow, SqlitePool};

use crate::db;
use crate::sources::references::{Described, Reference};
use crate::sources::{EventResponse, EventTime, SourceEvent};

/// A stored event, with the source it came from.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AgendaEvent {
    pub source_id: String,
    #[serde(flatten)]
    pub event: SourceEvent,
    /// The event's references, described for the API.
    pub references: Vec<Described>,
}

#[derive(FromRow)]
struct EventRow {
    source_id: String,
    event_id: String,
    title: String,
    url: String,
    link: Option<String>,
    color: Option<String>,
    ical_uid: Option<String>,
    conference_url: Option<String>,
    recurring: bool,
    refs: String,
    links_text: Option<String>,
    attachments: String,
    response: String,
    all_day: bool,
    start_time: Option<i64>,
    end_time: Option<i64>,
    start_date: Option<NaiveDate>,
    end_date: Option<NaiveDate>,
}

impl EventRow {
    fn into_event(self) -> Option<AgendaEvent> {
        let time = if self.all_day {
            EventTime::AllDay {
                start: self.start_date?,
                end: self.end_date?,
            }
        } else {
            EventTime::Timed {
                start: DateTime::from_timestamp_millis(self.start_time?)?,
                end: DateTime::from_timestamp_millis(self.end_time?)?,
            }
        };
        Some(AgendaEvent {
            source_id: self.source_id,
            event: SourceEvent {
                id: self.event_id,
                title: self.title,
                url: self.url,
                link: self.link,
                color: self.color,
                ical_uid: self.ical_uid,
                conference_url: self.conference_url,
                response: EventResponse::parse(&self.response).unwrap_or_default(),
                recurring: self.recurring,
                references: serde_json::from_str(&self.refs).unwrap_or_default(),
                links_text: self.links_text,
                attachments: serde_json::from_str(&self.attachments).unwrap_or_default(),
                time,
            },
            // Described once the copies are merged.
            references: Vec::new(),
        })
    }
}

/// Replaces all stored events for a source.
pub async fn replace_events(
    pool: &SqlitePool,
    source_id: &str,
    events: &[SourceEvent],
) -> sqlx::Result<()> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::query("DELETE FROM agenda_events WHERE source_id = ?1")
        .bind(source_id)
        .execute(&mut *tx)
        .await?;
    for event in events {
        let (start_time, end_time, start_date, end_date) = match event.time {
            EventTime::Timed { start, end } => (
                Some(start.timestamp_millis()),
                Some(end.timestamp_millis()),
                None,
                None,
            ),
            EventTime::AllDay { start, end } => (None, None, Some(start), Some(end)),
        };
        sqlx::query(
            r#"
            INSERT OR REPLACE INTO agenda_events
                (source_id, event_id, title, url, link, color, ical_uid, response, all_day,
                 start_time, end_time, start_date, end_date, conference_url, refs, recurring,
                 links_text, attachments)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                    ?18)
            "#,
        )
        .bind(source_id)
        .bind(&event.id)
        .bind(&event.title)
        .bind(&event.url)
        .bind(&event.link)
        .bind(&event.color)
        .bind(&event.ical_uid)
        .bind(event.response.as_str())
        .bind(matches!(event.time, EventTime::AllDay { .. }))
        .bind(start_time)
        .bind(end_time)
        .bind(start_date)
        .bind(end_date)
        .bind(&event.conference_url)
        .bind(serde_json::to_string(&event.references).expect("references serialize"))
        .bind(event.recurring)
        .bind(&event.links_text)
        .bind(serde_json::to_string(&event.attachments).expect("attachments serialize"))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

/// Whether a source has an event stored.
pub async fn has_event(pool: &SqlitePool, source_id: &str, event_id: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM agenda_events WHERE source_id = ?1 AND event_id = ?2)",
    )
    .bind(source_id)
    .bind(event_id)
    .fetch_one(pool)
    .await
}

/// Orders events by start, all-day events (from midnight UTC) before timed
/// ones starting then.
fn start_key(time: &EventTime) -> (i64, bool) {
    match time {
        EventTime::AllDay { start, .. } => (start_midnight(*start).timestamp_millis(), false),
        EventTime::Timed { start, .. } => (start.timestamp_millis(), true),
    }
}

fn start_midnight(date: NaiveDate) -> DateTime<Utc> {
    date.and_hms_opt(0, 0, 0).unwrap_or_default().and_utc()
}

/// The events of the given sources (in the order given, which picks between
/// copies), sorted by start.
///
/// Copies of an occurrence (the same `ical_uid` and start, e.g. in several
/// calendars) are listed once: the first copy the user is an attendee of,
/// else the first, with that copy's references. An occurrence the user
/// declined in any copy isn't listed at all.
///
/// A reference to a Drive file is named by the Drive lookup if it found the
/// file, else by the attachment it is, else generically. Links not named
/// otherwise have the labels the model gave them in the kept copy.
pub async fn list_events(pool: &SqlitePool, source_ids: &[&str]) -> sqlx::Result<Vec<AgendaEvent>> {
    let ids = serde_json::to_string(source_ids).expect("ids serialize");
    let rows: Vec<EventRow> = sqlx::query_as(
        r#"
        SELECT source_id, event_id, title, url, link, color, ical_uid, response, all_day,
               start_time, end_time, start_date, end_date, conference_url, refs, recurring,
               links_text, attachments
        FROM agenda_events
        WHERE source_id IN (SELECT value FROM json_each(?1))
        ORDER BY event_id
        "#,
    )
    .bind(ids)
    .fetch_all(pool)
    .await?;
    let mut events: Vec<AgendaEvent> = rows.into_iter().filter_map(EventRow::into_event).collect();
    let position = |id: &str| source_ids.iter().position(|s| *s == id);
    events.sort_by_key(|e| position(&e.source_id));

    let mut merged: Vec<(AgendaEvent, bool)> = Vec::new();
    let mut copies: HashMap<(String, (i64, bool)), usize> = HashMap::new();
    for event in events {
        let declined = event.event.response == EventResponse::Declined;
        let Some(uid) = event.event.ical_uid.clone() else {
            merged.push((event, declined));
            continue;
        };
        match copies.entry((uid, start_key(&event.event.time))) {
            Entry::Occupied(entry) => {
                let (kept, any_declined) = &mut merged[*entry.get()];
                *any_declined |= declined;
                if kept.event.response == EventResponse::None
                    && event.event.response != EventResponse::None
                {
                    *kept = event;
                }
            }
            Entry::Vacant(entry) => {
                entry.insert(merged.len());
                merged.push((event, declined));
            }
        }
    }
    let mut events: Vec<AgendaEvent> = merged
        .into_iter()
        .filter(|(_, declined)| !declined)
        .map(|(event, _)| event)
        .collect();
    events.sort_by_key(|e| start_key(&e.event.time));

    let references: Vec<&Reference> = events.iter().flat_map(|e| &e.event.references).collect();
    let files = db::referenced_drive_files(pool, references).await?;
    let labels = db::link_labels(pool, "event", source_ids).await?;
    for event in &mut events {
        let attachments = &event.event.attachments;
        event.references = event
            .event
            .references
            .iter()
            .map(|reference| {
                let attachment = reference
                    .drive_file()
                    .filter(|id| !files.contains_key(*id))
                    .and_then(|id| attachments.get(id));
                if let Some(attachment) = attachment {
                    let mut described = reference.clone().describe();
                    described.name = Some(attachment.name.clone());
                    described.icon = attachment.icon.clone().or(described.icon);
                    return described;
                }
                let key = (
                    event.source_id.clone(),
                    event.event.id.clone(),
                    reference.clone(),
                );
                let label = labels.get(&key);
                db::describe(reference.clone(), &files, label)
            })
            .collect();
    }
    Ok(events)
}
