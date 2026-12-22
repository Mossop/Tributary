//! The Try pushes source, against a mocked Treeherder and Lando.

mod common;

use std::sync::{Arc, LazyLock};

use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, Utc};
use chrono_tz::Tz;
use serde_json::{Value, json};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use common::start;
use tributary::accounts::Accounts;
use tributary::sources::references::{bugzilla, phab};
use tributary::sources::{
    JobStatus, Registry, Source, SourceContext, SourceEntry, SourceError, SourceJob,
};

const AUTHOR: &str = "dev@example.com";
const PUSHES: &str = "/api/project/firefox-dev/push/";
/// The message of the try syntax commit `mach try` makes.
const TRY_COMMIT: &str = "Fuzzy query=foo\n\nPushed via `mach try fuzzy`";

struct Mocks {
    treeherder: MockServer,
    lando: MockServer,
}

impl Mocks {
    async fn start() -> Self {
        Self {
            treeherder: MockServer::start().await,
            lando: MockServer::start().await,
        }
    }

    fn config(&self) -> Value {
        json!({
            "author": AUTHOR,
            "api_url": self.treeherder.uri(),
            "lando_url": self.lando.uri(),
        })
    }

    fn source(&self) -> Arc<dyn Source> {
        let pool = sqlx::SqlitePool::connect_lazy("sqlite::memory:").unwrap();
        let context = SourceContext {
            accounts: Arc::new(Accounts::new(pool, None, tributary::events::channel())),
            wants_due_from: false,
            timezone: Tz::UTC,
        };
        Registry::builtin()
            .get("try")
            .unwrap()
            .build(&self.config(), &context)
            .unwrap()
    }

    async fn pushes(&self, pushes: Vec<Value>) {
        Mock::given(method("GET"))
            .and(path(PUSHES))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "meta": { "count": pushes.len(), "repository": "firefox-dev" },
                "results": pushes,
            })))
            .mount(&self.treeherder)
            .await;
    }

    async fn status(&self, push: u64, counts: Value) {
        self.status_expecting(push, counts, None).await;
    }

    async fn status_expecting(&self, push: u64, counts: Value, times: Option<u64>) {
        let mut mock = Mock::given(method("GET"))
            .and(path(format!("{PUSHES}{push}/status/")))
            .respond_with(ResponseTemplate::new(200).set_body_json(counts));
        if let Some(times) = times {
            mock = mock.expect(times);
        }
        mock.mount(&self.treeherder).await;
    }

    /// Every push's failed jobs are the `rows` with `result`, given
    /// `failure_classification_id`s, on one page.
    async fn failed_jobs(&self, result: &str, classifications: &[i64]) {
        Mock::given(method("GET"))
            .and(path("/api/jobs/"))
            .and(query_param("tier__lt", "3"))
            .and(query_param("result", result))
            .respond_with(ResponseTemplate::new(200).set_body_json(jobs_page(
                result,
                classifications,
                None,
            )))
            .with_priority(1)
            .mount(&self.treeherder)
            .await;
    }

    /// No push has failed jobs, unless mocked otherwise.
    async fn no_failed_jobs(&self) {
        Mock::given(method("GET"))
            .and(path("/api/jobs/"))
            .and(query_param("tier__lt", "3"))
            .respond_with(ResponseTemplate::new(200).set_body_json(jobs_page("x", &[], None)))
            .with_priority(10)
            .mount(&self.treeherder)
            .await;
    }

    /// Lando knows `landed` and no other commit.
    async fn landed(&self, landed: &[&str]) {
        for revision in landed {
            Mock::given(method("GET"))
                .and(path(format!("/api/git2hg/firefox/{revision}")))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "git_hash": revision,
                    "hg_hash": "0".repeat(40),
                })))
                .with_priority(1)
                .mount(&self.lando)
                .await;
        }
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404).set_body_json(json!({
                "error": "No commits found",
            })))
            .with_priority(10)
            .mount(&self.lando)
            .await;
    }

    /// The revisions Lando was asked about, in order.
    async fn lando_asked(&self) -> Vec<String> {
        self.lando
            .received_requests()
            .await
            .unwrap()
            .iter()
            .map(|r| r.url.path().rsplit('/').next().unwrap().to_string())
            .collect()
    }
}

/// A page of the jobs list: the property names in Treeherder's order, with
/// `failure_classification_id` first, but looked up by name.
fn jobs_page(result: &str, classifications: &[i64], next: Option<String>) -> Value {
    json!({
        "count": classifications.len(),
        "next": next,
        "previous": null,
        "job_property_names": ["id", "failure_classification_id", "result", "state", "tier"],
        "results": classifications
            .iter()
            .enumerate()
            .map(|(i, c)| json!([600000 + i, c, result, "completed", 1]))
            .collect::<Vec<_>>(),
    })
}

/// A commit with a 40 character revision made from `name`.
fn commit(name: &str, comments: &str) -> Value {
    json!({
        "revision": revision(name),
        "author": "Dev <dev@example.com>",
        "comments": comments,
    })
}

fn revision(name: &str) -> String {
    format!("{name:0>40}")
}

/// A push of `commits` (newest first), an hour ago.
fn push(id: u64, commits: Vec<Value>) -> Value {
    json!({
        "id": id,
        "revision": commits[0]["revision"],
        "author": AUTHOR,
        "revisions": commits,
        "revision_count": commits.len(),
        "push_timestamp": pushed().timestamp(),
        "repository_id": 148,
    })
}

/// When the pushes were made: an hour before the tests started, the same
/// each time it's asked for.
fn pushed() -> DateTime<Utc> {
    static PUSHED: LazyLock<DateTime<Utc>> =
        LazyLock::new(|| DateTime::from_timestamp(Utc::now().timestamp() - 3600, 0).unwrap());
    *PUSHED
}

fn complete() -> Value {
    json!({ "completed": 100, "pending": 0, "running": 0, "success": 100 })
}

async fn fetch(source: &dyn Source) -> Result<Vec<SourceJob>, SourceError> {
    Ok(source
        .fetch()
        .await?
        .into_iter()
        .map(|entry| match entry {
            SourceEntry::Job(job) => job,
            entry => panic!("not a job: {entry:?}"),
        })
        .collect())
}

/// The only job a fetch returns.
async fn only_job(source: &dyn Source) -> SourceJob {
    let mut jobs = fetch(source).await.unwrap();
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    jobs.remove(0)
}

/// A one push setup with the given status counts, returning its status.
async fn status_of(counts: Value) -> JobStatus {
    let mocks = Mocks::start().await;
    mocks
        .pushes(vec![push(1, vec![commit("a", "Bug 1 - A")])])
        .await;
    mocks.status(1, counts).await;
    mocks.no_failed_jobs().await;
    mocks.landed(&[]).await;
    only_job(&*mocks.source()).await.status
}

#[tokio::test]
async fn builds_jobs_from_recent_pushes() {
    let mocks = Mocks::start().await;
    mocks
        .pushes(vec![push(
            2151571,
            vec![
                commit("try", TRY_COMMIT),
                commit(
                    "b",
                    "Bug 123 - Second part r=reviewer\n\nDifferential Revision: https://phabricator.services.mozilla.com/D456",
                ),
                commit(
                    "a",
                    "bug 123: first part\n\nSee https://bugzilla.mozilla.org/show_bug.cgi?id=789 and https://example.com/x\n\nDifferential Revision: https://phabricator.services.mozilla.com/D455",
                ),
            ],
        )])
        .await;
    mocks.status(2151571, complete()).await;
    mocks.no_failed_jobs().await;
    mocks.landed(&[]).await;

    let job = only_job(&*mocks.source()).await;
    assert_eq!(job.id, "2151571");
    assert_eq!(job.name, "Second part r=reviewer");
    assert_eq!(
        job.url,
        format!(
            "https://treeherder.mozilla.org/jobs?repo=firefox-dev&revision={}",
            revision("try")
        )
    );
    assert_eq!(job.icon.as_deref(), Some("symbol:experiment"));
    assert_eq!(job.status, JobStatus::Complete);
    assert_eq!(job.started, pushed());
    assert_eq!(job.finished, None);
    // Newest commit first, without repeats, and without other web links.
    assert_eq!(
        job.references,
        [bugzilla(123), phab(456), bugzilla(789), phab(455)]
    );

    // The pushes asked for.
    let requests = mocks.treeherder.received_requests().await.unwrap();
    let list = requests
        .iter()
        .find(|r| r.url.path() == PUSHES)
        .expect("the push list was requested");
    let query: std::collections::HashMap<_, _> = list.url.query_pairs().into_owned().collect();
    assert_eq!(query["author"], AUTHOR);
    assert_eq!(query["count"], "20");
    let since: i64 = query["push_timestamp__gte"].parse().unwrap();
    let expected = (Utc::now() - Duration::hours(48)).timestamp();
    assert!((expected - 60..=expected).contains(&since), "{since}");

    // Every request says it's from Tributary.
    let lando = mocks.lando.received_requests().await.unwrap();
    assert!(!lando.is_empty());
    for request in requests.iter().chain(&lando) {
        assert_eq!(
            request.headers["user-agent"], "tributary",
            "{}",
            request.url
        );
    }
}

#[tokio::test]
async fn cancelled_pushes_are_only_asked_about_once() {
    let mocks = Mocks::start().await;
    mocks
        .pushes(vec![push(1, vec![commit("a", "Bug 1 - A")])])
        .await;
    mocks
        .status_expecting(
            1,
            json!({ "completed": 5, "pending": 2, "running": 0, "usercancel": 3, "testfailed": 1 }),
            Some(1),
        )
        .await;
    mocks.no_failed_jobs().await;
    mocks.landed(&[]).await;

    let source = mocks.source();
    assert_eq!(only_job(&*source).await.status, JobStatus::Cancelled);
    assert_eq!(only_job(&*source).await.status, JobStatus::Cancelled);
    // The status endpoint's `expect(1)` is checked when the server drops.
}

#[tokio::test]
async fn unclassified_failures_in_the_counts_fail_pushes() {
    for failure in ["testfailed", "busted", "exception"] {
        let mut counts = complete();
        counts[failure] = json!(1);
        assert_eq!(status_of(counts).await, JobStatus::Failed, "{failure}");
    }
}

#[tokio::test]
async fn classified_failures_that_count_fail_pushes() {
    let mocks = Mocks::start().await;
    mocks
        .pushes(vec![push(1, vec![commit("a", "Bug 1 - A")])])
        .await;
    mocks.status(1, complete()).await;
    // A new failure, not classified, among intermittents.
    mocks.failed_jobs("busted", &[4, 6, 7]).await;
    mocks.no_failed_jobs().await;
    mocks.landed(&[]).await;
    assert_eq!(only_job(&*mocks.source()).await.status, JobStatus::Failed);
}

#[tokio::test]
async fn failures_are_found_on_later_pages() {
    let mocks = Mocks::start().await;
    mocks
        .pushes(vec![push(1, vec![commit("a", "Bug 1 - A")])])
        .await;
    mocks.status(1, complete()).await;
    let next = format!(
        "{}/api/jobs/?push_id=1&tier__lt=3&result=testfailed&page=2",
        mocks.treeherder.uri()
    );
    Mock::given(method("GET"))
        .and(path("/api/jobs/"))
        .and(query_param("result", "testfailed"))
        .and(query_param("page", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(jobs_page(
            "testfailed",
            &[2, 6],
            None,
        )))
        .with_priority(1)
        .mount(&mocks.treeherder)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/jobs/"))
        .and(query_param("push_id", "1"))
        .and(query_param("result", "testfailed"))
        .respond_with(ResponseTemplate::new(200).set_body_json(jobs_page(
            "testfailed",
            &[4, 3],
            Some(next),
        )))
        .with_priority(2)
        .mount(&mocks.treeherder)
        .await;
    mocks.no_failed_jobs().await;
    mocks.landed(&[]).await;
    assert_eq!(only_job(&*mocks.source()).await.status, JobStatus::Failed);
    let pages = mocks
        .treeherder
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.query().is_some_and(|q| q.contains("page=2")))
        .count();
    assert_eq!(pages, 1);
}

#[tokio::test]
async fn known_failures_dont_fail_pushes() {
    let mocks = Mocks::start().await;
    mocks
        .pushes(vec![push(1, vec![commit("a", "Bug 1 - A")])])
        .await;
    mocks.status(1, complete()).await;
    mocks.failed_jobs("testfailed", &[2, 3]).await;
    mocks.failed_jobs("busted", &[4]).await;
    mocks.failed_jobs("exception", &[7]).await;
    mocks.landed(&[]).await;
    assert_eq!(only_job(&*mocks.source()).await.status, JobStatus::Complete);

    // Only tier 1 and 2 jobs were asked for, with each failed result.
    let requests = mocks.treeherder.received_requests().await.unwrap();
    let mut results: Vec<String> = requests
        .iter()
        .filter(|r| r.url.path() == "/api/jobs/")
        .map(|r| {
            let query: std::collections::HashMap<_, _> = r.url.query_pairs().into_owned().collect();
            assert_eq!(query["tier__lt"], "3");
            assert_eq!(query["push_id"], "1");
            query["result"].clone()
        })
        .collect();
    results.sort();
    assert_eq!(results, ["busted", "exception", "testfailed"]);
}

#[tokio::test]
async fn pushes_with_tasks_to_run_are_in_progress() {
    for key in ["pending", "running", "unscheduled"] {
        let mut counts = complete();
        counts[key] = json!(1);
        assert_eq!(status_of(counts).await, JobStatus::InProgress, "{key}");
    }
    // A new push whose tasks haven't been created.
    assert_eq!(
        status_of(json!({ "completed": 0, "pending": 0, "running": 0 })).await,
        JobStatus::InProgress
    );
    assert_eq!(status_of(complete()).await, JobStatus::Complete);
}

#[tokio::test]
async fn tips_without_the_mach_try_marker_are_tested() {
    let mocks = Mocks::start().await;
    mocks
        .pushes(vec![push(
            1,
            vec![
                commit("b", "Bug 2 - Mentions mach try but wasn't pushed by it"),
                commit("a", "Bug 1 - A"),
            ],
        )])
        .await;
    mocks.status(1, complete()).await;
    mocks.no_failed_jobs().await;
    mocks.landed(&[]).await;
    let job = only_job(&*mocks.source()).await;
    assert_eq!(job.name, "Mentions mach try but wasn't pushed by it");
    assert_eq!(job.references, [bugzilla(2), bugzilla(1)]);
    assert_eq!(mocks.lando_asked().await, [revision("b"), revision("a")]);
}

#[tokio::test]
async fn landed_commits_are_left_out_asking_lando_once() {
    let mocks = Mocks::start().await;
    mocks
        .pushes(vec![push(
            1,
            vec![
                commit("try", TRY_COMMIT),
                commit("b", "Bug 2 - Mine"),
                commit("main2", "Bug 8 - Landed\n\nDifferential Revision: https://phabricator.services.mozilla.com/D8"),
                commit("main1", "Bug 9 - Landed too"),
            ],
        )])
        .await;
    mocks.status(1, complete()).await;
    mocks.no_failed_jobs().await;
    mocks
        .landed(&[&revision("main2"), &revision("main1")])
        .await;

    let source = mocks.source();
    for _ in 0..2 {
        let job = only_job(&*source).await;
        assert_eq!(job.name, "Mine");
        assert_eq!(job.references, [bugzilla(2)]);
    }
    // Newest first, stopping at the first landed commit, and only once.
    assert_eq!(
        mocks.lando_asked().await,
        [revision("b"), revision("main2")]
    );
}

#[tokio::test]
async fn pushes_of_landed_commits_are_named_by_their_tip() {
    let mocks = Mocks::start().await;
    mocks
        .pushes(vec![push(1, vec![commit("main", "Bug 9 - Landed")])])
        .await;
    mocks.status(1, complete()).await;
    mocks.no_failed_jobs().await;
    mocks.landed(&[&revision("main")]).await;
    let job = only_job(&*mocks.source()).await;
    assert_eq!(job.name, "Bug 9 - Landed");
    assert!(job.references.is_empty());
}

#[tokio::test]
async fn lando_errors_keep_every_commit_until_it_answers() {
    let mocks = Mocks::start().await;
    mocks
        .pushes(vec![push(
            1,
            vec![
                commit("try", TRY_COMMIT),
                commit("b", "Bug 2 - Mine"),
                commit("main", "Bug 9 - Landed"),
            ],
        )])
        .await;
    mocks.status(1, complete()).await;
    mocks.no_failed_jobs().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&mocks.lando)
        .await;
    mocks.landed(&[&revision("main")]).await;

    let source = mocks.source();
    let job = only_job(&*source).await;
    assert_eq!(job.name, "Mine");
    assert_eq!(job.references, [bugzilla(2), bugzilla(9)]);

    // Asked again, and answered.
    let job = only_job(&*source).await;
    assert_eq!(job.references, [bugzilla(2)]);
    assert_eq!(
        mocks.lando_asked().await,
        [revision("b"), revision("b"), revision("main")]
    );
}

#[tokio::test]
async fn pushes_of_only_a_try_commit_are_named_by_it() {
    let mocks = Mocks::start().await;
    mocks
        .pushes(vec![push(1, vec![commit("try", TRY_COMMIT)])])
        .await;
    mocks.status(1, complete()).await;
    mocks.no_failed_jobs().await;
    mocks.landed(&[]).await;
    let job = only_job(&*mocks.source()).await;
    assert_eq!(job.name, "Fuzzy query=foo");
    assert!(job.references.is_empty());
    assert!(mocks.lando_asked().await.is_empty());
}

#[tokio::test]
async fn commits_without_messages_dont_name_pushes() {
    let mocks = Mocks::start().await;
    let titled = "Bug 1 - Titled\n\nPushed via `mach try fuzzy`";
    mocks
        .pushes(vec![
            // Named by the next tested commit.
            push(
                1,
                vec![
                    commit("1c", titled),
                    commit("1b", ""),
                    commit("1a", "Bug 2 - Described"),
                ],
            ),
            // Described by the try syntax commit, not the landed one.
            push(
                2,
                vec![
                    commit("2c", titled),
                    commit("2b", ""),
                    commit("2a", "Bug 3 - Landed"),
                ],
            ),
            // Nothing has a message.
            push(3, vec![commit("3a", "")]),
        ])
        .await;
    for id in 1..=3 {
        mocks.status(id, complete()).await;
    }
    mocks.no_failed_jobs().await;
    mocks.landed(&[&revision("2a")]).await;

    let jobs = fetch(&*mocks.source()).await.unwrap();
    let names: Vec<_> = jobs.iter().map(|job| job.name.as_str()).collect();
    assert_eq!(names, ["Described", "Titled", &revision("3a")]);
    assert_eq!(jobs[0].references, [bugzilla(2)]);
    assert_eq!(jobs[1].references, [bugzilla(1)]);
    assert_eq!(jobs[2].references, []);
}

#[tokio::test]
async fn finished_pushes_are_asked_about_again() {
    let mocks = Mocks::start().await;
    mocks
        .pushes(vec![push(1, vec![commit("a", "Bug 1 - A")])])
        .await;
    mocks.status_expecting(1, complete(), Some(2)).await;
    mocks.no_failed_jobs().await;
    mocks.landed(&[]).await;

    let source = mocks.source();
    assert_eq!(only_job(&*source).await.status, JobStatus::Complete);
    assert_eq!(only_job(&*source).await.status, JobStatus::Complete);

    // A complete push can still change, e.g. a retriggered job failing.
    let mut counts = complete();
    counts["testfailed"] = json!(1);
    Mock::given(method("GET"))
        .and(path(format!("{PUSHES}1/status/")))
        .respond_with(ResponseTemplate::new(200).set_body_json(counts))
        .with_priority(1)
        .mount(&mocks.treeherder)
        .await;
    assert_eq!(only_job(&*source).await.status, JobStatus::Failed);
    // Lando is still only asked once.
    assert_eq!(mocks.lando_asked().await, [revision("a")]);
}

#[tokio::test]
async fn pushes_no_longer_listed_are_forgotten() {
    let mocks = Mocks::start().await;
    mocks
        .pushes(vec![push(1, vec![commit("a", "Bug 1 - A")])])
        .await;
    mocks.status(1, complete()).await;
    mocks.no_failed_jobs().await;
    mocks.landed(&[]).await;

    let source = mocks.source();
    only_job(&*source).await;
    // Listed once without it, then with it again.
    Mock::given(method("GET"))
        .and(path(PUSHES))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "meta": { "count": 0, "repository": "firefox-dev" },
            "results": [],
        })))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&mocks.treeherder)
        .await;
    assert!(fetch(&*source).await.unwrap().is_empty());
    only_job(&*source).await;
    assert_eq!(mocks.lando_asked().await, [revision("a"), revision("a")]);
}

#[tokio::test]
async fn treeherder_failures_fail_fetches() {
    let mocks = Mocks::start().await;
    Mock::given(method("GET"))
        .and(path(PUSHES))
        .respond_with(ResponseTemplate::new(503))
        .mount(&mocks.treeherder)
        .await;
    let error = fetch(&*mocks.source()).await.unwrap_err().to_string();
    assert!(error.contains("couldn't list pushes"), "{error}");
    assert!(error.contains("503"), "{error}");

    let mocks = Mocks::start().await;
    mocks
        .pushes(vec![push(1, vec![commit("a", "Bug 1 - A")])])
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{PUSHES}1/status/")))
        .respond_with(ResponseTemplate::new(500))
        .mount(&mocks.treeherder)
        .await;
    mocks.landed(&[]).await;
    let error = fetch(&*mocks.source()).await.unwrap_err().to_string();
    assert!(error.contains("push 1"), "{error}");
}

#[tokio::test]
async fn lists_try_pushes_as_jobs() {
    let app = start().await;
    let types = app.get("/api/source-types").await;
    let try_type = types
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == "try")
        .expect("try is listed");
    assert_eq!(try_type["name"], "Try pushes");
    assert_eq!(try_type["jobs_only"], true);
    assert_eq!(try_type["fields"][0]["key"], "author");
    assert_eq!(try_type["fields"][0]["required"], true);
    assert_eq!(try_type["fields"].as_array().unwrap().len(), 1);

    let mocks = Mocks::start().await;
    mocks
        .pushes(vec![push(
            7,
            vec![commit("try", TRY_COMMIT), commit("a", "Bug 1 - A")],
        )])
        .await;
    mocks
        .status(7, json!({ "completed": 1, "pending": 0, "running": 4 }))
        .await;
    mocks.no_failed_jobs().await;
    mocks.landed(&[]).await;
    let (status, body) = app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "try",
                "name": "Try",
                "contexts": ["default"],
                "config": mocks.config(),
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    app.refresh("default").await;

    let jobs = app.get("/api/contexts/default/jobs").await;
    let jobs = jobs.as_array().unwrap();
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert_eq!(jobs[0]["id"], "7");
    assert_eq!(jobs[0]["name"], "A");
    assert_eq!(jobs[0]["status"], "in_progress");
    assert_eq!(jobs[0]["references"][0]["name"], "Bug 1");
}
