//! Phabricator accounts and the Phabricator source, against a mocked Conduit
//! and Lando.

mod common;

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use reqwest::Url;
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Match, Mock, MockGuard, MockServer, Request, ResponseTemplate};

use common::{TestApp, start};
use tributary::accounts::Accounts;
use tributary::sources::references::{bugzilla, phab};
use tributary::sources::{JobStatus, Registry, Source, SourceContext, SourceEntry, SourceJob};

const ME: &str = "PHID-USER-me";
const ALICE: &str = "PHID-USER-alice";
const COLLEAGUE: &str = "PHID-USER-colleague";
const GROUP: &str = "PHID-PROJ-group";

/// The `params` JSON of a Conduit call.
fn params(request: &Request) -> Value {
    let body = String::from_utf8_lossy(&request.body);
    let url = Url::parse(&format!("http://local/?{body}")).unwrap();
    let params = url
        .query_pairs()
        .find(|(k, _)| k == "params")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default();
    serde_json::from_str(&params).unwrap_or_default()
}

/// Matches Conduit calls whose params satisfy a check.
struct Params(Box<dyn Fn(&Value) -> bool + Send + Sync>);

impl Match for Params {
    fn matches(&self, request: &Request) -> bool {
        (self.0)(&params(request))
    }
}

fn with_token(token: &'static str) -> Params {
    Params(Box::new(move |p| p["__conduit__"]["token"] == token))
}

fn ok(result: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "result": result,
        "error_code": null,
        "error_info": null,
    }))
}

fn rejected() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "result": null,
        "error_code": "ERR-INVALID-AUTH",
        "error_info": "API token \"api-...\" has the wrong length.",
    }))
}

/// One page of search results.
fn page(data: Value, after: Option<&str>) -> ResponseTemplate {
    ok(json!({ "data": data, "cursor": { "limit": 100, "after": after, "before": null } }))
}

async fn mock_whoami(conduit: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/api/user.whoami"))
        .and(with_token("api-token"))
        .respond_with(ok(
            json!({ "phid": ME, "userName": "dave", "realName": "Dave" }),
        ))
        .mount(conduit)
        .await;
}

async fn add_account(app: &TestApp, conduit: &MockServer, token: &str) -> (StatusCode, Value) {
    app.request(
        Method::POST,
        "/api/accounts/phabricator",
        Some(json!({ "token": token, "api_url": format!("{}/api", conduit.uri()) })),
    )
    .await
}

/// Adds the account and a source showing `list`.
async fn add_source(app: &TestApp, conduit: &MockServer, list: &str) {
    add_source_with(app, conduit, list, Value::Null).await;
}

/// Adds the account and a source showing `list` with `default_due`.
async fn add_source_with(app: &TestApp, conduit: &MockServer, list: &str, default_due: Value) {
    mock_whoami(conduit).await;
    let (status, account) = add_account(app, conduit, "api-token").await;
    assert_eq!(status, StatusCode::CREATED, "{account}");
    let (status, body) = app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "phabricator",
                "name": "Phabricator",
                "context": "default",
                "config": { "account": account["id"], "list": list },
                "default_due": default_due,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

/// How many times revisions' histories were fetched.
async fn history_calls(conduit: &MockServer) -> usize {
    conduit
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == "/api/transaction.search")
        .count()
}

/// Mocks a revision's history.
async fn mock_history(conduit: &MockServer, revision: &'static str, history: Value) {
    Mock::given(path("/api/transaction.search"))
        .and(Params(Box::new(move |p| p["objectIdentifier"] == revision)))
        .respond_with(page(history, None))
        .mount(conduit)
        .await;
}

fn transaction(kind: &str, at: i64, fields: Value) -> Value {
    json!({ "id": at, "type": kind, "dateCreated": at, "fields": fields })
}

fn revision(id: u64, author: &str, status: (&str, &str), reviewers: &[(&str, &str)]) -> Value {
    json!({
        "id": id,
        "phid": format!("PHID-DREV-{id}"),
        "fields": {
            "title": format!("Bug {id} - Change {id}"),
            "uri": format!("https://phab.test/D{id}"),
            "authorPHID": author,
            "status": { "value": status.0, "name": status.1, "closed": false },
            "dateModified": 1_700_000_000 + id,
            "isDraft": false,
        },
        "attachments": {
            "reviewers": {
                "reviewers": reviewers
                    .iter()
                    .map(|(phid, status)| json!({
                        "reviewerPHID": phid,
                        "status": status,
                        "isBlocking": *status == "blocking",
                        "actorPHID": null,
                    }))
                    .collect::<Vec<_>>(),
            },
        },
    })
}

async fn items(app: &TestApp) -> Vec<(String, Value)> {
    let items = app.items("default").await;
    items
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["id"].as_str().unwrap().to_string(),
                i["description"].clone(),
            )
        })
        .collect()
}

async fn last_error(app: &TestApp) -> Value {
    app.get("/api/sources").await[0]["status"]["last_error"].clone()
}

#[tokio::test]
async fn adds_accounts_from_tokens() {
    let conduit = MockServer::start().await;
    let app = start().await;
    mock_whoami(&conduit).await;

    let (status, body) = add_account(&app, &conduit, " api-token ").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["id"].clone();
    assert_eq!(
        app.get("/api/accounts").await,
        json!([{
            "id": id,
            "provider": "phabricator",
            "name": "dave",
            "api_url": format!("{}/api", conduit.uri()),
            "workspace_id": null,
            "missing_scopes": false,
            "revoked": false,
        }])
    );

    // The same user again updates the account.
    let (_, again) = add_account(&app, &conduit, "api-token").await;
    assert_eq!(again["id"], id);
    assert_eq!(app.get("/api/accounts").await.as_array().unwrap().len(), 1);

    let providers = app.get("/api/account-providers").await;
    let phabricator = providers
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "phabricator")
        .unwrap();
    assert_eq!(phabricator["connect"], "token");
    assert_eq!(
        phabricator["api_url_placeholder"],
        "https://phabricator.services.mozilla.com/api"
    );
}

#[tokio::test]
async fn rejects_bad_tokens() {
    let conduit = MockServer::start().await;
    let app = start().await;
    Mock::given(path("/api/user.whoami"))
        .respond_with(rejected())
        .mount(&conduit)
        .await;
    let (status, body) = add_account(&app, &conduit, "api-wrong").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Phabricator didn't accept the token");
    assert_eq!(app.get("/api/accounts").await, json!([]));
}

#[tokio::test]
async fn refuses_plain_http_api_urls() {
    let app = start().await;
    let (status, body) = app
        .request(
            Method::POST,
            "/api/accounts/phabricator",
            Some(json!({ "token": "api-token", "api_url": "http://phab.example.com/api" })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("must be an https URL"),
        "{body}"
    );
    assert_eq!(app.get("/api/accounts").await, json!([]));
}

/// Answers `user.whoami` on `conduit` with a 307, which resends the body
/// with the token, to `to`.
async fn mock_redirect(conduit: &MockServer, to: &str) {
    Mock::given(path("/api/user.whoami"))
        .respond_with(ResponseTemplate::new(307).insert_header("location", to))
        .mount(conduit)
        .await;
}

/// `elsewhere`, which must not be asked anything.
async fn mock_elsewhere() -> MockServer {
    let elsewhere = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ok(
            json!({ "phid": ME, "userName": "dave", "realName": "Dave" }),
        ))
        .expect(0)
        .mount(&elsewhere)
        .await;
    elsewhere
}

#[tokio::test]
async fn refuses_redirects_to_another_site() {
    let conduit = MockServer::start().await;
    let elsewhere = mock_elsewhere().await;
    let app = start().await;
    mock_redirect(&conduit, &format!("{}/api/user.whoami", elsewhere.uri())).await;

    let (status, body) = add_account(&app, &conduit, "api-token").await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(
        body["error"],
        format!(
            "Couldn't check the token: refused a redirect to another site ({}), so as not to \
             send it the credential",
            elsewhere.uri()
        )
    );
    assert_eq!(app.get("/api/accounts").await, json!([]));
}

#[tokio::test]
async fn sources_refuse_redirects_to_another_site() {
    let conduit = MockServer::start().await;
    let elsewhere = mock_elsewhere().await;
    let app = start().await;
    Mock::given(method("POST"))
        .and(path("/api/user.whoami"))
        .respond_with(ok(
            json!({ "phid": ME, "userName": "dave", "realName": "Dave" }),
        ))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&conduit)
        .await;
    mock_redirect(&conduit, &format!("{}/api/user.whoami", elsewhere.uri())).await;

    let (status, account) = add_account(&app, &conduit, "api-token").await;
    assert_eq!(status, StatusCode::CREATED, "{account}");
    app.request(
        Method::POST,
        "/api/sources",
        Some(json!({
            "type": "phabricator",
            "name": "Phabricator",
            "context": "default",
            "config": { "account": account["id"], "list": "review" },
        })),
    )
    .await;
    app.refresh("default").await;
    assert_eq!(
        last_error(&app).await,
        format!(
            "refused a redirect to another site ({}), so as not to send it the credential",
            elsewhere.uri()
        )
    );
}

#[tokio::test]
async fn follows_redirects_within_the_site() {
    let conduit = MockServer::start().await;
    let app = start().await;
    mock_redirect(&conduit, "/phab/api/user.whoami").await;
    Mock::given(method("POST"))
        .and(path("/phab/api/user.whoami"))
        .and(with_token("api-token"))
        .respond_with(ok(
            json!({ "phid": ME, "userName": "dave", "realName": "Dave" }),
        ))
        .expect(1)
        .mount(&conduit)
        .await;

    let (status, body) = add_account(&app, &conduit, "api-token").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["name"], "dave");
}

#[tokio::test]
async fn offers_the_three_lists() {
    let app = start().await;
    let (status, options) = app
        .request(
            Method::POST,
            "/api/source-types/phabricator/fields/list/options",
            Some(json!({ "config": {} })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        options,
        json!([
            { "value": "review", "label": "Patches to review" },
            { "value": "work", "label": "Patches to work on" },
            { "value": "land", "label": "Patches ready to land" },
        ])
    );
}

#[tokio::test]
async fn lists_patches_waiting_for_my_review() {
    let conduit = MockServer::start().await;
    let app = start().await;
    Mock::given(path("/api/project.search"))
        .and(Params(Box::new(|p| {
            p["constraints"]["members"] == json!([ME]) && p["attachments"]["members"] == true
        })))
        .respond_with(page(
            json!([{
                "id": 1,
                "phid": GROUP,
                "fields": { "name": "Group reviewers", "slug": "group-reviewers" },
                "attachments": { "members": { "members": [{ "phid": ME }, { "phid": COLLEAGUE }] } },
            }]),
            None,
        ))
        .mount(&conduit)
        .await;
    let needs_review = ("needs-review", "Needs Review");
    Mock::given(path("/api/differential.revision.search"))
        .and(Params(Box::new(|p| {
            let reviewers = p["constraints"]["reviewerPHIDs"].as_array();
            p["constraints"]["statuses"] == json!(["needs-review"])
                && reviewers.is_some_and(|r| r.contains(&json!(ME)) && r.contains(&json!(GROUP)))
                && p["attachments"]["reviewers"] == true
        })))
        .respond_with(page(
            json!([
                // Asked of me directly.
                revision(1, ALICE, needs_review, &[(ME, "added")]),
                // I already accepted.
                revision(2, ALICE, needs_review, &[(ME, "accepted")]),
                // Asked of my group.
                revision(3, ALICE, needs_review, &[(GROUP, "added")]),
                // My group, but a colleague from it is reviewing.
                revision(
                    4,
                    ALICE,
                    needs_review,
                    &[(GROUP, "added"), (COLLEAGUE, "added")]
                ),
                // My group, and the colleague resigned.
                revision(
                    5,
                    ALICE,
                    needs_review,
                    &[(GROUP, "blocking"), (COLLEAGUE, "resigned")]
                ),
                // My own.
                revision(6, ME, needs_review, &[(GROUP, "added")]),
                // I reviewed an older diff.
                revision(7, ALICE, needs_review, &[(ME, "accepted-older")]),
            ]),
            None,
        ))
        .mount(&conduit)
        .await;
    Mock::given(path("/api/user.search"))
        .and(Params(Box::new(|p| {
            p["constraints"]["phids"] == json!([ALICE])
        })))
        .respond_with(page(
            json!([{ "phid": ALICE, "fields": { "username": "alice" } }]),
            None,
        ))
        .mount(&conduit)
        .await;

    add_source(&app, &conduit, "review").await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    assert_eq!(
        items(&app).await,
        [
            ("D7".to_string(), json!("D7 · by alice")),
            (
                "D5".to_string(),
                json!("D5 · by alice · for #group-reviewers")
            ),
            (
                "D3".to_string(),
                json!("D3 · by alice · for #group-reviewers")
            ),
            ("D1".to_string(), json!("D1 · by alice")),
        ]
    );
    assert_eq!(
        app.context("D1").await.as_deref(),
        Some("The user has been asked to review revision D1 \"Change 1\" by alice.")
    );
    assert_eq!(
        app.context("D3").await.as_deref(),
        Some(
            "The user has been asked to review revision D3 \"Change 3\" by alice \
             on behalf of the group #group-reviewers."
        )
    );
    // Without a default due date, histories aren't fetched.
    assert_eq!(history_calls(&conduit).await, 0);
    let items = app.items("default").await;
    let item = items
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "D1")
        .unwrap();
    assert_eq!(item["kind"], "review");
    // The bug is shown as a reference instead.
    assert_eq!(item["title"], "Change 1");
    assert_eq!(item["url"], "https://phab.test/D1");
    assert_eq!(item["modified"], "2023-11-14T22:13:21Z");
    assert_eq!(item["actions"], json!([]));
    // Its own id, and the bug from its title.
    assert_eq!(
        item["references"],
        json!([
            {
                "source": "phab",
                "id": "D1",
                "name": "D1",
                "url": "https://phabricator.services.mozilla.com/D1",
                "icon": tributary::sources::phabricator::ICON,
                "label": null,
            },
            {
                "source": "bugzilla",
                "id": "1",
                "name": "Bug 1",
                "url": "https://bugzilla.mozilla.org/show_bug.cgi?id=1",
                "icon": tributary::sources::bugzilla::ICON,
                "label": null,
            },
        ])
    );
}

#[tokio::test]
async fn lists_my_patches_to_work_on_across_pages() {
    let conduit = MockServer::start().await;
    let app = start().await;
    let constraints = |p: &Value| {
        p["constraints"]["authorPHIDs"] == json!([ME])
            && p["constraints"]["statuses"] == json!(["draft", "needs-revision", "changes-planned"])
    };
    Mock::given(path("/api/differential.revision.search"))
        .and(Params(Box::new(move |p| {
            constraints(p) && p["after"] == "next"
        })))
        .respond_with(page(
            json!([revision(9, ME, ("draft", "Draft"), &[])]),
            None,
        ))
        .with_priority(1)
        .mount(&conduit)
        .await;
    Mock::given(path("/api/differential.revision.search"))
        .and(Params(Box::new(constraints)))
        .respond_with(page(
            json!([revision(8, ME, ("needs-revision", "Needs Revision"), &[])]),
            Some("next"),
        ))
        .mount(&conduit)
        .await;

    add_source(&app, &conduit, "work").await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    assert_eq!(
        items(&app).await,
        [
            ("D9".to_string(), json!("D9 · Draft")),
            ("D8".to_string(), json!("D8 · Needs Revision")),
        ]
    );
}

#[tokio::test]
async fn fails_when_a_search_matches_more_than_ten_pages() {
    let conduit = MockServer::start().await;
    let app = start().await;
    Mock::given(path("/api/differential.revision.search"))
        .respond_with(page(
            json!([revision(8, ME, ("draft", "Draft"), &[])]),
            None,
        ))
        .mount(&conduit)
        .await;
    add_source(&app, &conduit, "work").await;
    app.refresh("default").await;
    assert_eq!(items(&app).await, [("D8".to_string(), json!("D8 · Draft"))]);

    // Every page has another after it.
    conduit.reset().await;
    mock_whoami(&conduit).await;
    Mock::given(path("/api/differential.revision.search"))
        .respond_with(page(
            json!([revision(9, ME, ("draft", "Draft"), &[])]),
            Some("more"),
        ))
        .mount(&conduit)
        .await;
    app.refresh("default").await;
    assert_eq!(
        last_error(&app).await,
        "Phabricator's differential.revision.search matches more than 1000 results"
    );
    let searches = conduit
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == "/api/differential.revision.search")
        .count();
    assert_eq!(searches, 10);
    // What was stored is kept.
    assert_eq!(items(&app).await, [("D8".to_string(), json!("D8 · Draft"))]);
}

#[tokio::test]
async fn lists_my_patches_ready_to_land() {
    let conduit = MockServer::start().await;
    let app = start().await;
    Mock::given(path("/api/differential.revision.search"))
        .and(Params(Box::new(|p| {
            p["constraints"]["authorPHIDs"] == json!([ME])
                && p["constraints"]["statuses"] == json!(["accepted"])
        })))
        .respond_with(page(
            json!([revision(10, ME, ("accepted", "Accepted"), &[])]),
            None,
        ))
        .mount(&conduit)
        .await;

    add_source(&app, &conduit, "land").await;
    app.refresh("default").await;
    assert_eq!(
        items(&app).await,
        [("D10".to_string(), json!("D10 · Accepted"))]
    );
    let item = &app.items("default").await[0];
    assert_eq!(item["kind"], "patch");
    // Lando only knows about Mozilla's Phabricator, not this mock.
    assert_eq!(item["actions"], json!([]));
}

#[tokio::test]
async fn rejected_tokens_need_reconnecting() {
    let conduit = MockServer::start().await;
    let app = start().await;
    // Accepted when the account is added, then revoked.
    Mock::given(path("/api/user.whoami"))
        .respond_with(ok(
            json!({ "phid": ME, "userName": "dave", "realName": "Dave" }),
        ))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&conduit)
        .await;
    Mock::given(path("/api/user.whoami"))
        .respond_with(rejected())
        .mount(&conduit)
        .await;

    let (_, account) = add_account(&app, &conduit, "api-token").await;
    app.request(
        Method::POST,
        "/api/sources",
        Some(json!({
            "type": "phabricator",
            "name": "Phabricator",
            "context": "default",
            "config": { "account": account["id"], "list": "work" },
        })),
    )
    .await;
    app.refresh("default").await;
    assert_eq!(
        last_error(&app).await,
        "Phabricator account dave needs reconnecting in settings"
    );
    assert_eq!(app.get("/api/accounts").await[0]["revoked"], true);
}

#[tokio::test]
async fn sources_need_a_list() {
    let conduit = MockServer::start().await;
    let app = start().await;
    mock_whoami(&conduit).await;
    let (_, account) = add_account(&app, &conduit, "api-token").await;
    let (status, body) = app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "phabricator",
                "name": "Phabricator",
                "context": "default",
                "config": { "account": account["id"], "list": "bogus" },
            })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Choose what to show");
}

/// 2026-02-02 09:00 UTC, a Monday.
const MONDAY: i64 = 1_770_022_800;
const HOUR: i64 = 3600;

#[tokio::test]
async fn reviews_are_due_after_they_were_requested() {
    let conduit = MockServer::start().await;
    let app = start().await;
    Mock::given(path("/api/project.search"))
        .respond_with(page(
            json!([{
                "id": 1,
                "phid": GROUP,
                "fields": { "name": "Group reviewers", "slug": "group-reviewers" },
                "attachments": { "members": { "members": [{ "phid": ME }] } },
            }]),
            None,
        ))
        .mount(&conduit)
        .await;
    let needs_review = ("needs-review", "Needs Review");
    Mock::given(path("/api/differential.revision.search"))
        .respond_with(page(
            json!([
                revision(1, ALICE, needs_review, &[(ME, "added")]),
                revision(2, ALICE, needs_review, &[(GROUP, "added")]),
            ]),
            None,
        ))
        .mount(&conduit)
        .await;
    Mock::given(path("/api/user.search"))
        .respond_with(page(
            json!([{ "phid": ALICE, "fields": { "username": "alice" } }]),
            None,
        ))
        .mount(&conduit)
        .await;
    let added = |phid: &str, at: i64| {
        transaction(
            "reviewers",
            at,
            json!({ "operations": [{ "operation": "add", "phid": phid, "newStatus": "added" }] }),
        )
    };
    mock_history(&conduit, "D1", json!([added(ME, MONDAY)])).await;
    mock_history(&conduit, "D2", json!([added(GROUP, MONDAY + 2 * HOUR)])).await;

    add_source_with(
        &app,
        &conduit,
        "review",
        json!({ "days": 3, "business_days": false, "from": "requested" }),
    )
    .await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    let items = app.items("default").await;
    let mut dues: Vec<(&str, &str)> = items
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["id"].as_str().unwrap(), i["due"].as_str().unwrap()))
        .collect();
    dues.sort();
    // Requested the same day, so due the same day.
    assert_eq!(dues, [("D1", "2026-02-05"), ("D2", "2026-02-05")]);
}

#[tokio::test]
async fn landing_is_due_after_acceptance() {
    let conduit = MockServer::start().await;
    let app = start().await;
    Mock::given(path("/api/differential.revision.search"))
        .respond_with(page(
            json!([revision(10, ME, ("accepted", "Accepted"), &[])]),
            None,
        ))
        .mount(&conduit)
        .await;
    mock_history(
        &conduit,
        "D10",
        json!([
            transaction("accept", MONDAY - HOUR, json!({})),
            transaction(
                "status",
                MONDAY,
                json!({ "old": "needs-review", "new": "accepted" })
            ),
        ]),
    )
    .await;

    add_source_with(
        &app,
        &conduit,
        "land",
        json!({ "days": 1, "business_days": true, "from": "requested" }),
    )
    .await;
    app.refresh("default").await;
    let items = app.items("default").await;
    assert_eq!(items[0]["due"], "2026-02-03");
}

/// Mocks my accepted revision D10, last modified at `modified`, as accepted
/// at `accepted`, until the guards are dropped.
async fn mock_accepted_at(conduit: &MockServer, modified: i64, accepted: i64) -> [MockGuard; 2] {
    let mut accepted_revision = revision(10, ME, ("accepted", "Accepted"), &[]);
    accepted_revision["fields"]["dateModified"] = json!(modified);
    let search = Mock::given(path("/api/differential.revision.search"))
        .respond_with(page(json!([accepted_revision]), None))
        .mount_as_scoped(conduit)
        .await;
    let history = Mock::given(path("/api/transaction.search"))
        .respond_with(page(
            json!([transaction(
                "status",
                accepted,
                json!({ "old": "needs-review", "new": "accepted" })
            )]),
            None,
        ))
        .mount_as_scoped(conduit)
        .await;
    [search, history]
}

#[tokio::test]
async fn histories_are_only_read_again_when_revisions_change() {
    let conduit = MockServer::start().await;
    let app = start().await;
    let guards = mock_accepted_at(&conduit, MONDAY, MONDAY).await;
    add_source_with(
        &app,
        &conduit,
        "land",
        json!({ "days": 1, "business_days": true, "from": "requested" }),
    )
    .await;
    app.refresh("default").await;
    app.refresh("default").await;
    assert_eq!(history_calls(&conduit).await, 1);
    assert_eq!(app.items("default").await[0]["due"], "2026-02-03");
    drop(guards);

    // Accepted again a day later, which moves its `dateModified`.
    let _guards = mock_accepted_at(&conduit, MONDAY + 24 * HOUR, MONDAY + 24 * HOUR).await;
    app.refresh("default").await;
    assert_eq!(history_calls(&conduit).await, 2);
    assert_eq!(app.items("default").await[0]["due"], "2026-02-04");
}

#[tokio::test]
async fn patches_can_be_due_after_they_were_created() {
    let conduit = MockServer::start().await;
    let app = start().await;
    let mut created = revision(10, ME, ("needs-revision", "Changes Planned"), &[]);
    created["fields"]["dateCreated"] = json!(MONDAY);
    Mock::given(path("/api/differential.revision.search"))
        .respond_with(page(json!([created]), None))
        .mount(&conduit)
        .await;

    add_source_with(
        &app,
        &conduit,
        "work",
        json!({ "days": 2, "business_days": false, "from": "created" }),
    )
    .await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    let items = app.items("default").await;
    assert_eq!(items[0]["due"], "2026-02-04");
    // Histories are only needed for the requested time.
    assert_eq!(history_calls(&conduit).await, 0);
}

const LANDINGS: &str = "/api/revision_landings/";
const CREATED: &str = "2026-12-02T10:18:03.598Z";
const UPDATED: &str = "2026-12-02T10:21:23.541Z";

fn instant(at: &str) -> DateTime<Utc> {
    at.parse().unwrap()
}

/// A Conduit and a Lando, and a "Patches ready to land" source using them.
struct Landing {
    app: TestApp,
    conduit: MockServer,
    lando: MockServer,
    accounts: Arc<Accounts>,
    account: String,
}

impl Landing {
    async fn start() -> Self {
        let app = start().await;
        let conduit = MockServer::start().await;
        let lando = MockServer::start().await;
        mock_whoami(&conduit).await;
        let (status, account) = add_account(&app, &conduit, "api-token").await;
        assert_eq!(status, StatusCode::CREATED, "{account}");
        let accounts = Arc::new(Accounts::new(
            app.pool.clone(),
            None,
            tributary::events::channel(),
        ));
        Self {
            app,
            conduit,
            lando,
            accounts,
            account: account["id"].as_str().unwrap().to_string(),
        }
    }

    fn config(&self, list: &str) -> Value {
        json!({ "account": self.account, "list": list, "lando_url": self.lando.uri() })
    }

    fn source(&self, list: &str) -> Arc<dyn Source> {
        let context = SourceContext {
            accounts: self.accounts.clone(),
            wants_due_from: false,
            timezone: Tz::UTC,
        };
        Registry::builtin()
            .get("phabricator")
            .unwrap()
            .build(&self.config(list), &context)
            .unwrap()
    }

    /// My accepted revisions, D`ids`, and nothing in any other list.
    async fn accepted(&self, ids: &[u64]) {
        let revisions: Vec<Value> = ids
            .iter()
            .map(|&id| revision(id, ME, ("accepted", "Accepted"), &[]))
            .collect();
        Mock::given(path("/api/differential.revision.search"))
            .and(Params(Box::new(|p| {
                p["constraints"]["statuses"] == json!(["accepted"])
            })))
            .respond_with(page(json!(revisions), None))
            .with_priority(1)
            .mount(&self.conduit)
            .await;
        Mock::given(path("/api/differential.revision.search"))
            .respond_with(page(json!([]), None))
            .with_priority(10)
            .mount(&self.conduit)
            .await;
        Mock::given(path("/api/project.search"))
            .respond_with(page(json!([]), None))
            .mount(&self.conduit)
            .await;
    }

    /// What Lando's `revision_landings` answers.
    async fn landings(&self, landings: Value) {
        Mock::given(method("GET"))
            .and(path(LANDINGS))
            .respond_with(ResponseTemplate::new(200).set_body_json(landings))
            .mount(&self.lando)
            .await;
    }

    /// A landing job's details, with `revisions` (the tip last) unless
    /// they're withheld.
    async fn job(&self, id: u64, status: &str, revisions: Option<&[u64]>) {
        let mut body = json!({
            "commit_id": null,
            "created_at": CREATED,
            "id": id,
            "requester": "dev@example.com",
            "status": status,
            "updated_at": UPDATED,
            "repository": "firefox-autoland",
            "url": format!("https://lando.moz.tools/landings/{id}"),
        });
        if let Some(revisions) = revisions {
            body["error"] = json!("");
            body["revisions"] = revisions
                .iter()
                .map(|r| {
                    json!({
                        "author_email": "dev@example.com",
                        "author_name": "Dev",
                        "commit_message": format!("Bug {r} - Change {r}"),
                        "url": format!("https://phabricator.services.mozilla.com/D{r}"),
                    })
                })
                .collect();
        }
        Mock::given(method("GET"))
            .and(path(format!("/landing_jobs/{id}/")))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&self.lando)
            .await;
    }

    /// The paths of the requests Lando received.
    async fn lando_asked(&self) -> Vec<String> {
        let requests = self.lando.received_requests().await.unwrap();
        requests.iter().map(|r| r.url.path().to_string()).collect()
    }
}

/// The items' ids and the jobs a fetch returns.
async fn fetch(source: &dyn Source) -> (Vec<String>, Vec<SourceJob>) {
    let mut items = Vec::new();
    let mut jobs = Vec::new();
    for entry in source.fetch().await.unwrap() {
        match entry {
            SourceEntry::Item(item) => items.push(item.id),
            SourceEntry::Job(job) => jobs.push(job),
            entry => panic!("not an item or job: {entry:?}"),
        }
    }
    (items, jobs)
}

async fn only_job(source: &dyn Source) -> SourceJob {
    let (_, mut jobs) = fetch(source).await;
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    jobs.remove(0)
}

fn landing(id: u64, status: &str) -> Value {
    json!({ "landing_job_id": id, "landing_job_status": status })
}

#[tokio::test]
async fn landings_are_jobs() {
    let t = Landing::start().await;
    t.accepted(&[10]).await;
    t.landings(json!({ "D10": [landing(50628, "LANDED")] }))
        .await;
    t.job(50628, "LANDED", Some(&[10])).await;

    let source = t.source("land");
    let (items, jobs) = fetch(&*source).await;
    assert_eq!(items, ["D10"]);
    assert_eq!(
        jobs,
        [SourceJob {
            id: "50628".into(),
            name: "Change 10".into(),
            url: format!("{}/D10/", t.lando.uri()),
            status: JobStatus::Complete,
            started: instant(CREATED),
            finished: Some(instant(UPDATED)),
            references: vec![phab(10), bugzilla(10)],
        }]
    );

    let requests = t.lando.received_requests().await.unwrap();
    let asked = requests.iter().find(|r| r.url.path() == LANDINGS).unwrap();
    let query: Vec<(String, String)> = asked.url.query_pairs().into_owned().collect();
    assert_eq!(query, [("revision_id".into(), "D10".into())]);
    // Nothing is sent to authenticate.
    for request in &requests {
        assert_eq!(request.headers["user-agent"], "tributary");
        assert!(!request.headers.contains_key("authorization"));
        assert!(!request.url.as_str().contains("api-token"));
    }
}

#[tokio::test]
async fn a_stack_landed_together_is_one_job_named_after_its_tip() {
    let t = Landing::start().await;
    t.accepted(&[12, 10, 11]).await;
    t.landings(json!({
        "D10": [landing(7, "IN_PROGRESS")],
        "D11": [landing(7, "IN_PROGRESS")],
        "D12": [landing(7, "IN_PROGRESS")],
    }))
    .await;
    // Lando's order, not the revisions' numbers, says which is the tip.
    t.job(7, "IN_PROGRESS", Some(&[12, 11, 10])).await;

    let job = only_job(&*t.source("land")).await;
    assert_eq!(job.id, "7");
    assert_eq!(job.name, "Change 10");
    assert_eq!(job.url, format!("{}/D10/", t.lando.uri()));
    assert_eq!(job.status, JobStatus::InProgress);
    assert_eq!(job.finished, None);
    assert_eq!(
        job.references,
        [
            phab(10),
            bugzilla(10),
            phab(11),
            bugzilla(11),
            phab(12),
            bugzilla(12)
        ]
    );
    // One request for all the revisions.
    let query = t.lando.received_requests().await.unwrap()[0].url.clone();
    let mut asked: Vec<String> = query
        .query_pairs()
        .filter(|(k, _)| k == "revision_id")
        .map(|(_, v)| v.into_owned())
        .collect();
    asked.sort();
    assert_eq!(asked, ["D10", "D11", "D12"]);
}

#[tokio::test]
async fn the_tip_is_the_highest_revision_when_lando_withholds_it() {
    let t = Landing::start().await;
    t.accepted(&[10, 12, 11]).await;
    t.landings(json!({
        "D10": [landing(7, "SUBMITTED")],
        "D11": [landing(8, "WAITING")],
        "D12": [landing(7, "SUBMITTED")],
    }))
    .await;
    // Withheld, for a non-public bug.
    t.job(7, "SUBMITTED", None).await;
    // The tip isn't one of the revisions that reported it.
    t.job(8, "WAITING", Some(&[11, 99])).await;

    let (_, jobs) = fetch(&*t.source("land")).await;
    let named: Vec<(&str, &str, &str)> = jobs
        .iter()
        .map(|j| {
            (
                j.id.as_str(),
                j.name.as_str(),
                j.url.rsplit('/').nth(1).unwrap(),
            )
        })
        .collect();
    assert_eq!(
        named,
        [("7", "Change 12", "D12"), ("8", "Change 11", "D11")]
    );
    assert_eq!(
        jobs[0].references,
        [phab(10), bugzilla(10), phab(12), bugzilla(12)]
    );
    assert_eq!(jobs[1].references, [phab(11), bugzilla(11)]);
}

#[tokio::test]
async fn the_tip_is_the_highest_revision_when_its_url_is_unexpected() {
    let t = Landing::start().await;
    t.accepted(&[10, 11]).await;
    t.landings(json!({
        "D10": [landing(7, "LANDED")],
        "D11": [landing(7, "LANDED")],
    }))
    .await;
    Mock::given(method("GET"))
        .and(path("/landing_jobs/7/"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "created_at": CREATED,
            "updated_at": UPDATED,
            "status": "LANDED",
            "revisions": [
                { "url": "https://phabricator.services.mozilla.com/D11" },
                { "url": "https://phabricator.services.mozilla.com/revision/ten" },
            ],
        })))
        .mount(&t.lando)
        .await;

    let job = only_job(&*t.source("land")).await;
    assert_eq!(job.name, "Change 11");
    assert_eq!(job.url, format!("{}/D11/", t.lando.uri()));
}

#[tokio::test]
async fn maps_landing_statuses() {
    let statuses = [
        ("CREATED", JobStatus::InProgress),
        ("SUBMITTED", JobStatus::InProgress),
        ("IN_PROGRESS", JobStatus::InProgress),
        ("DEFERRED", JobStatus::InProgress),
        ("WAITING", JobStatus::InProgress),
        ("LANDED", JobStatus::Complete),
        ("FAILED", JobStatus::Failed),
        ("ABORTED", JobStatus::Failed),
        ("CANCELLED", JobStatus::Cancelled),
    ];
    let t = Landing::start().await;
    let ids: Vec<u64> = (1..=statuses.len() as u64).collect();
    t.accepted(&ids).await;
    let mut landings = json!({});
    for (&id, (status, _)) in ids.iter().zip(&statuses) {
        landings[format!("D{id}")] = json!([landing(id, status)]);
        t.job(id, status, Some(&[id])).await;
    }
    t.landings(landings).await;

    let (_, jobs) = fetch(&*t.source("land")).await;
    let found: Vec<(String, JobStatus, bool)> = jobs
        .into_iter()
        .map(|j| (j.id, j.status, j.finished.is_some()))
        .collect();
    let expected: Vec<(String, JobStatus, bool)> = ids
        .iter()
        .zip(&statuses)
        .map(|(id, (_, status))| (id.to_string(), *status, *status != JobStatus::InProgress))
        .collect();
    assert_eq!(found, expected);

    // An unknown status is left out, keeping the patch listed.
    let t = Landing::start().await;
    t.accepted(&[1]).await;
    t.landings(json!({ "D1": [landing(1, "EXPLODED")] })).await;
    assert_eq!(fetch(&*t.source("land")).await, (vec!["D1".into()], vec![]));
    assert_eq!(t.lando_asked().await, [LANDINGS]);
}

#[tokio::test]
async fn only_the_latest_landing_counts() {
    let t = Landing::start().await;
    t.accepted(&[10]).await;
    t.landings(json!({
        "D10": [landing(50628, "LANDED"), landing(52391, "FAILED"), landing(51000, "CANCELLED")],
    }))
    .await;
    t.job(52391, "FAILED", Some(&[10])).await;

    let job = only_job(&*t.source("land")).await;
    assert_eq!(job.id, "52391");
    assert_eq!(job.status, JobStatus::Failed);
    assert_eq!(t.lando_asked().await, [LANDINGS, "/landing_jobs/52391/"]);
}

#[tokio::test]
async fn revisions_without_landings_have_no_jobs() {
    let t = Landing::start().await;
    t.accepted(&[10, 11]).await;
    // One with none, the other left out.
    t.landings(json!({ "D10": [] })).await;

    let (mut items, jobs) = fetch(&*t.source("land")).await;
    items.sort();
    assert_eq!(items, ["D10", "D11"]);
    assert!(jobs.is_empty());
    assert_eq!(t.lando_asked().await, [LANDINGS]);
}

#[tokio::test]
async fn lando_is_only_asked_about_accepted_revisions() {
    let t = Landing::start().await;
    t.accepted(&[]).await;
    assert_eq!(fetch(&*t.source("land")).await, (vec![], vec![]));
    assert!(t.lando_asked().await.is_empty());

    // Other lists never ask, whatever they show.
    let t = Landing::start().await;
    let needs_review = ("needs-review", "Needs Review");
    Mock::given(path("/api/differential.revision.search"))
        .and(Params(Box::new(|p| {
            p["constraints"]["statuses"] == json!(["needs-review"])
        })))
        .respond_with(page(
            json!([revision(1, ALICE, needs_review, &[(ME, "added")])]),
            None,
        ))
        .mount(&t.conduit)
        .await;
    Mock::given(path("/api/user.search"))
        .respond_with(page(
            json!([{ "phid": ALICE, "fields": { "username": "alice" } }]),
            None,
        ))
        .mount(&t.conduit)
        .await;
    Mock::given(path("/api/differential.revision.search"))
        .and(Params(Box::new(|p| {
            p["constraints"]["statuses"][0] == "draft"
        })))
        .respond_with(page(
            json!([revision(2, ME, ("draft", "Draft"), &[])]),
            None,
        ))
        .mount(&t.conduit)
        .await;
    t.accepted(&[]).await;
    assert_eq!(fetch(&*t.source("review")).await.0, ["D1"]);
    assert_eq!(fetch(&*t.source("work")).await.0, ["D2"]);
    assert!(t.lando_asked().await.is_empty());
}

#[tokio::test]
async fn lando_failures_fail_fetches() {
    // Each of: listing landings fails, isn't JSON, or a job's details fail.
    for (landings, details) in [
        (ResponseTemplate::new(500), ResponseTemplate::new(200)),
        (
            ResponseTemplate::new(200).set_body_string("<html>"),
            ResponseTemplate::new(200),
        ),
        (
            ResponseTemplate::new(200).set_body_json(json!({ "D10": [landing(5, "LANDED")] })),
            ResponseTemplate::new(503),
        ),
    ] {
        let t = Landing::start().await;
        t.accepted(&[10]).await;
        Mock::given(method("GET"))
            .and(path(LANDINGS))
            .respond_with(landings)
            .mount(&t.lando)
            .await;
        Mock::given(method("GET"))
            .and(path("/landing_jobs/5/"))
            .respond_with(details)
            .mount(&t.lando)
            .await;
        let error = t.source("land").fetch().await.unwrap_err().to_string();
        assert!(error.contains("Lando"), "{error}");
        assert!(!t.accounts.is_revoked(&t.account));
    }
}

#[tokio::test]
async fn landing_details_are_asked_for_once_per_status() {
    let t = Landing::start().await;
    t.accepted(&[10]).await;
    Mock::given(method("GET"))
        .and(path(LANDINGS))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "D10": [landing(5, "IN_PROGRESS")] })),
        )
        .up_to_n_times(2)
        .with_priority(1)
        .mount(&t.lando)
        .await;
    t.landings(json!({ "D10": [landing(5, "LANDED")] })).await;
    t.job(5, "LANDED", Some(&[10])).await;

    let source = t.source("land");
    let details = || async {
        t.lando_asked()
            .await
            .iter()
            .filter(|p| *p == "/landing_jobs/5/")
            .count()
    };
    assert_eq!(only_job(&*source).await.status, JobStatus::InProgress);
    assert_eq!(only_job(&*source).await.status, JobStatus::InProgress);
    assert_eq!(details().await, 1);
    // The status changed, so its details may have too.
    let job = only_job(&*source).await;
    assert_eq!(job.status, JobStatus::Complete);
    assert_eq!(job.finished, Some(instant(UPDATED)));
    assert_eq!(details().await, 2);
}

#[tokio::test]
async fn landings_in_progress_hide_their_patches() {
    let t = Landing::start().await;
    t.accepted(&[10, 11]).await;
    t.landings(json!({ "D10": [landing(5, "IN_PROGRESS")], "D11": [] }))
        .await;
    t.job(5, "IN_PROGRESS", Some(&[10])).await;
    let (status, body) = t
        .app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "phabricator",
                "name": "Phabricator",
                "context": "default",
                "config": t.config("land"),
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    t.app.refresh("default").await;
    assert_eq!(last_error(&t.app).await, Value::Null);

    let jobs = t.app.get("/api/contexts/default/jobs").await;
    assert_eq!(jobs.as_array().unwrap().len(), 1, "{jobs}");
    assert_eq!(jobs[0]["id"], "5");
    assert_eq!(jobs[0]["name"], "Change 10");
    assert_eq!(jobs[0]["status"], "in_progress");
    assert_eq!(
        items(&t.app).await,
        [("D11".to_string(), json!("D11 · Accepted"))]
    );
}
