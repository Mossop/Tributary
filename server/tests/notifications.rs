//! Desktop notifications: what logs them and what claiming them returns.

mod common;

use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use common::{TestApp, item, start, time};
use tributary::events::Event;
use tributary::notifications::sweep;
use tributary::sources::references::{Reference, bugzilla};
use tributary::sources::{ItemKind, JobStatus, SourceItem, SourceJob};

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

async fn claim(app: &TestApp) -> Vec<Value> {
    let (status, body) = app
        .request(Method::POST, "/api/notifications/claim", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body.as_array().unwrap().clone()
}

/// The titles and bodies of the notifications claimed.
async fn claimed(app: &TestApp) -> Vec<String> {
    claim(app)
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
    Utc::now() + Duration::hours(hours)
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
                "body": "New in Source a",
                "url": "https://example.com/1",
                "context": "default",
                "tag": format!("item:{id}:1"),
            }),
            json!({
                "title": "Item 2",
                "body": "New in Source a",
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
    let items = (1..=5).map(|i| item(&i.to_string(), 1, None)).collect();
    fetch_items(&app, "a", &id, items).await;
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
    assert_eq!(claimed(&app).await, ["Item 3 | New in Source a"]);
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
    assert_eq!(claimed(&app).await, ["Item 2 | New in Source a"]);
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
    assert_eq!(claimed(&app).await, ["Item 1 | New in Source a"]);
}

#[tokio::test]
async fn items_in_two_contexts_notify_once() {
    let app = start().await;
    app.add_context("work").await;
    let id = create(&app, settings("test", "a", &["default", "work"], true)).await;
    fetch_items(&app, "a", &id, vec![item("1", 1, None)]).await;
    let notifications = claim(&app).await;
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0]["context"], "default");

    // Snoozed in one, it's still listed in the other.
    let two = vec![item("1", 1, None), item("2", 1, None)];
    fetch_items(&app, "a", &id, two).await;
    let group = app.group_in("default", &id, "2").await;
    let path = format!("/api/groups/{group}/snooze");
    send(&app, Method::PUT, &path, Some(json!({ "until": null }))).await;
    let notifications = claim(&app).await;
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0]["context"], "work");
}

#[tokio::test]
async fn an_item_two_sources_list_notifies_once() {
    let app = start().await;
    let a = add(&app, "a", true).await;
    let b = add(&app, "b", true).await;
    fetch_items(&app, "a", &a, vec![item("1", 1, None)]).await;
    // Listed as the other's copy, as it was changed last.
    fetch_items(&app, "b", &b, vec![item("1", 2, None)]).await;
    assert_eq!(claimed(&app).await, ["Item 1 | New in Source a"]);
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
    assert_eq!(claimed(&app).await, ["Item mine | New in Source a"]);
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
    let snoozes: i64 = sqlx::query_scalar("SELECT COUNT(snoozed_until) FROM groups")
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
    assert_eq!(claimed(&app).await, ["Item 2 | New in Source a"]);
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
            "body": "Source a: Started",
            "url": "https://ci.example/j",
            "context": "default",
            "tag": format!("job:{id}:j"),
        })]
    );
    fetch_jobs(&app, "a", &id, vec![job("j", JobStatus::Failed)]).await;
    assert_eq!(claimed(&app).await, ["Job j | Source a: Failed"]);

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
        ["Job j | Source a: Cancelled", "Job k | Source a: Complete"]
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
    assert_eq!(claimed(&app).await, ["Job j | Source a: Complete"]);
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
    assert_eq!(claimed(&app).await, ["Job j | Source a: Complete"]);
    assert!(!sweep(&app.pool, hours(2)).await.unwrap());

    // Having ended, changes notify as they come.
    jobs[1].status = JobStatus::Failed;
    fetch_jobs(&app, "a", &id, jobs).await;
    assert_eq!(claimed(&app).await, ["Job k | Source a: Failed"]);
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
    assert_eq!(claimed(&app).await, ["Job k | Source a: Started"]);
}

#[tokio::test]
async fn unclaimed_notifications_are_dropped_after_a_week() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    fetch_items(&app, "a", &id, vec![item("1", 1, None)]).await;
    let logged = || async {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM notifications")
            .fetch_one(&app.pool)
            .await
            .unwrap()
    };
    assert!(!sweep(&app.pool, hours(24 * 7 - 1)).await.unwrap());
    assert_eq!(logged().await, 1);
    assert!(!sweep(&app.pool, hours(24 * 7 + 1)).await.unwrap());
    assert_eq!(logged().await, 0);
}

#[tokio::test]
async fn notifications_go_with_their_source() {
    let app = start().await;
    let id = add(&app, "a", true).await;
    fetch_items(&app, "a", &id, vec![item("1", 1, None)]).await;
    send(&app, Method::DELETE, &format!("/api/sources/{id}"), None).await;
    assert!(claim(&app).await.is_empty());
}
