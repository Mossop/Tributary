//! Items, refreshing and change events.

use std::convert::Infallible;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use chrono::{DateTime, Utc};
use futures::{Stream, StreamExt};
use serde::Deserialize;
use tokio_stream::wrappers::BroadcastStream;

use super::{ApiError, ApiResult, AppState, find_context, find_source};
use crate::Workspace;
use crate::db::{self, Filter, Item};
use crate::events::Event;
use crate::settings;
use crate::sources::Capabilities;

/// The URL of an item, which its state is kept by.
async fn find_item(ws: &Workspace, source_id: &str, item_id: &str) -> ApiResult<String> {
    find_source(ws, source_id).await?;
    db::item_url(&ws.pool, source_id, item_id)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("unknown item `{item_id}`")))
}

async fn items(ws: &Workspace, context: &str, filter: Filter) -> ApiResult<Json<Vec<Item>>> {
    find_context(ws, context).await?;
    let source_ids = settings::context_source_ids(&ws.pool, context).await?;
    let source_ids: Vec<&str> = source_ids.iter().map(String::as_str).collect();
    Ok(Json(
        db::list_items(&ws.pool, &source_ids, filter, Utc::now()).await?,
    ))
}

pub async fn context_items(
    State(ws): State<AppState>,
    Path(context): Path<String>,
) -> ApiResult<Json<Vec<Item>>> {
    items(&ws, &context, Filter::Active).await
}

pub async fn context_snoozed(
    State(ws): State<AppState>,
    Path(context): Path<String>,
) -> ApiResult<Json<Vec<Item>>> {
    items(&ws, &context, Filter::Snoozed).await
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

fn state_changed(ws: &Workspace, source_id: String, item_id: String) -> StatusCode {
    let _ = ws
        .events
        .send(Event::ItemStateChanged { source_id, item_id });
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
pub struct SnoozeBody {
    /// Snooze until this time, or forever if null.
    until: Option<DateTime<Utc>>,
}

pub async fn snooze_item(
    State(ws): State<AppState>,
    Path((source, item)): Path<(String, String)>,
    Json(body): Json<SnoozeBody>,
) -> ApiResult<StatusCode> {
    let url = find_item(&ws, &source, &item).await?;
    db::set_snooze(&ws.pool, &url, body.until).await?;
    Ok(state_changed(&ws, source, item))
}

pub async fn unsnooze_item(
    State(ws): State<AppState>,
    Path((source, item)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let url = find_item(&ws, &source, &item).await?;
    db::clear_snooze(&ws.pool, &url).await?;
    Ok(state_changed(&ws, source, item))
}

#[derive(Deserialize)]
pub struct DueBody {
    /// Null removes the item's due date, for sources that can.
    due: Option<DateTime<Utc>>,
}

/// Sets an item's due date. Sources that can edit due dates change the item
/// itself; others get an override.
pub async fn set_due(
    State(ws): State<AppState>,
    Path((source, item)): Path<(String, String)>,
    Json(body): Json<DueBody>,
) -> ApiResult<StatusCode> {
    let url = find_item(&ws, &source, &item).await?;
    let record = find_source(&ws, &source).await?;
    let edits_due = ws
        .registry
        .get(&record.kind)
        .is_some_and(|t| t.capabilities.contains(Capabilities::EDIT_DUE));
    if !edits_due {
        let due = body.due.ok_or_else(|| {
            ApiError::BadRequest("this source can't remove due dates".to_string())
        })?;
        db::set_due_override(&ws.pool, &url, Some(due)).await?;
        return Ok(state_changed(&ws, source, item));
    }
    let running = ws
        .running(&source)
        .ok_or_else(|| ApiError::Conflict("the source isn't running".to_string()))?;
    running
        .source
        .set_due(&item, body.due)
        .await
        .map_err(|error| ApiError::Upstream(error.to_string()))?;
    // An override would hide the change.
    db::set_due_override(&ws.pool, &url, None).await?;
    running.handle.refresh().await;
    Ok(state_changed(&ws, source, item))
}

/// Clears the user's override of an item's due date.
pub async fn clear_due(
    State(ws): State<AppState>,
    Path((source, item)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let url = find_item(&ws, &source, &item).await?;
    db::set_due_override(&ws.pool, &url, None).await?;
    Ok(state_changed(&ws, source, item))
}

#[derive(Deserialize)]
pub struct QueueBody {
    /// The start of the day to queue the item for, in the user's time zone.
    day: DateTime<Utc>,
}

pub async fn queue_item(
    State(ws): State<AppState>,
    Path((source, item)): Path<(String, String)>,
    Json(body): Json<QueueBody>,
) -> ApiResult<StatusCode> {
    let url = find_item(&ws, &source, &item).await?;
    db::set_queued_for(&ws.pool, &url, Some(body.day)).await?;
    Ok(state_changed(&ws, source, item))
}

pub async fn unqueue_item(
    State(ws): State<AppState>,
    Path((source, item)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    let url = find_item(&ws, &source, &item).await?;
    db::set_queued_for(&ws.pool, &url, None).await?;
    Ok(state_changed(&ws, source, item))
}

#[derive(Deserialize)]
pub struct CreateBody {
    title: String,
    due: Option<DateTime<Utc>>,
}

/// Creates an item in a source that can, then refreshes the source so it
/// shows straight away.
pub async fn create_item(
    State(ws): State<AppState>,
    Path(source): Path<String>,
    Json(body): Json<CreateBody>,
) -> ApiResult<StatusCode> {
    let record = find_source(&ws, &source).await?;
    let creates = ws
        .registry
        .get(&record.kind)
        .is_some_and(|t| t.capabilities.contains(Capabilities::CREATE));
    if !creates {
        return Err(ApiError::BadRequest(
            "this source can't create items".to_string(),
        ));
    }
    let title = body.title.trim();
    if title.is_empty() {
        return Err(ApiError::BadRequest("a title is required".to_string()));
    }
    let running = ws
        .running(&source)
        .ok_or_else(|| ApiError::Conflict("the source isn't running".to_string()))?;
    running
        .source
        .create(title, body.due)
        .await
        .map_err(|error| ApiError::Upstream(error.to_string()))?;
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
            let event = event.ok()?;
            SseEvent::default().json_data(event).ok().map(Ok)
        })
        .take_until(async move { ws.shutting_down().await });
    Sse::new(stream).keep_alive(KeepAlive::default())
}
