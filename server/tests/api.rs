//! Items, refreshing and events.

mod common;

use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::json;
use tower::ServiceExt;
use tributary::sources::{bugzilla, phabricator, references};

use common::{TestApp, date, item, item_with_action, start, start_with, time};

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

    assert!(app.ids("/api/contexts/work/items").await.is_empty());
    assert_eq!(app.ids("/api/contexts/work/snoozed").await, ["a/bug"]);
    let snoozed = app.get("/api/contexts/work/snoozed").await;
    assert!(snoozed[0]["title"].is_null());
    assert!(snoozed[0]["due"].is_null());
    assert_eq!(app.due_override(work).await, None);

    let groups = app.get("/api/contexts/home/items").await;
    assert_eq!(groups[0]["id"], home);
    assert_eq!(groups[0]["title"], "At home");
    assert_eq!(groups[0]["due"], "2026-01-20");
    assert_eq!(groups[0]["items"].as_array().unwrap().len(), 1);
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

    // Each context's groups have their own state.
    let (work, home) = (
        app.group_in("work", &s, "bug").await,
        app.group_in("home", &s, "bug").await,
    );
    assert!(work != home);
    put_group(&app, work, "snooze", json!({ "until": null })).await;
    put_group(&app, home, "title", json!({ "title": "At home" })).await;
    assert_eq!(app.ids("/api/contexts/work/items").await, ["s/task"]);
    assert_eq!(app.ids("/api/contexts/work/snoozed").await, ["s/bug"]);
    assert_eq!(
        app.ids("/api/contexts/home/items").await,
        ["s/task", "s/bug"]
    );
    let groups = app.get("/api/contexts/home/items").await;
    assert_eq!(groups[1]["title"], "At home");
    assert!(app.get("/api/contexts/work/snoozed").await[0]["title"].is_null());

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
    assert_eq!(app.ids("/api/contexts/work/items").await, ["s/task"]);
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
async fn a_source_added_to_another_context_starts_afresh_there() {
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
    put_group(&app, work, "snooze", json!({ "until": null })).await;
    put_group(&app, work, "title", json!({ "title": "Patch" })).await;
    let home = app.group(&h, "task").await;
    put_group(&app, home, "snooze", json!({ "until": null })).await;

    set_contexts(&app, "a", &["work", "home"]).await;
    // Untouched where it was.
    assert_eq!(app.ids("/api/contexts/work/snoozed").await, ["a/patch"]);
    assert_eq!(
        app.get("/api/contexts/work/snoozed").await[0]["title"],
        "Patch"
    );
    // Its item joins the snoozed group there, waking it, and brings no
    // state of its own.
    assert!(app.ids("/api/contexts/home/snoozed").await.is_empty());
    let groups = app.get("/api/contexts/home/items").await;
    assert_eq!(groups.as_array().unwrap().len(), 1);
    assert_eq!(groups[0]["id"], home);
    assert!(groups[0]["title"].is_null());
    assert_eq!(app.group_in("home", &a, "patch").await, home);
}

#[tokio::test]
async fn a_source_leaving_one_of_its_contexts_drops_only_that_ones_state() {
    let app = start().await;
    app.add_context("work").await;
    app.add_context("home").await;
    let s = app.add_shared_source("s", &["work", "home"]).await;
    app.source("s").set_items(vec![item("bug", 1, None)]);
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

#[tokio::test]
async fn due_override() {
    let app = setup().await;
    app.source("b")
        .set_items(vec![item("1", 1, Some(10)), item("2", 2, None)]);
    app.refresh("work").await;

    // The test source can't store due dates, so the group gets an override.
    let path = group_path(&app, "b", "2", "due").await;
    let (status, _) = app
        .request(Method::PUT, &path, Some(json!({ "due": "2026-01-05" })))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let groups = app.get("/api/contexts/work/items").await;
    assert_eq!(groups[0]["items"][0]["id"], "2");
    assert_eq!(groups[0]["due"], "2026-01-05");
    let group = groups[0]["id"].as_i64().unwrap();
    assert_eq!(app.due_override(group).await.as_deref(), Some("2026-01-05"));

    // Clearing a due date the source can't edit overrides it with none,
    // which hides the item's own.
    let path = group_path(&app, "b", "1", "due").await;
    let (status, _) = app
        .request(Method::PUT, &path, Some(json!({ "due": null })))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let groups = app.get("/api/contexts/work/items").await;
    assert_eq!(groups[1]["items"][0]["id"], "1");
    assert!(groups[1]["due"].is_null());
    let group = groups[1]["id"].as_i64().unwrap();
    assert_eq!(app.due_override(group).await.as_deref(), Some("1970-01-01"));
    assert_eq!(app.ids("/api/contexts/work/items").await, ["b/2", "b/1"]);

    // Setting one again replaces it.
    let (status, _) = app
        .request(Method::PUT, &path, Some(json!({ "due": "2026-01-02" })))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let groups = app.get("/api/contexts/work/items").await;
    assert_eq!(groups[0]["due"], "2026-01-02");
    assert_eq!(app.ids("/api/contexts/work/items").await, ["b/1", "b/2"]);
}

#[tokio::test]
async fn scheduled_override() {
    let app = setup().await;
    app.source("b")
        .set_items(vec![item("1", 1, Some(10)), item("2", 1, Some(12))]);
    app.refresh("work").await;
    assert_eq!(app.ids("/api/contexts/work/items").await, ["b/1", "b/2"]);

    // The test source can't store scheduled dates, so the group gets an
    // override, and it's sorted by it when that's later than its due date.
    let path = group_path(&app, "b", "1", "scheduled").await;
    let (status, _) = app
        .request(
            Method::PUT,
            &path,
            Some(json!({ "scheduled": "2026-01-15" })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let groups = app.get("/api/contexts/work/items").await;
    assert_eq!(groups[1]["items"][0]["id"], "1");
    assert_eq!(groups[1]["scheduled"], "2026-01-15");
    assert!(groups[1]["items"][0]["scheduled"].is_null());

    // Clearing it overrides it with none.
    let (status, _) = app
        .request(Method::PUT, &path, Some(json!({ "scheduled": null })))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let groups = app.get("/api/contexts/work/items").await;
    assert!(groups[0]["scheduled"].is_null());
    assert_eq!(app.ids("/api/contexts/work/items").await, ["b/1", "b/2"]);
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

#[tokio::test]
async fn due_date_a_source_refuses_shows_those_changed() {
    let (app, first, second) = setup_dates().await;
    app.source(second).set_date_error("refused");
    let path = group_path(&app, first, "1", "due").await;
    let fetches = app.source(first).fetches();

    let (status, body) = app
        .request(Method::PUT, &path, Some(json!({ "due": "2026-01-05" })))
        .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(body["error"], "refused");
    assert_eq!(
        app.source(first).dates_set(),
        [("1".to_string(), Some(date(5)))]
    );

    // The source that took the date is refreshed, without waiting for a
    // poll, and the group gets no override.
    assert_eq!(app.source(first).fetches(), fetches + 1);
    let groups = app.get("/api/contexts/work/items").await;
    let items = groups[0]["items"].as_array().unwrap();
    let due =
        |id: String| items.iter().find(|item| item["source_id"] == id).unwrap()["due"].clone();
    assert_eq!(due(app.id(first)), "2026-01-05");
    assert!(due(app.id(second)).is_null());
    let group = groups[0]["id"].as_i64().unwrap();
    assert_eq!(app.due_override(group).await, None);
}

#[tokio::test]
async fn scheduled_date_a_source_refuses_shows_those_changed() {
    let (app, first, second) = setup_dates().await;
    app.source(second).set_date_error("refused");
    let path = group_path(&app, first, "1", "scheduled").await;

    let (status, _) = app
        .request(
            Method::PUT,
            &path,
            Some(json!({ "scheduled": "2026-01-05" })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    let items = app.items("work").await;
    let first_item = items
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["source_id"] == app.id(first).as_str())
        .unwrap();
    assert_eq!(first_item["scheduled"], "2026-01-05");
}

#[tokio::test]
async fn retitle_groups() {
    let app = setup().await;
    app.source("b").set_items(vec![item("1", 1, None)]);
    app.refresh("work").await;

    let path = group_path(&app, "b", "1", "title").await;
    let (status, _) = app
        .request(Method::PUT, &path, Some(json!({ "title": "  Renamed " })))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let groups = app.get("/api/contexts/work/items").await;
    assert_eq!(groups[0]["title"], "Renamed");

    let (status, body) = app
        .request(Method::PUT, &path, Some(json!({ "title": " " })))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "a title is required");

    let (status, _) = app.request(Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let groups = app.get("/api/contexts/work/items").await;
    assert!(groups[0]["title"].is_null());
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
