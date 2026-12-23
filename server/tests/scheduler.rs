//! Polling behaviour. These use real time with short intervals.

mod common;

use std::time::Duration;

use axum::http::{Method, StatusCode};
use chrono::Utc;
use tokio::sync::broadcast;
use tributary::config::Config;
use tributary::db::{self, SourceStatus};
use tributary::events::Event;
use tributary::sources::{EventResponse, EventTime, JobStatus, SourceEvent, SourceJob};

use common::{TestApp, item, start, start_polling, start_with, start_with_config, wait_for};

#[tokio::test]
async fn fetches_when_added() {
    let app = start().await;
    app.add_source("a", "default").await;
    wait_for(|| app.source("a").fetches() >= 1).await;
}

#[tokio::test]
async fn polls_at_idle_interval_when_idle() {
    let app = start_polling("1h", "20ms").await;
    app.add_source("a", "default").await;
    wait_for(|| app.source("a").fetches() >= 4).await;
}

#[tokio::test]
async fn polls_at_active_interval_when_active() {
    let app = start_polling("20ms", "1h").await;
    app.add_source("a", "default").await;
    wait_for(|| app.source("a").fetches() >= 1).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    // Idle: only the initial fetch.
    assert_eq!(app.source("a").fetches(), 1);

    app.request(Method::POST, "/api/activity", None).await;
    wait_for(|| app.source("a").fetches() >= 5).await;
}

#[tokio::test]
async fn activity_after_idle_fetches_stale_sources() {
    // Fetches are stale after 50ms.
    let app = start_polling("100ms", "1h").await;
    app.add_source("a", "default").await;
    app.add_source("b", "default").await;
    wait_for(|| app.source("a").fetches() == 1 && app.source("b").fetches() == 1).await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    let (status, _) = app.request(Method::POST, "/api/activity", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    wait_for(|| app.source("a").fetches() >= 2 && app.source("b").fetches() >= 2).await;
}

#[tokio::test]
async fn activity_after_idle_skips_recently_fetched_sources() {
    let app = start().await;
    app.add_source("a", "default").await;
    wait_for(|| app.source("a").fetches() == 1).await;

    app.request(Method::POST, "/api/activity", None).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(app.source("a").fetches(), 1);
}

#[tokio::test]
async fn activity_soon_after_an_idle_fetch_polls_at_active_interval() {
    // Fetches are stale after 200ms.
    let app = start_polling("400ms", "1h").await;
    app.add_source("a", "default").await;
    wait_for(|| app.source("a").fetches() == 1).await;
    let fetched = tokio::time::Instant::now();
    // Let the poll finish storing, so its wait starts while idle.
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Not stale, so nothing is fetched now, but the next fetch is an active
    // interval after the last rather than an idle one.
    app.request(Method::POST, "/api/activity", None).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(app.source("a").fetches(), 1);
    wait_for(|| app.source("a").fetches() >= 2).await;
    assert!(fetched.elapsed() >= Duration::from_millis(300));
}

#[tokio::test]
async fn refreshes_only_stale_sources_when_asked() {
    let app = start().await;
    app.add_source("a", "default").await;
    wait_for(|| app.source("a").fetches() == 1).await;

    let stale_only = "/api/contexts/default/refresh?if_stale=true";
    let (status, _) = app.request(Method::POST, stale_only, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(app.source("a").fetches(), 1);

    // An ordinary refresh always fetches.
    app.refresh("default").await;
    assert_eq!(app.source("a").fetches(), 2);
}

#[tokio::test]
async fn refreshes_stale_sources_when_asked() {
    let app = start_polling("100ms", "1h").await;
    app.add_source("a", "default").await;
    wait_for(|| app.source("a").fetches() == 1).await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    let stale_only = "/api/contexts/default/refresh?if_stale=true";
    app.request(Method::POST, stale_only, None).await;
    assert_eq!(app.source("a").fetches(), 2);
}

#[tokio::test]
async fn concurrent_refreshes_complete() {
    let app = start().await;
    app.add_source("a", "default").await;
    let refreshes = (0..5).map(|_| app.refresh("default"));
    tokio::time::timeout(Duration::from_secs(5), futures::future::join_all(refreshes))
        .await
        .expect("refreshes should complete");
}

#[tokio::test]
async fn events_only_sources_poll_at_events_active_interval() {
    let app = start_with(
        "[polling]\nactive = \"1h\"\nevents_active = \"20ms\"\nidle = \"1h\"\n",
        db::connect_in_memory().await.unwrap(),
    )
    .await;
    app.add_source("items", "default").await;
    app.add_events_source("calendar", "default").await;
    wait_for(|| app.source("items").fetches() == 1 && app.source("calendar").fetches() == 1).await;

    app.request(Method::POST, "/api/activity", None).await;
    wait_for(|| app.source("calendar").fetches() >= 5).await;
    assert_eq!(app.source("items").fetches(), 1);
}

/// How many `SourceUpdated` events for `source_id` have been sent.
fn updates(events: &mut broadcast::Receiver<Event>, source_id: &str) -> usize {
    let mut count = 0;
    while let Ok(event) = events.try_recv() {
        if event
            == (Event::SourceUpdated {
                source_id: source_id.to_string(),
            })
        {
            count += 1;
        }
    }
    count
}

async fn status(app: &TestApp, source_id: &str) -> SourceStatus {
    db::source_statuses(&app.pool).await.unwrap()[source_id].clone()
}

#[tokio::test]
async fn unchanged_fetches_only_record_success() {
    let app = start().await;
    let id = app.add_source("a", "default").await;
    app.source("a").set_items(vec![item("1", 1, Some(5))]);
    app.refresh("default").await;
    let first = status(&app, &id).await;

    let mut events = app.workspace.events.subscribe();
    tokio::time::sleep(Duration::from_millis(5)).await;
    // A forced refresh still returns.
    app.refresh("default").await;
    assert_eq!(updates(&mut events, &id), 0);
    let second = status(&app, &id).await;
    assert!(second.last_success > first.last_success);
    assert_eq!(second.last_attempt, second.last_success);
    assert_eq!(app.ids("/api/contexts/default/items").await, ["a/1"]);
}

#[tokio::test]
async fn warnings_are_recorded_with_the_status() {
    let app = start().await;
    let id = app.add_source("a", "default").await;
    app.source("a").set_items(vec![item("1", 1, None)]);
    app.refresh("default").await;
    assert_eq!(status(&app, &id).await.warning, None);

    // A change in the warnings alone is stored and announced.
    let mut events = app.workspace.events.subscribe();
    app.source("a")
        .set_warnings(&["Some left out.", "Others too."]);
    app.refresh("default").await;
    assert_eq!(updates(&mut events, &id), 1);
    assert_eq!(
        status(&app, &id).await.warning.as_deref(),
        Some("Some left out.\nOthers too.")
    );
    let sources = app.get("/api/sources").await;
    assert_eq!(
        sources[0]["status"]["warning"],
        "Some left out.\nOthers too."
    );

    // Unchanged, it's kept.
    app.refresh("default").await;
    assert_eq!(updates(&mut events, &id), 0);
    assert!(status(&app, &id).await.warning.is_some());

    // A failure keeps the last success's warning beside its error.
    app.source("a").set_error("boom");
    app.refresh("default").await;
    let failed = status(&app, &id).await;
    assert_eq!(failed.last_error.as_deref(), Some("boom"));
    assert_eq!(
        failed.warning.as_deref(),
        Some("Some left out.\nOthers too.")
    );

    // A success without warnings clears it.
    app.source("a").set_items(vec![item("1", 1, None)]);
    app.source("a").set_warnings(&[]);
    app.refresh("default").await;
    let cleared = status(&app, &id).await;
    assert_eq!(cleared.last_error, None);
    assert_eq!(cleared.warning, None);
}

#[tokio::test]
async fn changed_fetches_are_stored() {
    let app = start().await;
    let id = app.add_source("a", "default").await;
    app.source("a").set_items(vec![item("1", 1, None)]);
    app.refresh("default").await;

    let mut events = app.workspace.events.subscribe();
    app.source("a")
        .set_items(vec![item("1", 1, None), item("2", 2, None)]);
    app.refresh("default").await;
    assert_eq!(updates(&mut events, &id), 1);
    assert_eq!(app.ids("/api/contexts/default/items").await.len(), 2);

    // Events count too.
    app.source("a").set_events(vec![event("e")]);
    app.refresh("default").await;
    assert_eq!(updates(&mut events, &id), 1);
    let agenda = app.get("/api/contexts/default/agenda").await;
    assert_eq!(agenda.as_array().unwrap().len(), 1);

    // And jobs, a change of status included.
    app.source("a").set_jobs(vec![job(JobStatus::InProgress)]);
    app.refresh("default").await;
    assert_eq!(updates(&mut events, &id), 1);
    app.refresh("default").await;
    assert_eq!(updates(&mut events, &id), 0);
    app.source("a").set_jobs(vec![job(JobStatus::Complete)]);
    app.refresh("default").await;
    assert_eq!(updates(&mut events, &id), 1);
    let jobs = app.get("/api/contexts/default/jobs").await;
    assert_eq!(jobs[0]["status"], "complete");
}

/// A job started on 1 January 2026.
fn job(status: JobStatus) -> SourceJob {
    SourceJob {
        id: "j".to_string(),
        name: "Job".to_string(),
        url: "https://example.com/jobs/j".to_string(),
        icon: None,
        status,
        started: common::time(1),
        finished: None,
        keep_finished: None,
        references: Vec::new(),
    }
}

#[tokio::test]
async fn unchanged_fetches_drop_finished_jobs_kept_long_enough() {
    let app = start().await;
    let id = app.add_source("a", "default").await;
    let jobs = |status| {
        ["recent", "expired"]
            .map(|id| SourceJob {
                id: id.to_string(),
                keep_finished: Some(chrono::Duration::days(1)),
                ..job(status)
            })
            .to_vec()
    };
    app.source("a").set_jobs(jobs(JobStatus::InProgress));
    app.refresh("default").await;
    app.source("a").set_jobs(jobs(JobStatus::Complete));
    app.refresh("default").await;
    let listed = async || {
        let jobs = app.get("/api/contexts/default/jobs").await;
        let jobs = jobs.as_array().unwrap().iter();
        jobs.map(|job| job["id"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(listed().await, ["expired", "recent"]);

    // As if one was seen finishing a day ago.
    sqlx::query("UPDATE jobs SET finished = finished - 86400000 WHERE job_id = 'expired'")
        .execute(&app.pool)
        .await
        .unwrap();
    let mut events = app.workspace.events.subscribe();
    app.refresh("default").await;
    assert_eq!(updates(&mut events, &id), 1);
    assert_eq!(listed().await, ["recent"]);
    app.refresh("default").await;
    assert_eq!(updates(&mut events, &id), 0);

    // Nor does storing a changed fetch bring it back.
    app.source("a").set_items(vec![item("1", 1, None)]);
    app.refresh("default").await;
    assert_eq!(listed().await, ["recent"]);
}

#[tokio::test]
async fn unchanged_fetches_after_a_failure_are_stored() {
    let app = start().await;
    let id = app.add_source("a", "default").await;
    app.source("a").set_items(vec![item("1", 1, None)]);
    app.refresh("default").await;

    let mut events = app.workspace.events.subscribe();
    app.source("a").set_error("boom");
    app.refresh("default").await;
    assert_eq!(updates(&mut events, &id), 1);
    assert_eq!(status(&app, &id).await.last_error.as_deref(), Some("boom"));
    // A failed fetch keeps the items.
    assert_eq!(app.ids("/api/contexts/default/items").await, ["a/1"]);

    app.source("a").set_items(vec![item("1", 1, None)]);
    app.refresh("default").await;
    assert_eq!(updates(&mut events, &id), 1);
    let status = status(&app, &id).await;
    assert_eq!(status.last_error, None);
    assert_eq!(status.last_success, status.last_attempt);
}

#[tokio::test]
async fn fetches_that_dont_finish_fail_and_polling_continues() {
    let mut config = Config::from_toml("[polling]\nactive = \"1h\"\nidle = \"1h\"\n").unwrap();
    config.polling.fetch_timeout = Duration::from_millis(50);
    let app = start_with_config(config, db::connect_in_memory().await.unwrap()).await;
    let id = app.add_source("a", "default").await;
    app.source("a").set_items(vec![item("1", 1, None)]);
    app.refresh("default").await;

    app.source("a").set_hang(true);
    tokio::time::timeout(Duration::from_secs(5), app.refresh("default"))
        .await
        .expect("the refresh should finish");
    let error = status(&app, &id).await.last_error.unwrap();
    assert_eq!(error, "Fetching didn't finish within 50ms");
    // A failed fetch keeps the items.
    assert_eq!(app.ids("/api/contexts/default/items").await, ["a/1"]);

    app.source("a").set_hang(false);
    app.source("a").set_items(vec![item("2", 1, None)]);
    app.refresh("default").await;
    assert_eq!(status(&app, &id).await.last_error, None);
    assert_eq!(app.ids("/api/contexts/default/items").await, ["a/2"]);
}

#[tokio::test]
async fn panicking_fetches_fail_and_polling_continues() {
    let app = start().await;
    let id = app.add_source("a", "default").await;
    app.source("a").set_items(vec![item("1", 1, None)]);
    app.refresh("default").await;

    app.source("a").set_panic(true);
    app.refresh("default").await;
    let error = status(&app, &id).await.last_error.unwrap();
    assert_eq!(
        error,
        "The source hit an internal error: test source panicked"
    );
    // A failed fetch keeps the items.
    assert_eq!(app.ids("/api/contexts/default/items").await, ["a/1"]);

    // The source is still polled.
    app.source("a").set_panic(false);
    app.source("a").set_items(vec![item("2", 1, None)]);
    let fetches = app.source("a").fetches();
    app.refresh("default").await;
    assert_eq!(app.source("a").fetches(), fetches + 1);
    assert_eq!(status(&app, &id).await.last_error, None);
    assert_eq!(app.ids("/api/contexts/default/items").await, ["a/2"]);
}

#[tokio::test]
async fn failing_to_store_is_recorded_and_retried() {
    let app = start().await;
    let id = app.add_source("a", "default").await;
    app.refresh("default").await;

    sqlx::query(
        "CREATE TRIGGER fail_items BEFORE INSERT ON items
         BEGIN SELECT RAISE(ABORT, 'no room'); END",
    )
    .execute(&app.pool)
    .await
    .unwrap();
    app.source("a").set_items(vec![item("1", 1, None)]);
    app.refresh("default").await;
    let error = status(&app, &id).await.last_error.unwrap();
    assert!(
        error.starts_with("Couldn't store the fetched results"),
        "{error}"
    );

    // The same results are stored next time.
    sqlx::query("DROP TRIGGER fail_items")
        .execute(&app.pool)
        .await
        .unwrap();
    app.refresh("default").await;
    assert_eq!(status(&app, &id).await.last_error, None);
    assert_eq!(app.ids("/api/contexts/default/items").await, ["a/1"]);
}

/// A timed event happening now, so it's in the agenda.
fn event(id: &str) -> SourceEvent {
    let now = Utc::now();
    SourceEvent {
        id: id.to_string(),
        title: format!("Event {id}"),
        url: format!("https://example.com/events/{id}"),
        link: None,
        color: None,
        ical_uid: None,
        conference_url: None,
        recurring: false,
        series_id: None,
        response: EventResponse::Accepted,
        references: Vec::new(),
        links_text: None,
        attachments: Default::default(),
        time: EventTime::Timed {
            start: now - chrono::Duration::hours(1),
            end: now + chrono::Duration::hours(1),
        },
    }
}

/// What's stored for a source, in every table that holds something for one.
async fn stored_rows(app: &TestApp, source_id: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM items WHERE source_id = ?1)
                + (SELECT count(*) FROM agenda_events WHERE source_id = ?1)
                + (SELECT count(*) FROM jobs WHERE source_id = ?1)
                + (SELECT count(*) FROM source_status WHERE source_id = ?1)",
    )
    .bind(source_id)
    .fetch_one(&app.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn deleting_a_source_abandons_its_fetch() {
    let app = start().await;
    let id = app.add_source("a", "default").await;
    app.refresh("default").await;

    // A request holds the source's handle while its fetch is in progress.
    app.source("a").set_hang(true);
    let handle = app.workspace.running(&id).unwrap().handle;
    let fetches = app.source("a").fetches();
    let refresh = tokio::spawn(async move { handle.refresh().await });
    wait_for(|| app.source("a").fetches() > fetches).await;
    app.source("a").set_items(vec![item("1", 1, None)]);
    app.source("a").set_events(vec![event("e")]);
    app.source("a").set_jobs(vec![job(JobStatus::InProgress)]);

    let (status, _) = app
        .request(Method::DELETE, &format!("/api/sources/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // The request returns although the fetch never finished.
    tokio::time::timeout(Duration::from_secs(5), refresh)
        .await
        .expect("the refresh should finish")
        .unwrap();

    app.source("a").set_hang(false);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(stored_rows(&app, &id).await, 0);
}

#[tokio::test]
async fn editing_a_source_abandons_its_fetch() {
    let app = start().await;
    let id = app.add_source("a", "default").await;
    app.refresh("default").await;

    app.source("a").set_hang(true);
    let handle = app.workspace.running(&id).unwrap().handle;
    let fetches = app.source("a").fetches();
    let refresh = tokio::spawn(async move { handle.refresh().await });
    wait_for(|| app.source("a").fetches() > fetches).await;
    app.source("a").set_items(vec![item("old", 1, None)]);

    // Edited to fetch from another test source.
    let (status, body) = app
        .request(
            Method::PUT,
            &format!("/api/sources/{id}"),
            Some(serde_json::json!({
                "name": "Source a",
                "contexts": ["default"],
                "config": { "key": "b" },
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    tokio::time::timeout(Duration::from_secs(5), refresh)
        .await
        .expect("the refresh should finish")
        .unwrap();
    app.source("b").set_items(vec![item("new", 1, None)]);
    app.refresh("default").await;
    assert_eq!(app.ids("/api/contexts/default/items").await, ["a/new"]);

    // The old configuration's fetch finishing doesn't store its results.
    app.source("a").set_hang(false);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(app.ids("/api/contexts/default/items").await, ["a/new"]);
}
