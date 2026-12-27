//! Items, refreshing and events.

mod common;

use std::collections::HashSet;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::Utc;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use tributary::db;
use tributary::events::Event;
use tributary::notifications::Quiet;
use tributary::sources::{SourceItem, bugzilla, phabricator, references};

use common::{TestApp, date, item, item_with_action, start, start_with, time, wait_for};

/// Context `work` with sources `a` and `b`.
async fn setup() -> TestApp {
    let app = start().await;
    app.add_context("work").await;
    app.add_source("a", "work").await;
    app.add_source("b", "work").await;
    app
}

fn item_path(app: &TestApp, key: &str, item: &str, action: &str) -> String {
    format!("/api/items/{}/{item}/{action}", app.id(key))
}

/// The path of a state endpoint of the group of a source's item.
async fn group_path(app: &TestApp, key: &str, item: &str, action: &str) -> String {
    let group = app.group(&app.id(key), item).await;
    format!("/api/groups/{group}/{action}")
}

#[tokio::test]
async fn lists_sources_with_status() {
    let app = setup().await;
    app.source("a").set_error("boom");
    app.refresh("work").await;

    let sources = app.get("/api/sources").await;
    assert_eq!(sources[0]["id"], app.id("a"));
    assert_eq!(sources[0]["type"], "test");
    assert_eq!(sources[0]["name"], "Source a");
    assert_eq!(sources[0]["icon"], "symbol:science");
    assert_eq!(sources[0]["contexts"], json!(["work"]));
    assert_eq!(sources[0]["status"]["last_error"], "boom");

    assert_eq!(sources[1]["id"], app.id("b"));
    assert!(sources[1]["status"]["last_error"].is_null());
    assert!(sources[1]["status"]["last_success"].is_string());
}

#[tokio::test]
async fn items_are_filtered_by_context_and_sorted() {
    let app = setup().await;
    app.source("a")
        .set_items(vec![item("1", 5, None), item("2", 1, Some(20))]);
    app.source("b")
        .set_items(vec![item("3", 2, None), item("4", 1, Some(10))]);
    app.refresh("work").await;
    app.add_context("home").await;
    app.add_source("c", "home").await;
    app.source("c")
        .set_items(vec![item("5", 2, None), item("6", 1, Some(10))]);
    app.refresh("home").await;

    assert_eq!(
        app.ids("/api/contexts/work/items").await,
        // Due first, soonest first, then most recently modified first.
        ["b/4", "a/2", "a/1", "b/3"]
    );
    assert_eq!(app.ids("/api/contexts/home/items").await, ["c/6", "c/5"]);
    assert!(app.ids("/api/contexts/default/items").await.is_empty());

    let groups = app.get("/api/contexts/work/items").await;
    assert_eq!(
        groups[0],
        json!({
            "id": app.group(&app.id("b"), "4").await,
            "items": [{
                "source_id": app.id("b"),
                "id": "4",
                "kind": "task",
                "title": "Item 4",
                "source_title": "Item 4",
                "url": "https://example.com/4",
                "link": null,
                "icon": null,
                "description": null,
                "modified": "2026-01-01T00:00:00Z",
                "due": "2026-01-10",
                "due_is_default": false,
                "scheduled": null,
                "actions": [],
                "references": [],
                "manually_grouped": false,
                "editable_description": null,
                "author_active": null,
            }],
            "due": "2026-01-10",
            "due_is_default": false,
            "scheduled": null,
            "summary": null,
            "title": null,
            "snoozed_until": null,
            "snoozed_forever": false,
            "snoozed_until_reply": false,
        })
    );
}

#[tokio::test]
async fn items_sharing_references_are_one_group() {
    let app = setup().await;
    let referring = |id: &str, modified, due| tributary::sources::SourceItem {
        references: vec![references::bugzilla(1)],
        ..item(id, modified, due)
    };
    app.source("a").set_items(vec![
        referring("patch", 1, Some(10)),
        item("other", 1, Some(5)),
    ]);
    app.source("b").set_items(vec![referring("bug", 2, None)]);
    app.refresh("work").await;

    let groups = app.get("/api/contexts/work/items").await;
    assert_eq!(groups.as_array().unwrap().len(), 2);
    assert_eq!(groups[1]["items"].as_array().unwrap().len(), 2);
    // Due on its earliest item's date.
    assert_eq!(groups[1]["due"], "2026-01-10");

    // Its state is the group's.
    let path = group_path(&app, "b", "bug", "snooze").await;
    app.request(Method::PUT, &path, Some(json!({ "until": null })))
        .await;
    assert_eq!(app.ids("/api/contexts/work/items").await, ["a/other"]);
    assert_eq!(
        app.ids("/api/contexts/work/snoozed").await,
        ["a/patch", "b/bug"]
    );

    // A refresh leaves it snoozed, until a new item joins it.
    app.refresh("work").await;
    assert_eq!(app.ids("/api/contexts/work/items").await, ["a/other"]);
    app.source("b")
        .set_items(vec![referring("bug", 2, None), referring("task", 3, None)]);
    app.refresh("work").await;
    assert!(app.ids("/api/contexts/work/snoozed").await.is_empty());
    assert_eq!(app.ids("/api/contexts/work/items").await.len(), 4);
}

#[tokio::test]
async fn items_are_grouped_by_hand() {
    let app = setup().await;
    app.source("a")
        .set_items(vec![item("task", 1, Some(10)), item("other", 1, None)]);
    app.source("b").set_items(vec![item("thread", 2, None)]);
    app.refresh("work").await;
    let (task, thread) = (
        app.group(&app.id("a"), "task").await,
        app.group(&app.id("b"), "thread").await,
    );
    app.request(
        Method::PUT,
        &format!("/api/groups/{thread}/snooze"),
        Some(json!({ "until": "2100-01-01T00:00:00Z" })),
    )
    .await;

    let (status, _) = app
        .request(
            Method::POST,
            &format!("/api/groups/{task}/join"),
            Some(json!({ "group": thread })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let joined = app.group(&app.id("a"), "task").await;
    assert_eq!(app.group(&app.id("b"), "thread").await, joined);
    // Only one was snoozed, so the merged group isn't.
    let groups = app.get("/api/contexts/work/items").await;
    assert_eq!(groups[0]["id"], joined);
    assert_eq!(groups[0]["items"][1]["manually_grouped"], true);

    // It survives a refresh.
    app.refresh("work").await;
    assert_eq!(app.group(&app.id("b"), "thread").await, joined);

    // Removing an item splits them again.
    let ungroup = |context: &str, key: &str, item: &str| {
        format!("/api/contexts/{context}/items/{}/{item}/group", app.id(key))
    };
    let (status, _) = app
        .request(Method::DELETE, &ungroup("work", "b", "thread"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // Not in a context the source isn't in, nor one that doesn't exist, nor
    // for an item or source that doesn't.
    for path in [
        ungroup("default", "b", "thread"),
        ungroup("missing", "b", "thread"),
        ungroup("work", "b", "missing"),
        "/api/contexts/work/items/missing/thread/group".to_string(),
    ] {
        let (status, _) = app.request(Method::DELETE, &path, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    assert!(app.group(&app.id("b"), "thread").await != app.group(&app.id("a"), "task").await);

    let (status, _) = app
        .request(
            Method::POST,
            &format!("/api/groups/{joined}/join"),
            Some(json!({ "group": joined })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = app
        .request(
            Method::POST,
            "/api/groups/9999/join",
            Some(json!({ "group": joined })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// `work`'s source `a` and `home`'s source `h` both list the same item.
async fn same_item_in_two_contexts() -> TestApp {
    let app = setup().await;
    app.add_context("home").await;
    app.add_source("h", "home").await;
    app.source("a").set_items(vec![item("bug", 1, None)]);
    app.source("h").set_items(vec![item("bug", 1, None)]);
    app.refresh("work").await;
    app.refresh("home").await;
    app
}

#[tokio::test]
async fn an_item_in_two_contexts_has_a_group_in_each() {
    let app = same_item_in_two_contexts().await;
    let (work, home) = (
        app.group(&app.id("a"), "bug").await,
        app.group(&app.id("h"), "bug").await,
    );
    assert!(work != home);

    let (status, _) = app
        .request(
            Method::PUT,
            &format!("/api/groups/{work}/snooze"),
            Some(json!({ "until": null })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = app
        .request(
            Method::PUT,
            &format!("/api/groups/{home}/title"),
            Some(json!({ "title": "At home" })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = app
        .request(
            Method::PUT,
            &format!("/api/groups/{home}/due"),
            Some(json!({ "due": "2026-01-20" })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Snoozes, dates and its name are the item's, so the same in both.
    assert!(app.ids("/api/contexts/work/items").await.is_empty());
    assert_eq!(app.ids("/api/contexts/work/snoozed").await, ["a/bug"]);
    let snoozed = app.get("/api/contexts/work/snoozed").await;
    assert_eq!(snoozed[0]["items"][0]["title"], "At home");
    assert_eq!(snoozed[0]["due"], "2026-01-20");

    assert!(app.ids("/api/contexts/home/items").await.is_empty());
    let snoozed = app.get("/api/contexts/home/snoozed").await;
    assert_eq!(snoozed[0]["id"], home);
    assert!(snoozed[0]["title"].is_null());
    assert_eq!(snoozed[0]["items"][0]["title"], "At home");
    assert_eq!(snoozed[0]["due"], "2026-01-20");
    assert_eq!(snoozed[0]["items"].as_array().unwrap().len(), 1);

    // Unsnoozing it in one brings it back in the other.
    let (status, _) = app
        .request(Method::DELETE, &format!("/api/groups/{home}/snooze"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(app.ids("/api/contexts/work/items").await, ["a/bug"]);
    assert_eq!(app.ids("/api/contexts/home/items").await, ["h/bug"]);
}

#[tokio::test]
async fn items_in_different_contexts_arent_grouped() {
    let app = setup().await;
    app.add_context("home").await;
    app.add_source("h", "home").await;
    let bug = |id: &str| tributary::sources::SourceItem {
        references: vec![references::bugzilla(1)],
        ..item(id, 1, None)
    };
    app.source("a").set_items(vec![bug("patch")]);
    app.source("b").set_items(vec![bug("review")]);
    app.source("h").set_items(vec![bug("task")]);
    app.refresh("work").await;
    app.refresh("home").await;
    let (patch, review, task) = (
        app.group(&app.id("a"), "patch").await,
        app.group(&app.id("b"), "review").await,
        app.group(&app.id("h"), "task").await,
    );
    assert_eq!(patch, review);
    assert!(task != patch);

    // Nor can they be grouped by hand.
    let (status, body) = app
        .request(
            Method::POST,
            &format!("/api/groups/{patch}/join"),
            Some(json!({ "group": task })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"],
        "groups in different contexts can't be joined"
    );
    assert!(app.group(&app.id("h"), "task").await != app.group(&app.id("a"), "patch").await);
}

#[tokio::test]
async fn moved_sources_items_take_their_groups_state() {
    let app = same_item_in_two_contexts().await;
    app.source("b").set_items(vec![item("other", 1, None)]);
    app.refresh("work").await;
    let other = app.group(&app.id("b"), "other").await;
    app.request(
        Method::PUT,
        &format!("/api/groups/{other}/snooze"),
        Some(json!({ "until": null })),
    )
    .await;

    let (status, body) = app
        .request(
            Method::PUT,
            &format!("/api/sources/{}", app.id("b")),
            Some(json!({ "name": "Source b", "contexts": ["home"], "config": { "key": "b" } })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(app.ids("/api/contexts/work/items").await, ["a/bug"]);
    assert!(app.ids("/api/contexts/work/snoozed").await.is_empty());
    assert_eq!(app.ids("/api/contexts/home/items").await, ["h/bug"]);
    // Still snoozed, in a group in its new context.
    assert_eq!(app.ids("/api/contexts/home/snoozed").await, ["b/other"]);
}

/// Puts source `key` in `contexts`, and no others.
async fn set_contexts(app: &TestApp, key: &str, contexts: &[&str]) {
    let (status, body) = app
        .request(
            Method::PUT,
            &format!("/api/sources/{}", app.id(key)),
            Some(json!({
                "name": format!("Source {key}"),
                "contexts": contexts,
                "config": { "key": key },
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

async fn put_group(app: &TestApp, group: i64, action: &str, body: serde_json::Value) {
    let (status, body) = app
        .request(
            Method::PUT,
            &format!("/api/groups/{group}/{action}"),
            Some(body),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}

#[tokio::test]
async fn a_source_in_two_contexts_lists_its_items_in_each() {
    let app = start().await;
    app.add_context("work").await;
    app.add_context("home").await;
    let s = app.add_shared_source("s", &["work", "home"]).await;
    app.source("s")
        .set_items(vec![item("bug", 1, None), item("task", 2, None)]);
    app.refresh("work").await;
    assert_eq!(
        app.ids("/api/contexts/work/items").await,
        ["s/task", "s/bug"]
    );
    assert_eq!(
        app.ids("/api/contexts/home/items").await,
        ["s/task", "s/bug"]
    );

    // Each context has its own groups, with the items' snoozes and names.
    let (work, home) = (
        app.group_in("work", &s, "bug").await,
        app.group_in("home", &s, "bug").await,
    );
    assert!(work != home);
    put_group(&app, work, "snooze", json!({ "until": null })).await;
    put_group(&app, home, "title", json!({ "title": "At home" })).await;
    assert_eq!(app.ids("/api/contexts/work/items").await, ["s/task"]);
    assert_eq!(app.ids("/api/contexts/work/snoozed").await, ["s/bug"]);
    assert_eq!(app.ids("/api/contexts/home/items").await, ["s/task"]);
    for context in ["work", "home"] {
        let snoozed = app
            .items_at(&format!("/api/contexts/{context}/snoozed"))
            .await;
        assert_eq!(snoozed[0]["title"], "At home", "in {context}");
    }

    // Grouping by hand is per context too.
    let task = app.group_in("home", &s, "task").await;
    let (status, _) = app
        .request(
            Method::POST,
            &format!("/api/groups/{home}/join"),
            Some(json!({ "group": task })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // The task wasn't snoozed, so that brings the bug back in both.
    assert_eq!(
        app.ids("/api/contexts/work/items").await,
        ["s/task", "s/bug"]
    );
    assert!(app.group_in("work", &s, "task").await != app.group_in("work", &s, "bug").await);
    let (status, _) = app
        .request(
            Method::DELETE,
            &format!("/api/contexts/work/items/{s}/task/group"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        app.group_in("home", &s, "task").await,
        app.group_in("home", &s, "bug").await
    );
    let (status, _) = app
        .request(
            Method::DELETE,
            &format!("/api/contexts/home/items/{s}/task/group"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(app.group_in("home", &s, "task").await != app.group_in("home", &s, "bug").await);
}

#[tokio::test]
async fn a_source_added_to_another_context_brings_snoozes_and_names_but_no_titles() {
    let app = start().await;
    app.add_context("work").await;
    app.add_context("home").await;
    let a = app.add_source("a", "work").await;
    let h = app.add_source("h", "home").await;
    let referring = |id: &str| tributary::sources::SourceItem {
        references: vec![references::bugzilla(1)],
        ..item(id, 1, None)
    };
    app.source("a").set_items(vec![referring("patch")]);
    app.source("h").set_items(vec![referring("task")]);
    app.refresh("work").await;
    app.refresh("home").await;
    let work = app.group(&a, "patch").await;
    put_group(&app, work, "title", json!({ "title": "Mine" })).await;
    app.source("a")
        .set_items(vec![referring("patch"), referring("review")]);
    app.refresh("work").await;
    let work = app.group(&a, "patch").await;
    put_group(&app, work, "snooze", json!({ "until": null })).await;
    put_group(&app, work, "title", json!({ "title": "Patch" })).await;
    let home = app.group(&h, "task").await;
    put_group(&app, home, "snooze", json!({ "until": null })).await;

    set_contexts(&app, "a", &["work", "home"]).await;
    // Untouched where it was.
    assert_eq!(
        app.ids("/api/contexts/work/snoozed").await,
        ["a/patch", "a/review"]
    );
    assert_eq!(
        app.get("/api/contexts/work/snoozed").await[0]["title"],
        "Patch"
    );
    // Its items join the snoozed group there, still snoozed, with the name of
    // one but not their group's title.
    assert!(app.ids("/api/contexts/home/items").await.is_empty());
    let snoozed = app.get("/api/contexts/home/snoozed").await;
    assert_eq!(snoozed.as_array().unwrap().len(), 1);
    assert_eq!(snoozed[0]["id"], home);
    assert!(snoozed[0]["title"].is_null());
    let items = snoozed[0]["items"].as_array().unwrap();
    let patch = items.iter().find(|item| item["id"] == "patch").unwrap();
    assert_eq!(patch["title"], "Mine");
    assert_eq!(app.group_in("home", &a, "patch").await, home);
}

#[tokio::test]
async fn a_source_leaving_one_of_its_contexts_drops_only_that_ones_titles() {
    let app = start().await;
    app.add_context("work").await;
    app.add_context("home").await;
    let s = app.add_shared_source("s", &["work", "home"]).await;
    let referring = |id: &str| tributary::sources::SourceItem {
        references: vec![references::bugzilla(1)],
        ..item(id, 1, None)
    };
    app.source("s")
        .set_items(vec![referring("bug"), referring("patch")]);
    app.refresh("work").await;
    let (work, home) = (
        app.group_in("work", &s, "bug").await,
        app.group_in("home", &s, "bug").await,
    );
    put_group(&app, work, "title", json!({ "title": "At work" })).await;
    put_group(&app, home, "snooze", json!({ "until": null })).await;
    put_group(&app, home, "title", json!({ "title": "At home" })).await;

    set_contexts(&app, "s", &["home"]).await;
    assert!(app.ids("/api/contexts/work/items").await.is_empty());
    assert!(app.ids("/api/contexts/work/snoozed").await.is_empty());
    let snoozed = app.get("/api/contexts/home/snoozed").await;
    assert_eq!(snoozed[0]["id"], home);
    assert_eq!(snoozed[0]["title"], "At home");
    let (status, _) = app
        .request(
            Method::PUT,
            &format!("/api/groups/{work}/title"),
            Some(json!({ "title": "Gone" })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Back in work, it starts afresh.
    set_contexts(&app, "s", &["work", "home"]).await;
    let groups = app.get("/api/contexts/work/items").await;
    assert!(groups[0]["title"].is_null());
}

#[tokio::test]
async fn unknown_context_and_source_are_not_found() {
    let app = setup().await;
    let (status, body) = app
        .request(Method::GET, "/api/contexts/nope/items", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "unknown context `nope`");

    let (status, _) = app
        .request(Method::POST, "/api/sources/nope/refresh", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, body) = app.request(Method::GET, "/api/nothing", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "not found");
}

#[tokio::test]
async fn refresh_fetches_and_updates_items() {
    let app = setup().await;
    app.refresh("work").await;
    assert!(app.ids("/api/contexts/work/items").await.is_empty());

    app.source("b").set_items(vec![item("1", 1, None)]);
    let before = app.source("b").fetches();
    let (status, _) = app
        .request(
            Method::POST,
            &format!("/api/sources/{}/refresh", app.id("b")),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(app.source("b").fetches() > before);
    assert_eq!(app.ids("/api/contexts/work/items").await, ["b/1"]);
}

#[tokio::test]
async fn failed_fetch_keeps_previous_items() {
    let app = setup().await;
    app.source("b").set_items(vec![item("1", 1, None)]);
    app.refresh("work").await;
    app.source("b").set_error("offline");
    app.refresh("work").await;
    assert_eq!(app.ids("/api/contexts/work/items").await, ["b/1"]);
}

#[tokio::test]
async fn snooze_and_unsnooze() {
    let app = setup().await;
    // Ids containing characters that must be encoded in a path segment.
    app.source("b").set_items(vec![
        item("owner/repo#1", 1, None),
        item("owner/repo#2", 2, None),
    ]);
    app.refresh("work").await;

    let path = group_path(&app, "b", "owner/repo#1", "snooze").await;
    let (status, _) = app
        .request(
            Method::PUT,
            &path,
            Some(json!({ "until": "2099-01-01T00:00:00Z" })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        app.ids("/api/contexts/work/items").await,
        ["b/owner/repo#2"]
    );

    let snoozed = app.get("/api/contexts/work/snoozed").await;
    assert_eq!(snoozed.as_array().unwrap().len(), 1);
    assert_eq!(snoozed[0]["items"][0]["id"], "owner/repo#1");
    assert_eq!(snoozed[0]["snoozed_until"], "2099-01-01T00:00:00Z");

    let (status, _) = app.request(Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(app.ids("/api/contexts/work/items").await.len(), 2);
    assert!(app.ids("/api/contexts/work/snoozed").await.is_empty());

    // Snooze forever.
    let (status, _) = app
        .request(Method::PUT, &path, Some(json!({ "until": null })))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let snoozed = app.get("/api/contexts/work/snoozed").await;
    assert_eq!(snoozed[0]["snoozed_forever"], true);
    assert!(snoozed[0]["snoozed_until"].is_null());
}

#[tokio::test]
async fn snooze_until_the_author_replies() {
    let app = setup().await;
    let review = |active: u32| tributary::sources::SourceItem {
        kind: tributary::sources::ItemKind::Review,
        author_active: Some(time(active)),
        ..item("review", 1, None)
    };
    app.source("b")
        .set_items(vec![review(3), item("task", 2, None)]);
    app.refresh("work").await;

    let path = group_path(&app, "b", "review", "snooze").await;
    let (status, _) = app
        .request(Method::PUT, &path, Some(json!({ "until_reply": true })))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(app.ids("/api/contexts/work/items").await, ["b/task"]);
    let snoozed = app.get("/api/contexts/work/snoozed").await;
    assert_eq!(snoozed[0]["snoozed_until_reply"], true);
    assert_eq!(snoozed[0]["snoozed_forever"], false);
    assert!(snoozed[0]["snoozed_until"].is_null());
    assert_eq!(
        snoozed[0]["items"][0]["author_active"],
        "2026-01-03T00:00:00Z"
    );

    // The other forms replace it.
    let (status, _) = app
        .request(Method::PUT, &path, Some(json!({ "until": null })))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let snoozed = app.get("/api/contexts/work/snoozed").await;
    assert_eq!(snoozed[0]["snoozed_until_reply"], false);
    assert_eq!(snoozed[0]["snoozed_forever"], true);

    // The author replying wakes it.
    app.request(Method::PUT, &path, Some(json!({ "until_reply": true })))
        .await;
    app.source("b")
        .set_items(vec![review(4), item("task", 2, None)]);
    app.refresh("work").await;
    assert!(app.ids("/api/contexts/work/snoozed").await.is_empty());

    // Not with a time as well.
    let (status, _) = app
        .request(
            Method::PUT,
            &path,
            Some(json!({ "until": "2099-01-01T00:00:00Z", "until_reply": true })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Nor for a group with nothing that says when its author replies.
    let task = group_path(&app, "b", "task", "snooze").await;
    let (status, body) = app
        .request(Method::PUT, &task, Some(json!({ "until_reply": true })))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"],
        "nothing in this group can say when its author replies"
    );
    assert!(app.ids("/api/contexts/work/snoozed").await.is_empty());
}

#[tokio::test]
async fn snooze_in_the_past_has_no_effect() {
    let app = setup().await;
    app.source("b").set_items(vec![item("1", 1, None)]);
    app.refresh("work").await;
    app.request(
        Method::PUT,
        &group_path(&app, "b", "1", "snooze").await,
        Some(json!({ "until": time(1) })),
    )
    .await;
    assert_eq!(app.ids("/api/contexts/work/items").await, ["b/1"]);
}

#[tokio::test]
async fn state_changes_require_known_group() {
    let app = setup().await;
    app.refresh("work").await;
    for (method, action, body) in [
        (Method::PUT, "snooze", Some(json!({ "until": null }))),
        (Method::PUT, "snooze", Some(json!({ "until_reply": true }))),
        (Method::DELETE, "snooze", None),
        (Method::PUT, "due", Some(json!({ "due": null }))),
        (Method::PUT, "scheduled", Some(json!({ "scheduled": null }))),
        (Method::PUT, "title", Some(json!({ "title": "T" }))),
        (Method::DELETE, "title", None),
    ] {
        let (status, response) = app
            .request(method.clone(), &format!("/api/groups/999/{action}"), body)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {action}");
        assert_eq!(
            response["error"], "unknown group `999`",
            "{method} {action}"
        );
    }
}

/// Adds a source `d` in `work` giving items a default due date two days
/// after they were last changed. Its type is one that can change dates in
/// the source if `editable`. Returns its id.
async fn add_defaulting_source(app: &TestApp, editable: bool) -> String {
    let (status, body) = app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": if editable { "test-dates" } else { "test" },
                "name": "Source d",
                "contexts": ["work"],
                "config": { "key": "d" },
                "default_due": { "days": 2, "business_days": false, "from": "modified" },
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body["id"].as_str().unwrap().to_string()
}

/// The due date of `work`'s only group, whether it's a default one, and its
/// scheduled date, checking its first item agrees.
async fn dates(app: &TestApp) -> (Value, Value, Value) {
    let groups = app.get("/api/contexts/work/items").await;
    let [group] = groups.as_array().unwrap().as_slice() else {
        panic!("expected one group, got {groups}");
    };
    for key in ["due", "due_is_default", "scheduled"] {
        assert_eq!(group[key], group["items"][0][key], "{key}");
    }
    (
        group["due"].clone(),
        group["due_is_default"].clone(),
        group["scheduled"].clone(),
    )
}

const ITEM_1: &str = "https://example.com/1";

#[tokio::test]
async fn dates_sources_cant_hold_are_kept_here() {
    let app = start().await;
    app.add_context("work").await;
    let d = add_defaulting_source(&app, false).await;
    app.source("d").set_items(vec![item("1", 1, None)]);
    app.refresh("work").await;
    assert_eq!(
        dates(&app).await,
        (json!("2026-01-03"), json!(true), Value::Null)
    );
    let group = app.group(&d, "1").await;

    put_group(&app, group, "due", json!({ "due": "2026-01-15" })).await;
    put_group(
        &app,
        group,
        "scheduled",
        json!({ "scheduled": "2026-01-12" }),
    )
    .await;
    let set = (json!("2026-01-15"), json!(false), json!("2026-01-12"));
    assert_eq!(dates(&app).await, set);
    // The default moving doesn't matter.
    app.source("d").set_items(vec![item("1", 4, None)]);
    app.refresh("work").await;
    assert_eq!(dates(&app).await, set);

    // Cleared, it doesn't get the default again.
    put_group(&app, group, "due", json!({ "due": null })).await;
    put_group(&app, group, "scheduled", json!({ "scheduled": null })).await;
    let cleared = (Value::Null, json!(false), Value::Null);
    assert_eq!(dates(&app).await, cleared);
    app.source("d").set_items(vec![item("1", 5, None)]);
    app.refresh("work").await;
    assert_eq!(dates(&app).await, cleared);

    // Setting one again replaces that, and the source's own replaces it.
    put_group(&app, group, "due", json!({ "due": "2026-01-15" })).await;
    assert_eq!(dates(&app).await.0, "2026-01-15");
    app.source("d").set_items(vec![item("1", 5, Some(20))]);
    app.refresh("work").await;
    assert_eq!(dates(&app).await.0, "2026-01-20");
    app.source("d").set_items(vec![item("1", 5, None)]);
    app.refresh("work").await;
    assert_eq!(
        dates(&app).await,
        (json!("2026-01-07"), json!(true), Value::Null)
    );
}

#[tokio::test]
async fn dates_sources_can_hold_arent_kept_here() {
    let app = start().await;
    app.add_context("work").await;
    let d = add_defaulting_source(&app, true).await;
    app.source("d").set_items(vec![item("1", 1, None)]);
    app.refresh("work").await;
    let group = app.group(&d, "1").await;
    // Default dates are never written to the source.
    assert_eq!(dates(&app).await.0, "2026-01-03");
    assert!(app.source("d").dates_set().is_empty());

    // One it can't hold for now is kept here until it can.
    app.source("d").set_holds_no_dates(true);
    put_group(&app, group, "due", json!({ "due": "2026-01-15" })).await;
    put_group(
        &app,
        group,
        "scheduled",
        json!({ "scheduled": "2026-01-12" }),
    )
    .await;
    let set = (json!("2026-01-15"), json!(false), json!("2026-01-12"));
    assert_eq!(dates(&app).await, set);
    assert_eq!(
        app.user_dates(ITEM_1).await,
        (Some("2026-01-15".into()), false, Some("2026-01-12".into()))
    );
    app.source("d").set_holds_no_dates(false);
    put_group(&app, group, "due", json!({ "due": "2026-01-15" })).await;
    put_group(
        &app,
        group,
        "scheduled",
        json!({ "scheduled": "2026-01-12" }),
    )
    .await;
    assert_eq!(dates(&app).await, set);
    assert_eq!(app.user_dates(ITEM_1).await, (None, false, None));

    // Cleared in the source, it doesn't get a default instead.
    put_group(&app, group, "due", json!({ "due": null })).await;
    assert_eq!(
        app.source("d").dates_set().last(),
        Some(&("1".to_string(), None))
    );
    let mut changed = item("1", 6, None);
    changed.scheduled = Some(date(12));
    app.source("d").set_items(vec![changed]);
    app.refresh("work").await;
    assert_eq!(
        dates(&app).await,
        (Value::Null, json!(false), json!("2026-01-12"))
    );

    put_group(&app, group, "due", json!({ "due": "2026-01-16" })).await;
    assert_eq!(dates(&app).await.0, "2026-01-16");
    assert_eq!(app.user_dates(ITEM_1).await, (None, false, None));
}

#[tokio::test]
async fn dates_are_held_if_any_of_an_items_sources_can() {
    let app = start().await;
    app.add_context("work").await;
    app.add_source("a", "work").await;
    let b = app.add_dates_source("b", "work").await;
    app.source("a").set_items(vec![item("1", 1, None)]);
    app.source("b").set_items(vec![item("1", 1, None)]);
    app.refresh("work").await;

    let group = app.group(&b, "1").await;
    put_group(&app, group, "due", json!({ "due": "2026-01-15" })).await;
    assert_eq!(dates(&app).await.0, "2026-01-15");
    assert_eq!(app.user_dates(ITEM_1).await, (None, false, None));
}

#[tokio::test]
async fn dates_are_changed_in_every_contexts_sources() {
    let app = start().await;
    app.add_context("work").await;
    app.add_context("home").await;
    let a = app.add_source("a", "work").await;
    let h = app.add_dates_source("h", "home").await;
    for key in ["a", "h"] {
        app.source(key).set_items(vec![item("1", 1, None)]);
    }
    app.refresh("work").await;
    app.refresh("home").await;

    let work = app.group_in("work", &a, "1").await;
    for (kind, day) in [("due", "2026-01-15"), ("scheduled", "2026-01-12")] {
        put_group(&app, work, kind, json!({ kind: day })).await;
        for context in ["work", "home"] {
            assert_eq!(app.items(context).await[0][kind], day, "in {context}");
        }
    }
    assert_eq!(
        app.source("h").dates_set(),
        [
            ("1".to_string(), Some(date(15))),
            ("1".to_string(), Some(date(12)))
        ]
    );
    assert_eq!(app.user_dates(ITEM_1).await, (None, false, None));

    // One no source can hold is replaced in both contexts by one from either's
    // sources.
    app.source("h").set_holds_no_dates(true);
    app.source("h").set_items(vec![item("1", 1, None)]);
    app.refresh("home").await;
    put_group(&app, work, "due", json!({ "due": "2026-01-16" })).await;
    app.source("h").set_items(vec![item("1", 1, Some(20))]);
    app.refresh("home").await;
    for context in ["work", "home"] {
        assert_eq!(app.items(context).await[0]["due"], "2026-01-20");
    }

    // A source in both contexts has one copy to change.
    app.source("h").set_holds_no_dates(false);
    let (status, body) = app
        .request(
            Method::PUT,
            &format!("/api/sources/{h}"),
            Some(json!({
                "name": "Source h",
                "contexts": ["work", "home"],
                "config": { "key": "h" },
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let changes = app.source("h").dates_set().len();
    let work = app.group_in("work", &a, "1").await;
    put_group(&app, work, "due", json!({ "due": null })).await;
    assert_eq!(app.source("h").dates_set().len(), changes + 1);
    for context in ["work", "home"] {
        assert_eq!(app.items(context).await[0]["due"], Value::Null);
    }
}

/// Clears the due date of `work`'s only item, from the source `d` with a
/// default one, while a fetch in progress stores the item as it was before,
/// `old`. The source's next fetch is held until `meanwhile` has run.
async fn clear_due_during_a_fetch(app: &TestApp, d: &str, old: SourceItem, meanwhile: impl Fn()) {
    let group = app.group(d, "1").await;
    let source = app.source("d");
    source.set_hang(true);
    tokio::join!(
        put_group(app, group, "due", json!({ "due": null })),
        async {
            // Noted before the refresh, in case the request is dropped.
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while app.user_dates(ITEM_1).await != (None, true, None) {
                assert!(tokio::time::Instant::now() < deadline, "timed out waiting");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let (defaulted, quiet) = (HashSet::new(), Quiet::default());
            db::replace_items(&app.pool, d, &[old], &defaulted, None, &quiet, Utc::now())
                .await
                .unwrap();
            assert_eq!(app.user_dates(ITEM_1).await, (None, false, None));
            meanwhile();
            source.set_hang(false);
        }
    );
}

/// An app whose `work` context has an item `1` due on the 20th from a source
/// `d`, which has a default due date. Returns the source's id too.
async fn setup_due_with_default() -> (TestApp, String) {
    let app = start().await;
    app.add_context("work").await;
    let d = add_defaulting_source(&app, true).await;
    app.source("d").set_items(vec![item("1", 1, Some(20))]);
    app.refresh("work").await;
    assert_eq!(dates(&app).await.0, "2026-01-20");
    (app, d)
}

#[tokio::test]
async fn a_due_date_cleared_during_a_fetch_stays_cleared() {
    let (app, d) = setup_due_with_default().await;
    clear_due_during_a_fetch(&app, &d, item("1", 1, Some(20)), || {}).await;
    assert_eq!(dates(&app).await, (Value::Null, json!(false), Value::Null));
}

#[tokio::test]
async fn a_due_date_cleared_during_a_fetch_stays_cleared_if_the_next_fails() {
    let (app, d) = setup_due_with_default().await;
    let source = app.source("d");
    clear_due_during_a_fetch(&app, &d, item("1", 1, Some(20)), || {
        source.set_error("unavailable");
    })
    .await;
    source.set_items(vec![item("1", 1, None)]);
    app.refresh("work").await;
    assert_eq!(dates(&app).await, (Value::Null, json!(false), Value::Null));
}

#[tokio::test]
async fn a_due_date_given_again_elsewhere_ends_its_being_cleared() {
    let (app, d) = setup_due_with_default().await;
    let source = app.source("d");
    let group = app.group(&d, "1").await;
    // The same as was stored, so what the refresh fetches isn't stored.
    source.set_hang(true);
    tokio::join!(
        put_group(&app, group, "due", json!({ "due": null })),
        async {
            wait_for(|| !source.dates_set().is_empty()).await;
            source.set_items(vec![item("1", 1, Some(20))]);
            source.set_hang(false);
        }
    );
    assert_eq!(dates(&app).await.0, "2026-01-20");

    // Once that's removed it's as if the user had never cleared it.
    source.set_items(vec![item("1", 1, None)]);
    app.refresh("work").await;
    assert_eq!(
        dates(&app).await,
        (json!("2026-01-03"), json!(true), Value::Null)
    );
}

/// An app whose `work` context has two sources that can edit dates, with an
/// item each (`1` and `2`) joined in one group. Returns their keys in the
/// order the group's items are changed in.
async fn setup_dates() -> (TestApp, &'static str, &'static str) {
    let app = start().await;
    app.add_context("work").await;
    let a = app.add_dates_source("a", "work").await;
    let b = app.add_dates_source("b", "work").await;
    let (first, second) = if a < b { ("a", "b") } else { ("b", "a") };
    app.source(first).set_items(vec![item("1", 1, None)]);
    app.source(second).set_items(vec![item("2", 1, None)]);
    app.refresh("work").await;
    let group = app.group(&app.id(first), "1").await;
    let other = app.group(&app.id(second), "2").await;
    let (status, _) = app
        .request(
            Method::POST,
            &format!("/api/groups/{group}/join"),
            Some(json!({ "group": other })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    (app, first, second)
}

#[tokio::test]
async fn dates_change_nothing_unless_every_source_runs() {
    let (app, first, second) = setup_dates().await;
    let path = group_path(&app, first, "1", "due").await;
    app.workspace.stop(&app.id(second));

    let (status, body) = app
        .request(Method::PUT, &path, Some(json!({ "due": "2026-01-05" })))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(app.source(first).dates_set().is_empty());

    let path = group_path(&app, first, "1", "scheduled").await;
    let (status, body) = app
        .request(
            Method::PUT,
            &path,
            Some(json!({ "scheduled": "2026-01-05" })),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(app.source(first).dates_set().is_empty());
}

/// The value of `key` for item `id` of `work`.
async fn item_value(app: &TestApp, id: &str, key: &str) -> Value {
    let items = app.items("work").await;
    let item = items.as_array().unwrap().iter().find(|i| i["id"] == id);
    item.unwrap()[key].clone()
}

#[tokio::test]
async fn one_item_failing_doesnt_stop_the_others_dates_changing() {
    let (app, first, second) = setup_dates().await;
    // A third item, whose source can't hold dates.
    app.add_source("c", "work").await;
    app.source("c").set_items(vec![item("3", 1, None)]);
    app.refresh("work").await;
    let group = app.group(&app.id(first), "1").await;
    let (status, _) = app
        .request(
            Method::POST,
            &format!("/api/groups/{group}/join"),
            Some(json!({ "group": app.group(&app.id("c"), "3").await })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let group = app.group(&app.id(first), "1").await;
    for (kind, day) in [("due", "2026-01-20"), ("scheduled", "2026-01-19")] {
        put_group(&app, group, kind, json!({ kind: day })).await;
    }

    // The first tried fails, and the rest are still changed.
    app.source(first).set_date_error("refused");
    let fetches = app.source(second).fetches();
    let mut events = app.workspace.events.subscribe();
    for (kind, day, before) in [
        ("due", json!("2026-01-05"), "2026-01-20"),
        ("scheduled", json!("2026-01-04"), "2026-01-19"),
        ("due", Value::Null, "2026-01-20"),
    ] {
        let (status, body) = app
            .request(
                Method::PUT,
                &format!("/api/groups/{group}/{kind}"),
                Some(json!({ kind: day })),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(
            body["error"],
            format!("Couldn't change the {kind} date of \"Item 1\": refused")
        );
        // It keeps the date it had.
        assert_eq!(item_value(&app, "1", kind).await, before);
        assert_eq!(item_value(&app, "2", kind).await, day);
        assert_eq!(item_value(&app, "3", kind).await, day);
    }
    // The source changed was refreshed without waiting for a poll, and the
    // dashboard told.
    assert_eq!(app.source(second).fetches(), fetches + 3);
    let changed = Event::GroupStateChanged { group_id: group };
    let events: Vec<Event> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    assert_eq!(events.iter().filter(|e| **e == changed).count(), 3);

    // Every item that failed is named.
    app.source(second).set_date_error("unavailable");
    let (_, body) = app
        .request(
            Method::PUT,
            &format!("/api/groups/{group}/due"),
            Some(json!({ "due": "2026-01-06" })),
        )
        .await;
    assert_eq!(
        body["error"],
        "Couldn't change the due date of \"Item 1\": refused; \"Item 2\": unavailable"
    );
}

#[tokio::test]
async fn an_item_failing_alike_in_two_sources_is_named_once() {
    let app = start().await;
    app.add_context("work").await;
    let a = app.add_dates_source("a", "work").await;
    app.add_dates_source("b", "work").await;
    for key in ["a", "b"] {
        app.source(key).set_items(vec![item("1", 1, None)]);
        app.source(key).set_date_error("refused");
    }
    app.refresh("work").await;
    let group = app.group_in("work", &a, "1").await;

    let (status, body) = app
        .request(
            Method::PUT,
            &format!("/api/groups/{group}/due"),
            Some(json!({ "due": "2026-01-15" })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(
        body["error"],
        "Couldn't change the due date of \"Item 1\": refused"
    );
}

#[tokio::test]
async fn an_item_whose_source_fails_keeps_the_date_kept_here() {
    let app = start().await;
    app.add_context("work").await;
    let a = app.add_dates_source("a", "work").await;
    app.source("a").set_items(vec![item("1", 1, None)]);
    app.refresh("work").await;
    let group = app.group(&a, "1").await;
    app.source("a").set_holds_no_dates(true);
    put_group(&app, group, "due", json!({ "due": "2026-01-15" })).await;

    app.source("a").set_date_error("refused");
    for due in [json!("2026-01-16"), Value::Null] {
        let (status, _) = app
            .request(
                Method::PUT,
                &format!("/api/groups/{group}/due"),
                Some(json!({ "due": due })),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(dates(&app).await.0, "2026-01-15");
    }
}

/// The title of `work`'s only group, and its items' shown and source titles.
async fn titles(app: &TestApp) -> (Value, Vec<(String, String)>) {
    let groups = app.get("/api/contexts/work/items").await;
    assert_eq!(groups.as_array().unwrap().len(), 1, "{groups}");
    let title = |item: &Value, field: &str| item[field].as_str().unwrap().to_string();
    let items = groups[0]["items"].as_array().unwrap();
    (
        groups[0]["title"].clone(),
        items
            .iter()
            .map(|item| (title(item, "title"), title(item, "source_title")))
            .collect(),
    )
}

#[tokio::test]
async fn renaming_a_group_of_one_names_the_item() {
    let app = setup().await;
    app.source("b").set_items(vec![item("1", 1, None)]);
    app.refresh("work").await;

    let path = group_path(&app, "b", "1", "title").await;
    let (status, _) = app
        .request(Method::PUT, &path, Some(json!({ "title": "  Renamed " })))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let named = (Value::Null, vec![("Renamed".into(), "Item 1".into())]);
    assert_eq!(titles(&app).await, named);

    let (status, body) = app
        .request(Method::PUT, &path, Some(json!({ "title": " " })))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "a title is required");

    // Another source listing it as well doesn't make it several.
    app.source("a").set_items(vec![item("1", 1, None)]);
    app.refresh("work").await;
    assert_eq!(titles(&app).await, named);
    let (status, _) = app
        .request(Method::PUT, &path, Some(json!({ "title": "Again" })))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let named = (Value::Null, vec![("Again".into(), "Item 1".into())]);
    assert_eq!(titles(&app).await, named);

    let (status, _) = app.request(Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let unnamed = (Value::Null, vec![("Item 1".into(), "Item 1".into())]);
    assert_eq!(titles(&app).await, unnamed);
}

#[tokio::test]
async fn renaming_a_group_of_several_titles_the_group() {
    let app = setup().await;
    let referring = |id: &str| tributary::sources::SourceItem {
        references: vec![references::bugzilla(1)],
        ..item(id, 1, None)
    };
    app.source("b")
        .set_items(vec![referring("1"), referring("2")]);
    app.refresh("work").await;
    let items = vec![
        ("Item 1".to_string(), "Item 1".to_string()),
        ("Item 2".to_string(), "Item 2".to_string()),
    ];

    let path = group_path(&app, "b", "1", "title").await;
    let title = json!({ "title": "Both" });
    let (status, _) = app.request(Method::PUT, &path, Some(title)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(titles(&app).await, (json!("Both"), items.clone()));
    let (status, _) = app.request(Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(titles(&app).await, (Value::Null, items));
}

#[tokio::test]
async fn an_item_is_renamed_in_whichever_of_its_sources_can() {
    let app = setup().await;
    // Named before a source that can rename it listed it.
    app.source("a").set_items(vec![item("1", 1, None)]);
    app.refresh("work").await;
    let path = group_path(&app, "a", "1", "title").await;
    let (status, _) = app
        .request(Method::PUT, &path, Some(json!({ "title": "Mine" })))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let r = app.add_rename_source("r", "work").await;
    // Listed from this source, as it's due.
    app.source("r").set_items(vec![item("1", 1, Some(5))]);
    app.refresh("work").await;
    let named = (Value::Null, vec![("Mine".into(), "Item 1".into())]);
    assert_eq!(titles(&app).await, named);

    let fetches = app.source("a").fetches();
    let (status, _) = app
        .request(Method::PUT, &path, Some(json!({ "title": "In source" })))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let renamed = ("1".to_string(), "In source".to_string());
    assert_eq!(app.source("r").renamed(), [renamed]);
    assert!(app.source("a").renamed().is_empty());
    // Every source listing it is refreshed, as any's copy can be shown.
    assert!(app.source("a").fetches() > fetches);
    let in_source = (Value::Null, vec![("In source".into(), "In source".into())]);
    assert_eq!(titles(&app).await, in_source);

    // Renaming the item itself drops the user's name as well.
    sqlx::query("INSERT INTO item_titles (url, title) VALUES ('https://example.com/1', 'Mine')")
        .execute(&app.pool)
        .await
        .unwrap();
    let (status, _) = app
        .request(
            Method::PUT,
            &format!("/api/items/{r}/1/title"),
            Some(json!({ "title": "Again" })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let again = (Value::Null, vec![("Again".into(), "Again".into())]);
    assert_eq!(titles(&app).await, again);
}

#[tokio::test]
async fn errors_setting_dates_name_items_as_the_user_does() {
    let app = setup().await;
    let d = app.add_dates_source("d", "work").await;
    app.source("d").set_items(vec![item("1", 1, None)]);
    app.refresh("work").await;
    let group = app.group(&d, "1").await;
    put_group(&app, group, "title", json!({ "title": "Mine" })).await;
    app.source("d").set_date_error("refused");
    let (_, body) = app
        .request(
            Method::PUT,
            &format!("/api/groups/{group}/due"),
            Some(json!({ "due": "2026-01-16" })),
        )
        .await;
    let error = body["error"].as_str().unwrap();
    assert!(error.contains("\"Mine\": refused"), "{error}");
}

#[tokio::test]
async fn events_stream_ends_on_shutdown() {
    let app = start().await;
    let response = app
        .router
        .clone()
        .oneshot(Request::get("/api/events").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let body = response.into_body();

    app.workspace.shutdown();
    tokio::time::timeout(Duration::from_secs(5), body.collect())
        .await
        .expect("the stream should end")
        .unwrap();
}

#[tokio::test]
async fn events_stream_reports_changes() {
    let app = setup().await;
    app.source("b").set_items(vec![item("1", 1, None)]);
    app.refresh("work").await;

    let response = app
        .router
        .clone()
        .oneshot(Request::get("/api/events").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    let mut body = response.into_body();

    let b = app.id("b");
    let group = app.group(&b, "1").await;
    // Only fetches that change something are announced.
    app.source("b")
        .set_items(vec![item("1", 1, None), item("2", 2, None)]);
    app.request(Method::POST, &format!("/api/sources/{b}/refresh"), None)
        .await;
    app.request(
        Method::PUT,
        &format!("/api/groups/{group}/due"),
        Some(json!({ "due": null })),
    )
    .await;
    app.request(
        Method::PUT,
        "/api/contexts/default/hidden-kinds",
        Some(json!(["task"])),
    )
    .await;
    app.add_context("extra").await;

    let mut received = String::new();
    while !received.contains("settings-changed") {
        let frame = tokio::time::timeout(Duration::from_secs(5), body.frame())
            .await
            .expect("timed out waiting for event")
            .unwrap()
            .unwrap();
        if let Some(data) = frame.data_ref() {
            received.push_str(std::str::from_utf8(data).unwrap());
        }
    }
    assert!(
        received.contains(&format!(
            r#"data: {{"type":"source-updated","source_id":"{b}"}}"#
        )),
        "{received}"
    );
    assert!(
        received.contains(&format!(
            r#"data: {{"type":"group-state-changed","group_id":{group}}}"#
        )),
        "{received}"
    );
    assert!(
        received.contains(
            r#"data: {"type":"preferences-changed","context":"default","hidden_kinds":["task"],"collapsed_sections":[],"muted":false}"#
        ),
        "{received}"
    );
    assert!(
        received.contains(r#"data: {"type":"settings-changed"}"#),
        "{received}"
    );
}

#[tokio::test]
async fn events_stream_tells_a_client_that_fell_behind() {
    let app = start().await;
    let response = app
        .router
        .clone()
        .oneshot(Request::get("/api/events").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let mut body = response.into_body();

    // More than the channel holds (256), before the stream reads any.
    for _ in 0..300 {
        app.workspace
            .events
            .send(tributary::events::Event::SettingsChanged)
            .unwrap();
    }

    let frame = tokio::time::timeout(Duration::from_secs(5), body.frame())
        .await
        .expect("timed out waiting for event")
        .unwrap()
        .unwrap();
    let data = std::str::from_utf8(frame.data_ref().unwrap()).unwrap();
    assert_eq!(data, "data: {\"type\":\"missed-events\"}\n\n");
}

#[tokio::test]
async fn serves_frontend_with_fallback() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("index.html"), "<p>index</p>").unwrap();
    std::fs::write(dir.path().join("app.js"), "// js").unwrap();
    let config = format!(
        "[server]\nstatic_dir = {:?}\n",
        dir.path().to_str().unwrap()
    );
    let app = start_with(&config, tributary::db::connect_in_memory().await.unwrap()).await;

    let (status, body) = app.request(Method::GET, "/app.js", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "// js");

    let (status, body) = app.request(Method::GET, "/c/work", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "<p>index</p>");
}

#[tokio::test]
async fn responses_have_security_headers() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("index.html"), "<p>index</p>").unwrap();
    std::fs::write(dir.path().join("app.js"), "// js").unwrap();
    let config = format!(
        "[server]\nstatic_dir = {:?}\n",
        dir.path().to_str().unwrap()
    );
    let app = start_with(&config, tributary::db::connect_in_memory().await.unwrap()).await;

    for uri in ["/api/contexts", "/api/nothing", "/app.js", "/c/work"] {
        let response = app
            .router
            .clone()
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let headers = response.headers();
        assert_eq!(headers["x-content-type-options"], "nosniff", "{uri}");
        let policy = headers["content-security-policy"].to_str().unwrap();
        assert!(policy.contains("default-src 'self'"), "{uri}: {policy}");
        assert!(policy.contains("frame-ancestors 'none'"), "{uri}: {policy}");
    }
}

#[tokio::test]
async fn serves_no_frontend_without_a_static_dir() {
    let config = "[server]\nstatic_dir = \"\"\n";
    let app = start_with(config, tributary::db::connect_in_memory().await.unwrap()).await;
    let (status, _) = app.request(Method::GET, "/c/work", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = app.request(Method::GET, "/api/contexts", None).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn performs_quick_actions_and_refreshes() {
    let app = setup().await;
    app.source("a")
        .set_items(vec![item_with_action("1", 2), item("2", 1, None)]);
    app.refresh("work").await;

    let items = app.items("work").await;
    assert_eq!(
        items[0]["actions"],
        json!([{ "id": "done", "label": "Done", "icon": "symbol:check" }])
    );

    let fetches = app.source("a").fetches();
    let (status, body) = app
        .request(
            Method::POST,
            &item_path(&app, "a", "1", "actions/done"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(
        app.source("a").performed(),
        [("1".to_string(), "done".to_string())]
    );
    // The source was refreshed before responding, so the item is gone.
    assert!(app.source("a").fetches() > fetches);
    assert_eq!(app.ids("/api/contexts/work/items").await, ["a/2"]);
}

#[tokio::test]
async fn rejects_unknown_quick_actions() {
    let app = setup().await;
    app.source("a")
        .set_items(vec![item_with_action("1", 1), item("2", 2, None)]);
    app.refresh("work").await;

    for (key, item, action, error) in [
        ("a", "1", "other", "unknown action `other`"),
        ("a", "2", "done", "unknown action `done`"),
        ("a", "missing", "done", "unknown item `missing`"),
    ] {
        let (status, body) = app
            .request(
                Method::POST,
                &item_path(&app, key, item, &format!("actions/{action}")),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["error"], error);
    }
    let (status, _) = app
        .request(Method::POST, "/api/items/nope/1/actions/done", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(app.source("a").performed().is_empty());
}

#[tokio::test]
async fn reports_failed_quick_actions() {
    let app = setup().await;
    app.source("a").set_items(vec![item_with_action("1", 1)]);
    app.refresh("work").await;
    app.source("a").set_perform_error("no permission");

    let (status, body) = app
        .request(
            Method::POST,
            &item_path(&app, "a", "1", "actions/done"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(body["error"], "no permission");
    assert_eq!(app.ids("/api/contexts/work/items").await, ["a/1"]);
}

#[tokio::test]
async fn only_sources_that_can_create_items_do() {
    let app = setup().await;
    let (status, body) = app
        .request(
            Method::POST,
            &format!("/api/sources/{}/items", app.id("a")),
            Some(json!({ "title": "New" })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "this source can't create items");
    let (status, _) = app
        .request(
            Method::POST,
            "/api/sources/nope/items",
            Some(json!({ "title": "New" })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn link_actions_are_not_performed() {
    let app = setup().await;
    let mut linked = item_with_action("1", 1);
    linked.actions[0].url = Some("https://example.com/land".to_string());
    app.source("a").set_items(vec![linked]);
    app.refresh("work").await;

    let items = app.items("work").await;
    assert_eq!(items[0]["actions"][0]["url"], "https://example.com/land");

    let (status, body) = app
        .request(
            Method::POST,
            &item_path(&app, "a", "1", "actions/done"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "unknown action `done`");
    assert!(app.source("a").performed().is_empty());
}

#[tokio::test]
async fn items_carry_their_references() {
    let app = setup().await;
    let mut referencing = item("1", 1, None);
    referencing.references = vec![
        references::bugzilla(1),
        references::phab(2),
        references::Reference {
            source: "other".into(),
            id: "x".into(),
        },
    ];
    app.source("a").set_items(vec![referencing]);
    app.refresh("work").await;
    let items = app.items("work").await;
    assert_eq!(
        items[0]["references"],
        json!([
            {
                "source": "bugzilla",
                "id": "1",
                "name": "Bug 1",
                "url": "https://bugzilla.mozilla.org/show_bug.cgi?id=1",
                "icon": bugzilla::ICON,
                "label": null,
            },
            {
                "source": "phab",
                "id": "D2",
                "name": "D2",
                "url": "https://phabricator.services.mozilla.com/D2",
                "icon": phabricator::ICON,
                "label": null,
            },
            {
                "source": "other",
                "id": "x",
                "name": null,
                "url": null,
                "icon": null,
                "label": null,
            },
        ])
    );
}
