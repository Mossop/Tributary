//! Bugzilla accounts and the Bugzilla source, against a mocked Bugzilla.

mod common;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use wiremock::matchers::{header, method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

use common::{TestApp, start};
use tributary::accounts;

const ME: &str = "me@example.com";
const KEY: &str = "the-api-key";

async fn mock_whoami(bugzilla: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/rest/whoami"))
        .and(header("x-bugzilla-api-key", KEY))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 42,
            "name": ME,
            "real_name": "Me",
            "nick": "me",
        })))
        .mount(bugzilla)
        .await;
}

fn invalid_key() -> ResponseTemplate {
    // As BMO sends it, with `error` as a number.
    ResponseTemplate::new(400).set_body_json(json!({
        "code": 306,
        "error": 1,
        "message": "The API key you specified is invalid.",
    }))
}

async fn add_account(app: &TestApp, bugzilla: &MockServer, key: &str) -> (StatusCode, Value) {
    app.request(
        Method::POST,
        "/api/accounts/bugzilla",
        Some(json!({ "token": key, "api_url": bugzilla.uri() })),
    )
    .await
}

async fn add_source(app: &TestApp, bugzilla: &MockServer, show: &str) {
    mock_whoami(bugzilla).await;
    let (status, account) = add_account(app, bugzilla, KEY).await;
    assert_eq!(status, StatusCode::CREATED, "{account}");
    let (status, body) = app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "bugzilla",
                "name": "Bugs",
                "contexts": ["default"],
                "config": { "account": account["id"], "show": show },
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

fn bug(id: u64, flags: Value) -> Value {
    json!({
        "id": id,
        "summary": format!("Bug summary {id}"),
        "status": "NEW",
        "product": "Firefox",
        "component": "General",
        "last_change_time": format!("2026-01-{:02}T00:00:00Z", id % 28 + 1),
        "flags": flags,
    })
}

fn flag(name: &str, status: &str, requestee: &str, setter: &str, date: &str) -> Value {
    json!({
        "id": 1,
        "name": name,
        "type_id": 800,
        "status": status,
        "setter": setter,
        "requestee": requestee,
        "creation_date": date,
        "modification_date": date,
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

/// Mocks the empty page that ends a search whose `f1` is `field`, after
/// `offset` bugs.
async fn mock_end(bugzilla: &MockServer, field: &str, offset: usize) {
    Mock::given(path("/rest/bug"))
        .and(query_param("f1", field))
        .and(query_param("offset", offset.to_string()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "bugs": [] })))
        .mount(bugzilla)
        .await;
}

/// Mocks a bug's attachments, as BMO sends them: `[]` for none.
async fn mock_attachments(bugzilla: &MockServer, bug: u64, attachments: Value) {
    Mock::given(path(format!("/rest/bug/{bug}/attachment")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "bugs": { bug.to_string(): attachments },
            "attachments": {},
        })))
        .mount(bugzilla)
        .await;
}

/// The searches' offsets, in order.
async fn offsets(bugzilla: &MockServer) -> Vec<String> {
    bugzilla
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == "/rest/bug")
        .filter_map(|r| {
            r.url
                .query_pairs()
                .find(|(k, _)| k == "offset")
                .map(|(_, v)| v.into_owned())
        })
        .collect()
}

#[tokio::test]
async fn adds_accounts_from_api_keys() {
    let bugzilla = MockServer::start().await;
    let app = start().await;
    mock_whoami(&bugzilla).await;

    let (status, body) = add_account(&app, &bugzilla, &format!(" {KEY} ")).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["provider"], "bugzilla");
    assert_eq!(body["name"], ME);
    assert_eq!(body["api_url"], bugzilla.uri());

    let (_, again) = add_account(&app, &bugzilla, KEY).await;
    assert_eq!(again["id"], body["id"]);
    assert_eq!(app.get("/api/accounts").await.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn rejects_bad_api_keys() {
    let bugzilla = MockServer::start().await;
    let app = start().await;
    Mock::given(path("/rest/whoami"))
        .respond_with(invalid_key())
        .mount(&bugzilla)
        .await;
    let (status, body) = add_account(&app, &bugzilla, "wrong").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Bugzilla didn't accept the API key");
}

#[tokio::test]
async fn refuses_plain_http_api_urls_except_to_this_machine() {
    let bugzilla = MockServer::start().await;
    let app = start().await;
    mock_whoami(&bugzilla).await;

    let (status, body) = app
        .request(
            Method::POST,
            "/api/accounts/bugzilla",
            Some(json!({ "token": KEY, "api_url": "http://example.com" })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"],
        "The API URL `http://example.com` must be an https URL; http is only allowed to this \
         machine (localhost, 127.0.0.1 or [::1])"
    );
    assert_eq!(app.get("/api/accounts").await, json!([]));

    // The mock server is on 127.0.0.1, over http.
    assert!(bugzilla.uri().starts_with("http://127.0.0.1:"));
    let (status, body) = add_account(&app, &bugzilla, KEY).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

#[tokio::test]
async fn accounts_stored_with_plain_http_api_urls_fail_without_sending_the_key() {
    let app = start().await;
    // As an account added before http was refused would be.
    let account = accounts::save_account(
        &app.pool,
        &accounts::NewAccount {
            provider: "bugzilla",
            subject: "http://bugzilla.example.com#42",
            name: ME,
            secret: KEY,
            scopes: "",
            api_url: Some("http://bugzilla.example.com"),
            workspace_id: None,
        },
    )
    .await
    .unwrap();
    let (status, body) = app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "bugzilla",
                "name": "Bugs",
                "contexts": ["default"],
                "config": { "account": account, "show": "assigned" },
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    app.refresh("default").await;
    // Refused before any request: one would fail to resolve the host.
    assert_eq!(
        last_error(&app).await,
        "The API URL `http://bugzilla.example.com` must be an https URL; http is only allowed \
         to this machine (localhost, 127.0.0.1 or [::1])"
    );
}

/// Answers `/rest/whoami` on `bugzilla` with a redirect to `to`.
async fn mock_redirect(bugzilla: &MockServer, status: u16, to: &str) {
    Mock::given(path("/rest/whoami"))
        .respond_with(ResponseTemplate::new(status).insert_header("location", to))
        .mount(bugzilla)
        .await;
}

#[tokio::test]
async fn refuses_redirects_to_another_site() {
    for status in [302, 307] {
        let bugzilla = MockServer::start().await;
        let elsewhere = MockServer::start().await;
        let app = start().await;
        mock_redirect(
            &bugzilla,
            status,
            &format!("{}/rest/whoami", elsewhere.uri()),
        )
        .await;
        Mock::given(path("/rest/whoami"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&elsewhere)
            .await;

        let (code, body) = add_account(&app, &bugzilla, KEY).await;
        assert_eq!(code, StatusCode::BAD_GATEWAY, "{status}: {body}");
        assert_eq!(
            body["error"],
            format!(
                "Couldn't check the API key: refused a redirect to another site ({}), so as \
                 not to send it the credential",
                elsewhere.uri()
            )
        );
        assert_eq!(app.get("/api/accounts").await, json!([]));
    }
}

#[tokio::test]
async fn sources_refuse_redirects_to_another_site() {
    let bugzilla = MockServer::start().await;
    let elsewhere = MockServer::start().await;
    let app = start().await;
    Mock::given(path("/rest/whoami"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": 42, "name": ME })))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&bugzilla)
        .await;
    mock_redirect(&bugzilla, 307, &format!("{}/rest/whoami", elsewhere.uri())).await;
    Mock::given(path("/rest/whoami"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&elsewhere)
        .await;

    let (_, account) = add_account(&app, &bugzilla, KEY).await;
    app.request(
        Method::POST,
        "/api/sources",
        Some(json!({
            "type": "bugzilla",
            "name": "Bugs",
            "contexts": ["default"],
            "config": { "account": account["id"], "show": "assigned" },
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
    let bugzilla = MockServer::start().await;
    let app = start().await;
    mock_redirect(&bugzilla, 301, "/bmo/rest/whoami").await;
    Mock::given(path("/bmo/rest/whoami"))
        .and(header("x-bugzilla-api-key", KEY))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": 42, "name": ME })))
        .expect(1)
        .mount(&bugzilla)
        .await;

    let (status, body) = add_account(&app, &bugzilla, KEY).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["name"], ME);
}

#[tokio::test]
async fn lists_open_bugs_assigned_to_me_across_pages() {
    let bugzilla = MockServer::start().await;
    let app = start().await;
    let first_page: Vec<Value> = (1..=500).map(|id| bug(id, json!([]))).collect();
    Mock::given(path("/rest/bug"))
        .and(header("x-bugzilla-api-key", KEY))
        .and(query_param("f1", "assigned_to"))
        .and(query_param("o1", "equals"))
        .and(query_param("v1", ME))
        .and(query_param("status", "__open__"))
        .and(query_param("order", "bug_id"))
        .and(query_param("limit", "500"))
        .and(query_param("offset", "0"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "bugs": first_page })))
        .mount(&bugzilla)
        .await;
    Mock::given(path("/rest/bug"))
        .and(query_param("f1", "assigned_to"))
        .and(query_param("offset", "500"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "bugs": [bug(501, json!([]))] })),
        )
        .mount(&bugzilla)
        .await;
    mock_end(&bugzilla, "assigned_to", 501).await;

    add_source(&app, &bugzilla, "assigned").await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    let items = app.items("default").await;
    assert_eq!(items.as_array().unwrap().len(), 501);
    let item = items
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "501")
        .unwrap();
    assert_eq!(item["kind"], "issue");
    assert_eq!(item["title"], "Bug summary 501");
    assert_eq!(
        item["url"],
        format!("{}/show_bug.cgi?id=501", bugzilla.uri())
    );
    assert_eq!(item["description"], "Bug 501 · Firefox :: General · NEW");
    assert_eq!(
        app.context("501").await.as_deref(),
        Some(
            "The user is assigned to work on bug 501 \"Bug summary 501\" \
             (Firefox :: General, NEW)."
        )
    );
    assert_eq!(
        item["references"],
        json!([{
            "source": "bugzilla",
            "id": "501",
            "name": "Bug 501",
            "url": "https://bugzilla.mozilla.org/show_bug.cgi?id=501",
            "icon": tributary::sources::bugzilla::ICON,
            "label": null,
        }])
    );
    assert_eq!(
        app.get("/api/sources").await[0]["icon"],
        "https://bugzilla.mozilla.org/favicon.ico"
    );
}

#[tokio::test]
async fn follows_pages_shorter_than_asked_for() {
    let bugzilla = MockServer::start().await;
    let app = start().await;
    // The instance gives fewer than the 500 asked for, with more to come.
    Mock::given(path("/rest/bug"))
        .and(query_param("f1", "assigned_to"))
        .and(query_param("offset", "0"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "bugs": [
            bug(1, json!([])),
            bug(2, json!([])),
        ]})))
        .mount(&bugzilla)
        .await;
    Mock::given(path("/rest/bug"))
        .and(query_param("f1", "assigned_to"))
        .and(query_param("offset", "2"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "bugs": [bug(3, json!([]))] })),
        )
        .mount(&bugzilla)
        .await;
    mock_end(&bugzilla, "assigned_to", 3).await;

    add_source(&app, &bugzilla, "assigned").await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    assert_eq!(assigned_ids(&app).await, ["1", "2", "3"]);
    // The empty page ends each fetch's search.
    let offsets = offsets(&bugzilla).await;
    assert!(!offsets.is_empty());
    for search in offsets.chunks(3) {
        assert_eq!(search, ["0", "2", "3"]);
    }
}

#[tokio::test]
async fn fails_when_a_search_matches_more_than_2500_bugs() {
    let bugzilla = MockServer::start().await;
    let app = start().await;
    Mock::given(path("/rest/bug"))
        .and(query_param("offset", "0"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "bugs": [bug(1, json!([]))] })),
        )
        .mount(&bugzilla)
        .await;
    mock_end(&bugzilla, "assigned_to", 1).await;
    add_source(&app, &bugzilla, "assigned").await;
    app.refresh("default").await;
    assert_eq!(assigned_ids(&app).await, ["1"]);

    // Every page is full.
    bugzilla.reset().await;
    mock_whoami(&bugzilla).await;
    let full: Vec<Value> = (1..=500).map(|id| bug(id, json!([]))).collect();
    Mock::given(path("/rest/bug"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "bugs": full })))
        .mount(&bugzilla)
        .await;
    app.refresh("default").await;
    assert_eq!(
        last_error(&app).await,
        "the Bugzilla search matches more than 2500 bugs"
    );
    assert_eq!(
        offsets(&bugzilla).await,
        ["0", "500", "1000", "1500", "2000", "2500"]
    );
    // What was stored is kept.
    assert_eq!(assigned_ids(&app).await, ["1"]);
}

/// Mocks assigned bugs with Phabricator revisions: 1 has D11; 2 has D21,
/// abandoned; 3 has D31; 4 has a plain attachment; 5 has none; 6 has D60,
/// abandoned, and D61.
async fn mock_bugs_with_revisions(bugzilla: &MockServer) {
    let with = |id, attachments: Value| {
        let mut bug = bug(id, json!([]));
        bug["attachments"] = attachments;
        bug
    };
    let revision = |id: u64, obsolete: u8| {
        json!({
            "content_type": "text/x-phabricator-request",
            "file_name": format!("phabricator-D{id}-url.txt"),
            "is_obsolete": obsolete,
        })
    };
    let bugs = json!([
        with(1, json!([revision(11, 0)])),
        with(2, json!([revision(21, 1)])),
        with(3, json!([revision(31, 0)])),
        with(
            4,
            json!([{ "content_type": "text/plain", "file_name": "log.txt", "is_obsolete": 0 }]),
        ),
        with(5, json!([])),
        with(6, json!([revision(60, 1), revision(61, 0)])),
    ]);
    Mock::given(path("/rest/bug"))
        .and(query_param("f1", "assigned_to"))
        .and(query_param("offset", "0"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "bugs": bugs })))
        .mount(bugzilla)
        .await;
    mock_end(bugzilla, "assigned_to", 6).await;
}

async fn assigned_ids(app: &TestApp) -> Vec<String> {
    let mut ids: Vec<_> = items(app).await.into_iter().map(|(id, _)| id).collect();
    ids.sort();
    ids
}

/// The `params` JSON of a Conduit call.
fn conduit_params(request: &wiremock::Request) -> Value {
    let body = String::from_utf8_lossy(&request.body);
    let url = reqwest::Url::parse(&format!("http://local/?{body}")).unwrap();
    let params = url
        .query_pairs()
        .find(|(k, _)| k == "params")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default();
    serde_json::from_str(&params).unwrap_or_default()
}

fn conduit_ok(result: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "result": result,
        "error_code": null,
        "error_info": null,
    }))
}

#[tokio::test]
async fn leaves_out_assigned_bugs_with_my_phabricator_patches() {
    let bugzilla = MockServer::start().await;
    let conduit = MockServer::start().await;
    let app = start().await;
    mock_bugs_with_revisions(&bugzilla).await;
    Mock::given(path("/api/user.whoami"))
        .respond_with(conduit_ok(
            json!({ "phid": "PHID-USER-me", "userName": "me" }),
        ))
        .mount(&conduit)
        .await;
    // Phabricator, not Bugzilla, knows who the author is now.
    let revision = |id: u64, value: &str, name: &str, closed: bool| {
        json!({
            "id": id,
            "fields": {
                "title": "A patch",
                "uri": format!("https://phabricator.example.com/D{id}"),
                "authorPHID": "PHID-USER-me",
                "status": { "value": value, "name": name, "closed": closed },
                "dateModified": 0,
            },
        })
    };
    // D11 has landed and D31 was abandoned with their bugs still open, and
    // only D61 is in flight.
    Mock::given(path("/api/differential.revision.search"))
        .respond_with(conduit_ok(json!({
            "data": [
                revision(11, "published", "Closed", true),
                revision(31, "abandoned", "Abandoned", true),
                revision(61, "needs-review", "Needs Review", false),
            ],
            "cursor": { "after": null },
        })))
        .mount(&conduit)
        .await;

    mock_whoami(&bugzilla).await;
    let (_, account) = add_account(&app, &bugzilla, KEY).await;
    let (status, phabricator) = app
        .request(
            Method::POST,
            "/api/accounts/phabricator",
            Some(json!({ "token": "api-token", "api_url": format!("{}/api", conduit.uri()) })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{phabricator}");
    let (status, body) = app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "bugzilla",
                "name": "Bugs",
                "contexts": ["default"],
                "config": {
                    "account": account["id"],
                    "show": "assigned",
                    "patches_account": phabricator["id"],
                },
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    assert_eq!(assigned_ids(&app).await, ["1", "2", "3", "4", "5"]);

    // Each fetch searches the revisions that aren't abandoned for mine.
    let searches: Vec<Value> = conduit
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == "/api/differential.revision.search")
        .map(|r| conduit_params(r)["constraints"].clone())
        .collect();
    assert!(!searches.is_empty());
    for constraints in searches {
        assert_eq!(
            constraints,
            json!({ "ids": [11, 31, 61], "authorPHIDs": ["PHID-USER-me"] })
        );
    }
}

#[tokio::test]
async fn lists_assigned_bugs_with_patches_without_a_phabricator_account() {
    let bugzilla = MockServer::start().await;
    let app = start().await;
    mock_bugs_with_revisions(&bugzilla).await;

    add_source(&app, &bugzilla, "assigned").await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    assert_eq!(assigned_ids(&app).await, ["1", "2", "3", "4", "5", "6"]);
}

#[tokio::test]
async fn lists_bugs_with_a_flag_requested_of_me() {
    let bugzilla = MockServer::start().await;
    let app = start().await;
    Mock::given(path("/rest/bug"))
        .and(query_param("f1", "requestees.login_name"))
        .and(query_param("v1", ME))
        .and(query_param("f2", "flagtypes.name"))
        .and(query_param("v2", "needinfo?"))
        .and(query_param("offset", "0"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "bugs": [
            // Needinfo of me.
            bug(1, json!([flag("needinfo", "?", ME, "alice@example.com", "2026-02-03T00:00:00Z")])),
            // Needinfo of someone else; something else of me.
            bug(2, json!([
                flag("needinfo", "?", "bob@example.com", "alice@example.com", "2026-02-03T00:00:00Z"),
                flag("review", "?", ME, "alice@example.com", "2026-02-03T00:00:00Z"),
            ])),
            // Needinfo of me on an attachment.
            bug(3, json!([])),
            // Only on an obsolete attachment.
            bug(4, json!([])),
        ]})))
        .mount(&bugzilla)
        .await;
    mock_end(&bugzilla, "requestees.login_name", 4).await;
    let attachments = |bug: u64, obsolete: bool| {
        let flags = json!([flag(
            "needinfo",
            "?",
            ME,
            "carol@example.com",
            "2026-02-05T00:00:00Z"
        )]);
        ResponseTemplate::new(200).set_body_json(json!({
            "bugs": { bug.to_string(): [{ "id": 10, "is_obsolete": i32::from(obsolete), "flags": flags }] },
            "attachments": {},
        }))
    };
    for (bug, obsolete) in [(2, false), (3, false), (4, true)] {
        let response = if bug == 2 {
            // Bug 2's attachments have nothing for me.
            ResponseTemplate::new(200)
                .set_body_json(json!({ "bugs": { "2": [] }, "attachments": {} }))
        } else {
            attachments(bug, obsolete)
        };
        Mock::given(path(format!("/rest/bug/{bug}/attachment")))
            .respond_with(response)
            .mount(&bugzilla)
            .await;
    }
    mock_attachments(&bugzilla, 1, json!([])).await;

    add_source(&app, &bugzilla, "request:needinfo").await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    assert_eq!(
        items(&app).await,
        // Most recently asked first.
        [
            (
                "3".to_string(),
                json!("Bug 3 · needinfo? from carol@example.com (attachment)")
            ),
            (
                "1".to_string(),
                json!("Bug 1 · needinfo? from alice@example.com")
            ),
        ]
    );
    // When I was asked, not when the bug last changed.
    let items = app.items("default").await;
    assert_eq!(items[0]["modified"], "2026-02-05T00:00:00Z");
    assert_eq!(items[1]["modified"], "2026-02-03T00:00:00Z");
}

#[tokio::test]
async fn lists_bugs_with_any_flag_requested_of_me() {
    let bugzilla = MockServer::start().await;
    let app = start().await;
    Mock::given(path("/rest/bug"))
        .and(query_param("f1", "requestees.login_name"))
        .and(query_param_is_missing("f2"))
        .and(query_param("offset", "0"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "bugs": [
            bug(5, json!([
                flag("needinfo", "?", ME, "alice@example.com", "2026-02-03T00:00:00Z"),
                flag("qe-verify", "?", ME, "bob@example.com", "2026-02-04T00:00:00Z"),
                flag("review", "+", ME, "bob@example.com", "2026-02-04T00:00:00Z"),
            ])),
        ]})))
        .mount(&bugzilla)
        .await;
    mock_end(&bugzilla, "requestees.login_name", 1).await;
    mock_attachments(&bugzilla, 5, json!([])).await;

    add_source(&app, &bugzilla, "request:*").await;
    app.refresh("default").await;
    assert_eq!(
        items(&app).await,
        [(
            "5".to_string(),
            json!("Bug 5 · needinfo? from alice@example.com, qe-verify? from bob@example.com")
        )]
    );
    assert_eq!(
        app.context("5").await.as_deref(),
        Some(
            "The user has to answer a needinfo request from alice@example.com and \
             respond to a qe-verify request from bob@example.com on bug 5 \"Bug summary 5\"."
        )
    );
}

#[tokio::test]
async fn requests_for_review_ask_for_a_review() {
    let bugzilla = MockServer::start().await;
    let app = start().await;
    Mock::given(path("/rest/bug"))
        .and(query_param("f1", "requestees.login_name"))
        .and(query_param("offset", "0"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "bugs": [
            bug(6, json!([flag("review", "?", ME, "bob@example.com", "2026-02-04T00:00:00Z")])),
        ]})))
        .mount(&bugzilla)
        .await;
    mock_end(&bugzilla, "requestees.login_name", 1).await;
    mock_attachments(&bugzilla, 6, json!([])).await;

    add_source(&app, &bugzilla, "request:*").await;
    app.refresh("default").await;
    assert_eq!(
        app.context("6").await.as_deref(),
        Some(
            "The user has to review a patch, at bob@example.com's request \
             on bug 6 \"Bug summary 6\"."
        )
    );
}

#[tokio::test]
async fn lists_attachment_requests_alongside_the_bugs_own() {
    let bugzilla = MockServer::start().await;
    let app = start().await;
    Mock::given(path("/rest/bug"))
        .and(query_param("f1", "requestees.login_name"))
        .and(query_param("offset", "0"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "bugs": [
            bug(7, json!([flag("needinfo", "?", ME, "alice@example.com", "2026-02-09T09:00:00Z")])),
        ]})))
        .mount(&bugzilla)
        .await;
    mock_end(&bugzilla, "requestees.login_name", 1).await;
    // Requested on Friday, before the needinfo, and changed after it.
    let mut review = flag("review", "?", ME, "bob@example.com", "2026-02-06T09:00:00Z");
    review["modification_date"] = json!("2026-02-12T09:00:00Z");
    mock_attachments(
        &bugzilla,
        7,
        json!([{ "id": 10, "is_obsolete": 0, "flags": [review] }]),
    )
    .await;
    mock_whoami(&bugzilla).await;
    let (_, account) = add_account(&app, &bugzilla, KEY).await;
    let (status, body) = app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "bugzilla",
                "name": "Bugs",
                "contexts": ["default"],
                "config": { "account": account["id"], "show": "request:*" },
                "default_due": { "days": 2, "business_days": true, "from": "requested" },
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    assert_eq!(
        items(&app).await,
        [(
            "7".to_string(),
            json!(
                "Bug 7 · needinfo? from alice@example.com, review? from bob@example.com (attachment)"
            )
        )]
    );
    assert_eq!(
        app.context("7").await.as_deref(),
        Some(
            "The user has to answer a needinfo request from alice@example.com and \
             review a patch, at bob@example.com's request on bug 7 \"Bug summary 7\"."
        )
    );
    let items = app.items("default").await;
    // Last asked on the attachment.
    assert_eq!(items[0]["modified"], "2026-02-12T09:00:00Z");
    // Due from the oldest request, the attachment's: Friday + 2 business
    // days is Tuesday.
    assert_eq!(items[0]["due"], "2026-02-10");
}

#[tokio::test]
async fn fails_when_attachments_are_not_understood() {
    let bugzilla = MockServer::start().await;
    let app = start().await;
    let mock_search = |bugzilla| async move {
        Mock::given(path("/rest/bug"))
            .and(query_param("f1", "requestees.login_name"))
            .and(query_param("offset", "0"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "bugs": [
                bug(1, json!([flag("needinfo", "?", ME, "alice@example.com", "2026-02-03T00:00:00Z")])),
            ]})))
            .mount(bugzilla)
            .await;
        mock_end(bugzilla, "requestees.login_name", 1).await;
    };
    mock_search(&bugzilla).await;
    mock_attachments(&bugzilla, 1, json!([])).await;
    add_source(&app, &bugzilla, "request:*").await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    assert_eq!(assigned_ids(&app).await, ["1"]);

    for (response, error) in [
        // No list for the bug.
        (
            json!({ "bugs": {}, "attachments": {} }),
            "unexpected response from Bugzilla: no attachments for bug 1",
        ),
        // A flag without its fields.
        (
            json!({ "bugs": { "1": [{ "id": 10, "flags": [{ "name": "review" }] }] } }),
            "unexpected response from Bugzilla: bug 1's attachments: missing field `status`",
        ),
    ] {
        bugzilla.reset().await;
        mock_whoami(&bugzilla).await;
        mock_search(&bugzilla).await;
        Mock::given(path("/rest/bug/1/attachment"))
            .respond_with(ResponseTemplate::new(200).set_body_json(response))
            .mount(&bugzilla)
            .await;
        app.refresh("default").await;
        assert_eq!(last_error(&app).await, error);
        // What was stored is kept.
        assert_eq!(assigned_ids(&app).await, ["1"]);
    }
}

#[tokio::test]
async fn offers_flags_recently_requested_of_me() {
    let bugzilla = MockServer::start().await;
    let app = start().await;
    let options_for = |config: Value| {
        let app = &app;
        async move {
            app.request(
                Method::POST,
                "/api/source-types/bugzilla/fields/show/options",
                Some(json!({ "config": config })),
            )
            .await
        }
    };

    // Without an account.
    let (status, options) = options_for(json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        options,
        json!([
            { "value": "assigned", "label": "Bugs assigned to me" },
            { "value": "request:needinfo", "label": "Requests: needinfo" },
            { "value": "request:*", "label": "Requests: any flag" },
        ])
    );

    mock_whoami(&bugzilla).await;
    Mock::given(path(format!("/rest/review/flag_activity/requestee/{ME}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            { "type": { "name": "needinfo", "is_requesteeble": 1 } },
            { "type": { "name": "review", "is_requesteeble": true } },
            { "type": { "name": "review", "is_requesteeble": true } },
            { "type": { "name": "approval-mozilla-beta", "is_requesteeble": 1 } },
            { "type": { "name": "in-testsuite", "is_requesteeble": 0 } },
        ])))
        .mount(&bugzilla)
        .await;
    let (_, account) = add_account(&app, &bugzilla, KEY).await;
    let (_, options) = options_for(json!({ "account": account["id"] })).await;
    let values: Vec<&str> = options
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["value"].as_str().unwrap())
        .collect();
    assert_eq!(
        values,
        [
            "assigned",
            "request:needinfo",
            "request:approval-mozilla-beta",
            "request:review",
            "request:*",
        ]
    );
}

#[tokio::test]
async fn rejected_keys_need_reconnecting() {
    let bugzilla = MockServer::start().await;
    let app = start().await;
    Mock::given(path("/rest/whoami"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": 42, "name": ME })))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&bugzilla)
        .await;
    Mock::given(path("/rest/whoami"))
        .respond_with(invalid_key())
        .mount(&bugzilla)
        .await;

    let (_, account) = add_account(&app, &bugzilla, KEY).await;
    app.request(
        Method::POST,
        "/api/sources",
        Some(json!({
            "type": "bugzilla",
            "name": "Bugs",
            "contexts": ["default"],
            "config": { "account": account["id"], "show": "assigned" },
        })),
    )
    .await;
    app.refresh("default").await;
    assert_eq!(
        last_error(&app).await,
        format!("Bugzilla account {ME} needs reconnecting in settings")
    );
    assert_eq!(app.get("/api/accounts").await[0]["revoked"], true);
}

#[tokio::test]
async fn bugs_the_user_cant_see_dont_need_reconnecting() {
    let bugzilla = MockServer::start().await;
    let app = start().await;
    let mock_search = |bugzilla| async move {
        Mock::given(path("/rest/bug"))
            .and(query_param("f1", "requestees.login_name"))
            .and(query_param("offset", "0"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "bugs": [
                bug(1, json!([flag("needinfo", "?", ME, "alice@example.com", "2026-02-03T00:00:00Z")])),
            ]})))
            .mount(bugzilla)
            .await;
        mock_end(bugzilla, "requestees.login_name", 1).await;
    };
    mock_search(&bugzilla).await;
    // As BMO answers for a bug the user isn't allowed to see.
    Mock::given(path("/rest/bug/1/attachment"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({
            "code": 102,
            "error": true,
            "message": "You are not authorized to access bug 1.",
        })))
        .mount(&bugzilla)
        .await;
    add_source(&app, &bugzilla, "request:*").await;
    app.refresh("default").await;
    assert_eq!(
        last_error(&app).await,
        "Bugzilla returned 401 Unauthorized: You are not authorized to access bug 1."
    );
    assert_eq!(app.get("/api/accounts").await[0]["revoked"], false);

    // An invalid key on the same request still needs reconnecting.
    bugzilla.reset().await;
    mock_whoami(&bugzilla).await;
    mock_search(&bugzilla).await;
    Mock::given(path("/rest/bug/1/attachment"))
        .respond_with(invalid_key())
        .mount(&bugzilla)
        .await;
    app.refresh("default").await;
    assert_eq!(
        last_error(&app).await,
        format!("Bugzilla account {ME} needs reconnecting in settings")
    );
    assert_eq!(app.get("/api/accounts").await[0]["revoked"], true);
}

#[tokio::test]
async fn sources_need_something_to_show() {
    let bugzilla = MockServer::start().await;
    let app = start().await;
    mock_whoami(&bugzilla).await;
    let (_, account) = add_account(&app, &bugzilla, KEY).await;
    let (status, body) = app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "bugzilla",
                "name": "Bugs",
                "contexts": ["default"],
                "config": { "account": account["id"], "show": "request:" },
            })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Choose what to show");
}

#[tokio::test]
async fn requests_are_due_after_they_were_made() {
    let bugzilla = MockServer::start().await;
    let app = start().await;
    let mut asked = flag(
        "needinfo",
        "?",
        ME,
        "alice@example.com",
        "2026-02-06T09:00:00Z",
    );
    // Requested on Friday, changed later.
    asked["modification_date"] = json!("2026-02-10T09:00:00Z");
    Mock::given(path("/rest/bug"))
        .and(query_param("f1", "requestees.login_name"))
        .and(query_param("offset", "0"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "bugs": [bug(1, json!([asked]))] })),
        )
        .mount(&bugzilla)
        .await;
    mock_end(&bugzilla, "requestees.login_name", 1).await;
    mock_attachments(&bugzilla, 1, json!([])).await;
    mock_whoami(&bugzilla).await;
    let (_, account) = add_account(&app, &bugzilla, KEY).await;
    let (status, body) = app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "bugzilla",
                "name": "Bugs",
                "contexts": ["default"],
                "config": { "account": account["id"], "show": "request:needinfo" },
                "default_due": { "days": 2, "business_days": true, "from": "requested" },
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    app.refresh("default").await;
    let items = app.items("default").await;
    // Friday + 2 business days is Tuesday.
    assert_eq!(items[0]["due"], "2026-02-10");
}

#[tokio::test]
async fn bugs_can_be_due_after_they_were_created() {
    let bugzilla = MockServer::start().await;
    let app = start().await;
    let mut created = bug(1, json!([]));
    created["creation_time"] = json!("2026-02-03T12:00:00Z");
    Mock::given(path("/rest/bug"))
        .and(query_param("f1", "assigned_to"))
        .and(query_param(
            "include_fields",
            "id,summary,status,product,component,creation_time,last_change_time,\
             attachments.content_type,attachments.file_name,attachments.is_obsolete",
        ))
        .and(query_param("offset", "0"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "bugs": [created] })))
        .mount(&bugzilla)
        .await;
    mock_end(&bugzilla, "assigned_to", 1).await;
    mock_whoami(&bugzilla).await;
    let (_, account) = add_account(&app, &bugzilla, KEY).await;
    let (status, body) = app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "bugzilla",
                "name": "Bugs",
                "contexts": ["default"],
                "config": { "account": account["id"], "show": "assigned" },
                "default_due": { "days": 7, "business_days": false, "from": "created" },
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    app.refresh("default").await;
    let items = app.items("default").await;
    assert_eq!(items[0]["due"], "2026-02-10");
}
