//! Items, their groups' state, the agenda's events, jobs, notifications,
//! refreshing and change events.

use std::convert::Infallible;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use chrono::{DateTime, NaiveDate, Utc};
use futures::{Stream, StreamExt};
use serde::Deserialize;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tracing::info;

use super::{ApiError, ApiResult, AppState, find_context, find_source};
use crate::agenda::{self, AgendaEvent, HiddenEvent, Hide};
use crate::db::{self, Filter, Group};
use crate::events::Event;
use crate::groups;
use crate::jobs::{self, Job, Snooze};
use crate::notifications::{self, Notification};
use crate::settings;
use crate::sources::{Capabilities, EventResponse};
use crate::{RunningSource, Workspace};

fn unknown_group(id: i64) -> ApiError {
    ApiError::NotFound(format!("unknown group `{id}`"))
}

async fn find_group(ws: &Workspace, id: i64) -> ApiResult<()> {
    if db::group_exists(&ws.pool, id).await? {
        Ok(())
    } else {
        Err(unknown_group(id))
    }
}

/// Fails with "not found" unless a write found its group, which a regroup
/// may have deleted since the browser was given its id.
fn found(written: bool, id: i64) -> ApiResult<()> {
    if written {
        Ok(())
    } else {
        Err(unknown_group(id))
    }
}

async fn groups(ws: &Workspace, context: &str, filter: Filter) -> ApiResult<Json<Vec<Group>>> {
    find_context(ws, context).await?;
    let source_ids = settings::context_source_ids(&ws.pool, context).await?;
    let source_ids: Vec<&str> = source_ids.iter().map(String::as_str).collect();
    Ok(Json(
        db::list_groups(&ws.pool, context, &source_ids, filter, Utc::now()).await?,
    ))
}

pub async fn context_items(
    State(ws): State<AppState>,
    Path(context): Path<String>,
) -> ApiResult<Json<Vec<Group>>> {
    groups(&ws, &context, Filter::Active).await
}

pub async fn context_snoozed(
    State(ws): State<AppState>,
    Path(context): Path<String>,
) -> ApiResult<Json<Vec<Group>>> {
    groups(&ws, &context, Filter::Snoozed).await
}

/// The events of a context's sources, without duplicates or declined ones.
pub async fn context_agenda(
    State(ws): State<AppState>,
    Path(context): Path<String>,
) -> ApiResult<Json<Vec<AgendaEvent>>> {
    find_context(&ws, &context).await?;
    let source_ids = settings::context_source_ids(&ws.pool, &context).await?;
    let source_ids: Vec<&str> = source_ids.iter().map(String::as_str).collect();
    Ok(Json(agenda::list_events(&ws.pool, &source_ids).await?))
}

/// The events hidden from a context's sources, by title.
pub async fn context_hidden_events(
    State(ws): State<AppState>,
    Path(context): Path<String>,
) -> ApiResult<Json<Vec<HiddenEvent>>> {
    find_context(&ws, &context).await?;
    let source_ids = settings::context_source_ids(&ws.pool, &context).await?;
    let source_ids: Vec<&str> = source_ids.iter().map(String::as_str).collect();
    Ok(Json(agenda::list_hidden(&ws.pool, &source_ids).await?))
}

/// The jobs of a context's sources that are in progress or recently
/// finished, and not hidden.
pub async fn context_jobs(
    State(ws): State<AppState>,
    Path(context): Path<String>,
) -> ApiResult<Json<Vec<Job>>> {
    find_context(&ws, &context).await?;
    let source_ids = settings::context_source_ids(&ws.pool, &context).await?;
    let source_ids: Vec<&str> = source_ids.iter().map(String::as_str).collect();
    Ok(Json(
        jobs::list_jobs(&ws.pool, &source_ids, Utc::now()).await?,
    ))
}

#[derive(Deserialize)]
pub struct RefreshQuery {
    /// Only refresh sources whose last fetch is stale, as when the
    /// dashboard loads.
    #[serde(default)]
    if_stale: bool,
}

pub async fn refresh_context(
    State(ws): State<AppState>,
    Path(context): Path<String>,
    Query(query): Query<RefreshQuery>,
) -> ApiResult<StatusCode> {
    find_context(&ws, &context).await?;
    let handles: Vec<_> = settings::context_source_ids(&ws.pool, &context)
        .await?
        .iter()
        .filter_map(|id| ws.running(id))
        .map(|running| running.handle)
        .collect();
    let if_stale = query.if_stale;
    futures::future::join_all(handles.iter().map(|handle| async move {
        if if_stale {
            handle.refresh_if_stale().await;
        } else {
            handle.refresh().await;
        }
    }))
    .await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn refresh_source(
    State(ws): State<AppState>,
    Path(source): Path<String>,
) -> ApiResult<StatusCode> {
    find_source(&ws, &source).await?;
    if let Some(running) = ws.running(&source) {
        running.handle.refresh().await;
    }
    Ok(StatusCode::NO_CONTENT)
}

fn state_changed(ws: &Workspace, group_id: i64) -> StatusCode {
    let _ = ws.events.send(Event::GroupStateChanged { group_id });
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
pub struct JoinBody {
    /// The group to join with.
    group: i64,
}

/// Groups another group's items with this one's by hand.
pub async fn join_groups(
    State(ws): State<AppState>,
    Path(group): Path<i64>,
    Json(body): Json<JoinBody>,
) -> ApiResult<StatusCode> {
    if body.group == group {
        return Err(ApiError::BadRequest(
            "a group can't be joined with itself".to_string(),
        ));
    }
    info!(group, dropped = body.group, "user joined two groups");
    match db::join_groups(&ws.pool, group, body.group, Utc::now()).await? {
        Some(true) => {
            notifications::announce(&ws.pool, &ws.events).await;
            Ok(state_changed(&ws, group))
        }
        Some(false) => Err(ApiError::BadRequest(
            "groups in different contexts can't be joined".to_string(),
        )),
        None => Err(ApiError::NotFound(format!(
            "unknown group `{group}` or `{}`",
            body.group
        ))),
    }
}

/// Takes an item out of the group in a context it was put in by hand.
pub async fn remove_from_group(
    State(ws): State<AppState>,
    Path((context, source, item)): Path<(String, String, String)>,
) -> ApiResult<StatusCode> {
    find_context(&ws, &context).await?;
    let record = find_source(&ws, &source).await?;
    if !record.contexts.contains(&context) {
        return Err(ApiError::NotFound(format!(
            "source `{source}` isn't in context `{context}`"
        )));
    }
    info!(context, source, item, "user took an item out of its group");
    let group = db::remove_from_group(&ws.pool, &context, &source, &item, Utc::now())
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("unknown item `{item}`")))?;
    notifications::announce(&ws.pool, &ws.events).await;
    Ok(state_changed(&ws, group))
}

#[derive(Deserialize)]
pub struct SnoozeBody {
    /// Snooze until this time, or forever if null.
    #[serde(default)]
    until: Option<DateTime<Utc>>,
    /// Snooze until the author of a patch in the group replies.
    #[serde(default)]
    until_reply: bool,
}

/// Snoozes a group until a time (`{"until": ...}`), forever
/// (`{"until": null}`) or until the author of one of its patches replies
/// (`{"until_reply": true}`), which needs an item saying when its author was
/// last active.
pub async fn snooze_group(
    State(ws): State<AppState>,
    Path(group): Path<i64>,
    Json(body): Json<SnoozeBody>,
) -> ApiResult<StatusCode> {
    if !body.until_reply {
        found(db::set_snooze(&ws.pool, group, body.until).await?, group)?;
        return Ok(state_changed(&ws, group));
    }
    if body.until.is_some() {
        return Err(ApiError::BadRequest(
            "give `until` or `until_reply: true`, not both".to_string(),
        ));
    }
    match db::set_reply_snooze(&ws.pool, group).await? {
        Some(true) => Ok(state_changed(&ws, group)),
        Some(false) => Err(ApiError::BadRequest(
            "nothing in this group can say when its author replies".to_string(),
        )),
        None => Err(unknown_group(group)),
    }
}

pub async fn unsnooze_group(
    State(ws): State<AppState>,
    Path(group): Path<i64>,
) -> ApiResult<StatusCode> {
    found(db::clear_snooze(&ws.pool, group).await?, group)?;
    Ok(state_changed(&ws, group))
}

/// The running source of each of a group's items, found before any is
/// changed so that one that isn't running leaves them all as they were.
fn running_sources(ws: &Workspace, items: &[(String, String)]) -> ApiResult<Vec<RunningSource>> {
    items
        .iter()
        .map(|(source, _)| {
            ws.running(source)
                .ok_or_else(|| ApiError::Conflict("the source isn't running".to_string()))
        })
        .collect()
}

/// Refreshes the sources whose items' dates were changed, so the dashboard
/// shows what they hold. When a later source refuses a change this still
/// happens for the earlier ones, whose services keep the new date.
async fn refresh_sources(ws: &Workspace, sources: &[String]) {
    for source in sources {
        if let Some(running) = ws.running(source) {
            running.handle.refresh().await;
        }
    }
}

#[derive(Deserialize)]
pub struct DueBody {
    /// The date, `YYYY-MM-DD`. Null removes the due date of the group's
    /// items whose sources can.
    due: Option<NaiveDate>,
}

/// Sets a group's due date, or with none removes it. Items whose sources can
/// edit due dates are changed themselves. If every item was, the group
/// tracks its items' dates; otherwise it gets the date (or none) as an
/// override, which every current item's own date is ignored for (see
/// [`db::set_due_override`]). If a source fails to change its item, those
/// already changed keep the date and the override is left as it was.
pub async fn set_due(
    State(ws): State<AppState>,
    Path(group): Path<i64>,
    Json(body): Json<DueBody>,
) -> ApiResult<StatusCode> {
    find_group(&ws, group).await?;
    let mut editable = Vec::new();
    let mut others = false;
    for (source, item) in db::group_items(&ws.pool, group).await? {
        let record = find_source(&ws, &source).await?;
        let edits_due = ws.capabilities(&record).contains(Capabilities::EDIT_DUE);
        if edits_due {
            editable.push((source, item));
        } else {
            others = true;
        }
    }
    let running = running_sources(&ws, &editable)?;
    let mut refresh = Vec::new();
    for ((source, item), running) in editable.iter().zip(running) {
        if let Err(error) = running.source.set_due(item, body.due).await {
            refresh_sources(&ws, &refresh).await;
            return Err(ApiError::Upstream(error.to_string()));
        }
        if !refresh.contains(source) {
            refresh.push(source.clone());
        }
    }
    // When every item stored it the group tracks them; otherwise it gets the
    // date (or none) and every item is marked overridden.
    let due_override = others.then(|| body.due.unwrap_or(groups::NO_DATE));
    // The override is `None` when every item stored the date, and
    // `NO_DATE` (1970) when the user cleared it and some couldn't.
    info!(group, due = ?body.due, stored_by = ?editable, kept = ?due_override,
        "user set the group's due date");
    let written = db::set_due_override(&ws.pool, group, due_override).await?;
    refresh_sources(&ws, &refresh).await;
    found(written, group)?;
    Ok(state_changed(&ws, group))
}

#[derive(Deserialize)]
pub struct ScheduledBody {
    /// The date to schedule the group for, `YYYY-MM-DD`. Null removes the
    /// scheduled date of the group's items whose sources can.
    scheduled: Option<NaiveDate>,
}

/// Sets the day a group is scheduled for, or with none removes it, as
/// [`set_due`] does its due date. Items count as changed only if their
/// source could store it ([`crate::sources::Source::set_scheduled`]).
pub async fn set_scheduled(
    State(ws): State<AppState>,
    Path(group): Path<i64>,
    Json(body): Json<ScheduledBody>,
) -> ApiResult<StatusCode> {
    find_group(&ws, group).await?;
    let mut editable = Vec::new();
    let mut others = false;
    for (source, item) in db::group_items(&ws.pool, group).await? {
        let record = find_source(&ws, &source).await?;
        let edits_scheduled = ws
            .capabilities(&record)
            .contains(Capabilities::EDIT_SCHEDULED);
        if edits_scheduled {
            editable.push((source, item));
        } else {
            others = true;
        }
    }
    let running = running_sources(&ws, &editable)?;
    let mut refresh = Vec::new();
    for ((source, item), running) in editable.iter().zip(running) {
        let stored = match running.source.set_scheduled(item, body.scheduled).await {
            Ok(stored) => stored,
            Err(error) => {
                refresh_sources(&ws, &refresh).await;
                return Err(ApiError::Upstream(error.to_string()));
            }
        };
        if stored {
            if !refresh.contains(source) {
                refresh.push(source.clone());
            }
        } else {
            others = true;
        }
    }
    // When every item stored it the group tracks them; otherwise it gets the
    // date (or none) and every item is marked overridden.
    let scheduled_override = others.then(|| body.scheduled.unwrap_or(groups::NO_DATE));
    info!(group, scheduled = ?body.scheduled, asked = ?editable, kept = ?scheduled_override,
        "user set the group's scheduled date");
    let written = db::set_scheduled_override(&ws.pool, group, scheduled_override).await?;
    refresh_sources(&ws, &refresh).await;
    found(written, group)?;
    Ok(state_changed(&ws, group))
}

#[derive(Deserialize)]
pub struct TitleBody {
    title: String,
    /// The item's new description (empty to remove it), only used when it's
    /// renamed in its source.
    description: Option<String>,
}

/// Gives a group a title, shown instead of its lead's. A group of one item
/// whose source can rename it is renamed in the source instead, along with
/// its description if one is given.
pub async fn set_title(
    State(ws): State<AppState>,
    Path(group): Path<i64>,
    Json(body): Json<TitleBody>,
) -> ApiResult<StatusCode> {
    find_group(&ws, group).await?;
    let title = body.title.trim();
    if title.is_empty() {
        return Err(ApiError::BadRequest("a title is required".to_string()));
    }
    if let [(source, item)] = db::group_items(&ws.pool, group).await?.as_slice() {
        let record = find_source(&ws, source).await?;
        let renames = ws.capabilities(&record).contains(Capabilities::RENAME);
        if renames {
            let running = ws
                .running(source)
                .ok_or_else(|| ApiError::Conflict("the source isn't running".to_string()))?;
            running
                .source
                .rename(item, title, body.description.as_deref().map(str::trim))
                .await
                .map_err(|error| ApiError::Upstream(error.to_string()))?;
            // A title of the group's own would hide the new one. The item
            // is renamed whether or not its group is still there.
            db::set_title(&ws.pool, group, None).await?;
            running.handle.refresh().await;
            return Ok(state_changed(&ws, group));
        }
    }
    found(db::set_title(&ws.pool, group, Some(title)).await?, group)?;
    Ok(state_changed(&ws, group))
}

/// Renames an item in its source, along with its description if one is
/// given, then refreshes the source.
pub async fn rename_item(
    State(ws): State<AppState>,
    Path((source, item)): Path<(String, String)>,
    Json(body): Json<TitleBody>,
) -> ApiResult<StatusCode> {
    let record = find_source(&ws, &source).await?;
    if !ws.capabilities(&record).contains(Capabilities::RENAME) {
        return Err(ApiError::BadRequest(
            "this source can't rename items".to_string(),
        ));
    }
    db::item_actions(&ws.pool, &source, &item)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("unknown item `{item}`")))?;
    let title = body.title.trim();
    if title.is_empty() {
        return Err(ApiError::BadRequest("a title is required".to_string()));
    }
    let running = ws
        .running(&source)
        .ok_or_else(|| ApiError::Conflict("the source isn't running".to_string()))?;
    running
        .source
        .rename(&item, title, body.description.as_deref().map(str::trim))
        .await
        .map_err(|error| ApiError::Upstream(error.to_string()))?;
    running.handle.refresh().await;
    Ok(StatusCode::NO_CONTENT)
}

/// Clears a group's title, so it shows its lead's again.
pub async fn clear_title(
    State(ws): State<AppState>,
    Path(group): Path<i64>,
) -> ApiResult<StatusCode> {
    found(db::set_title(&ws.pool, group, None).await?, group)?;
    Ok(state_changed(&ws, group))
}

#[derive(Deserialize)]
pub struct CreateBody {
    title: String,
    description: Option<String>,
    due: Option<NaiveDate>,
    /// The date to schedule it for.
    scheduled: Option<NaiveDate>,
}

/// Creates an item in a source that can, then refreshes the source so it
/// shows straight away.
pub async fn create_item(
    State(ws): State<AppState>,
    Path(source): Path<String>,
    Json(body): Json<CreateBody>,
) -> ApiResult<StatusCode> {
    let record = find_source(&ws, &source).await?;
    let creates = ws.capabilities(&record).contains(Capabilities::CREATE);
    if !creates {
        return Err(ApiError::BadRequest(
            "this source can't create items".to_string(),
        ));
    }
    let title = body.title.trim();
    if title.is_empty() {
        return Err(ApiError::BadRequest("a title is required".to_string()));
    }
    let description = body
        .description
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty());
    let running = ws
        .running(&source)
        .ok_or_else(|| ApiError::Conflict("the source isn't running".to_string()))?;
    let id = running
        .source
        .create(title, description, body.due, body.scheduled)
        .await
        .map_err(|error| ApiError::Upstream(error.to_string()))?;
    running.handle.created(id);
    running.handle.refresh().await;
    Ok(StatusCode::NO_CONTENT)
}

/// Performs one of an item's quick actions, then refreshes its source so the
/// result shows straight away.
pub async fn perform_action(
    State(ws): State<AppState>,
    Path((source, item, action)): Path<(String, String, String)>,
) -> ApiResult<StatusCode> {
    find_source(&ws, &source).await?;
    let actions = db::item_actions(&ws.pool, &source, &item)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("unknown item `{item}`")))?;
    // Link actions are opened by the browser; there's nothing to perform.
    if !actions.iter().any(|a| a.id == action && a.url.is_none()) {
        return Err(ApiError::NotFound(format!("unknown action `{action}`")));
    }
    let running = ws
        .running(&source)
        .ok_or_else(|| ApiError::Conflict("the source isn't running".to_string()))?;
    running
        .source
        .perform(&item, &action)
        .await
        .map_err(|error| ApiError::Upstream(error.to_string()))?;
    running.handle.refresh().await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct ResponseBody {
    /// `accepted` or `declined`.
    response: String,
    /// A note to the organizer.
    note: Option<String>,
}

/// Answers an agenda event's invitation, then refreshes its source so the
/// answer shows straight away.
pub async fn respond_to_event(
    State(ws): State<AppState>,
    Path((source, event)): Path<(String, String)>,
    Json(body): Json<ResponseBody>,
) -> ApiResult<StatusCode> {
    let response = match EventResponse::parse(&body.response) {
        Some(response @ (EventResponse::Accepted | EventResponse::Declined)) => response,
        _ => {
            return Err(ApiError::BadRequest(format!(
                "can't answer `{}`",
                body.response
            )));
        }
    };
    find_source(&ws, &source).await?;
    if !agenda::has_event(&ws.pool, &source, &event).await? {
        return Err(ApiError::NotFound(format!("unknown event `{event}`")));
    }
    let note = body
        .note
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty());
    let running = ws
        .running(&source)
        .ok_or_else(|| ApiError::Conflict("the source isn't running".to_string()))?;
    running
        .source
        .respond(&event, response, note)
        .await
        .map_err(|error| ApiError::Upstream(error.to_string()))?;
    running.handle.refresh().await;
    Ok(StatusCode::NO_CONTENT)
}

/// Tells open dashboards that an event was hidden or shown again, through
/// the source the hide belongs to.
fn hidden_changed(ws: &Workspace, source: String) -> StatusCode {
    let _ = ws.events.send(Event::SourceUpdated { source_id: source });
    StatusCode::NO_CONTENT
}

/// Hides an agenda event, with its other occurrences and its copies, from
/// the agenda of every context.
pub async fn hide_event(
    State(ws): State<AppState>,
    Path((source, event)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    find_source(&ws, &source).await?;
    let timezone = ws.config.server.timezone;
    match agenda::hide(&ws.pool, &source, &event, timezone, Utc::now()).await? {
        Hide::Hidden => {
            info!(source, event, "user hid an event");
            Ok(hidden_changed(&ws, source))
        }
        Hide::UnknownEvent => Err(ApiError::NotFound(format!("unknown event `{event}`"))),
        Hide::NoUid => Err(ApiError::BadRequest(
            "this event can't be hidden as it has no iCalendar UID".to_string(),
        )),
    }
}

/// Shows a hidden event again; there's nothing to do if it isn't hidden.
pub async fn unhide_event(
    State(ws): State<AppState>,
    Path(ical_uid): Path<String>,
) -> ApiResult<StatusCode> {
    match agenda::unhide(&ws.pool, &ical_uid).await? {
        Some(source) => Ok(hidden_changed(&ws, source)),
        None => Ok(StatusCode::NO_CONTENT),
    }
}

async fn find_job(ws: &Workspace, source: &str, job: &str) -> ApiResult<()> {
    find_source(ws, source).await?;
    if jobs::has_job(&ws.pool, source, job).await? {
        Ok(())
    } else {
        Err(ApiError::NotFound(format!("unknown job `{job}`")))
    }
}

/// Tells open dashboards a job's state changed, through its source.
fn job_changed(ws: &Workspace, source: String) -> StatusCode {
    let _ = ws.events.send(Event::SourceUpdated { source_id: source });
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JobSnoozeBody {
    until: Option<DateTime<Utc>>,
    #[serde(default)]
    until_status_changes: bool,
}

/// Snoozes a job until a time (`{"until": ...}`) or until its status changes
/// (`{"until_status_changes": true}`).
pub async fn snooze_job(
    State(ws): State<AppState>,
    Path((source, job)): Path<(String, String)>,
    Json(body): Json<serde_json::Value>,
) -> ApiResult<StatusCode> {
    let snooze = match serde_json::from_value::<JobSnoozeBody>(body) {
        Ok(JobSnoozeBody {
            until: Some(until),
            until_status_changes: false,
        }) => Snooze::Until(until),
        Ok(JobSnoozeBody {
            until: None,
            until_status_changes: true,
        }) => Snooze::UntilStatusChanges,
        _ => {
            return Err(ApiError::BadRequest(
                "give `until` or `until_status_changes: true`".to_string(),
            ));
        }
    };
    find_job(&ws, &source, &job).await?;
    jobs::snooze(&ws.pool, &source, &job, snooze).await?;
    Ok(job_changed(&ws, source))
}

pub async fn unsnooze_job(
    State(ws): State<AppState>,
    Path((source, job)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    find_job(&ws, &source, &job).await?;
    jobs::unsnooze(&ws.pool, &source, &job).await?;
    Ok(job_changed(&ws, source))
}

pub async fn hide_job(
    State(ws): State<AppState>,
    Path((source, job)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    find_job(&ws, &source, &job).await?;
    jobs::hide(&ws.pool, &source, &job).await?;
    Ok(job_changed(&ws, source))
}

/// Takes a context's notifications waiting to be shown, which no other
/// request then gets. Browsers showing the context ask every minute, which
/// is how it's known that one is.
pub async fn claim_notifications(
    State(ws): State<AppState>,
    Path(context): Path<String>,
) -> ApiResult<Json<Vec<Notification>>> {
    find_context(&ws, &context).await?;
    let now = Utc::now();
    // Snoozes that ran out unnoticed, as while the computer slept, must count
    // as missed if the claim starts afresh, not be noticed just after it.
    if notifications::sweep(&ws.pool, now).await? {
        // Some may be other contexts'.
        let _ = ws.events.send(Event::NotificationsWaiting);
    }
    Ok(Json(notifications::claim(&ws.pool, &context, now).await?))
}

pub async fn activity(State(ws): State<AppState>) -> StatusCode {
    if ws.activity.ping() {
        // The dashboard was idle; refresh everything not fetched recently.
        for running in ws.all_running() {
            running.handle.wake_if_stale();
        }
    }
    StatusCode::NO_CONTENT
}

pub async fn events(
    State(ws): State<AppState>,
) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    let events = BroadcastStream::new(ws.events.subscribe());
    let stream = events
        .filter_map(|event| async move {
            let event = match event {
                Ok(event) => SseEvent::default().json_data(event),
                // The client fell behind and events were dropped; it has to
                // reload everything.
                Err(BroadcastStreamRecvError::Lagged(_)) => {
                    Ok(SseEvent::default().data(r#"{"type":"missed-events"}"#))
                }
            };
            event.ok().map(Ok)
        })
        .take_until(async move { ws.shutting_down().await });
    Sse::new(stream).keep_alive(KeepAlive::default())
}
