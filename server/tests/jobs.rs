//! Jobs: what the user is waiting on, from a context's sources.

mod common;

use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};

use common::{TestApp, item, start};
use tributary::db::{self, DriveFile};
use tributary::sources::references::{
    Reference, bugzilla, github_issue, github_pr, google_drive, phab,
};
use tributary::sources::{JobStatus, SourceItem, SourceJob};

/// A job started `hours` hours ago, referring to bug 1.
fn job(id: &str, status: JobStatus, hours: i64) -> SourceJob {
    SourceJob {
        id: id.to_string(),
        name: format!("Job {id}"),
        url: format!("https://ci.example/{id}"),
        icon: None,
        status,
        started: ago(hours),
        finished: None,
        keep_finished: None,
        references: vec![bugzilla(1)],
    }
}

/// `hours` hours ago, to the millisecond, as times are stored.
fn ago(hours: i64) -> DateTime<Utc> {
    let time = Utc::now() - Duration::hours(hours);
    DateTime::from_timestamp_millis(time.timestamp_millis()).unwrap()
}

/// An item with references.
fn item_with(id: &str, references: Vec<Reference>) -> SourceItem {
    SourceItem {
        references,
        ..item(id, 1, None)
    }
}

async fn jobs(app: &TestApp, context: &str) -> Value {
    app.get(&format!("/api/contexts/{context}/jobs")).await
}

/// The ids of the jobs listed for a context.
async fn job_ids(app: &TestApp, context: &str) -> Vec<String> {
    jobs(app, context)
        .await
        .as_array()
        .unwrap()
        .iter()
        .map(|job| job["id"].as_str().unwrap().to_string())
        .collect()
}

async fn job_request(app: &TestApp, method: Method, path: &str, body: Option<Value>) -> StatusCode {
    let (status, body) = app.request(method, path, body).await;
    assert!(
        status == StatusCode::NO_CONTENT || body.get("error").is_some(),
        "{body}"
    );
    status
}

async fn snooze(app: &TestApp, source: &str, job: &str, body: Value) {
    let path = format!("/api/jobs/{source}/{job}/snooze");
    let status = job_request(app, Method::PUT, &path, Some(body)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

async fn hide(app: &TestApp, source: &str, job: &str) {
    let path = format!("/api/jobs/{source}/{job}/hide");
    let status = job_request(app, Method::POST, &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn lists_a_contexts_jobs_newest_first() {
    let app = start().await;
    app.add_context("other").await;
    let a = app.add_source("a", "default").await;
    app.add_source("b", "default").await;
    app.add_source("c", "other").await;
    db::save_drive_file(
        &app.pool,
        "doc",
        Some(&DriveFile {
            name: "Plan".to_string(),
            url: Some("https://docs.google.com/document/d/doc/edit".to_string()),
            icon: None,
        }),
        Utc::now(),
    )
    .await
    .unwrap();
    let started = ago(1);
    app.source("a").set_jobs(vec![
        SourceJob {
            started,
            icon: Some("symbol:experiment".into()),
            references: vec![bugzilla(1), google_drive("doc")],
            ..job("newer", JobStatus::InProgress, 0)
        },
        job("oldest", JobStatus::Complete, 3),
    ]);
    // Jobs and items can come from the same source.
    app.source("b").set_items(vec![item("task", 1, None)]);
    app.source("b")
        .set_jobs(vec![job("middle", JobStatus::Failed, 2)]);
    app.source("c")
        .set_jobs(vec![job("elsewhere", JobStatus::InProgress, 1)]);
    app.refresh("default").await;
    app.refresh("other").await;

    assert_eq!(
        job_ids(&app, "default").await,
        ["newer", "middle", "oldest"]
    );
    assert_eq!(job_ids(&app, "other").await, ["elsewhere"]);
    // Jobs aren't items.
    assert_eq!(app.ids("/api/contexts/default/items").await, ["b/task"]);

    let listed = jobs(&app, "default").await;
    assert_eq!(
        listed[0],
        json!({
            "source_id": a,
            "id": "newer",
            "name": "Job newer",
            "url": "https://ci.example/newer",
            "icon": "symbol:experiment",
            "status": "in_progress",
            "started": json!(started),
            "finished": null,
            "references": [
                {
                    "source": "bugzilla",
                    "id": "1",
                    "name": "Bug 1",
                    "url": "https://bugzilla.mozilla.org/show_bug.cgi?id=1",
                    "icon": listed[0]["references"][0]["icon"],
                    "label": null,
                },
                {
                    "source": "google_drive",
                    "id": "doc",
                    "name": "Plan",
                    "url": "https://docs.google.com/document/d/doc/edit",
                    "icon": listed[0]["references"][1]["icon"],
                    "label": null,
                },
            ],
            "snoozed": false,
            "snoozed_until": null,
        })
    );
    assert_eq!(listed[1]["status"], "failed");
}

#[tokio::test]
async fn lists_finished_jobs_until_the_source_stops_returning_them() {
    let app = start().await;
    app.add_source("a", "default").await;
    app.source("a").set_jobs(vec![
        job("running", JobStatus::InProgress, 48),
        job("watched", JobStatus::InProgress, 47),
        SourceJob {
            finished: Some(ago(23)),
            ..job("recent", JobStatus::Complete, 46)
        },
        SourceJob {
            finished: Some(ago(24 * 30)),
            ..job("old", JobStatus::Complete, 24 * 31)
        },
        // First seen finished, without a finish time: when it started.
        job("new-start", JobStatus::Cancelled, 2),
        job("old-start", JobStatus::Failed, 30),
    ]);
    app.refresh("default").await;
    // However long ago they finished.
    assert_eq!(
        job_ids(&app, "default").await,
        [
            "new-start",
            "old-start",
            "recent",
            "watched",
            "running",
            "old"
        ]
    );
    let listed = jobs(&app, "default").await;
    assert_eq!(listed[0]["finished"], listed[0]["started"]);

    // Seen finishing: finished now.
    // Stored times are whole milliseconds.
    let before = Utc::now() - Duration::milliseconds(1);
    app.source("a").set_jobs(vec![
        job("running", JobStatus::InProgress, 48),
        job("watched", JobStatus::Complete, 47),
    ]);
    app.refresh("default").await;
    assert_eq!(job_ids(&app, "default").await, ["watched", "running"]);
    let finished: DateTime<Utc> =
        serde_json::from_value(jobs(&app, "default").await[0]["finished"].clone()).unwrap();
    assert!(finished >= before && finished <= Utc::now());
}

#[tokio::test]
async fn a_source_in_two_contexts_lists_its_jobs_in_each() {
    let app = start().await;
    app.add_context("other").await;
    let a = app.add_shared_source("a", &["default", "other"]).await;
    app.source("a").set_jobs(vec![
        job("shared", JobStatus::InProgress, 1),
        job("hidden", JobStatus::InProgress, 2),
    ]);
    app.refresh("default").await;
    assert_eq!(job_ids(&app, "default").await, ["shared", "hidden"]);
    assert_eq!(job_ids(&app, "other").await, ["shared", "hidden"]);

    // Hiding a job hides it in every context its source is in.
    hide(&app, &a, "hidden").await;
    assert_eq!(job_ids(&app, "default").await, ["shared"]);
    assert_eq!(job_ids(&app, "other").await, ["shared"]);
}

#[tokio::test]
async fn hidden_jobs_are_never_listed_again() {
    let app = start().await;
    let a = app.add_source("a", "default").await;
    app.source("a").set_jobs(vec![
        job("hidden", JobStatus::InProgress, 1),
        job("shown", JobStatus::InProgress, 2),
    ]);
    app.refresh("default").await;
    hide(&app, &a, "hidden").await;
    assert_eq!(job_ids(&app, "default").await, ["shown"]);

    app.source("a").set_jobs(vec![
        job("hidden", JobStatus::Complete, 1),
        job("shown", JobStatus::InProgress, 2),
    ]);
    app.refresh("default").await;
    assert_eq!(job_ids(&app, "default").await, ["shown"]);
}

#[tokio::test]
async fn snoozes_jobs_until_a_time() {
    let app = start().await;
    let a = app.add_source("a", "default").await;
    app.source("a").set_jobs(vec![
        job("later", JobStatus::InProgress, 1),
        job("past", JobStatus::InProgress, 2),
    ]);
    app.refresh("default").await;
    let until = Utc::now() + Duration::hours(1);
    snooze(&app, &a, "later", json!({ "until": until })).await;
    snooze(&app, &a, "past", json!({ "until": ago(1) })).await;

    let listed = jobs(&app, "default").await;
    // Snoozed jobs are still listed, saying so.
    assert_eq!(listed[0]["snoozed"], true);
    let snoozed_until: DateTime<Utc> =
        serde_json::from_value(listed[0]["snoozed_until"].clone()).unwrap();
    assert_eq!(snoozed_until.timestamp_millis(), until.timestamp_millis());
    assert_eq!(listed[1]["snoozed"], false);
    assert_eq!(listed[1]["snoozed_until"], Value::Null);

    // Refetching keeps the snooze.
    app.source("a").set_jobs(vec![
        job("later", JobStatus::Complete, 1),
        job("past", JobStatus::InProgress, 2),
    ]);
    app.refresh("default").await;
    assert_eq!(jobs(&app, "default").await[0]["snoozed"], true);

    let status = job_request(
        &app,
        Method::DELETE,
        &format!("/api/jobs/{a}/later/snooze"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let listed = jobs(&app, "default").await;
    assert_eq!(listed[0]["snoozed"], false);
    assert_eq!(listed[0]["snoozed_until"], Value::Null);
}

#[tokio::test]
async fn snoozes_jobs_until_their_status_changes() {
    let app = start().await;
    let a = app.add_source("a", "default").await;
    app.source("a")
        .set_jobs(vec![job("j", JobStatus::InProgress, 1)]);
    app.refresh("default").await;
    snooze(&app, &a, "j", json!({ "until_status_changes": true })).await;
    let listed = jobs(&app, "default").await;
    assert_eq!(listed[0]["snoozed"], true);
    assert_eq!(listed[0]["snoozed_until"], Value::Null);

    // The same status keeps it snoozed.
    app.source("a").set_jobs(vec![SourceJob {
        name: "Renamed".to_string(),
        ..job("j", JobStatus::InProgress, 1)
    }]);
    app.refresh("default").await;
    assert_eq!(jobs(&app, "default").await[0]["snoozed"], true);

    app.source("a")
        .set_jobs(vec![job("j", JobStatus::Failed, 1)]);
    app.refresh("default").await;
    assert_eq!(jobs(&app, "default").await[0]["snoozed"], false);

    // Snoozed again, then unsnoozed.
    snooze(&app, &a, "j", json!({ "until_status_changes": true })).await;
    assert_eq!(jobs(&app, "default").await[0]["snoozed"], true);
    let status = job_request(
        &app,
        Method::DELETE,
        &format!("/api/jobs/{a}/j/snooze"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(jobs(&app, "default").await[0]["snoozed"], false);
}

#[tokio::test]
async fn forgets_jobs_no_longer_fetched() {
    let app = start().await;
    let a = app.add_source("a", "default").await;
    app.source("a")
        .set_jobs(vec![job("j", JobStatus::InProgress, 1)]);
    app.refresh("default").await;
    hide(&app, &a, "j").await;

    app.source("a").set_jobs(Vec::new());
    app.refresh("default").await;
    let status = job_request(&app, Method::POST, &format!("/api/jobs/{a}/j/hide"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Returned again, it's a new job, without the state.
    app.source("a")
        .set_jobs(vec![job("j", JobStatus::InProgress, 1)]);
    app.refresh("default").await;
    assert_eq!(job_ids(&app, "default").await, ["j"]);
}

#[tokio::test]
async fn failed_fetches_keep_jobs() {
    let app = start().await;
    app.add_source("a", "default").await;
    app.source("a")
        .set_jobs(vec![job("j", JobStatus::InProgress, 1)]);
    app.refresh("default").await;
    app.source("a").set_error("down");
    app.refresh("default").await;
    assert_eq!(job_ids(&app, "default").await, ["j"]);
}

#[tokio::test]
async fn refuses_unknown_jobs_and_bad_snoozes() {
    let app = start().await;
    let a = app.add_source("a", "default").await;
    app.source("a")
        .set_jobs(vec![job("j", JobStatus::InProgress, 1)]);
    app.refresh("default").await;

    let (status, _) = app
        .request(Method::GET, "/api/contexts/nope/jobs", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let until = json!({ "until": Utc::now() + Duration::hours(1) });
    for (source, job) in [("nope", "j"), (a.as_str(), "nope")] {
        let base = format!("/api/jobs/{source}/{job}");
        let snooze_path = format!("{base}/snooze");
        let hide_path = format!("{base}/hide");
        let requests = [
            (Method::PUT, snooze_path.clone(), Some(until.clone())),
            (Method::DELETE, snooze_path, None),
            (Method::POST, hide_path, None),
        ];
        for (method, path, body) in requests {
            assert_eq!(
                job_request(&app, method, &path, body).await,
                StatusCode::NOT_FOUND,
                "{path}"
            );
        }
    }

    for body in [
        json!({}),
        json!({ "until": "soon" }),
        json!({ "until_status_changes": false }),
        json!({ "until": Utc::now(), "until_status_changes": true }),
        json!({ "until": null }),
        json!({ "forever": true }),
    ] {
        let path = format!("/api/jobs/{a}/j/snooze");
        assert_eq!(
            job_request(&app, Method::PUT, &path, Some(body.clone())).await,
            StatusCode::BAD_REQUEST,
            "{body}"
        );
    }
}

#[tokio::test]
async fn in_progress_jobs_hide_the_items_they_refer_to() {
    let app = start().await;
    app.add_source("a", "default").await;
    app.add_source("jobs", "default").await;
    app.source("a").set_items(vec![
        // Its self-reference matches.
        item_with("bug", vec![bugzilla(1)]),
        // Grouped by phab 2, only one of them referring to bug 3.
        item_with("patch", vec![phab(2), bugzilla(3)]),
        item_with("review", vec![phab(2)]),
        item_with("unrelated", vec![bugzilla(4)]),
    ]);
    app.source("jobs").set_jobs(vec![SourceJob {
        references: vec![bugzilla(1), bugzilla(3)],
        ..job("ci", JobStatus::InProgress, 1)
    }]);
    app.refresh("default").await;
    assert_eq!(
        app.ids("/api/contexts/default/items").await,
        ["a/unrelated"]
    );

    // Finished, it hides nothing.
    app.source("jobs").set_jobs(vec![SourceJob {
        references: vec![bugzilla(1), bugzilla(3)],
        ..job("ci", JobStatus::Complete, 1)
    }]);
    app.refresh("default").await;
    assert_eq!(app.ids("/api/contexts/default/items").await.len(), 4);
}

#[tokio::test]
async fn jobs_hide_items_naming_a_github_issue_or_pull_request_alike() {
    let app = start().await;
    app.add_source("a", "default").await;
    app.add_source("jobs", "default").await;
    app.source("a").set_items(vec![
        item_with("issue", vec![github_issue("owner/repo", 5)]),
        item_with("pr", vec![github_pr("owner/repo", 6)]),
        item_with("unrelated", vec![github_issue("owner/repo", 7)]),
    ]);
    app.source("jobs").set_jobs(vec![SourceJob {
        references: vec![github_pr("Owner/Repo", 5), github_issue("owner/repo", 6)],
        ..job("ci", JobStatus::InProgress, 1)
    }]);
    app.refresh("default").await;
    assert_eq!(
        app.ids("/api/contexts/default/items").await,
        ["a/unrelated"]
    );
}

#[tokio::test]
async fn snoozed_jobs_still_hide_items_and_hidden_ones_dont() {
    let app = start().await;
    app.add_source("a", "default").await;
    let jobs_source = app.add_source("jobs", "default").await;
    app.source("a").set_items(vec![
        item_with("one", vec![bugzilla(1)]),
        item_with("two", vec![bugzilla(2)]),
    ]);
    app.source("jobs").set_jobs(vec![
        job("snoozed", JobStatus::InProgress, 1),
        SourceJob {
            references: vec![bugzilla(2)],
            ..job("hidden", JobStatus::InProgress, 1)
        },
    ]);
    app.refresh("default").await;
    assert!(app.ids("/api/contexts/default/items").await.is_empty());

    snooze(
        &app,
        &jobs_source,
        "snoozed",
        json!({ "until_status_changes": true }),
    )
    .await;
    hide(&app, &jobs_source, "hidden").await;
    assert_eq!(app.ids("/api/contexts/default/items").await, ["a/two"]);
}

#[tokio::test]
async fn snoozed_groups_are_listed_whatever_jobs_refer_to() {
    let app = start().await;
    let a = app.add_source("a", "default").await;
    app.add_source("jobs", "default").await;
    app.source("a")
        .set_items(vec![item_with("bug", vec![bugzilla(1)])]);
    app.refresh("default").await;
    let group = app.group(&a, "bug").await;
    let (status, _) = app
        .request(
            Method::PUT,
            &format!("/api/groups/{group}/snooze"),
            Some(json!({ "until": null })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    app.source("jobs")
        .set_jobs(vec![job("ci", JobStatus::InProgress, 1)]);
    app.refresh("default").await;

    assert_eq!(app.ids("/api/contexts/default/snoozed").await, ["a/bug"]);
    assert!(app.ids("/api/contexts/default/items").await.is_empty());
}

#[tokio::test]
async fn jobs_hide_only_their_contexts_items() {
    let app = start().await;
    app.add_context("other").await;
    app.add_source("a", "default").await;
    app.add_source("b", "other").await;
    app.add_source("jobs", "other").await;
    // The same item in both contexts, and items there that would be grouped
    // with it if items were grouped across contexts.
    app.source("a").set_items(vec![
        item_with("bug", vec![bugzilla(1)]),
        item_with("patch", vec![phab(2)]),
    ]);
    app.source("b").set_items(vec![
        item_with("bug", vec![bugzilla(1)]),
        item_with("task", vec![phab(2), bugzilla(1)]),
    ]);
    app.source("jobs")
        .set_jobs(vec![job("ci", JobStatus::InProgress, 1)]);
    app.refresh("default").await;
    app.refresh("other").await;
    assert_eq!(
        app.ids("/api/contexts/default/items").await,
        ["a/bug", "a/patch"]
    );
    assert!(app.ids("/api/contexts/other/items").await.is_empty());

    // Nor does a job in the first context hide the second's.
    app.source("jobs").set_jobs(Vec::new());
    app.source("a")
        .set_jobs(vec![job("ci", JobStatus::InProgress, 1)]);
    app.refresh("default").await;
    app.refresh("other").await;
    assert_eq!(app.ids("/api/contexts/default/items").await, ["a/patch"]);
    assert_eq!(
        app.ids("/api/contexts/other/items").await.len(),
        2,
        "both of the other context's items are listed"
    );
}

#[tokio::test]
async fn deleting_a_source_deletes_its_jobs() {
    let app = start().await;
    let a = app.add_source("a", "default").await;
    app.add_source("b", "default").await;
    app.source("a")
        .set_jobs(vec![job("j", JobStatus::InProgress, 1)]);
    app.refresh("default").await;
    let (status, _) = app
        .request(Method::DELETE, &format!("/api/sources/{a}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM jobs")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}
