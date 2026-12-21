//! Calendar events for the dashboard's agenda, stored per source, and the
//! events the user hid.
//!
//! Each successful fetch replaces its source's events; a failed one keeps
//! them. Events aren't items: they aren't grouped. Their only user state is
//! being hidden, which is by iCalendar UID, so it covers every occurrence
//! and every copy, from any source, in every context. A hide belongs to the
//! source it was hidden from, follows its event's changes in that source's
//! fetches, and is dropped once the event is over (see [`prune_hidden`]). Their references are described as items' are, with
//! what's known about the Drive files they refer to.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use serde::Serialize;
use sqlx::{FromRow, SqlitePool};
use tracing::warn;

use crate::db;
use crate::sources::references::{Described, Reference};
use crate::sources::{EventResponse, EventTime, Source, SourceEvent};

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
    series_id: Option<String>,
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
                series_id: self.series_id,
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
                 links_text, attachments, series_id)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                    ?18, ?19)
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
        .bind(&event.series_id)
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

/// An event the user hid, as listed in the Snoozed view.
#[derive(Debug, Clone, PartialEq, Serialize, FromRow)]
pub struct HiddenEvent {
    pub ical_uid: String,
    /// The source it was hidden from, which it belongs to.
    pub source_id: String,
    /// The event's title when it was hidden.
    pub title: String,
    /// Whether it's a recurring event, hidden with all its occurrences.
    pub recurring: bool,
}

/// What came of hiding an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hide {
    Hidden,
    /// The source has no such event stored.
    UnknownEvent,
    /// The event has no iCalendar UID to hide it by.
    NoUid,
}

/// When a hidden event is over: when it ends, or for an all-day one a day
/// after the start of its (exclusive) end date in `timezone`. The agenda's
/// days are the browser's, which the server doesn't know, so the extra day
/// keeps it hidden until its last day is over wherever the browser is.
fn ends(time: &EventTime, timezone: Tz) -> DateTime<Utc> {
    match *time {
        EventTime::Timed { end, .. } => end,
        EventTime::AllDay { end, .. } => {
            let midnight = end.and_hms_opt(0, 0, 0).unwrap_or_default();
            // A midnight skipped when the clocks went forward is read as UTC.
            timezone
                .from_local_datetime(&midnight)
                .earliest()
                .map_or_else(|| midnight.and_utc(), |time| time.to_utc())
                + Duration::days(1)
        }
    }
}

/// Hides a source's stored event, with every other occurrence and copy of
/// it, replacing any hide of it from another source. A one-off event's hide
/// keeps when it's over (see [`ends`]; all-day events' days are in `timezone`).
pub async fn hide(
    pool: &SqlitePool,
    source_id: &str,
    event_id: &str,
    timezone: Tz,
    now: DateTime<Utc>,
) -> sqlx::Result<Hide> {
    let row: Option<EventRow> = sqlx::query_as(
        r#"
        SELECT source_id, event_id, title, url, link, color, ical_uid, response, all_day,
               start_time, end_time, start_date, end_date, conference_url, refs, recurring,
               series_id, links_text, attachments
        FROM agenda_events
        WHERE source_id = ?1 AND event_id = ?2
        "#,
    )
    .bind(source_id)
    .bind(event_id)
    .fetch_optional(pool)
    .await?;
    let Some(event) = row.and_then(EventRow::into_event) else {
        return Ok(Hide::UnknownEvent);
    };
    let event = event.event;
    let Some(ical_uid) = &event.ical_uid else {
        return Ok(Hide::NoUid);
    };
    let ends = match event.series_id {
        Some(_) => None,
        None => Some(ends(&event.time, timezone).timestamp_millis()),
    };
    sqlx::query(
        "INSERT OR REPLACE INTO hidden_events
             (ical_uid, source_id, title, series_id, ends, checked, hidden_at)
         VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6)",
    )
    .bind(ical_uid)
    .bind(source_id)
    .bind(&event.title)
    .bind(&event.series_id)
    .bind(ends)
    .bind(now.timestamp_millis())
    .execute(pool)
    .await?;
    Ok(Hide::Hidden)
}

/// Shows a hidden event again, returning the source it belonged to if it
/// was hidden.
pub async fn unhide(pool: &SqlitePool, ical_uid: &str) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("DELETE FROM hidden_events WHERE ical_uid = ?1 RETURNING source_id")
        .bind(ical_uid)
        .fetch_optional(pool)
        .await
}

/// The events hidden from the given sources, by title.
pub async fn list_hidden(pool: &SqlitePool, source_ids: &[&str]) -> sqlx::Result<Vec<HiddenEvent>> {
    let ids = serde_json::to_string(source_ids).expect("ids serialize");
    sqlx::query_as(
        r#"
        SELECT ical_uid, source_id, title, series_id IS NOT NULL AS recurring
        FROM hidden_events
        WHERE source_id IN (SELECT value FROM json_each(?1))
        ORDER BY title, ical_uid
        "#,
    )
    .bind(ids)
    .fetch_all(pool)
    .await
}

/// Drops the hides of a source's events that are over, after a successful
/// fetch of `fetched`, returning whether any was: a one-off event's once it
/// has ended, and a recurring event's once the source says the series has
/// ended. A series is only asked about when none of its occurrences was
/// fetched (one was, so it hasn't ended) and it wasn't asked about in the
/// last day. A failed check is logged and tried again at the next fetch.
///
/// First each hide follows its event as fetched (by iCalendar UID), so one
/// moved or made recurring since it was hidden stays hidden: it becomes a
/// series' hide if an occurrence was fetched, else ends when the fetched
/// event does (all-day events' days are in `timezone`). An event moved out
/// of the fetched window isn't seen, so its hide keeps its old end.
pub async fn prune_hidden(
    pool: &SqlitePool,
    source_id: &str,
    source: &dyn Source,
    fetched: &[SourceEvent],
    timezone: Tz,
    now: DateTime<Utc>,
) -> sqlx::Result<bool> {
    let hidden: Vec<String> =
        sqlx::query_scalar("SELECT ical_uid FROM hidden_events WHERE source_id = ?1")
            .bind(source_id)
            .fetch_all(pool)
            .await?;
    for ical_uid in hidden {
        let same: Vec<&SourceEvent> = fetched
            .iter()
            .filter(|event| event.ical_uid.as_deref() == Some(ical_uid.as_str()))
            .collect();
        if same.is_empty() {
            continue;
        }
        let series_id = same.iter().find_map(|event| event.series_id.as_deref());
        let event_ends = match series_id {
            Some(_) => None,
            None => same
                .iter()
                .map(|event| ends(&event.time, timezone).timestamp_millis())
                .max(),
        };
        sqlx::query(
            "UPDATE hidden_events SET series_id = ?3, ends = ?4
             WHERE ical_uid = ?1 AND source_id = ?2",
        )
        .bind(&ical_uid)
        .bind(source_id)
        .bind(series_id)
        .bind(event_ends)
        .execute(pool)
        .await?;
    }

    let mut pruned = sqlx::query(
        "DELETE FROM hidden_events
         WHERE source_id = ?1 AND series_id IS NULL AND ends <= ?2",
    )
    .bind(source_id)
    .bind(now.timestamp_millis())
    .execute(pool)
    .await?
    .rows_affected()
        > 0;

    let fetched: HashSet<&str> = fetched
        .iter()
        .filter_map(|event| event.series_id.as_deref())
        .collect();
    let series: Vec<(String, String)> = sqlx::query_as(
        "SELECT ical_uid, series_id FROM hidden_events
         WHERE source_id = ?1 AND series_id IS NOT NULL AND (checked IS NULL OR checked <= ?2)",
    )
    .bind(source_id)
    .bind((now - Duration::days(1)).timestamp_millis())
    .fetch_all(pool)
    .await?;
    for (ical_uid, series_id) in series {
        if fetched.contains(series_id.as_str()) {
            continue;
        }
        match source.series_ended(&series_id).await {
            // Matching the series too, in case it was hidden again meanwhile.
            Ok(true) => {
                let deleted = sqlx::query(
                    "DELETE FROM hidden_events
                     WHERE ical_uid = ?1 AND source_id = ?2 AND series_id = ?3",
                )
                .bind(&ical_uid)
                .bind(source_id)
                .bind(&series_id)
                .execute(pool)
                .await?;
                pruned |= deleted.rows_affected() > 0;
            }
            Ok(false) => {
                sqlx::query(
                    "UPDATE hidden_events SET checked = ?4
                     WHERE ical_uid = ?1 AND source_id = ?2 AND series_id = ?3",
                )
                .bind(&ical_uid)
                .bind(source_id)
                .bind(&series_id)
                .bind(now.timestamp_millis())
                .execute(pool)
                .await?;
            }
            Err(error) => {
                warn!(source = source_id, series = series_id, %error,
                    "couldn't check whether a hidden recurring event has ended");
            }
        }
    }
    Ok(pruned)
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
/// copies), sorted by start, but for those hidden, whichever source they
/// were hidden from.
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
               series_id, links_text, attachments
        FROM agenda_events
        WHERE source_id IN (SELECT value FROM json_each(?1))
          AND (ical_uid IS NULL OR ical_uid NOT IN (SELECT ical_uid FROM hidden_events))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_day_events_end_a_day_after_their_end_date_locally() {
        let day = |d| NaiveDate::from_ymd_opt(2026, 1, d).unwrap();
        let time = |s: &str| s.parse::<DateTime<Utc>>().unwrap();
        let all_day = EventTime::AllDay {
            start: day(5),
            end: day(6),
        };
        assert_eq!(
            ends(&all_day, Tz::America__New_York),
            time("2026-01-07T05:00:00Z")
        );
        assert_eq!(ends(&all_day, Tz::UTC), time("2026-01-07T00:00:00Z"));
        let timed = EventTime::Timed {
            start: time("2026-01-05T09:00:00Z"),
            end: time("2026-01-05T10:00:00Z"),
        };
        assert_eq!(
            ends(&timed, Tz::America__New_York),
            time("2026-01-05T10:00:00Z")
        );
    }
}
