//! Desktop notifications: what logs them and what claiming them returns.

mod common;

use axum::http::{Method, StatusCode};
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use common::{TestApp, item, time};
use tributary::events::Event;
use tributary::notifications::{self, sweep};
use tributary::sources::references::{Reference, bugzilla};
use tributary::sources::{ItemKind, JobStatus, SourceItem, SourceJob};

/// Starts an app with a browser showing the default context.
async fn start() -> TestApp {
    let app = common::start().await;
    app.claim("default").await;
    app
}

/// The settings of a source of the test source `key`, named after it.
fn settings(kind: &str, key: &str, contexts: &[&str], notify: bool) -> Value {
    json!({
        "type": kind,
        "name": format!("Source {key}"),
        "contexts": contexts,
        "config": { "key": key },
        "notify": notify,
    })
}

async fn refresh(app: &TestApp, source: &str) {
    let path = format!("/api/sources/{source}/refresh");
    let (status, _) = app.request(Method::POST, &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

/// Creates a source, returning its id once its first fetch, which never
/// notifies, is stored.
async fn create(app: &TestApp, settings: Value) -> String {
    let (status, body) = app
        .request(Method::POST, "/api/sources", Some(settings))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["id"].as_str().unwrap().to_string();
    refresh(app, &id).await;
    id
}

/// Adds a source to the default context (see [`create`]).
async fn add(app: &TestApp, key: &str, notify: bool) -> String {
    create(app, settings("test", key, &["default"], notify)).await
}

/// Saves a source's settings, returning once it has fetched again.
async fn save(app: &TestApp, id: &str, settings: Value) {
    let path = format!("/api/sources/{id}");
    let (status, body) = app.request(Method::PUT, &path, Some(settings)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    refresh(app, id).await;
}

async fn fetch_items(app: &TestApp, key: &str, id: &str, items: Vec<SourceItem>) {
    app.source(key).set_items(items);
    refresh(app, id).await;
}

async fn fetch_jobs(app: &TestApp, key: &str, id: &str, jobs: Vec<SourceJob>) {
    app.source(key).set_jobs(jobs);
    refresh(app, id).await;
}

async fn send(app: &TestApp, method: Method, path: &str, body: Option<Value>) {
    let (status, body) = app.request(method, path, body).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}

/// Claims the default context's notifications.
async fn claim(app: &TestApp) -> Vec<Value> {
    app.claim("default").await
}

/// The titles and bodies of the default context's notifications claimed.
async fn claimed(app: &TestApp) -> Vec<String> {
    claimed_in(app, "default").await
}

/// The titles and bodies of a context's notifications claimed.
async fn claimed_in(app: &TestApp, context: &str) -> Vec<String> {
    app.claim(context)
        .await
        .iter()
        .map(|n| {
            format!(
                "{} | {}",
                n["title"].as_str().unwrap(),
                n["body"].as_str().unwrap()
            )
        })
        .collect()
}

/// `hours` hours from now.
fn hours(hours: i64) -> DateTime<Utc> {
    Utc::now() + TimeDelta::hours(hours)
}

/// Changes when a context's notifications were last claimed to so long ago.
async fn last_claimed(app: &TestApp, context: &str, ago: TimeDelta) {
    sqlx::query("UPDATE contexts SET watched = ?1 WHERE id = ?2")
        .bind((Utc::now() - ago).timestamp_millis())
        .bind(context)
        .execute(&app.pool)
        .await
        .unwrap();
}

/// How many notifications are waiting to be claimed.
async fn logged(app: &TestApp) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM notifications")
        .fetch_one(&app.pool)
        .await
        .unwrap()
}

async fn mute(app: &TestApp, context: &str, muted: bool) {
    let path = format!("/api/contexts/{context}/muted");
    let (status, body) = app.request(Method::PUT, &path, Some(json!(muted))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// The first `count` items.
fn items(count: u32) -> Vec<SourceItem> {
    (1..=count)
        .map(|id| item(&id.to_string(), 1, None))
        .collect()
}

/// Adds a source to the default context with a job in progress about bug 1,
/// so that items about it aren't listed there.
async fn hide_bug(app: &TestApp) {
    let jobs = add(app, "jobs", false).await;
    fetch_jobs(app, "jobs", &jobs, vec![job("j", JobStatus::InProgress)]).await;
}

fn about(id: &str, references: Vec<Reference>) -> SourceItem {
    SourceItem {
        references,
        ..item(id, 1, None)
    }
}

fn review(id: &str, active: u32) -> SourceItem {
    SourceItem {
        kind: ItemKind::Review,
        author_active: Some(time(active)),
        ..about(id, vec![bugzilla(1)])
    }
}

fn job(id: &str, status: JobStatus) -> SourceJob {
    SourceJob {
        id: id.to_string(),
        name: format!("Job {id}"),
        url: format!("https://ci.example/{id}"),
        icon: None,
        status,
        started: time(1),
        finished: None,
        keep_finished: None,
        references: vec![bugzilla(1)],
    }
}

/// Snoozes the group of an item of a source.
async fn snooze(app: &TestApp, id: &str, item: &str, body: Value) {
    let group = app.group(id, item).await;
    let path = format!("/api/groups/{group}/snooze");
    send(app, Method::PUT, &path, Some(body)).await;
}

async fn snooze_job(app: &TestApp, id: &str, job: &str, body: Value) {
    let path = format!("/api/jobs/{id}/{job}/snooze");
    send(app, Method::PUT, &path, Some(body)).await;
}

/// How many `NotificationsWaiting` were sent since last asked.
fn waiting(events: &mut broadcast::Receiver<Event>) -> usize {
    let mut count = 0;
    while let Ok(event) = events.try_recv() {
        if event == Event::NotificationsWaiting {
            count += 1;
        }
    }
    count
}

#[tokio::test]
async fn new_items_notify_once() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    assert_eq!(app.get("/api/sources").await[0]["notify"], true);
    let mut events = app.workspace.events.subscribe();
    assert!(claim(&app).await.is_empty());

    let linked = SourceItem {
        link: Some("https://example.com/open".to_string()),
        ..item("2", 1, None)
    };
    fetch_items(&app, "a", &id, vec![item("1", 1, None), linked.clone()]).await;
    assert_eq!(waiting(&mut events), 1);
    assert_eq!(
        claim(&app).await,
        [
            json!({
                "title": "Item 1",
                "body": "New",
                "url": "https://example.com/1",
                "context": "default",
                "tag": format!("item:{id}:1"),
            }),
            json!({
                "title": "Item 2",
                "body": "New",
                "url": "https://example.com/open",
                "context": "default",
                "tag": format!("item:{id}:2"),
            }),
        ]
    );
    assert!(claim(&app).await.is_empty());

    // Changing isn't being new.
    fetch_items(&app, "a", &id, vec![item("1", 2, None), linked]).await;
    assert_eq!(waiting(&mut events), 0);
    assert!(claim(&app).await.is_empty());
}

#[tokio::test]
async fn claims_at_once_dont_share_notifications() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    fetch_items(&app, "a", &id, items(5)).await;
    let (one, two) = tokio::join!(claim(&app), claim(&app));
    assert_eq!(one.len() + two.len(), 5);
}

#[test]
fn the_event_is_only_its_type() {
    assert_eq!(
        serde_json::to_value(Event::NotificationsWaiting).unwrap(),
        json!({ "type": "notifications-waiting" })
    );
}

#[tokio::test]
async fn sources_dont_notify_unless_asked_to() {
    let app = start().await;
    let id = app.add_source("a", "default").await;
    assert_eq!(app.get("/api/sources").await[0]["notify"], false);
    refresh(&app, &id).await;
    app.source("a").set_jobs(vec![job("j", JobStatus::Failed)]);
    fetch_items(&app, "a", &id, vec![item("1", 1, None)]).await;
    assert!(claim(&app).await.is_empty());
}

#[tokio::test]
async fn the_first_fetch_after_saving_doesnt_notify() {
    let app = start().await;
    app.add_context("work").await;
    add(&app, "a", false).await;
    app.source("a").set_items(vec![item("1", 1, None)]);
    app.source("a")
        .set_jobs(vec![job("j", JobStatus::InProgress)]);
    // Another source of the same test source, so it has them from the start.
    let id = add(&app, "a", true).await;
    assert_eq!(app.items("default").await.as_array().unwrap().len(), 1);
    assert!(claim(&app).await.is_empty());

    // A failed fetch isn't the first.
    app.source("a").set_error("boom");
    save(&app, &id, settings("test", "a", &["default"], true)).await;
    let two = vec![item("1", 1, None), item("2", 1, None)];
    app.source("a").set_jobs(vec![
        job("j", JobStatus::Complete),
        job("k", JobStatus::Failed),
    ]);
    fetch_items(&app, "a", &id, two.clone()).await;
    assert!(claim(&app).await.is_empty());

    // Nor does adding it to another context, even when nothing else changed.
    save(&app, &id, settings("test", "a", &["default", "work"], true)).await;
    assert!(claim(&app).await.is_empty());

    // The next one does.
    app.source("a").set_jobs(Vec::new());
    fetch_items(&app, "a", &id, [two, vec![item("3", 1, None)]].concat()).await;
    assert_eq!(claimed(&app).await, ["Item 3 | New"]);
}

#[tokio::test]
async fn what_arrived_while_the_server_was_down_notifies() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    fetch_items(&app, "a", &id, vec![item("1", 1, None)]).await;
    claim(&app).await;
    let source = app.source("a");
    source.set_items(vec![item("1", 1, None), item("2", 1, None)]);
    let app = app.restart("").await;
    refresh(&app, &id).await;
    assert_eq!(claimed(&app).await, ["Item 2 | New"]);
}

#[tokio::test]
async fn items_not_listed_when_claimed_are_dropped() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    let jobs = add(&app, "jobs", false).await;

    fetch_items(&app, "a", &id, vec![item("gone", 1, None)]).await;
    fetch_items(&app, "a", &id, Vec::new()).await;
    assert!(claim(&app).await.is_empty());

    fetch_items(&app, "a", &id, vec![item("snoozed", 1, None)]).await;
    snooze(&app, &id, "snoozed", json!({ "until": null })).await;
    assert!(claim(&app).await.is_empty());

    fetch_jobs(&app, "jobs", &jobs, vec![job("j", JobStatus::InProgress)]).await;
    fetch_items(&app, "a", &id, vec![about("waiting", vec![bugzilla(1)])]).await;
    assert!(claim(&app).await.is_empty());
}

#[tokio::test]
async fn hidden_kinds_notify() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    let (status, _) = app
        .request(
            Method::PUT,
            "/api/contexts/default/hidden-kinds",
            Some(json!(["task"])),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    fetch_items(&app, "a", &id, vec![item("1", 1, None)]).await;
    assert_eq!(claimed(&app).await, ["Item 1 | New"]);
}

#[tokio::test]
async fn items_in_two_contexts_notify_once() {
    let app = start().await;
    app.add_context("work").await;
    app.claim("work").await;
    let id = create(&app, settings("test", "a", &["default", "work"], true)).await;
    fetch_items(&app, "a", &id, items(1)).await;
    let notifications = claim(&app).await;
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0]["context"], "default");
    assert!(app.claim("work").await.is_empty());

    // Not listed in one, it still is in the other.
    hide_bug(&app).await;
    fetch_items(&app, "a", &id, vec![about("2", vec![bugzilla(1)])]).await;
    let notifications = app.claim("work").await;
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0]["context"], "work");

    // Snoozed in one, it's listed in neither.
    fetch_items(&app, "a", &id, items(3)).await;
    snooze(&app, &id, "3", json!({ "until": null })).await;
    let notifications = app.claim("work").await;
    assert!(notifications.iter().all(|n| n["title"] != "Item 3"));
    assert!(claim(&app).await.is_empty());
}

#[tokio::test]
async fn items_only_another_context_lists_dont_notify() {
    let app = start().await;
    app.add_context("work").await;
    let id = create(&app, settings("test", "a", &["default", "work"], true)).await;
    hide_bug(&app).await;
    fetch_items(&app, "a", &id, vec![about("1", vec![bugzilla(1)])]).await;
    assert_eq!(app.items("work").await.as_array().unwrap().len(), 1);
    assert_eq!(logged(&app).await, 1);
    assert!(claim(&app).await.is_empty());
}

#[tokio::test]
async fn items_only_a_muted_context_lists_dont_notify() {
    let app = start().await;
    app.add_context("work").await;
    let id = create(&app, settings("test", "a", &["default", "work"], true)).await;
    mute(&app, "work", true).await;
    hide_bug(&app).await;
    fetch_items(&app, "a", &id, vec![about("1", vec![bugzilla(1)])]).await;
    assert_eq!(app.items("work").await.as_array().unwrap().len(), 1);
    assert_eq!(logged(&app).await, 1);
    assert!(claim(&app).await.is_empty());
}

#[tokio::test]
async fn an_item_two_sources_list_notifies_once() {
    let app = start().await;
    let a = add(&app, "a", true).await;
    let b = add(&app, "b", true).await;
    fetch_items(&app, "a", &a, vec![item("1", 1, None)]).await;
    // Listed as the other's copy, as it was changed last.
    fetch_items(&app, "b", &b, vec![item("1", 2, None)]).await;
    assert_eq!(claimed(&app).await, ["Item 1 | New"]);
}

#[tokio::test]
async fn items_created_from_the_dashboard_dont_notify() {
    let app = start().await;
    let id = create(&app, settings("test-create", "a", &["default"], true)).await;
    let path = format!("/api/sources/{id}/items");
    send(&app, Method::POST, &path, Some(json!({ "title": "mine" }))).await;
    assert_eq!(app.items("default").await[0]["id"], "mine");
    assert!(claim(&app).await.is_empty());

    // It's only forgiven once.
    fetch_items(&app, "a", &id, Vec::new()).await;
    fetch_items(&app, "a", &id, vec![item("mine", 1, None)]).await;
    assert_eq!(claimed(&app).await, ["Item mine | New"]);
}

#[tokio::test]
async fn groups_back_from_a_timed_snooze_notify_once() {
    let app = start().await;
    let quiet = add(&app, "quiet", false).await;
    let id = add(&app, "a", true).await;
    fetch_items(&app, "quiet", &quiet, vec![item("other", 1, None)]).await;
    let items = vec![
        about("1", vec![bugzilla(1)]),
        about("2", vec![bugzilla(1)]),
        item("3", 1, None),
    ];
    fetch_items(&app, "a", &id, items).await;
    claim(&app).await;
    let until = json!({ "until": hours(1) });
    snooze(&app, &quiet, "other", until.clone()).await;
    snooze(&app, &id, "1", until.clone()).await;
    snooze(&app, &id, "3", until).await;

    assert!(!sweep(&app.pool, Utc::now()).await.unwrap());
    assert!(sweep(&app.pool, hours(2)).await.unwrap());
    let snoozes: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM item_snoozes")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(snoozes, 0);
    assert!(!sweep(&app.pool, hours(2)).await.unwrap());

    // Named as the dashboard does: by the title the user gave it, else the
    // summary of several items.
    sqlx::query("UPDATE groups SET summary = 'Summary'")
        .execute(&app.pool)
        .await
        .unwrap();
    let group = app.group(&id, "1").await;
    let single = app.group(&id, "3").await;
    assert_eq!(
        claim(&app).await,
        [
            json!({
                "title": "Summary",
                "body": "Back from snooze",
                "url": null,
                "context": "default",
                "tag": format!("group:default:{group}"),
            }),
            json!({
                "title": "Item 3",
                "body": "Back from snooze",
                "url": "https://example.com/3",
                "context": "default",
                "tag": format!("group:default:{single}"),
            }),
        ]
    );
    let path = format!("/api/groups/{group}/title");
    let title = json!({ "title": "Mine" });
    send(&app, Method::PUT, &path, Some(title)).await;
    snooze(&app, &id, "1", json!({ "until": hours(1) })).await;
    sweep(&app.pool, hours(2)).await.unwrap();
    assert_eq!(claimed(&app).await, ["Mine | Back from snooze"]);

    // An item on its own by the user's name for it.
    let path = format!("/api/groups/{single}/title");
    let title = json!({ "title": "My item" });
    send(&app, Method::PUT, &path, Some(title)).await;
    snooze(&app, &id, "3", json!({ "until": hours(1) })).await;
    sweep(&app.pool, hours(2)).await.unwrap();
    assert_eq!(claimed(&app).await, ["My item | Back from snooze"]);
}

#[tokio::test]
async fn new_items_notify_with_the_users_name_for_them() {
    let app = start().await;
    let quiet = add(&app, "quiet", false).await;
    fetch_items(&app, "quiet", &quiet, vec![item("1", 1, None)]).await;
    let group = app.group(&quiet, "1").await;
    let title = json!({ "title": "Mine" });
    let path = format!("/api/groups/{group}/title");
    send(&app, Method::PUT, &path, Some(title)).await;
    claim(&app).await;
    let id = add(&app, "a", true).await;
    fetch_items(&app, "a", &id, vec![item("1", 1, None)]).await;
    assert_eq!(claimed(&app).await, ["Mine | New"]);
}

#[tokio::test]
async fn a_snooze_that_ran_out_as_its_group_merged_notifies() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    let quiet = add(&app, "quiet", false).await;
    let items = vec![about("1", vec![bugzilla(1)]), about("2", vec![bugzilla(2)])];
    fetch_items(&app, "a", &id, items).await;
    claim(&app).await;
    // Over already, but not swept yet.
    snooze(&app, &id, "1", json!({ "until": hours(-1) })).await;
    let both = about("both", vec![bugzilla(1), bugzilla(2)]);
    fetch_items(&app, "quiet", &quiet, vec![both]).await;
    assert!(!sweep(&app.pool, Utc::now()).await.unwrap());
    let notifications = claim(&app).await;
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0]["body"], "Back from snooze");
}

#[tokio::test]
async fn replies_waking_a_group_notify() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    fetch_items(&app, "a", &id, vec![review("r", 2)]).await;
    claim(&app).await;
    snooze(&app, &id, "r", json!({ "until_reply": true })).await;
    fetch_items(
        &app,
        "a",
        &id,
        vec![SourceItem {
            modified: time(3),
            ..review("r", 2)
        }],
    )
    .await;
    assert!(claim(&app).await.is_empty());
    fetch_items(&app, "a", &id, vec![review("r", 4)]).await;
    assert_eq!(claimed(&app).await, ["Item r | Back from snooze"]);
}

#[tokio::test]
async fn new_items_waking_a_group_notify_once() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    let quiet = add(&app, "quiet", false).await;
    let first = about("1", vec![bugzilla(1)]);
    fetch_items(&app, "a", &id, vec![first.clone()]).await;
    claim(&app).await;

    // From a source that doesn't notify, the group does.
    snooze(&app, &id, "1", json!({ "until": null })).await;
    let mut events = app.workspace.events.subscribe();
    fetch_items(&app, "quiet", &quiet, vec![about("q", vec![bugzilla(1)])]).await;
    assert_eq!(waiting(&mut events), 1);
    let notifications = claimed(&app).await;
    assert_eq!(notifications.len(), 1);
    assert!(notifications[0].ends_with("Back from snooze"));

    // From one that does, only the item.
    snooze(&app, &id, "1", json!({ "until": null })).await;
    fetch_items(&app, "a", &id, vec![first, about("2", vec![bugzilla(1)])]).await;
    assert_eq!(claimed(&app).await, ["Item 2 | New"]);
}

/// Starts an app with a shared source, whose items 1 and 2 are both about
/// bug 1, and another source in the context "work" listing only item 2,
/// each notifying. Everything so far is claimed.
async fn start_shared() -> (TestApp, String, String) {
    let app = start().await;
    app.add_context("work").await;
    app.claim("work").await;
    let id = add(&app, "a", true).await;
    let work = create(&app, settings("test", "w", &["work"], true)).await;
    let two = about("2", vec![bugzilla(1)]);
    let one = about("1", vec![bugzilla(1)]);
    fetch_items(&app, "a", &id, vec![one, two.clone()]).await;
    fetch_items(&app, "w", &work, vec![two]).await;
    claim(&app).await;
    app.claim("work").await;
    (app, id, work)
}

#[tokio::test]
async fn a_group_coming_back_notifies_in_each_context() {
    let (app, id, work) = start_shared().await;
    let body = |titles: &[String]| {
        assert_eq!(titles.len(), 1, "{titles:?}");
        assert!(titles[0].ends_with("Back from snooze"), "{titles:?}");
    };

    // Its time running out.
    snooze(&app, &id, "1", json!({ "until": hours(1) })).await;
    assert!(app.items("work").await.as_array().unwrap().is_empty());
    assert!(sweep(&app.pool, hours(2)).await.unwrap());
    body(&claimed(&app).await);
    body(&claimed_in(&app, "work").await);
    assert!(!sweep(&app.pool, hours(2)).await.unwrap());

    // A new item in the other.
    snooze(&app, &id, "1", json!({ "until": null })).await;
    let new = about("3", vec![bugzilla(1)]);
    let two = about("2", vec![bugzilla(1)]);
    fetch_items(&app, "w", &work, vec![two, new]).await;
    assert_eq!(claimed_in(&app, "work").await, ["Item 3 | New"]);
    body(&claimed(&app).await);
}

#[tokio::test]
async fn unsnoozing_by_hand_doesnt_notify_in_other_contexts() {
    let (app, id, work) = start_shared().await;
    for until in [json!(hours(1)), Value::Null] {
        snooze(&app, &id, "1", json!({ "until": until })).await;
        let group = app.group(&work, "2").await;
        let path = format!("/api/groups/{group}/snooze");
        send(&app, Method::DELETE, &path, None).await;
        assert_eq!(app.items("default").await.as_array().unwrap().len(), 2);
        assert!(!sweep(&app.pool, hours(2)).await.unwrap());
        assert_eq!(logged(&app).await, 0);
    }
}

#[tokio::test]
async fn a_new_sources_items_waking_a_group_dont_notify() {
    let app = start().await;
    let quiet = add(&app, "quiet", false).await;
    let one = vec![about("1", vec![bugzilla(1)])];
    fetch_items(&app, "quiet", &quiet, one).await;
    add(&app, "a", false).await;
    app.source("a")
        .set_items(vec![about("2", vec![bugzilla(1)])]);
    snooze(&app, &quiet, "1", json!({ "until": null })).await;
    add(&app, "a", true).await;
    assert_eq!(app.items("default").await.as_array().unwrap().len(), 2);
    assert!(claim(&app).await.is_empty());
}

#[tokio::test]
async fn unsnoozing_by_hand_doesnt_notify() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    app.source("a").set_jobs(vec![job("j", JobStatus::Failed)]);
    fetch_items(&app, "a", &id, vec![item("1", 1, None)]).await;
    claim(&app).await;

    snooze(&app, &id, "1", json!({ "until": hours(1) })).await;
    let group = app.group(&id, "1").await;
    let path = format!("/api/groups/{group}/snooze");
    send(&app, Method::DELETE, &path, None).await;

    // Even if the job's status changed while it was snoozed.
    snooze_job(&app, &id, "j", json!({ "until": hours(1) })).await;
    fetch_jobs(&app, "a", &id, vec![job("j", JobStatus::Complete)]).await;
    let path = format!("/api/jobs/{id}/j/snooze");
    send(&app, Method::DELETE, &path, None).await;

    assert!(!sweep(&app.pool, hours(2)).await.unwrap());
    let mut changed = job("j", JobStatus::Complete);
    changed.name = "Renamed".to_string();
    fetch_jobs(&app, "a", &id, vec![changed]).await;
    assert!(claim(&app).await.is_empty());
}

#[tokio::test]
async fn jobs_notify_of_each_status() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    fetch_jobs(&app, "a", &id, vec![job("j", JobStatus::InProgress)]).await;
    assert_eq!(
        claim(&app).await,
        [json!({
            "title": "Job j",
            "body": "Started",
            "url": "https://ci.example/j",
            "context": "default",
            "tag": format!("job:{id}:j"),
        })]
    );
    fetch_jobs(&app, "a", &id, vec![job("j", JobStatus::Failed)]).await;
    assert_eq!(claimed(&app).await, ["Job j | Failed"]);

    // One already finished when it appears does too. Several changes before
    // they're claimed are one, of how it is now.
    for (j, k) in [
        (JobStatus::InProgress, JobStatus::Complete),
        (JobStatus::Cancelled, JobStatus::Complete),
    ] {
        fetch_jobs(&app, "a", &id, vec![job("j", j), job("k", k)]).await;
    }
    assert_eq!(
        claimed(&app).await,
        ["Job j | Cancelled", "Job k | Complete"]
    );

    // Gone before it's claimed.
    fetch_jobs(&app, "a", &id, vec![job("l", JobStatus::Complete)]).await;
    fetch_jobs(&app, "a", &id, Vec::new()).await;
    assert!(claim(&app).await.is_empty());
}

#[tokio::test]
async fn hidden_jobs_dont_notify() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    fetch_jobs(&app, "a", &id, vec![job("j", JobStatus::InProgress)]).await;
    snooze_job(&app, &id, "j", json!({ "until": hours(1) })).await;
    let path = format!("/api/jobs/{id}/j/hide");
    send(&app, Method::POST, &path, None).await;
    // Hidden before it was claimed.
    assert!(claim(&app).await.is_empty());
    fetch_jobs(&app, "a", &id, vec![job("j", JobStatus::Failed)]).await;
    assert!(!sweep(&app.pool, hours(2)).await.unwrap());
    fetch_jobs(&app, "a", &id, vec![job("j", JobStatus::Complete)]).await;
    assert!(claim(&app).await.is_empty());
}

#[tokio::test]
async fn jobs_snoozed_until_their_status_changes_notify_when_it_does() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    fetch_jobs(&app, "a", &id, vec![job("j", JobStatus::InProgress)]).await;
    claim(&app).await;
    let body = json!({ "until_status_changes": true });
    snooze_job(&app, &id, "j", body).await;
    let mut renamed = job("j", JobStatus::InProgress);
    renamed.name = "Renamed".to_string();
    fetch_jobs(&app, "a", &id, vec![renamed]).await;
    assert!(claim(&app).await.is_empty());
    fetch_jobs(&app, "a", &id, vec![job("j", JobStatus::Complete)]).await;
    assert_eq!(claimed(&app).await, ["Job j | Complete"]);
}

#[tokio::test]
async fn jobs_back_from_a_timed_snooze_notify_if_their_status_changed() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    let running = || {
        vec![
            job("j", JobStatus::InProgress),
            job("k", JobStatus::InProgress),
        ]
    };
    fetch_jobs(&app, "a", &id, running()).await;
    claim(&app).await;
    for job in ["j", "k"] {
        snooze_job(&app, &id, job, json!({ "until": hours(1) })).await;
    }
    let mut jobs = running();
    jobs[0].status = JobStatus::Complete;
    fetch_jobs(&app, "a", &id, jobs.clone()).await;
    assert!(!sweep(&app.pool, Utc::now()).await.unwrap());
    assert!(claim(&app).await.is_empty());

    assert!(sweep(&app.pool, hours(2)).await.unwrap());
    assert_eq!(claimed(&app).await, ["Job j | Complete"]);
    assert!(!sweep(&app.pool, hours(2)).await.unwrap());

    // Having ended, changes notify as they come.
    jobs[1].status = JobStatus::Failed;
    fetch_jobs(&app, "a", &id, jobs).await;
    assert_eq!(claimed(&app).await, ["Job k | Failed"]);
}

#[tokio::test]
async fn turning_notifications_on_doesnt_bring_up_the_past() {
    let app = start().await;
    let id = add(&app, "a", false).await;
    app.source("a").set_items(vec![item("1", 1, None)]);
    fetch_jobs(&app, "a", &id, vec![job("j", JobStatus::InProgress)]).await;
    fetch_jobs(&app, "a", &id, vec![job("j", JobStatus::Complete)]).await;
    save(&app, &id, settings("test", "a", &["default"], true)).await;
    // Another store, which isn't kept quiet.
    let jobs = vec![
        job("j", JobStatus::Complete),
        job("k", JobStatus::InProgress),
    ];
    fetch_jobs(&app, "a", &id, jobs).await;
    assert_eq!(claimed(&app).await, ["Job k | Started"]);
}

#[tokio::test]
async fn unclaimed_notifications_are_dropped_after_five_minutes() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    fetch_items(&app, "a", &id, items(1)).await;
    let later = |minutes| Utc::now() + TimeDelta::minutes(minutes);
    assert!(!sweep(&app.pool, later(4)).await.unwrap());
    assert_eq!(logged(&app).await, 1);
    assert!(!sweep(&app.pool, later(6)).await.unwrap());
    assert_eq!(logged(&app).await, 0);
}

#[tokio::test]
async fn claims_take_only_the_contexts_own() {
    let app = start().await;
    app.add_context("work").await;
    app.claim("work").await;
    let home = add(&app, "home", true).await;
    let work = create(&app, settings("test", "work", &["work"], true)).await;
    fetch_items(&app, "home", &home, vec![item("h", 1, None)]).await;
    fetch_items(&app, "work", &work, vec![item("w", 1, None)]).await;
    // Groups too, which are logged with their context.
    for (id, item) in [(&home, "h"), (&work, "w")] {
        snooze(&app, id, item, json!({ "until": hours(1) })).await;
    }
    // Two hours from now the new items' are too old, leaving the groups'.
    assert!(sweep(&app.pool, hours(2)).await.unwrap());
    fetch_jobs(&app, "home", &home, vec![job("h", JobStatus::Failed)]).await;
    fetch_jobs(&app, "work", &work, vec![job("w", JobStatus::Failed)]).await;
    assert_eq!(
        claimed_in(&app, "work").await,
        ["Item w | Back from snooze", "Job w | Failed"]
    );
    assert_eq!(
        claimed(&app).await,
        ["Item h | Back from snooze", "Job h | Failed"]
    );
}

#[tokio::test]
async fn unknown_contexts_cant_be_claimed_for() {
    let app = start().await;
    let path = "/api/contexts/nope/notifications/claim";
    let (status, _) = app.request(Method::POST, path, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_first_claim_starts_afresh() {
    let app = common::start().await;
    let id = add(&app, "a", true).await;
    fetch_items(&app, "a", &id, items(1)).await;
    assert_eq!(logged(&app).await, 1);
    assert!(claim(&app).await.is_empty());
    assert_eq!(logged(&app).await, 0);

    // What the next fetch brings was missed too, but not the one after.
    fetch_items(&app, "a", &id, items(2)).await;
    assert!(claim(&app).await.is_empty());
    fetch_items(&app, "a", &id, items(3)).await;
    assert_eq!(claimed(&app).await, ["Item 3 | New"]);
}

#[tokio::test]
async fn a_claim_after_a_gap_starts_afresh() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    fetch_items(&app, "a", &id, vec![item("1", 1, None)]).await;
    claim(&app).await;
    snooze(&app, &id, "1", json!({ "until": hours(1) })).await;

    last_claimed(&app, "default", TimeDelta::minutes(6)).await;
    assert!(sweep(&app.pool, hours(2)).await.unwrap());
    fetch_jobs(&app, "a", &id, vec![job("j", JobStatus::Failed)]).await;
    assert_eq!(logged(&app).await, 2);
    assert!(claim(&app).await.is_empty());
    assert_eq!(logged(&app).await, 0);

    app.source("a")
        .set_jobs(vec![job("j", JobStatus::Complete)]);
    fetch_items(&app, "a", &id, items(2)).await;
    assert!(claim(&app).await.is_empty());
    app.source("a").set_jobs(vec![job("j", JobStatus::Failed)]);
    fetch_items(&app, "a", &id, items(3)).await;
    assert_eq!(claimed(&app).await, ["Item 3 | New", "Job j | Failed"]);
}

#[tokio::test]
async fn missed_items_wake_groups_quietly() {
    let app = start().await;
    let a = add(&app, "a", true).await;
    let b = add(&app, "b", true).await;
    let one = about("1", vec![bugzilla(1)]);
    fetch_items(&app, "a", &a, vec![one.clone()]).await;
    snooze(&app, &a, "1", json!({ "until": null })).await;
    last_claimed(&app, "default", TimeDelta::minutes(6)).await;
    assert!(claim(&app).await.is_empty());

    // One source has caught up when the other brings what was missed.
    refresh(&app, &a).await;
    let two = about("2", vec![bugzilla(1)]);
    fetch_items(&app, "b", &b, vec![two.clone()]).await;
    assert_eq!(app.items("default").await.as_array().unwrap().len(), 2);
    assert!(claim(&app).await.is_empty());

    // Then both have.
    fetch_items(&app, "b", &b, vec![two, about("3", vec![bugzilla(1)])]).await;
    assert_eq!(claimed(&app).await, ["Item 3 | New"]);
}

#[tokio::test]
async fn missed_replies_wake_groups_quietly() {
    let app = start().await;
    let a = add(&app, "a", true).await;
    let b = add(&app, "b", true).await;
    fetch_items(&app, "a", &a, vec![about("1", vec![bugzilla(1)])]).await;
    fetch_items(&app, "b", &b, vec![review("r", 2)]).await;
    snooze(&app, &b, "r", json!({ "until_reply": true })).await;
    last_claimed(&app, "default", TimeDelta::minutes(6)).await;
    assert!(claim(&app).await.is_empty());

    refresh(&app, &a).await;
    fetch_items(&app, "b", &b, vec![review("r", 4)]).await;
    assert_eq!(app.items("default").await.as_array().unwrap().len(), 2);
    assert!(claim(&app).await.is_empty());

    snooze(&app, &b, "r", json!({ "until_reply": true })).await;
    fetch_items(&app, "b", &b, vec![review("r", 5)]).await;
    let notifications = claimed(&app).await;
    assert_eq!(notifications.len(), 1);
    assert!(notifications[0].ends_with("Back from snooze"));
}

// The background sweep may run at any point in the next three, which doesn't
// change what they check.

#[tokio::test]
async fn a_snooze_that_ran_out_unnoticed_during_a_gap_was_missed() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    fetch_items(&app, "a", &id, items(1)).await;
    claim(&app).await;
    snooze(&app, &id, "1", json!({ "until": hours(-1) })).await;
    last_claimed(&app, "default", TimeDelta::minutes(6)).await;
    assert!(claim(&app).await.is_empty());
    assert!(claim(&app).await.is_empty());
    assert!(!sweep(&app.pool, Utc::now()).await.unwrap());
    assert!(claim(&app).await.is_empty());
}

#[tokio::test]
async fn a_claim_notices_snoozes_that_ran_out() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    fetch_items(&app, "a", &id, items(1)).await;
    claim(&app).await;
    snooze(&app, &id, "1", json!({ "until": hours(-1) })).await;
    assert_eq!(claimed(&app).await, ["Item 1 | Back from snooze"]);
    assert!(claim(&app).await.is_empty());
}

#[tokio::test]
async fn a_claim_announces_other_contexts_snoozes_that_ran_out() {
    let app = start().await;
    app.add_context("work").await;
    app.claim("work").await;
    let id = create(&app, settings("test", "a", &["work"], true)).await;
    fetch_items(&app, "a", &id, items(1)).await;
    app.claim("work").await;
    let mut events = app.workspace.events.subscribe();
    snooze(&app, &id, "1", json!({ "until": hours(-1) })).await;
    assert!(claim(&app).await.is_empty());
    assert_eq!(waiting(&mut events), 1);
    assert_eq!(
        claimed_in(&app, "work").await,
        ["Item 1 | Back from snooze"]
    );
    // Claiming again on hearing of it announces nothing more.
    assert_eq!(waiting(&mut events), 0);
}

#[tokio::test]
async fn an_unchanged_fetch_ends_the_quiet() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    fetch_items(&app, "a", &id, items(1)).await;
    last_claimed(&app, "default", TimeDelta::minutes(6)).await;
    assert!(claim(&app).await.is_empty());

    // Nothing was missed, so what the next one brings is news.
    refresh(&app, &id).await;
    fetch_items(&app, "a", &id, items(2)).await;
    assert_eq!(claimed(&app).await, ["Item 2 | New"]);
}

#[tokio::test]
async fn a_failed_fetch_keeps_the_quiet() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    fetch_items(&app, "a", &id, items(1)).await;
    last_claimed(&app, "default", TimeDelta::minutes(6)).await;
    assert!(claim(&app).await.is_empty());

    app.source("a").set_error("boom");
    refresh(&app, &id).await;
    fetch_items(&app, "a", &id, items(2)).await;
    assert!(claim(&app).await.is_empty());
    fetch_items(&app, "a", &id, items(3)).await;
    assert_eq!(claimed(&app).await, ["Item 3 | New"]);
}

#[tokio::test]
async fn a_short_gap_loses_nothing() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    fetch_items(&app, "a", &id, items(1)).await;
    last_claimed(&app, "default", TimeDelta::minutes(4)).await;
    let app = app.restart("").await;
    refresh(&app, &id).await;
    fetch_items(&app, "a", &id, items(2)).await;
    assert_eq!(claimed(&app).await, ["Item 1 | New", "Item 2 | New"]);
}

#[tokio::test]
async fn what_happens_in_a_context_not_watched_is_never_shown() {
    let app = start().await;
    app.add_context("work").await;
    let id = create(&app, settings("test", "a", &["work"], true)).await;
    fetch_items(&app, "a", &id, items(1)).await;
    // Watching another context doesn't show them.
    assert!(claim(&app).await.is_empty());
    assert!(app.claim("work").await.is_empty());
    assert_eq!(logged(&app).await, 0);
}

#[tokio::test]
async fn shared_sources_notify_whichever_of_their_contexts_is_watched() {
    let app = start().await;
    app.add_context("work").await;
    let id = create(&app, settings("test", "a", &["default", "work"], true)).await;

    // Only one is.
    fetch_items(&app, "a", &id, items(1)).await;
    assert_eq!(claimed(&app).await, ["Item 1 | New"]);

    // The other being opened doesn't silence it, as it's news to this one.
    fetch_items(&app, "a", &id, items(2)).await;
    assert!(app.claim("work").await.is_empty());
    assert_eq!(claimed(&app).await, ["Item 2 | New"]);
    fetch_items(&app, "a", &id, items(3)).await;

    // With both watched, the first to claim shows it.
    let notifications = app.claim("work").await;
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0]["title"], "Item 3");
    assert_eq!(notifications[0]["context"], "work");
    assert!(claim(&app).await.is_empty());
    fetch_jobs(&app, "a", &id, vec![job("j", JobStatus::Failed)]).await;
    let notifications = app.claim("work").await;
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0]["context"], "work");
    assert!(claim(&app).await.is_empty());

    // Only the other is.
    last_claimed(&app, "default", TimeDelta::minutes(6)).await;
    fetch_items(&app, "a", &id, items(4)).await;
    assert!(claim(&app).await.is_empty());
    assert_eq!(claimed_in(&app, "work").await, ["Item 4 | New"]);

    // Neither was.
    for context in ["default", "work"] {
        last_claimed(&app, context, TimeDelta::minutes(6)).await;
    }
    fetch_items(&app, "a", &id, items(5)).await;
    assert!(claim(&app).await.is_empty());
    assert!(app.claim("work").await.is_empty());
    fetch_items(&app, "a", &id, items(6)).await;
    assert!(app.claim("work").await.is_empty());
    fetch_items(&app, "a", &id, items(7)).await;
    assert_eq!(claimed(&app).await, ["Item 7 | New"]);
}

#[tokio::test]
async fn muted_contexts_dont_notify() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    fetch_items(&app, "a", &id, items(1)).await;
    mute(&app, "default", true).await;
    assert!(claim(&app).await.is_empty());
    fetch_items(&app, "a", &id, items(2)).await;
    assert!(claim(&app).await.is_empty());

    // Unmuted after however short a time, what it kept quiet isn't shown.
    mute(&app, "default", false).await;
    assert!(claim(&app).await.is_empty());
    fetch_items(&app, "a", &id, items(3)).await;
    assert!(claim(&app).await.is_empty());
    fetch_items(&app, "a", &id, items(4)).await;
    assert_eq!(claimed(&app).await, ["Item 4 | New"]);
}

#[tokio::test]
async fn muting_a_context_leaves_its_sources_other_contexts() {
    let app = start().await;
    app.add_context("work").await;
    app.claim("work").await;
    let id = create(&app, settings("test", "a", &["default", "work"], true)).await;
    mute(&app, "default", true).await;
    fetch_items(&app, "a", &id, items(1)).await;
    assert!(claim(&app).await.is_empty());
    assert_eq!(claimed_in(&app, "work").await, ["Item 1 | New"]);

    // Nor does unmuting it.
    fetch_items(&app, "a", &id, items(2)).await;
    mute(&app, "default", false).await;
    assert!(claim(&app).await.is_empty());
    fetch_items(&app, "a", &id, items(3)).await;
    assert_eq!(
        claimed_in(&app, "work").await,
        ["Item 2 | New", "Item 3 | New"]
    );

    // A muted one isn't watching the source for others.
    mute(&app, "work", true).await;
    last_claimed(&app, "default", TimeDelta::minutes(6)).await;
    fetch_items(&app, "a", &id, items(4)).await;
    assert!(claim(&app).await.is_empty());
    assert_eq!(logged(&app).await, 0);
}

#[tokio::test]
async fn claims_keep_a_context_watched() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    fetch_items(&app, "a", &id, items(1)).await;
    let mut now = Utc::now();
    let mut shown = 0;
    for _ in 0..3 {
        now += TimeDelta::minutes(4);
        shown += notifications::claim(&app.pool, "default", now)
            .await
            .unwrap()
            .len();
    }
    assert_eq!(shown, 1);
    let later = now + TimeDelta::minutes(6);
    fetch_items(&app, "a", &id, items(2)).await;
    let missed = notifications::claim(&app.pool, "default", later).await;
    assert!(missed.unwrap().is_empty());
}

#[tokio::test]
async fn notifications_go_with_their_source() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    fetch_items(&app, "a", &id, vec![item("1", 1, None)]).await;
    send(&app, Method::DELETE, &format!("/api/sources/{id}"), None).await;
    assert!(claim(&app).await.is_empty());
}
