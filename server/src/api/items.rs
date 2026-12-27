//! Items, their groups' state, the agenda's events, jobs, notifications,
//! refreshing and change events.

use std::collections::{BTreeMap, BTreeSet, HashSet};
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

/// Which of an item's dates to change.
#[derive(Debug, Clone, Copy, PartialEq)]
enum DateKind {
    Due,
    Scheduled,
}

/// Sets or, with none, removes a date of every item in a group. Every source
/// of an item that can hold the date is changed, whichever contexts it's in, as
/// they share the item's date; for an item none of whose sources can, the date
/// is kept here (see [`db::set_user_due`]).
///
/// One item's failure doesn't stop the others being changed, but one that
/// failed keeps the date it had, and the error names each. Nothing is changed
/// if a source to be written to isn't running.
async fn set_dates(
    ws: &Workspace,
    group: i64,
    kind: DateKind,
    date: Option<NaiveDate>,
) -> ApiResult<StatusCode> {
    let items = db::group_item_copies(&ws.pool, group).await?;
    if items.is_empty() {
        return Err(unknown_group(group));
    }
    let capability = match kind {
        DateKind::Due => Capabilities::EDIT_DUE,
        DateKind::Scheduled => Capabilities::EDIT_SCHEDULED,
    };
    let mut writes = Vec::new();
    for item in &items {
        let record = find_source(ws, &item.source_id).await?;
        if ws.capabilities(&record).contains(capability) {
            let running = ws
                .running(&item.source_id)
                .ok_or_else(|| ApiError::Conflict("the source isn't running".to_string()))?;
            writes.push((item, running));
        }
    }

    // Several sources can have copies of an item, so what became of it is
    // told by its URL.
    let mut held: HashSet<&str> = HashSet::new();
    let mut failed: HashSet<&str> = HashSet::new();
    let mut errors: Vec<String> = Vec::new();
    let mut changed: BTreeMap<&str, &RunningSource> = BTreeMap::new();
    for (item, running) in &writes {
        let result = match kind {
            DateKind::Due => running.source.set_due(&item.item_id, date).await,
            DateKind::Scheduled => running.source.set_scheduled(&item.item_id, date).await,
        };
        match result {
            Ok(true) => {
                held.insert(&item.url);
                changed.insert(&item.source_id, running);
            }
            Ok(false) => {}
            Err(error) => {
                failed.insert(&item.url);
                // Copies of an item can fail alike.
                let error = format!("\"{}\": {error}", item.title);
                if !errors.contains(&error) {
                    errors.push(error);
                }
            }
        }
    }

    let urls: BTreeSet<&str> = items.iter().map(|item| item.url.as_str()).collect();
    for url in urls {
        let kept = if held.contains(url) {
            None
        } else if failed.contains(url) {
            continue;
        } else {
            date
        };
        match kind {
            // Noted as cleared even if its source took that, as the source's
            // default would be given to it otherwise. Before the refreshes, as
            // the request can be dropped during them.
            DateKind::Due => db::set_user_due(&ws.pool, url, kept, date.is_none()).await?,
            DateKind::Scheduled => db::set_user_scheduled(&ws.pool, url, kept).await?,
        }
    }
    info!(
        group,
        ?kind,
        ?date,
        items = items.len(),
        ?held,
        ?failed,
        "user set the group's date"
    );

    for running in changed.values() {
        running.handle.refresh().await;
    }
    if kind == DateKind::Due && date.is_none() {
        for url in &held {
            db::confirm_due_cleared(&ws.pool, url).await?;
        }
    }
    let status = state_changed(ws, group);
    if errors.is_empty() {
        return Ok(status);
    }
    let kind = match kind {
        DateKind::Due => "due",
        DateKind::Scheduled => "scheduled",
    };
    Err(ApiError::Upstream(format!(
        "Couldn't change the {kind} date of {}",
        errors.join("; ")
    )))
}

#[derive(Deserialize)]
pub struct DueBody {
    /// The date, `YYYY-MM-DD`. Null removes the items' due dates.
    due: Option<NaiveDate>,
}

/// Sets the due date of a group's items, or with none removes it, default
/// ones included (see [`set_dates`]).
pub async fn set_due(
    State(ws): State<AppState>,
    Path(group): Path<i64>,
    Json(body): Json<DueBody>,
) -> ApiResult<StatusCode> {
    set_dates(&ws, group, DateKind::Due, body.due).await
}

#[derive(Deserialize)]
pub struct ScheduledBody {
    /// The date to schedule the group's items for, `YYYY-MM-DD`. Null removes
    /// their scheduled dates.
    scheduled: Option<NaiveDate>,
}

/// Sets the day a group's items are scheduled for, or with none removes it
/// (see [`set_dates`]).
pub async fn set_scheduled(
    State(ws): State<AppState>,
    Path(group): Path<i64>,
    Json(body): Json<ScheduledBody>,
) -> ApiResult<StatusCode> {
    set_dates(&ws, group, DateKind::Scheduled, body.scheduled).await
}

#[derive(Deserialize)]
pub struct TitleBody {
    title: String,
    /// The item's new description (empty to remove it), only used when it's
    /// renamed in its source.
    description: Option<String>,
}

/// Gives a group a title, or names the item of a group of one. If one of the
/// item's sources can rename it, it's renamed in the source instead, along with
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
    let items = db::group_items(&ws.pool, group).await?;
    // Several sources can have copies of one item.
    if items.iter().all(|item| item.url == items[0].url) {
        for item in &items {
            let record = find_source(&ws, &item.source_id).await?;
            if !ws.capabilities(&record).contains(Capabilities::RENAME) {
                continue;
            }
            let running = ws
                .running(&item.source_id)
                .ok_or_else(|| ApiError::Conflict("the source isn't running".to_string()))?;
            running
                .source
                .rename(
                    &item.item_id,
                    title,
                    body.description.as_deref().map(str::trim),
                )
                .await
                .map_err(|error| ApiError::Upstream(error.to_string()))?;
            db::clear_item_title(&ws.pool, &item.source_id, &item.item_id).await?;
            // The copy listed can be any of them.
            let sources: BTreeSet<&str> = items.iter().map(|i| i.source_id.as_str()).collect();
            for running in sources.into_iter().filter_map(|id| ws.running(id)) {
                running.handle.refresh().await;
            }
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
    db::clear_item_title(&ws.pool, &source, &item).await?;
    running.handle.refresh().await;
    Ok(StatusCode::NO_CONTENT)
}

/// Clears a group's title, so it shows its summary or its lead's again, or
/// the user's name for the item of a group of one, so it shows its source's.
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
