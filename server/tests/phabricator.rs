//! Phabricator accounts and the Phabricator source, against a mocked Conduit
//! and Lando.

mod common;

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use reqwest::Url;
use serde_json::{Value, json};
use wiremock::matchers::{header, method, path};
use wiremock::{Match, Mock, MockServer, Request, ResponseTemplate};

use common::{Answer, TestApp, start};
use tributary::accounts::Accounts;
use tributary::sources::references::{Reference, bugzilla, phab, phab_stack};
use tributary::sources::{JobStatus, Registry, Source, SourceContext, SourceEntry, SourceJob};

const ME: &str = "PHID-USER-me";
const ALICE: &str = "PHID-USER-alice";
const COLLEAGUE: &str = "PHID-USER-colleague";
const GROUP: &str = "PHID-PROJ-group";
/// The statuses "My patches" asks for.
const MINE: [&str; 5] = [
    "draft",
    "needs-review",
    "needs-revision",
    "changes-planned",
    "accepted",
];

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
                "contexts": ["default"],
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
            "contexts": ["default"],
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
async fn offers_the_two_lists() {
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
            { "value": "mine", "label": "My patches" },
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
                // I requested changes, and it's back in review.
                revision(7, ALICE, needs_review, &[(ME, "rejected")]),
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
    Mock::given(path("/api/transaction.search"))
        .respond_with(page(json!([]), None))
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
    // Even without a default due date, the listed reviews' histories are
    // read, for when their authors were last active.
    assert_eq!(history_calls(&conduit).await, 4);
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
async fn lists_my_patches_across_pages() {
    let conduit = MockServer::start().await;
    let app = start().await;
    let constraints = |p: &Value| {
        p["constraints"]["authorPHIDs"] == json!([ME])
            && p["constraints"]["statuses"] == json!(MINE)
            && p["order"] == "updated"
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
            json!([revision(8, ME, ("changes-planned", "Changes Planned"), &[])]),
            Some("next"),
        ))
        .mount(&conduit)
        .await;

    add_source(&app, &conduit, "mine").await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    assert_eq!(
        items(&app).await,
        [
            ("D9".to_string(), json!("D9 · Draft")),
            ("D8".to_string(), json!("D8 · Changes Planned")),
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
    add_source(&app, &conduit, "mine").await;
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
                && p["constraints"]["statuses"] == json!(MINE)
        })))
        .respond_with(page(
            json!([revision(10, ME, ("accepted", "Accepted"), &[])]),
            None,
        ))
        .mount(&conduit)
        .await;
    mock_history(&conduit, "D10", json!([])).await;

    add_source(&app, &conduit, "mine").await;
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
            "contexts": ["default"],
            "config": { "account": account["id"], "list": "mine" },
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
                "contexts": ["default"],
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

/// A transaction by `author`.
fn by(author: &str, kind: &str, at: i64) -> Value {
    let mut transaction = transaction(kind, at, json!({}));
    transaction["authorPHID"] = json!(author);
    transaction
}

/// Mocks a review list of D1 and D2 by alice, D2 created at `MONDAY`.
async fn mock_reviews_by_alice(conduit: &MockServer) {
    Mock::given(path("/api/project.search"))
        .respond_with(page(json!([]), None))
        .mount(conduit)
        .await;
    let needs_review = ("needs-review", "Needs Review");
    let mut quiet = revision(2, ALICE, needs_review, &[(ME, "added")]);
    quiet["fields"]["dateCreated"] = json!(MONDAY);
    Mock::given(path("/api/differential.revision.search"))
        .respond_with(page(
            json!([revision(1, ALICE, needs_review, &[(ME, "added")]), quiet]),
            None,
        ))
        .mount(conduit)
        .await;
    Mock::given(path("/api/user.search"))
        .respond_with(page(
            json!([{ "phid": ALICE, "fields": { "username": "alice" } }]),
            None,
        ))
        .mount(conduit)
        .await;
}

/// Each item's `author_active`, by id.
async fn author_active(app: &TestApp) -> Vec<(String, Value)> {
    let items = app.items("default").await;
    let mut active: Vec<(String, Value)> = items
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["id"].as_str().unwrap().to_string(),
                i["author_active"].clone(),
            )
        })
        .collect();
    active.sort_by(|a, b| a.0.cmp(&b.0));
    active
}

#[tokio::test]
async fn reviews_say_when_their_author_was_last_active() {
    // Whether or not a default due date needs the histories.
    for due in [
        Value::Null,
        json!({ "days": 3, "business_days": false, "from": "requested" }),
    ] {
        for counted in ["comment", "inline", "update"] {
            let conduit = MockServer::start().await;
            let app = start().await;
            mock_reviews_by_alice(&conduit).await;
            mock_history(
                &conduit,
                "D1",
                json!([
                    by(ALICE, "create", MONDAY),
                    by(ALICE, counted, MONDAY + HOUR),
                    // Others' and other kinds don't count.
                    by(ME, "comment", MONDAY + 2 * HOUR),
                    by(COLLEAGUE, "update", MONDAY + 3 * HOUR),
                    by(ALICE, "request-review", MONDAY + 4 * HOUR),
                    by(ALICE, "reviewers", MONDAY + 5 * HOUR),
                ]),
            )
            .await;
            // Nothing by the author: when it was created.
            mock_history(&conduit, "D2", json!([by(ME, "comment", MONDAY + HOUR)])).await;

            add_source_with(&app, &conduit, "review", due.clone()).await;
            app.refresh("default").await;
            assert_eq!(last_error(&app).await, Value::Null);
            assert_eq!(
                author_active(&app).await,
                [
                    ("D1".to_string(), json!("2026-02-02T10:00:00Z")),
                    ("D2".to_string(), json!("2026-02-02T09:00:00Z")),
                ],
                "{counted}, due {due}"
            );
        }
    }
}

#[tokio::test]
async fn my_patches_dont_say_when_their_author_was_last_active() {
    let conduit = MockServer::start().await;
    let app = start().await;
    Mock::given(path("/api/differential.revision.search"))
        .respond_with(page(
            json!([revision(10, ME, ("needs-revision", "Needs Revision"), &[])]),
            None,
        ))
        .mount(&conduit)
        .await;
    mock_history(&conduit, "D10", json!([by(ME, "update", MONDAY)])).await;

    add_source(&app, &conduit, "mine").await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    assert_eq!(
        author_active(&app).await,
        [("D10".to_string(), Value::Null)]
    );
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
        "mine",
        json!({ "days": 1, "business_days": true, "from": "requested" }),
    )
    .await;
    app.refresh("default").await;
    let items = app.items("default").await;
    assert_eq!(items[0]["due"], "2026-02-03");
}

#[tokio::test]
async fn work_is_due_after_changes_were_requested() {
    let conduit = MockServer::start().await;
    let app = start().await;
    Mock::given(path("/api/differential.revision.search"))
        .respond_with(page(
            json!([
                revision(10, ME, ("needs-revision", "Needs Revision"), &[]),
                revision(11, ME, ("needs-review", "Needs Review"), &[]),
                revision(12, ME, ("draft", "Draft"), &[]),
            ]),
            None,
        ))
        .mount(&conduit)
        .await;
    mock_history(&conduit, "D11", json!([step("request-review", MONDAY, 1)])).await;
    mock_history(
        &conduit,
        "D10",
        json!([
            transaction("request-changes", MONDAY, json!({})),
            transaction(
                "status",
                MONDAY,
                json!({ "old": "needs-review", "new": "needs-revision" })
            ),
        ]),
    )
    .await;

    add_source_with(
        &app,
        &conduit,
        "mine",
        json!({ "days": 1, "business_days": true, "from": "requested" }),
    )
    .await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    // As stored, since D11 is hidden by its review.
    let dues: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT item_id, due FROM items ORDER BY item_id")
            .fetch_all(&app.pool)
            .await
            .unwrap();
    let due = |id: &str, due: Option<&str>| (id.to_string(), due.map(String::from));
    // Waiting for review or a draft, there's nothing to count from.
    assert_eq!(
        dues,
        [
            due("D10", Some("2026-02-03")),
            due("D11", None),
            due("D12", None)
        ]
    );
}

/// Mocks the revision search and the history with answers the test sets.
async fn mock_search_and_history(conduit: &MockServer) -> [Answer; 2] {
    let search = Answer::new(ResponseTemplate::new(404));
    let history = Answer::new(ResponseTemplate::new(404));
    Mock::given(path("/api/differential.revision.search"))
        .respond_with(search.clone())
        .mount(conduit)
        .await;
    Mock::given(path("/api/transaction.search"))
        .respond_with(history.clone())
        .mount(conduit)
        .await;
    [search, history]
}

/// Answers with my accepted revision D10, last modified at `modified`, as
/// accepted at `accepted`.
fn set_accepted_at([search, history]: &[Answer; 2], modified: i64, accepted: i64) {
    let mut accepted_revision = revision(10, ME, ("accepted", "Accepted"), &[]);
    accepted_revision["fields"]["dateModified"] = json!(modified);
    search.set(page(json!([accepted_revision]), None));
    history.set(page(
        json!([transaction(
            "status",
            accepted,
            json!({ "old": "needs-review", "new": "accepted" })
        )]),
        None,
    ));
}

#[tokio::test]
async fn histories_are_only_read_again_when_revisions_change() {
    let conduit = MockServer::start().await;
    let app = start().await;
    let answers = mock_search_and_history(&conduit).await;
    set_accepted_at(&answers, MONDAY, MONDAY);
    add_source_with(
        &app,
        &conduit,
        "mine",
        json!({ "days": 1, "business_days": true, "from": "requested" }),
    )
    .await;
    app.refresh("default").await;
    app.refresh("default").await;
    assert_eq!(history_calls(&conduit).await, 1);
    assert_eq!(app.items("default").await[0]["due"], "2026-02-03");

    // Accepted again a day later, which moves its `dateModified`.
    set_accepted_at(&answers, MONDAY + 24 * HOUR, MONDAY + 24 * HOUR);
    app.refresh("default").await;
    assert_eq!(history_calls(&conduit).await, 2);
    assert_eq!(app.items("default").await[0]["due"], "2026-02-04");
}

#[tokio::test]
async fn patches_can_be_due_after_they_were_created() {
    let conduit = MockServer::start().await;
    let app = start().await;
    let mut created = revision(10, ME, ("changes-planned", "Changes Planned"), &[]);
    created["fields"]["dateCreated"] = json!(MONDAY);
    Mock::given(path("/api/differential.revision.search"))
        .respond_with(page(json!([created]), None))
        .mount(&conduit)
        .await;

    add_source_with(
        &app,
        &conduit,
        "mine",
        json!({ "days": 2, "business_days": false, "from": "created" }),
    )
    .await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    let items = app.items("default").await;
    assert_eq!(items[0]["due"], "2026-02-04");
    // A patch whose changes are planned has no review, so no history to read.
    assert_eq!(history_calls(&conduit).await, 0);
}

const LANDINGS: &str = "/api/revision_landings/";
const CREATED: &str = "2026-12-02T10:18:03.598Z";
const UPDATED: &str = "2026-12-02T10:21:23.541Z";

fn instant(at: &str) -> DateTime<Utc> {
    at.parse().unwrap()
}

/// A Conduit, a Lando and a GitHub, and "My patches" or "Patches to review"
/// sources using them.
struct Landing {
    app: TestApp,
    conduit: MockServer,
    lando: MockServer,
    github: MockServer,
    accounts: Arc<Accounts>,
    account: String,
    /// The GitHub account sources check merges with, once added.
    github_account: Option<String>,
}

impl Landing {
    async fn start() -> Self {
        let app = start().await;
        let conduit = MockServer::start().await;
        let lando = MockServer::start().await;
        let github = MockServer::start().await;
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
            github,
            accounts,
            account: account["id"].as_str().unwrap().to_string(),
            github_account: None,
        }
    }

    /// Adds GitHub account alice, with token `secret`, for sources to check
    /// merges with.
    async fn add_github(&mut self) {
        Mock::given(method("GET"))
            .and(path("/user"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "id": 42, "login": "alice" })),
            )
            .mount(&self.github)
            .await;
        let (status, account) = self
            .app
            .request(
                Method::POST,
                "/api/accounts/github",
                Some(json!({ "token": "secret", "api_url": self.github.uri() })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{account}");
        self.github_account = Some(account["id"].as_str().unwrap().to_string());
    }

    fn config(&self, list: &str) -> Value {
        json!({
            "account": self.account,
            "list": list,
            "lando_url": self.lando.uri(),
            "github_account": self.github_account.clone().unwrap_or_default(),
        })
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
        self.mine(revisions).await;
    }

    /// My open revisions, nothing in any other list, and empty histories
    /// for revisions without one mocked.
    async fn mine(&self, revisions: Vec<Value>) {
        Mock::given(path("/api/differential.revision.search"))
            .and(Params(Box::new(|p| {
                p["constraints"]["statuses"] == json!(MINE)
            })))
            .respond_with(page(json!(revisions), None))
            .with_priority(1)
            .mount(&self.conduit)
            .await;
        self.nothing_else().await;
    }

    /// Nothing in any list but my open revisions, and empty histories for
    /// revisions without one mocked.
    async fn nothing_else(&self) {
        Mock::given(path("/api/transaction.search"))
            .respond_with(page(json!([]), None))
            .with_priority(10)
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
        self.job_in(id, status, revisions, "firefox-autoland", None)
            .await;
    }

    /// A landing job's details, in Lando's `repository`, with the landed
    /// `commit` if any.
    async fn job_in(
        &self,
        id: u64,
        status: &str,
        revisions: Option<&[u64]>,
        repository: &str,
        commit: Option<&str>,
    ) {
        let mut body = json!({
            "commit_id": commit,
            "created_at": CREATED,
            "id": id,
            "requester": "dev@example.com",
            "status": status,
            "updated_at": UPDATED,
            "repository": repository,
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

    /// My revisions landed in the last week.
    async fn published(&self, revisions: Vec<Value>) {
        Mock::given(path("/api/differential.revision.search"))
            .and(Params(Box::new(|p| {
                p["constraints"]["statuses"] == json!(["published"])
            })))
            .respond_with(page(json!(revisions), None))
            .with_priority(1)
            .mount(&self.conduit)
            .await;
    }

    /// Adds sources showing each of `lists` to the default context, and
    /// fetches them.
    async fn show(&self, lists: &[&str]) {
        for list in lists {
            let (status, body) = self
                .app
                .request(
                    Method::POST,
                    "/api/sources",
                    Some(json!({
                        "type": "phabricator",
                        "name": "Phabricator",
                        "contexts": ["default"],
                        "config": self.config(list),
                    })),
                )
                .await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
        }
        self.app.refresh("default").await;
        for source in self.app.get("/api/sources").await.as_array().unwrap() {
            assert_eq!(source["status"]["last_error"], Value::Null);
        }
    }

    /// The ids of the items in each of the default context's rows, sorted.
    async fn rows(&self) -> Vec<Vec<String>> {
        let groups = self.app.get("/api/contexts/default/items").await;
        let mut rows: Vec<Vec<String>> = groups
            .as_array()
            .unwrap()
            .iter()
            .map(|group| {
                let items = group["items"].as_array().unwrap().iter();
                let mut ids: Vec<String> = items
                    .map(|item| item["id"].as_str().unwrap().to_string())
                    .collect();
                ids.sort();
                ids
            })
            .collect();
        rows.sort();
        rows
    }

    /// How many times GitHub was asked to compare commits.
    async fn comparisons(&self) -> usize {
        let requests = self.github.received_requests().await.unwrap();
        requests
            .iter()
            .filter(|r| r.url.path().contains("/compare/"))
            .count()
    }

    /// The paths of the requests Lando received.
    async fn lando_asked(&self) -> Vec<String> {
        let requests = self.lando.received_requests().await.unwrap();
        requests.iter().map(|r| r.url.path().to_string()).collect()
    }
}

/// The items' ids and all the jobs a fetch returns, in order.
async fn fetch_all(source: &dyn Source) -> (Vec<String>, Vec<SourceJob>) {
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

/// The items' ids and the landing jobs a fetch returns.
async fn fetch(source: &dyn Source) -> (Vec<String>, Vec<SourceJob>) {
    let (items, mut jobs) = fetch_all(source).await;
    jobs.retain(|job| !job.id.starts_with("review-"));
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

    let source = t.source("mine");
    // Items, then reviews, then landings.
    let entries: Vec<String> = source
        .fetch()
        .await
        .unwrap()
        .into_iter()
        .map(|entry| match entry {
            SourceEntry::Item(item) => format!("item {}", item.id),
            SourceEntry::Job(job) => format!("job {}", job.id),
            entry => panic!("not an item or job: {entry:?}"),
        })
        .collect();
    assert_eq!(entries, ["item D10", "job review-D10-0", "job 50628"]);
    let (items, jobs) = fetch(&*source).await;
    assert_eq!(items, ["D10"]);
    assert_eq!(
        jobs,
        [SourceJob {
            id: "50628".into(),
            name: "Landing: Change 10".into(),
            url: format!("{}/D10/", t.lando.uri()),
            icon: Some("symbol:flight_takeoff".into()),
            status: JobStatus::Complete,
            started: instant(CREATED),
            finished: Some(instant(UPDATED)),
            keep_finished: None,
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

    let job = only_job(&*t.source("mine")).await;
    assert_eq!(job.id, "7");
    assert_eq!(job.name, "Landing: Change 10");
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

    let (_, jobs) = fetch(&*t.source("mine")).await;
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
        [
            ("7", "Landing: Change 12", "D12"),
            ("8", "Landing: Change 11", "D11")
        ]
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

    let job = only_job(&*t.source("mine")).await;
    assert_eq!(job.name, "Landing: Change 11");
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

    let (_, jobs) = fetch(&*t.source("mine")).await;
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
    assert_eq!(fetch(&*t.source("mine")).await, (vec!["D1".into()], vec![]));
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

    let job = only_job(&*t.source("mine")).await;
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

    let (mut items, jobs) = fetch(&*t.source("mine")).await;
    items.sort();
    assert_eq!(items, ["D10", "D11"]);
    assert!(jobs.is_empty());
    assert_eq!(t.lando_asked().await, [LANDINGS]);
}

#[tokio::test]
async fn lando_is_only_asked_about_accepted_revisions() {
    let t = Landing::start().await;
    t.accepted(&[]).await;
    assert_eq!(fetch(&*t.source("mine")).await, (vec![], vec![]));
    assert!(t.lando_asked().await.is_empty());

    // Of my patches, only the accepted ones.
    let t = Landing::start().await;
    t.mine(vec![
        revision(1, ME, ("needs-review", "Needs Review"), &[]),
        revision(2, ME, ("draft", "Draft"), &[]),
        revision(3, ME, ("needs-revision", "Needs Revision"), &[]),
        revision(10, ME, ("accepted", "Accepted"), &[]),
    ])
    .await;
    t.landings(json!({ "D10": [] })).await;
    let (items, _) = fetch(&*t.source("mine")).await;
    assert_eq!(items, ["D1", "D2", "D3", "D10"]);
    let requests = t.lando.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let query: Vec<(String, String)> = requests[0].url.query_pairs().into_owned().collect();
    assert_eq!(query, [("revision_id".into(), "D10".into())]);

    // Patches to review never ask.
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
    t.accepted(&[]).await;
    assert_eq!(
        fetch_all(&*t.source("review")).await,
        (vec!["D1".into()], vec![])
    );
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
        let error = t.source("mine").fetch().await.unwrap_err().to_string();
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

    let source = t.source("mine");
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
                "contexts": ["default"],
                "config": t.config("mine"),
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    t.app.refresh("default").await;
    assert_eq!(last_error(&t.app).await, Value::Null);

    // The accepted revisions' finished reviews are listed too.
    let jobs = t.app.get("/api/contexts/default/jobs").await;
    let ids: Vec<&str> = jobs
        .as_array()
        .unwrap()
        .iter()
        .map(|job| job["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["5", "review-D10-0", "review-D11-0"], "{jobs}");
    assert_eq!(jobs[0]["name"], "Landing: Change 10");
    assert_eq!(jobs[0]["status"], "in_progress");
    assert_eq!(
        items(&t.app).await,
        [("D11".to_string(), json!("D11 · Accepted"))]
    );
}

/// A status transaction, with an id of its own.
fn became(at: i64, id: u64, old: &str, new: &str) -> Value {
    json!({
        "id": id,
        "type": "status",
        "dateCreated": at,
        "fields": { "old": old, "new": new },
    })
}

/// A transaction of `kind` without fields, with an id of its own.
fn step(kind: &str, at: i64, id: u64) -> Value {
    json!({ "id": id, "type": kind, "dateCreated": at, "fields": {} })
}

fn at(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(seconds, 0).unwrap()
}

/// Revision D`id` of mine with `status`, created at `created`.
fn mine(id: u64, status: (&str, &str), created: i64) -> Value {
    let mut revision = revision(id, ME, status, &[]);
    revision["fields"]["dateCreated"] = json!(created);
    revision
}

/// The revisions whose histories were asked for, in order.
async fn histories_asked(conduit: &MockServer) -> Vec<String> {
    let requests = conduit.received_requests().await.unwrap();
    requests
        .iter()
        .filter(|r| r.url.path() == "/api/transaction.search")
        .map(|r| params(r)["objectIdentifier"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn reviews_of_my_patches_are_jobs() {
    let t = Landing::start().await;
    let created = MONDAY - 24 * HOUR;
    t.mine(vec![
        mine(1, ("needs-review", "Needs Review"), created),
        mine(2, ("accepted", "Accepted"), created),
        mine(3, ("needs-revision", "Needs Revision"), created),
        mine(4, ("draft", "Draft"), created),
        mine(5, ("changes-planned", "Changes Planned"), created),
        // Created needing review, with no change of status since.
        mine(6, ("needs-review", "Needs Review"), created),
    ])
    .await;
    mock_history(
        &t.conduit,
        "D1",
        json!([
            // A new diff after being sent back.
            step("update", MONDAY, 3),
            became(MONDAY - HOUR, 2, "needs-review", "needs-revision"),
            step("request-review", MONDAY - 2 * HOUR, 1),
        ]),
    )
    .await;
    mock_history(
        &t.conduit,
        "D2",
        json!([
            became(MONDAY + HOUR, 5, "needs-review", "accepted"),
            step("accept", MONDAY + HOUR, 4),
            step("request-review", MONDAY, 3),
        ]),
    )
    .await;
    mock_history(
        &t.conduit,
        "D3",
        json!([
            became(MONDAY + 2 * HOUR, 7, "needs-review", "needs-revision"),
            step("request-changes", MONDAY + 2 * HOUR, 6),
            step("request-review", MONDAY, 5),
        ]),
    )
    .await;
    t.landings(json!({})).await;

    let (items, jobs) = fetch_all(&*t.source("mine")).await;
    assert_eq!(items, ["D1", "D2", "D3", "D4", "D5", "D6"]);
    let review = |id: u64, started: i64, status, finished: Option<i64>| SourceJob {
        id: format!("review-D{id}-{started}"),
        name: format!("Review: Change {id}"),
        url: format!("https://phab.test/D{id}"),
        icon: Some("symbol:visibility".into()),
        status,
        started: at(started),
        finished: finished.map(at),
        keep_finished: None,
        references: vec![phab(id), bugzilla(id)],
    };
    assert_eq!(
        jobs,
        [
            review(1, MONDAY, JobStatus::InProgress, None),
            review(2, MONDAY, JobStatus::Complete, Some(MONDAY + HOUR)),
            review(3, MONDAY, JobStatus::Failed, Some(MONDAY + 2 * HOUR)),
            review(6, created, JobStatus::InProgress, None),
        ]
    );
    // Drafts and patches with changes planned have no review to read.
    assert_eq!(histories_asked(&t.conduit).await, ["D1", "D2", "D3", "D6"]);
}

/// Answers with my revision D10 as `status`, last modified at `modified`,
/// with `history`.
fn set_mine(
    [search, transactions]: &[Answer; 2],
    status: (&str, &str),
    modified: i64,
    history: Value,
) {
    let mut revision = mine(10, status, MONDAY - 24 * HOUR);
    revision["fields"]["dateModified"] = json!(modified);
    search.set(page(json!([revision]), None));
    transactions.set(page(history, None));
}

#[tokio::test]
async fn each_review_round_is_a_new_job() {
    let t = Landing::start().await;
    let source = t.source("mine");
    let needs_review = ("needs-review", "Needs Review");
    let first = json!([step("request-review", MONDAY, 1)]);
    let answers = mock_search_and_history(&t.conduit).await;
    set_mine(&answers, needs_review, MONDAY, first.clone());
    let (_, jobs) = fetch_all(&*source).await;
    assert_eq!(jobs[0].id, format!("review-D10-{MONDAY}"));
    // Its history is read once while the revision doesn't change.
    let (_, again) = fetch_all(&*source).await;
    assert_eq!(again, jobs);
    assert_eq!(history_calls(&t.conduit).await, 1);

    // Sent back, then a new diff the next day.
    let next = MONDAY + 24 * HOUR;
    let mut history = first.as_array().unwrap().clone();
    history.push(became(MONDAY + HOUR, 2, "needs-review", "needs-revision"));
    history.push(step("update", next, 3));
    set_mine(&answers, needs_review, next, json!(history));
    let (_, jobs) = fetch_all(&*source).await;
    // Read again, as the revision changed.
    assert_eq!(history_calls(&t.conduit).await, 2);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].id, format!("review-D10-{next}"));
    assert_eq!(jobs[0].started, at(next));
    assert_eq!(jobs[0].status, JobStatus::InProgress);
}

#[tokio::test]
async fn a_patch_waiting_for_review_is_hidden_until_reviewed() {
    let conduit = MockServer::start().await;
    let app = start().await;
    // Relative to now, as the jobs API lists jobs finished in the last day.
    let now = Utc::now().timestamp();
    let (published, sent) = (now - 3 * HOUR, now - 2 * HOUR);
    let sent_back = json!([
        step("request-review", published, 1),
        became(sent, 2, "needs-review", "needs-revision"),
    ]);
    let answers = mock_search_and_history(&conduit).await;
    set_mine(
        &answers,
        ("needs-revision", "Needs Revision"),
        sent,
        sent_back.clone(),
    );
    add_source(&app, &conduit, "mine").await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    let source = app.get("/api/sources").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let group = app.group(&source, "D10").await;
    let (status, _) = app
        .request(
            Method::PUT,
            &format!("/api/groups/{group}/title"),
            Some(json!({ "title": "My change" })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // The failed review is listed, and hidden by the user.
    let jobs = app.get("/api/contexts/default/jobs").await;
    let failed = format!("review-D10-{published}");
    assert_eq!(jobs[0]["id"], failed, "{jobs}");
    assert_eq!(jobs[0]["status"], "failed");
    let (status, _) = app
        .request(
            Method::POST,
            &format!("/api/jobs/{source}/{failed}/hide"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(app.get("/api/contexts/default/jobs").await, json!([]));

    // Asked for review again: a new round, listed and hiding the patch.
    let mut history = sent_back.as_array().unwrap().clone();
    let asked = now - HOUR;
    history.push(step("request-review", asked, 3));
    set_mine(
        &answers,
        ("needs-review", "Needs Review"),
        asked,
        json!(history.clone()),
    );
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    assert!(items(&app).await.is_empty());
    let jobs = app.get("/api/contexts/default/jobs").await;
    assert_eq!(jobs.as_array().unwrap().len(), 1, "{jobs}");
    assert_eq!(jobs[0]["id"], format!("review-D10-{asked}"));
    assert_eq!(jobs[0]["name"], "Review: Change 10");
    assert_eq!(jobs[0]["status"], "in_progress");

    // Accepted: the same group is back, with its title.
    history.push(became(asked + 60, 4, "needs-review", "accepted"));
    set_mine(
        &answers,
        ("accepted", "Accepted"),
        asked + 60,
        json!(history),
    );
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    let groups = app.get("/api/contexts/default/items").await;
    assert_eq!(groups.as_array().unwrap().len(), 1, "{groups}");
    assert_eq!(groups[0]["id"], group);
    assert_eq!(groups[0]["title"], "My change");
    assert_eq!(groups[0]["items"][0]["description"], "D10 · Accepted");
}

/// GitHub's comparison of a commit with mozilla-central (`main`).
fn comparison(status: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({ "status": status, "ahead_by": 1 }))
}

/// GitHub's comparison of `commit` with `main` answers `response`.
async fn mock_compare(github: &MockServer, commit: &str, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(format!(
            "/repos/mozilla-firefox/firefox/compare/main...{commit}"
        )))
        .and(header("authorization", "Bearer secret"))
        .respond_with(response)
        .mount(github)
        .await;
}

fn landed(id: u64) -> Value {
    revision(id, ME, ("published", "Closed"), &[])
}

const COMMIT: &str = "c1675cb152301edde5c74515d52eeb341b0f8571";

#[tokio::test]
async fn landed_patches_are_merging_then_complete_once_merged() {
    let mut t = Landing::start().await;
    t.add_github().await;
    t.accepted(&[]).await;
    t.published(vec![landed(20)]).await;
    t.landings(json!({ "D20": [landing(9, "LANDED")] })).await;
    t.job_in(9, "LANDED", Some(&[20]), "firefox-autoland", Some(COMMIT))
        .await;
    Mock::given(method("GET"))
        .and(path(format!(
            "/repos/mozilla-firefox/firefox/compare/main...{COMMIT}"
        )))
        .respond_with(comparison("ahead"))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&t.github)
        .await;
    mock_compare(&t.github, COMMIT, comparison("behind")).await;

    let source = t.source("mine");
    let (items, jobs) = fetch(&*source).await;
    // Landed revisions aren't listed.
    assert!(items.is_empty(), "{items:?}");
    let merging = SourceJob {
        id: "merge-9".into(),
        name: "Merging: Change 20".into(),
        url: format!("{}/D20/", t.lando.uri()),
        icon: Some("symbol:flight_land".into()),
        status: JobStatus::InProgress,
        started: instant(CREATED),
        finished: None,
        keep_finished: Some(chrono::TimeDelta::days(1)),
        references: vec![phab(20), bugzilla(20)],
    };
    assert_eq!(jobs, std::slice::from_ref(&merging));
    let requests = t.github.received_requests().await.unwrap();
    let compared = requests.last().unwrap();
    assert_eq!(compared.headers["authorization"], "Bearer secret");
    assert_eq!(compared.headers["user-agent"], "tributary");
    assert_eq!(compared.headers["accept"], "application/vnd.github+json");
    assert_eq!(compared.url.query(), Some("per_page=1"));

    // Landed revisions are asked for from the last week.
    let requests = t.conduit.received_requests().await.unwrap();
    let searched = requests
        .iter()
        .map(params)
        .find(|p| p["constraints"]["statuses"] == json!(["published"]))
        .unwrap();
    assert_eq!(searched["constraints"]["authorPHIDs"], json!([ME]));
    let since = searched["constraints"]["modifiedStart"].as_i64().unwrap();
    let week_ago = (Utc::now() - chrono::TimeDelta::days(7)).timestamp();
    assert!((week_ago - 60..=week_ago).contains(&since), "{since}");
    // Their histories aren't needed.
    assert!(histories_asked(&t.conduit).await.is_empty());

    // Merged: the same job, complete, without saying when. GitHub isn't
    // asked again.
    let merged = SourceJob {
        status: JobStatus::Complete,
        ..merging
    };
    for _ in 0..2 {
        assert_eq!(fetch(&*source).await, (vec![], vec![merged.clone()]));
        assert_eq!(t.comparisons().await, 2);
    }
}

#[tokio::test]
async fn a_merged_landing_reopened_is_not_merging() {
    // D10 and D11 landed together and were merged, then D10 was reopened.
    let mut t = Landing::start().await;
    t.add_github().await;
    t.nothing_else().await;
    t.published(vec![landed(11)]).await;
    t.landings(json!({ "D11": [landing(7, "LANDED")] })).await;
    t.job_in(
        7,
        "LANDED",
        Some(&[10, 11]),
        "firefox-autoland",
        Some(COMMIT),
    )
    .await;
    mock_compare(&t.github, COMMIT, comparison("behind")).await;
    let mine = Answer::new(page(json!([]), None));
    Mock::given(path("/api/differential.revision.search"))
        .and(Params(Box::new(|p| {
            p["constraints"]["statuses"] == json!(MINE)
        })))
        .respond_with(mine.clone())
        .with_priority(1)
        .mount(&t.conduit)
        .await;

    let source = t.source("mine");
    let (_, jobs) = fetch(&*source).await;
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert_eq!(jobs[0].id, "merge-7");
    assert_eq!(jobs[0].status, JobStatus::Complete);

    mine.set(page(json!([revision(10, ME, NEEDS_REVISION, &[])]), None));
    assert_eq!(fetch(&*source).await, (vec!["D10".to_string()], vec![]));
}

#[tokio::test]
async fn merges_notify_once_and_bring_back_their_bugs() {
    let mut t = Landing::start().await;
    t.add_github().await;
    t.accepted(&[]).await;
    t.published(vec![landed(20)]).await;
    t.landings(json!({ "D20": [landing(9, "LANDED")] })).await;
    t.job_in(9, "LANDED", Some(&[20]), "firefox-autoland", Some(COMMIT))
        .await;
    let compared = Answer::new(comparison("ahead"));
    Mock::given(method("GET"))
        .and(path(format!(
            "/repos/mozilla-firefox/firefox/compare/main...{COMMIT}"
        )))
        .respond_with(compared.clone())
        .mount(&t.github)
        .await;
    t.app.add_source("bugs", "default").await;
    let mut bug = common::item("bug-20", 1, None);
    bug.references = vec![bugzilla(20)];
    t.app.source("bugs").set_items(vec![bug]);
    let (status, body) = t
        .app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "phabricator",
                "name": "Phabricator",
                "contexts": ["default"],
                "config": t.config("mine"),
                "notify": true,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    t.app.refresh("default").await;
    let jobs = t.app.get("/api/contexts/default/jobs").await;
    assert_eq!(jobs[0]["status"], "in_progress", "{jobs}");
    assert!(t.app.ids("/api/contexts/default/items").await.is_empty());

    compared.set(comparison("behind"));
    let mut notified = Vec::new();
    for _ in 0..2 {
        t.app.refresh("default").await;
        assert_eq!(last_error(&t.app).await, Value::Null);
        let jobs = t.app.get("/api/contexts/default/jobs").await;
        assert_eq!(jobs[0]["id"], "merge-9", "{jobs}");
        assert_eq!(jobs[0]["status"], "complete");
        assert_eq!(
            t.app.ids("/api/contexts/default/items").await,
            ["bugs/bug-20"]
        );
        let (_, claimed) = t
            .app
            .request(Method::POST, "/api/notifications/claim", None)
            .await;
        for notification in claimed.as_array().unwrap() {
            notified.push((
                notification["title"].as_str().unwrap().to_string(),
                notification["body"].as_str().unwrap().to_string(),
            ));
        }
    }
    assert_eq!(
        notified,
        [(
            "Merging: Change 20".to_string(),
            "Phabricator: Complete".to_string()
        )]
    );
}

#[tokio::test]
async fn merging_landings_hide_their_bugs() {
    let mut t = Landing::start().await;
    t.add_github().await;
    t.accepted(&[]).await;
    t.published(vec![landed(20)]).await;
    t.landings(json!({ "D20": [landing(9, "LANDED")] })).await;
    t.job_in(9, "LANDED", Some(&[20]), "firefox-autoland", Some(COMMIT))
        .await;
    mock_compare(&t.github, COMMIT, comparison("diverged")).await;
    t.app.add_source("bugs", "default").await;
    let mut bug = common::item("bug-20", 1, None);
    bug.references = vec![bugzilla(20)];
    t.app
        .source("bugs")
        .set_items(vec![bug, common::item("other", 1, None)]);
    let (status, body) = t
        .app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "phabricator",
                "name": "Phabricator",
                "contexts": ["default"],
                "config": t.config("mine"),
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    t.app.refresh("default").await;

    let jobs = t.app.get("/api/contexts/default/jobs").await;
    assert_eq!(jobs[0]["name"], "Merging: Change 20", "{jobs}");
    assert_eq!(jobs[0]["status"], "in_progress");
    assert_eq!(
        t.app.ids("/api/contexts/default/items").await,
        ["bugs/other"]
    );
}

#[tokio::test]
async fn landings_are_only_followed_with_a_github_account() {
    let t = Landing::start().await;
    t.accepted(&[10]).await;
    t.published(vec![landed(20)]).await;
    t.landings(json!({ "D10": [landing(9, "LANDED")] })).await;
    t.job_in(9, "LANDED", Some(&[10]), "firefox-autoland", Some(COMMIT))
        .await;

    let job = only_job(&*t.source("mine")).await;
    assert_eq!(job.name, "Landing: Change 10");
    assert_eq!(job.status, JobStatus::Complete);
    let requests = t.conduit.received_requests().await.unwrap();
    assert!(
        !requests
            .iter()
            .any(|r| params(r)["constraints"]["statuses"] == json!(["published"]))
    );
    let asked = t.lando.received_requests().await.unwrap();
    let query: Vec<(String, String)> = asked[0].url.query_pairs().into_owned().collect();
    assert_eq!(query, [("revision_id".into(), "D10".into())]);
    assert!(t.github.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn only_landed_revisions_on_autoland_are_followed() {
    let mut t = Landing::start().await;
    t.add_github().await;
    // Accepted, so landed elsewhere or relanding after a backout.
    t.accepted(&[10, 11]).await;
    // Landed in the last week: uplifted, failed since, and landed.
    t.published(vec![landed(20), landed(21), landed(22)]).await;
    t.landings(json!({
        "D10": [landing(1, "LANDED")],
        "D11": [landing(2, "LANDED")],
        "D20": [landing(3, "LANDED")],
        "D21": [landing(4, "FAILED")],
        "D22": [landing(5, "LANDED")],
    }))
    .await;
    t.job_in(1, "LANDED", Some(&[10]), "firefox-beta", Some("b1"))
        .await;
    t.job_in(2, "LANDED", Some(&[11]), "firefox-autoland", Some("a2"))
        .await;
    t.job_in(3, "LANDED", Some(&[20]), "firefox-beta", Some("b3"))
        .await;
    t.job_in(4, "FAILED", Some(&[21]), "firefox-autoland", None)
        .await;
    t.job_in(5, "LANDED", Some(&[22]), "firefox-autoland", Some("a5"))
        .await;
    mock_compare(&t.github, "a5", comparison("ahead")).await;

    let (mut items, jobs) = fetch(&*t.source("mine")).await;
    items.sort();
    assert_eq!(items, ["D10", "D11"]);
    let named: Vec<(&str, &str, JobStatus)> = jobs
        .iter()
        .map(|j| (j.id.as_str(), j.name.as_str(), j.status))
        .collect();
    assert_eq!(
        named,
        [
            ("1", "Landing: Change 10", JobStatus::Complete),
            ("2", "Landing: Change 11", JobStatus::Complete),
            ("merge-5", "Merging: Change 22", JobStatus::InProgress),
        ]
    );
    assert_eq!(t.comparisons().await, 1);
}

/// Revision D`id` of mine with `status`, for bug 500.
fn for_bug_500(id: u64, status: (&str, &str)) -> Value {
    let mut revision = revision(id, ME, status, &[]);
    revision["fields"]["bugzilla.bug-id"] = json!("500");
    revision
}

#[tokio::test]
async fn a_stack_partly_backed_out_is_not_merging() {
    // D10 and D11 landed together; D10 was backed out and reopened.
    let mut t = Landing::start().await;
    t.add_github().await;
    t.mine(vec![for_bug_500(10, ("needs-revision", "Needs Revision"))])
        .await;
    t.published(vec![for_bug_500(11, ("published", "Closed"))])
        .await;
    t.landings(json!({ "D11": [landing(7, "LANDED")] })).await;
    t.job_in(
        7,
        "LANDED",
        Some(&[10, 11]),
        "firefox-autoland",
        Some(COMMIT),
    )
    .await;
    mock_compare(&t.github, COMMIT, comparison("ahead")).await;
    let (status, body) = t
        .app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "phabricator",
                "name": "Phabricator",
                "contexts": ["default"],
                "config": t.config("mine"),
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    t.app.refresh("default").await;
    assert_eq!(last_error(&t.app).await, Value::Null);

    // The reopened revision is listed, not hidden by its bug.
    assert_eq!(
        items(&t.app).await,
        [("D10".to_string(), json!("D10 · Needs Revision"))]
    );
    let jobs = t.app.get("/api/contexts/default/jobs").await;
    assert!(
        !jobs
            .as_array()
            .unwrap()
            .iter()
            .any(|job| job["id"].as_str().unwrap().starts_with("merge-")),
        "{jobs}"
    );
    assert_eq!(t.comparisons().await, 0);
}

#[tokio::test]
async fn a_stack_partly_accepted_is_landing_its_accepted_revisions() {
    let mut t = Landing::start().await;
    t.add_github().await;
    t.accepted(&[10]).await;
    t.published(vec![landed(11)]).await;
    t.landings(json!({
        "D10": [landing(7, "LANDED")],
        "D11": [landing(7, "LANDED")],
    }))
    .await;
    t.job_in(
        7,
        "LANDED",
        Some(&[10, 11]),
        "firefox-autoland",
        Some(COMMIT),
    )
    .await;

    // As without the landed revision.
    let job = only_job(&*t.source("mine")).await;
    assert_eq!(job.id, "7");
    assert_eq!(job.name, "Landing: Change 10");
    assert_eq!(job.status, JobStatus::Complete);
    assert_eq!(job.references, [phab(10), bugzilla(10)]);
    assert_eq!(t.comparisons().await, 0);
}

#[tokio::test]
async fn hiding_a_landing_leaves_its_merge() {
    let mut t = Landing::start().await;
    t.add_github().await;
    t.nothing_else().await;
    t.landings(json!({ "D10": [landing(9, "LANDED")] })).await;
    t.job_in(9, "LANDED", Some(&[10]), "firefox-autoland", Some(COMMIT))
        .await;
    mock_compare(&t.github, COMMIT, comparison("ahead")).await;
    t.app.add_source("bugs", "default").await;
    let mut bug = common::item("bug-10", 1, None);
    bug.references = vec![bugzilla(10)];
    t.app
        .source("bugs")
        .set_items(vec![bug, common::item("other", 1, None)]);

    // My open revisions, changed between fetches.
    let mine = Answer::new(page(
        json!([revision(10, ME, ("accepted", "Accepted"), &[])]),
        None,
    ));
    Mock::given(path("/api/differential.revision.search"))
        .and(Params(Box::new(|p| {
            p["constraints"]["statuses"] == json!(MINE)
        })))
        .respond_with(mine.clone())
        .with_priority(1)
        .mount(&t.conduit)
        .await;

    // Landed while still accepted: a completed landing, which is hidden.
    let (status, body) = t
        .app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "phabricator",
                "name": "Phabricator",
                "contexts": ["default"],
                "config": t.config("mine"),
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let source = body["id"].as_str().unwrap().to_string();
    t.app.refresh("default").await;
    assert_eq!(last_error(&t.app).await, Value::Null);
    let jobs = t.app.get("/api/contexts/default/jobs").await;
    assert_eq!(jobs[0]["id"], "9", "{jobs}");
    assert_eq!(jobs[0]["name"], "Landing: Change 10");
    let (status, _) = t
        .app
        .request(Method::POST, &format!("/api/jobs/{source}/9/hide"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Closed: merging, which isn't hidden, and hides the bug.
    mine.set(page(json!([]), None));
    t.published(vec![landed(10)]).await;
    t.app.refresh("default").await;
    assert_eq!(last_error(&t.app).await, Value::Null);
    let jobs = t.app.get("/api/contexts/default/jobs").await;
    assert_eq!(jobs.as_array().unwrap().len(), 1, "{jobs}");
    assert_eq!(jobs[0]["id"], "merge-9");
    assert_eq!(jobs[0]["name"], "Merging: Change 10");
    assert_eq!(jobs[0]["status"], "in_progress");
    assert_eq!(
        t.app.ids("/api/contexts/default/items").await,
        ["bugs/other"]
    );
}

#[tokio::test]
async fn patches_to_review_dont_follow_landings() {
    let mut t = Landing::start().await;
    t.add_github().await;
    t.accepted(&[]).await;
    t.published(vec![landed(20)]).await;

    assert_eq!(fetch_all(&*t.source("review")).await, (vec![], vec![]));
    assert_eq!(t.comparisons().await, 0);
    let requests = t.conduit.received_requests().await.unwrap();
    assert!(
        !requests
            .iter()
            .any(|r| params(r)["constraints"]["statuses"] == json!(["published"]))
    );
    assert!(t.lando_asked().await.is_empty());
}

#[tokio::test]
async fn github_failures_fail_fetches() {
    // Each of: an error, not JSON, an unknown status, and a bad token.
    for (response, unauthorized) in [
        (ResponseTemplate::new(500), false),
        (ResponseTemplate::new(200).set_body_string("<html>"), false),
        (comparison("sideways"), false),
        (
            ResponseTemplate::new(401).set_body_json(json!({ "message": "Bad credentials" })),
            true,
        ),
    ] {
        let mut t = Landing::start().await;
        t.add_github().await;
        t.accepted(&[]).await;
        t.published(vec![landed(20)]).await;
        t.landings(json!({ "D20": [landing(9, "LANDED")] })).await;
        t.job_in(9, "LANDED", Some(&[20]), "firefox-autoland", Some(COMMIT))
            .await;
        mock_compare(&t.github, COMMIT, response).await;
        let error = t.source("mine").fetch().await.unwrap_err().to_string();
        let github = t.github_account.as_deref().unwrap();
        if unauthorized {
            assert_eq!(error, "GitHub account alice needs reconnecting in settings");
            assert!(t.accounts.is_revoked(github));
        } else {
            assert!(error.contains("GitHub"), "{error}");
            assert!(!t.accounts.is_revoked(github));
        }
        assert!(!t.accounts.is_revoked(&t.account));
    }
}

/// `revision` in a stack of the revisions D`ids`, each on top of the last.
fn stacked(mut revision: Value, ids: &[u64]) -> Value {
    let phid = |id: &u64| format!("PHID-DREV-{id}");
    let mut graph = json!({ phid(&ids[0]): [] });
    for pair in ids.windows(2) {
        graph[phid(&pair[1])] = json!([phid(&pair[0])]);
    }
    revision["fields"]["stackGraph"] = graph;
    revision
}

const DRAFT: (&str, &str) = ("draft", "Draft");
const NEEDS_REVISION: (&str, &str) = ("needs-revision", "Needs Revision");

#[tokio::test]
async fn patches_in_a_stack_are_one_row_whatever_their_bugs() {
    let t = Landing::start().await;
    let draft = |id| revision(id, ME, DRAFT, &[]);
    let mut empty = draft(32);
    empty["fields"]["stackGraph"] = json!([]);
    t.mine(vec![
        // D11, between them, isn't listed.
        stacked(draft(10), &[10, 11, 12]),
        stacked(draft(12), &[10, 11, 12]),
        stacked(draft(20), &[20, 21]),
        stacked(draft(21), &[20, 21]),
        // On its own, without the field, and with an empty one.
        stacked(draft(30), &[30]),
        draft(31),
        empty,
    ])
    .await;

    let entries = t.source("mine").fetch().await.unwrap();
    let references: Vec<Vec<Reference>> = entries
        .into_iter()
        .map(|entry| match entry {
            SourceEntry::Item(item) => item.references,
            entry => panic!("not an item: {entry:?}"),
        })
        .collect();
    let in_stack = |id: u64, lowest| vec![phab(id), bugzilla(id), phab_stack(lowest)];
    let alone = |id: u64| vec![phab(id), bugzilla(id)];
    assert_eq!(
        references,
        [
            in_stack(10, "PHID-DREV-10"),
            in_stack(12, "PHID-DREV-10"),
            in_stack(20, "PHID-DREV-20"),
            in_stack(21, "PHID-DREV-20"),
            alone(30),
            alone(31),
            alone(32),
        ]
    );

    t.show(&["mine"]).await;
    assert_eq!(
        t.rows().await,
        [
            vec!["D10", "D12"],
            vec!["D20", "D21"],
            vec!["D30"],
            vec!["D31"],
            vec!["D32"]
        ]
    );
}

#[tokio::test]
async fn a_stack_over_both_lists_is_one_row() {
    let t = Landing::start().await;
    let review = revision(
        11,
        ALICE,
        ("needs-review", "Needs Review"),
        &[(ME, "added")],
    );
    Mock::given(path("/api/differential.revision.search"))
        .and(Params(Box::new(|p| {
            p["constraints"]["reviewerPHIDs"] == json!([ME])
        })))
        .respond_with(page(json!([stacked(review, &[10, 11])]), None))
        .with_priority(1)
        .mount(&t.conduit)
        .await;
    Mock::given(path("/api/user.search"))
        .respond_with(page(
            json!([{ "phid": ALICE, "fields": { "username": "alice" } }]),
            None,
        ))
        .mount(&t.conduit)
        .await;
    t.mine(vec![stacked(revision(10, ME, DRAFT, &[]), &[10, 11])])
        .await;

    t.show(&["review", "mine"]).await;
    assert_eq!(t.rows().await, [["D10", "D11"]]);
}

#[tokio::test]
async fn a_landed_patch_merging_leaves_the_rest_of_its_stack_listed() {
    // D10 landed; D11 needs revision and D12 failed to land.
    let mut t = Landing::start().await;
    t.add_github().await;
    let stack = [10, 11, 12];
    t.mine(vec![
        stacked(revision(11, ME, NEEDS_REVISION, &[]), &stack),
        stacked(revision(12, ME, ("accepted", "Accepted"), &[]), &stack),
    ])
    .await;
    t.published(vec![stacked(landed(10), &stack)]).await;
    t.landings(json!({ "D10": [landing(9, "LANDED")], "D12": [landing(10, "FAILED")] }))
        .await;
    t.job_in(9, "LANDED", Some(&[10]), "firefox-autoland", Some(COMMIT))
        .await;
    t.job(10, "FAILED", Some(&[12])).await;
    mock_compare(&t.github, COMMIT, comparison("ahead")).await;

    // None of the jobs refers to the stack.
    let (_, jobs) = fetch_all(&*t.source("mine")).await;
    let jobs: Vec<_> = jobs
        .into_iter()
        .map(|job| (job.name, job.status, job.references))
        .collect();
    let job = |name: &str, status, id: u64| (name.into(), status, vec![phab(id), bugzilla(id)]);
    assert_eq!(
        jobs,
        [
            job("Review: Change 11", JobStatus::Failed, 11),
            job("Review: Change 12", JobStatus::Complete, 12),
            job("Merging: Change 10", JobStatus::InProgress, 10),
            job("Landing: Change 12", JobStatus::Failed, 12),
        ]
    );

    t.show(&["mine"]).await;
    assert_eq!(t.rows().await, [["D11", "D12"]]);
}

#[tokio::test]
async fn a_review_in_progress_hides_the_whole_stack() {
    let t = Landing::start().await;
    t.mine(vec![
        stacked(
            revision(10, ME, ("needs-review", "Needs Review"), &[]),
            &[10, 11],
        ),
        stacked(revision(11, ME, NEEDS_REVISION, &[]), &[10, 11]),
        revision(20, ME, DRAFT, &[]),
    ])
    .await;

    t.show(&["mine"]).await;
    assert_eq!(t.rows().await, [["D20"]]);
}
