//! Polling behaviour. These use real time with short intervals.

mod common;

use std::time::Duration;

use axum::http::{Method, StatusCode};

use common::{start, start_polling, wait_for};

#[tokio::test]
async fn fetches_when_added() {
    let app = start().await;
    app.add_source("a", &["default"]).await;
    wait_for(|| app.source("a").fetches() >= 1).await;
}

#[tokio::test]
async fn polls_at_idle_interval_when_idle() {
    let app = start_polling("1h", "20ms").await;
    app.add_source("a", &["default"]).await;
    wait_for(|| app.source("a").fetches() >= 4).await;
}

#[tokio::test]
async fn polls_at_active_interval_when_active() {
    let app = start_polling("20ms", "1h").await;
    app.add_source("a", &["default"]).await;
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
    app.add_source("a", &["default"]).await;
    app.add_source("b", &["default"]).await;
    wait_for(|| app.source("a").fetches() == 1 && app.source("b").fetches() == 1).await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    let (status, _) = app.request(Method::POST, "/api/activity", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    wait_for(|| app.source("a").fetches() >= 2 && app.source("b").fetches() >= 2).await;
}

#[tokio::test]
async fn activity_after_idle_skips_recently_fetched_sources() {
    let app = start().await;
    app.add_source("a", &["default"]).await;
    wait_for(|| app.source("a").fetches() == 1).await;

    app.request(Method::POST, "/api/activity", None).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(app.source("a").fetches(), 1);
}

#[tokio::test]
async fn refreshes_only_stale_sources_when_asked() {
    let app = start().await;
    app.add_source("a", &["default"]).await;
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
    app.add_source("a", &["default"]).await;
    wait_for(|| app.source("a").fetches() == 1).await;
    tokio::time::sleep(Duration::from_millis(60)).await;

    let stale_only = "/api/contexts/default/refresh?if_stale=true";
    app.request(Method::POST, stale_only, None).await;
    assert_eq!(app.source("a").fetches(), 2);
}

#[tokio::test]
async fn concurrent_refreshes_complete() {
    let app = start().await;
    app.add_source("a", &["default"]).await;
    let refreshes = (0..5).map(|_| app.refresh("default"));
    tokio::time::timeout(Duration::from_secs(5), futures::future::join_all(refreshes))
        .await
        .expect("refreshes should complete");
}
