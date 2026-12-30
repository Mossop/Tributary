//! Google accounts and the Google Tasks source, against a mocked Google.

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use reqwest::Url;
use serde_json::{Value, json};
use tower::ServiceExt;
use wiremock::matchers::{body_json, body_string_contains, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use common::{Answer, TestApp, start, start_with};
use tributary::{accounts, db};

const TASKS_SCOPE: &str = "https://www.googleapis.com/auth/tasks";
const GMAIL_SCOPE: &str = "https://www.googleapis.com/auth/gmail.modify";
const DRIVE_SCOPE: &str = "https://www.googleapis.com/auth/drive.metadata.readonly";
const DRIVE_FILES_SCOPE: &str = "https://www.googleapis.com/auth/drive.readonly";
const CALENDAR_SCOPES: &str = "https://www.googleapis.com/auth/calendar.calendarlist.readonly \
                               https://www.googleapis.com/auth/calendar.events";

async fn google_app(google: &MockServer) -> TestApp {
    google_app_at(google, Some("http://dash.test")).await
}

async fn google_app_at(google: &MockServer, public_url: Option<&str>) -> TestApp {
    let uri = google.uri();
    let public_url = public_url
        .map(|url| format!("public_url = \"{url}\""))
        .unwrap_or_default();
    start_with(
        &format!(
            r#"
            [polling]
            active = "1h"
            idle = "1h"

            [server]
            {public_url}

            [google]
            client_id = "client"
            client_secret = "shh"
            auth_url = "{uri}/auth"
            token_url = "{uri}/token"
            userinfo_url = "{uri}/userinfo"
            tasks_api_url = "{uri}/tasks/v1"
            gmail_api_url = "{uri}/gmail/v1"
            drive_api_url = "{uri}/drive/v3"
            "#
        ),
        db::connect_in_memory().await.unwrap(),
    )
    .await
}

/// Makes a GET request expecting a redirect, returning its location.
async fn redirect(app: &TestApp, uri: &str) -> String {
    redirect_with(app, uri, &[]).await
}

/// Like `redirect`, sending `headers`.
async fn redirect_with(app: &TestApp, uri: &str, headers: &[(&str, &str)]) -> String {
    let mut request = Request::get(uri);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = app
        .router
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER, "GET {uri}");
    response.headers()["location"].to_str().unwrap().to_string()
}

fn query(url: &str, key: &str) -> Option<String> {
    let url = Url::parse(url)
        .or_else(|_| Url::parse(&format!("http://local{url}")))
        .unwrap();
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

/// Mocks Google's side of connecting an account.
async fn mock_consent(google: &MockServer, scopes: &str) {
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains("grant_type=authorization_code"))
        .and(body_string_contains("code=the-code"))
        .and(body_string_contains("client_secret=shh"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "first-token",
            "expires_in": 3600,
            "refresh_token": "refresh-me",
            "scope": scopes,
        })))
        .mount(google)
        .await;
    Mock::given(method("GET"))
        .and(path("/userinfo"))
        .and(header("authorization", "Bearer first-token"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "sub": "123", "email": "me@example.com" })),
        )
        .mount(google)
        .await;
}

/// Connects an account through the OAuth flow, returning its id.
async fn connect(app: &TestApp, google: &MockServer) -> String {
    mock_consent(
        google,
        &format!("openid email {CALENDAR_SCOPES} {DRIVE_SCOPE} {DRIVE_FILES_SCOPE} {GMAIL_SCOPE} {TASKS_SCOPE}"),
    )
    .await;
    let consent = redirect(app, "/api/accounts/google/connect").await;
    let state = query(&consent, "state").unwrap();
    let back = redirect(
        app,
        &format!("/api/oauth/google/callback?code=the-code&state={state}"),
    )
    .await;
    // Back with the id of the account connected.
    let id = query(&back, "account").unwrap();
    assert_eq!(back, format!("/settings?account={id}"));
    let accounts = app.get("/api/accounts").await;
    assert_eq!(accounts[0]["id"], id);
    id
}

/// Mocks refreshing the access token to `access-token`.
async fn mock_refresh(google: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .and(body_string_contains("refresh_token=refresh-me"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "access-token",
            "expires_in": 3600,
        })))
        .mount(google)
        .await;
}

async fn mock_lists(google: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/tasks/v1/users/@me/lists"))
        .and(header("authorization", "Bearer access-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items": [
                { "id": "inbox", "title": "My Tasks" },
                { "id": "shop", "title": "Shopping" },
            ],
        })))
        .mount(google)
        .await;
}

fn task(id: &str, title: &str, updated: &str) -> Value {
    json!({
        "id": id,
        "title": title,
        "status": "needsAction",
        "updated": updated,
        "webViewLink": format!("https://tasks.google.com/task/{id}"),
    })
}

/// Two pages of tasks in `inbox` and one in `shop`. `inbox` only answers
/// requests that include tasks assigned from Docs and Chat.
async fn mock_tasks(google: &MockServer) {
    let tasks = |list: &str| path(format!("/tasks/v1/lists/{list}/tasks"));
    Mock::given(method("GET"))
        .and(tasks("inbox"))
        .and(query_param("showCompleted", "false"))
        .and(query_param("showAssigned", "true"))
        .and(query_param("pageToken", "page-2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items": [task("t2", "Second", "2026-01-02T00:00:00Z")],
        })))
        .with_priority(1)
        .mount(google)
        .await;
    Mock::given(method("GET"))
        .and(tasks("inbox"))
        .and(query_param("showCompleted", "false"))
        .and(query_param("showAssigned", "true"))
        .and(header("authorization", "Bearer access-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items": [{
                "id": "dDE",
                "title": "First",
                "notes": "Some notes",
                "status": "needsAction",
                "deadline": { "date": { "year": 2026, "month": 2, "day": 1 } },
                "updated": "2026-01-01T00:00:00Z",
            }],
            "nextPageToken": "page-2",
        })))
        .mount(google)
        .await;
    Mock::given(method("GET"))
        .and(tasks("shop"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items": [task("t3", "Milk", "2026-01-03T00:00:00Z")],
        })))
        .mount(google)
        .await;
}

async fn add_tasks_source(app: &TestApp, account: &str, list: &str) -> (StatusCode, Value) {
    app.request(
        Method::POST,
        "/api/sources",
        Some(json!({
            "type": "google-tasks",
            "name": "Tasks",
            "contexts": ["default"],
            "config": { "account": account, "list": list },
        })),
    )
    .await
}

#[tokio::test]
async fn connect_redirects_to_google() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let consent = redirect(&app, "/api/accounts/google/connect").await;
    assert!(consent.starts_with(&format!("{}/auth?", google.uri())));
    assert_eq!(query(&consent, "client_id").as_deref(), Some("client"));
    assert_eq!(
        query(&consent, "redirect_uri").as_deref(),
        Some("http://dash.test/api/oauth/google/callback")
    );
    assert_eq!(
        query(&consent, "scope").as_deref(),
        Some(
            format!("openid email {CALENDAR_SCOPES} {DRIVE_SCOPE} {DRIVE_FILES_SCOPE} {GMAIL_SCOPE} {TASKS_SCOPE}")
                .as_str()
        )
    );
    assert!(query(&consent, "state").is_some());
}

#[tokio::test]
async fn connect_redirects_back_to_the_requested_origin() {
    let google = MockServer::start().await;
    let app = google_app_at(&google, None).await;

    let consent = redirect_with(
        &app,
        "/api/accounts/google/connect",
        &[("host", "localhost:8080")],
    )
    .await;
    assert_eq!(
        query(&consent, "redirect_uri").as_deref(),
        Some("http://localhost:8080/api/oauth/google/callback")
    );

    // Behind a reverse proxy, and exchanging the code with the same URI.
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains(
            "redirect_uri=https%3A%2F%2Fdash.example%2Fapi%2Foauth%2Fgoogle%2Fcallback",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "first-token",
            "expires_in": 3600,
            "refresh_token": "refresh-me",
            "scope": "openid email",
        })))
        .with_priority(1)
        .expect(1)
        .mount(&google)
        .await;
    mock_consent(&google, "openid email").await;
    let consent = redirect_with(
        &app,
        "/api/accounts/google/connect",
        &[
            ("host", "127.0.0.1:8081"),
            ("x-forwarded-host", "dash.example"),
            ("x-forwarded-proto", "https"),
        ],
    )
    .await;
    assert_eq!(
        query(&consent, "redirect_uri").as_deref(),
        Some("https://dash.example/api/oauth/google/callback")
    );
    let state = query(&consent, "state").unwrap();
    let back = redirect(
        &app,
        &format!("/api/oauth/google/callback?code=the-code&state={state}"),
    )
    .await;
    assert!(back.starts_with("/settings?account="));
}

#[tokio::test]
async fn connect_explains_missing_configuration() {
    let app = start().await;
    let back = redirect(&app, "/api/accounts/google/connect").await;
    assert!(
        query(&back, "error")
            .unwrap()
            .contains("Google isn't configured")
    );
    let providers = app.get("/api/account-providers").await;
    let google = &providers[1];
    assert_eq!(
        google,
        &json!({
            "id": "google",
            "name": "Google",
            "icon": "https://www.gstatic.com/images/branding/googleg/1x/googleg_standard_color_48dp.png",
            "connect": "oauth",
            "configured": false,
        })
    );
}

#[tokio::test]
async fn connects_and_reconnects_accounts() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;

    // Secrets and internal details aren't exposed.
    assert_eq!(
        app.get("/api/accounts").await,
        json!([{
            "id": id,
            "provider": "google",
            "name": "me@example.com",
            "api_url": null,
            "workspace_id": null,
            "missing_scopes": false,
            "revoked": false,
        }])
    );

    // Connecting the same Google account again updates it.
    assert_eq!(connect(&app, &google).await, id);
    assert_eq!(app.get("/api/accounts").await.as_array().unwrap().len(), 1);
}

/// Mocks Google's side of signing in as other@example.com with the code
/// `other-code`.
async fn mock_other_consent(google: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains("code=other-code"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "other-token",
            "expires_in": 3600,
            "refresh_token": "refresh-other",
            "scope": format!("openid email {CALENDAR_SCOPES} {DRIVE_SCOPE} {DRIVE_FILES_SCOPE} {GMAIL_SCOPE} {TASKS_SCOPE}"),
        })))
        .mount(google)
        .await;
    Mock::given(method("GET"))
        .and(path("/userinfo"))
        .and(header("authorization", "Bearer other-token"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "sub": "456", "email": "other@example.com" })),
        )
        .mount(google)
        .await;
}

/// Reconnects `account`, coming back from Google with `code`, returning
/// where the browser is sent back to.
async fn reconnect(app: &TestApp, account: &str, code: &str) -> String {
    let consent = redirect(
        app,
        &format!("/api/accounts/google/connect?account={account}"),
    )
    .await;
    let state = query(&consent, "state").unwrap();
    redirect(
        app,
        &format!("/api/oauth/google/callback?code={code}&state={state}"),
    )
    .await
}

async fn stored_secret(app: &TestApp, id: &str) -> String {
    sqlx::query_scalar("SELECT secret FROM accounts WHERE id = ?1")
        .bind(id)
        .fetch_one(&app.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn reconnecting_as_another_account_changes_nothing() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_other_consent(&google).await;
    app.workspace.accounts.mark_revoked(&id);

    let back = reconnect(&app, &id, "other-code").await;
    assert_eq!(query(&back, "account"), None);
    assert_eq!(
        query(&back, "error").unwrap(),
        "You signed in as other@example.com, but were reconnecting me@example.com. Nothing was \
         changed; sign in as me@example.com, or add other@example.com as a new account."
    );
    let accounts = app.get("/api/accounts").await;
    assert_eq!(accounts.as_array().unwrap().len(), 1);
    assert_eq!(accounts[0]["revoked"], true);
    assert_eq!(stored_secret(&app, &id).await, "refresh-me");
}

#[tokio::test]
async fn reconnecting_as_the_same_account_updates_it() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    sqlx::query("UPDATE accounts SET secret = 'old' WHERE id = ?1")
        .bind(&id)
        .execute(&app.pool)
        .await
        .unwrap();
    app.workspace.accounts.mark_revoked(&id);

    let back = reconnect(&app, &id, "the-code").await;
    assert_eq!(back, format!("/settings?account={id}"));
    let accounts = app.get("/api/accounts").await;
    assert_eq!(accounts.as_array().unwrap().len(), 1);
    assert_eq!(accounts[0]["revoked"], false);
    assert_eq!(stored_secret(&app, &id).await, "refresh-me");
}

#[tokio::test]
async fn reconnecting_a_removed_account_adds_one() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    mock_other_consent(&google).await;
    let back = reconnect(&app, "gone", "other-code").await;
    let accounts = app.get("/api/accounts").await;
    assert_eq!(accounts[0]["name"], "other@example.com");
    assert_eq!(
        back,
        format!("/settings?account={}", accounts[0]["id"].as_str().unwrap())
    );
}

#[tokio::test]
async fn callback_rejects_unknown_state() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let back = redirect(&app, "/api/oauth/google/callback?code=the-code&state=nope").await;
    assert!(back.starts_with("/settings?error="));
    assert!(query(&back, "error").unwrap().contains("expired"));
    assert_eq!(app.get("/api/accounts").await, json!([]));
}

#[tokio::test]
async fn callback_reports_denied_access() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let consent = redirect(&app, "/api/accounts/google/connect").await;
    let state = query(&consent, "state").unwrap();
    let back = redirect(
        &app,
        &format!("/api/oauth/google/callback?error=access_denied&state={state}"),
    )
    .await;
    assert!(query(&back, "error").unwrap().contains("wasn't granted"));
}

/// Connects with `return_to`, denying access if `deny`, returning where the
/// browser is sent back to.
async fn connect_returning_to(
    app: &TestApp,
    google: &MockServer,
    return_to: &str,
    deny: bool,
) -> String {
    mock_consent(google, &format!("openid email {TASKS_SCOPE}")).await;
    let mut url = Url::parse("http://local/api/accounts/google/connect").unwrap();
    url.query_pairs_mut().append_pair("return_to", return_to);
    let consent = redirect(app, &format!("{}?{}", url.path(), url.query().unwrap())).await;
    let state = query(&consent, "state").unwrap();
    let callback = if deny {
        format!("/api/oauth/google/callback?error=access_denied&state={state}")
    } else {
        format!("/api/oauth/google/callback?code=the-code&state={state}")
    };
    redirect(app, &callback).await
}

#[tokio::test]
async fn callback_returns_to_the_given_path() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let back = connect_returning_to(&app, &google, "/settings/c/work?switcher=hide", false).await;
    let id = app.get("/api/accounts").await[0]["id"].clone();
    assert_eq!(
        back,
        format!(
            "/settings/c/work?switcher=hide&account={}",
            id.as_str().unwrap()
        )
    );

    let back = connect_returning_to(&app, &google, "/settings/accounts?switcher=hide", true).await;
    assert!(back.starts_with("/settings/accounts?switcher=hide&error="));
    assert!(query(&back, "error").unwrap().contains("wasn't granted"));
}

#[tokio::test]
async fn callback_only_returns_to_local_paths() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    for return_to in [
        "//evil.example/settings",
        "/\\evil.example/settings",
        "/.//evil.example/settings",
        "https://evil.example/settings",
        "settings",
        "",
    ] {
        let back = connect_returning_to(&app, &google, return_to, false).await;
        assert!(
            back.starts_with("/settings?account="),
            "return_to {return_to:?}"
        );
        let back = connect_returning_to(&app, &google, return_to, true).await;
        assert!(
            back.starts_with("/settings?error="),
            "return_to {return_to:?}"
        );
    }
}

#[tokio::test]
async fn flags_accounts_missing_scopes() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    accounts::save_account(
        &app.pool,
        &accounts::NewAccount {
            provider: "google",
            subject: "1",
            name: "old@example.com",
            secret: "r",
            scopes: "openid email",
            api_url: None,
            workspace_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(app.get("/api/accounts").await[0]["missing_scopes"], true);
}

#[tokio::test]
async fn lists_task_lists_as_options() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_lists(&google).await;

    let (status, options) = app
        .request(
            Method::POST,
            "/api/source-types/google-tasks/fields/list/options",
            Some(json!({ "config": { "account": id } })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{options}");
    assert_eq!(
        options,
        json!([
            { "value": "*", "label": "All lists" },
            { "value": "inbox", "label": "My Tasks" },
            { "value": "shop", "label": "Shopping" },
        ])
    );

    // No account chosen yet.
    let (_, options) = app
        .request(
            Method::POST,
            "/api/source-types/google-tasks/fields/list/options",
            Some(json!({ "config": {} })),
        )
        .await;
    assert_eq!(options, json!([]));

    let (status, _) = app
        .request(
            Method::POST,
            "/api/source-types/google-tasks/fields/account/options",
            Some(json!({ "config": {} })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

async fn item_ids(app: &TestApp) -> Vec<String> {
    let items = app.items("default").await;
    items
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_string())
        .collect()
}

async fn item_titles(app: &TestApp) -> Vec<(String, Value)> {
    let items = app.items("default").await;
    items
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["title"].as_str().unwrap().to_string(),
                i["description"].clone(),
            )
        })
        .collect()
}

#[tokio::test]
async fn fetches_tasks_from_one_list() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_tasks(&google).await;

    let (status, body) = add_tasks_source(&app, &id, "inbox").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    app.refresh("default").await;

    let items = app.items("default").await;
    assert_eq!(items[0]["title"], "First");
    assert_eq!(items[0]["id"], "inbox/dDE");
    assert_eq!(items[0]["actions"][0]["id"], "complete");
    assert_eq!(items[0]["description"], "Some notes");
    // Its links are found in where it was assigned, its title and notes.
    let links_text: Option<String> =
        sqlx::query_scalar("SELECT links_text FROM items WHERE item_id = 'inbox/dDE'")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(links_text.as_deref(), Some("\nFirst\nSome notes"));
    assert_eq!(items[0]["due"], "2026-02-01");
    // Without a link, the item links to Google Tasks itself.
    assert_eq!(items[0]["url"], "https://tasks.google.com/#dDE");
    assert_eq!(items[1]["title"], "Second");
    assert_eq!(items[1]["url"], "https://tasks.google.com/task/t2");
    assert_eq!(items.as_array().unwrap().len(), 2);

    // The source fetched when added and again on refresh, with one access
    // token.
    app.refresh("default").await;
    let refreshes = google
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| String::from_utf8_lossy(&r.body).contains("grant_type=refresh_token"))
        .count();
    assert_eq!(refreshes, 1);

    let sources = app.get("/api/sources").await;
    assert_eq!(
        sources[0]["icon"],
        "https://www.gstatic.com/images/branding/product/1x/tasks_48dp.png"
    );
}

#[tokio::test]
async fn fetches_tasks_from_all_lists() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_lists(&google).await;
    mock_tasks(&google).await;

    add_tasks_source(&app, &id, "*").await;
    app.refresh("default").await;
    assert_eq!(
        item_titles(&app).await,
        [
            ("First".to_string(), json!("My Tasks · Some notes")),
            ("Milk".to_string(), json!("Shopping")),
            ("Second".to_string(), json!("My Tasks")),
        ]
    );
}

#[tokio::test]
async fn revoked_access_asks_for_reconnecting() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": "invalid_grant",
            "error_description": "Token has been expired or revoked.",
        })))
        .mount(&google)
        .await;

    add_tasks_source(&app, &id, "inbox").await;
    app.refresh("default").await;
    let sources = app.get("/api/sources").await;
    assert_eq!(
        sources[0]["status"]["last_error"],
        "Google account me@example.com needs reconnecting in settings"
    );
    assert_eq!(app.get("/api/accounts").await[0]["revoked"], true);
}

#[tokio::test]
async fn validates_the_account() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let (status, body) = add_tasks_source(&app, "missing", "inbox").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "unknown account `missing`");

    let (status, body) = app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "google-tasks",
                "name": "Tasks",
                "contexts": ["default"],
                "config": { "list": "inbox" },
            })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Google account is required");
}

#[tokio::test]
async fn accounts_in_use_cant_be_removed() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_tasks(&google).await;
    let (_, source) = add_tasks_source(&app, &id, "inbox").await;

    let (status, body) = app
        .request(Method::DELETE, &format!("/api/accounts/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["error"],
        "these sources use this account, so change or delete them first: Tasks"
    );

    let source = source["id"].as_str().unwrap();
    app.request(Method::DELETE, &format!("/api/sources/{source}"), None)
        .await;
    let (status, _) = app
        .request(Method::DELETE, &format!("/api/accounts/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(app.get("/api/accounts").await, json!([]));

    let (status, _) = app
        .request(Method::DELETE, &format!("/api/accounts/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn reconnecting_refreshes_failing_sources() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({ "error": "invalid_grant" })))
        .mount(&google)
        .await;
    add_tasks_source(&app, &id, "inbox").await;
    let mut events = app.workspace.events.subscribe();
    app.refresh("default").await;
    assert!(item_titles(&app).await.is_empty());
    assert_eq!(app.get("/api/accounts").await[0]["revoked"], true);
    // Clients are told, so they can show that the account needs attention.
    let mut told = false;
    while let Ok(event) = events.try_recv() {
        told |= event == tributary::events::Event::SettingsChanged;
    }
    assert!(told);

    // Access is granted again.
    google.reset().await;
    mock_refresh(&google).await;
    mock_tasks(&google).await;
    connect(&app, &google).await;

    assert_eq!(app.get("/api/accounts").await[0]["revoked"], false);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while item_titles(&app).await.len() != 2 {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting");
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn ids_include_the_list() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_lists(&google).await;
    mock_tasks(&google).await;

    add_tasks_source(&app, &id, "*").await;
    app.refresh("default").await;
    assert_eq!(item_ids(&app).await, ["inbox/dDE", "shop/t3", "inbox/t2"]);
}

#[tokio::test]
async fn completes_tasks() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_tasks(&google).await;
    Mock::given(method("PATCH"))
        .and(path("/tasks/v1/lists/inbox/tasks/dDE"))
        .and(header("authorization", "Bearer access-token"))
        .and(body_json(json!({ "status": "completed" })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "t1" })))
        .expect(1)
        .mount(&google)
        .await;

    let (_, source) = add_tasks_source(&app, &id, "inbox").await;
    app.refresh("default").await;
    let fetches_before = task_fetches(&google).await;

    let source = source["id"].as_str().unwrap();
    let (status, body) = app
        .request(
            Method::POST,
            &format!("/api/items/{source}/inbox%2FdDE/actions/complete"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    // The source was refreshed after completing the task.
    assert!(task_fetches(&google).await > fetches_before);
}

#[tokio::test]
async fn deletes_tasks() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_tasks(&google).await;
    Mock::given(method("DELETE"))
        .and(path("/tasks/v1/lists/inbox/tasks/dDE"))
        .and(header("authorization", "Bearer access-token"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&google)
        .await;

    let (_, source) = add_tasks_source(&app, &id, "inbox").await;
    app.refresh("default").await;
    let fetches_before = task_fetches(&google).await;

    let source = source["id"].as_str().unwrap();
    let (status, body) = app
        .request(
            Method::POST,
            &format!("/api/items/{source}/inbox%2FdDE/actions/delete"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    // The source was refreshed after deleting the task.
    assert!(task_fetches(&google).await > fetches_before);
}

#[tokio::test]
async fn reports_failures_to_complete_tasks() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_tasks(&google).await;
    Mock::given(method("PATCH"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "error": { "message": "Request had insufficient authentication scopes." },
        })))
        .mount(&google)
        .await;

    let (_, source) = add_tasks_source(&app, &id, "inbox").await;
    app.refresh("default").await;
    let source = source["id"].as_str().unwrap();
    let (status, body) = app
        .request(
            Method::POST,
            &format!("/api/items/{source}/inbox%2FdDE/actions/complete"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(
        body["error"],
        "Google Tasks returned 403 Forbidden: Request had insufficient authentication scopes."
    );
    // A 403 isn't about the token, so it's neither refreshed nor revoked.
    assert_eq!(refreshes(&google).await, 1);
    assert_eq!(app.get("/api/accounts").await[0]["revoked"], false);
}

/// How many times the access token was refreshed.
async fn refreshes(google: &MockServer) -> usize {
    google
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| String::from_utf8_lossy(&r.body).contains("grant_type=refresh_token"))
        .count()
}

#[tokio::test]
async fn refused_access_tokens_are_refreshed_and_tried_again() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_tasks(&google).await;
    // The access token stops working before it expires, e.g. after the
    // machine slept.
    Mock::given(method("GET"))
        .and(path("/tasks/v1/lists/inbox/tasks"))
        .respond_with(ResponseTemplate::new(401))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&google)
        .await;

    let (_, source) = add_tasks_source(&app, &id, "inbox").await;
    app.refresh("default").await;
    assert_eq!(item_ids(&app).await, ["inbox/dDE", "inbox/t2"]);
    assert_eq!(refreshes(&google).await, 2);
    assert_eq!(app.get("/api/accounts").await[0]["revoked"], false);

    // Changes too.
    Mock::given(method("PATCH"))
        .and(path("/tasks/v1/lists/inbox/tasks/dDE"))
        .respond_with(ResponseTemplate::new(401))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&google)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/tasks/v1/lists/inbox/tasks/dDE"))
        .and(header("authorization", "Bearer access-token"))
        .and(body_json(json!({ "status": "completed" })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "dDE" })))
        .expect(1)
        .mount(&google)
        .await;
    let source = source["id"].as_str().unwrap();
    let (status, body) = app
        .request(
            Method::POST,
            &format!("/api/items/{source}/inbox%2FdDE/actions/complete"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(refreshes(&google).await, 3);
    assert_eq!(app.get("/api/accounts").await[0]["revoked"], false);
}

#[tokio::test]
async fn access_tokens_refused_after_refreshing_ask_for_reconnecting() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    Mock::given(method("GET"))
        .and(path("/tasks/v1/lists/inbox/tasks"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&google)
        .await;

    add_tasks_source(&app, &id, "inbox").await;
    app.refresh("default").await;
    let sources = app.get("/api/sources").await;
    assert_eq!(
        sources[0]["status"]["last_error"],
        "Google account me@example.com needs reconnecting in settings"
    );
    assert_eq!(app.get("/api/accounts").await[0]["revoked"], true);

    // Later fetches don't refresh again, as that would only fail too.
    app.refresh("default").await;
    assert_eq!(refreshes(&google).await, 2);
}

#[tokio::test]
async fn sets_due_dates_on_tasks() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_tasks(&google).await;
    mock_task(&google).await;
    mock_update_task(
        &google,
        json!({ "date": { "year": 2026, "month": 3, "day": 4 } }),
    )
    .await;

    let (_, source) = add_tasks_source(&app, &id, "inbox").await;
    app.refresh("default").await;
    let source = source["id"].as_str().unwrap();
    let group = app.group(source, "inbox/dDE").await;
    let fetches_before = task_fetches(&google).await;

    let (status, body) = app
        .request(
            Method::PUT,
            &format!("/api/groups/{group}/due"),
            Some(json!({ "due": "2026-03-04" })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    // The source was refreshed after changing the task.
    assert!(task_fetches(&google).await > fetches_before);
    let groups = app.get("/api/contexts/default/items").await;
    let task = groups
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["items"][0]["id"] == "inbox/dDE")
        .unwrap();
    // The task holds it, so it's due when the source says it is (which the
    // mock doesn't change).
    assert_eq!(task["due"], "2026-02-01");
}

#[tokio::test]
async fn renames_tasks() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_tasks(&google).await;
    Mock::given(method("PATCH"))
        .and(path("/tasks/v1/lists/inbox/tasks/dDE"))
        .and(header("authorization", "Bearer access-token"))
        .and(body_json(
            json!({ "title": "Renamed", "notes": "New notes" }),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "dDE" })))
        .expect(1)
        .mount(&google)
        .await;

    let (_, source) = add_tasks_source(&app, &id, "inbox").await;
    app.refresh("default").await;
    let source = source["id"].as_str().unwrap();
    let group = app.group(source, "inbox/dDE").await;
    // A name kept here, which would hide the task's new title.
    db::set_title(&app.pool, group, Some("Old")).await.unwrap();
    let fetches_before = task_fetches(&google).await;

    let (status, body) = app
        .request(
            Method::PUT,
            &format!("/api/groups/{group}/title"),
            Some(json!({ "title": " Renamed ", "description": " New notes " })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    // The source was refreshed after renaming the task.
    assert!(task_fetches(&google).await > fetches_before);
    let groups = app.get("/api/contexts/default/items").await;
    let task = groups
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["items"][0]["id"] == "inbox/dDE")
        .unwrap();
    // The task's own title is shown (which the mock doesn't change).
    assert_eq!(task["title"], Value::Null);
    assert_eq!(task["items"][0]["title"], task["items"][0]["source_title"]);
}

#[tokio::test]
async fn retitles_groups_of_tasks_without_renaming_them() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_tasks(&google).await;
    Mock::given(method("PATCH"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(0)
        .mount(&google)
        .await;

    let (_, source) = add_tasks_source(&app, &id, "inbox").await;
    app.refresh("default").await;
    let source = source["id"].as_str().unwrap();
    let first = app.group(source, "inbox/dDE").await;
    let second = app.group(source, "inbox/t2").await;
    let (status, _) = app
        .request(
            Method::POST,
            &format!("/api/groups/{first}/join"),
            Some(json!({ "group": second })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let group = app.group(source, "inbox/dDE").await;

    let (status, body) = app
        .request(
            Method::PUT,
            &format!("/api/groups/{group}/title"),
            Some(json!({ "title": "Both" })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let groups = app.get("/api/contexts/default/items").await;
    assert_eq!(groups[0]["title"], "Both");
}

#[tokio::test]
async fn renames_tasks_in_groups() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_tasks(&google).await;
    Mock::given(method("PATCH"))
        .and(path("/tasks/v1/lists/inbox/tasks/dDE"))
        .and(header("authorization", "Bearer access-token"))
        .and(body_json(
            json!({ "title": "Renamed", "notes": "New notes" }),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "dDE" })))
        .expect(1)
        .mount(&google)
        .await;

    let (_, source) = add_tasks_source(&app, &id, "inbox").await;
    app.refresh("default").await;
    let source = source["id"].as_str().unwrap();
    let first = app.group(source, "inbox/dDE").await;
    let second = app.group(source, "inbox/t2").await;
    let (status, _) = app
        .request(
            Method::POST,
            &format!("/api/groups/{first}/join"),
            Some(json!({ "group": second })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let group = app.group(source, "inbox/dDE").await;
    db::set_title(&app.pool, group, Some("Both")).await.unwrap();
    let fetches_before = task_fetches(&google).await;

    let (status, body) = app
        .request(
            Method::PUT,
            &format!("/api/items/{source}/inbox%2FdDE/title"),
            Some(json!({ "title": " Renamed ", "description": " New notes " })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    // The source was refreshed after renaming the task.
    assert!(task_fetches(&google).await > fetches_before);
    // The group keeps its own title.
    let groups = app.get("/api/contexts/default/items").await;
    assert_eq!(groups[0]["title"], "Both");

    let (status, _) = app
        .request(
            Method::PUT,
            &format!("/api/items/{source}/inbox%2Fmissing/title"),
            Some(json!({ "title": "Renamed" })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn removes_due_dates_from_tasks() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_tasks(&google).await;
    mock_task(&google).await;
    // An empty deadline removes it.
    mock_update_task(&google, json!({})).await;

    let (_, source) = add_tasks_source(&app, &id, "inbox").await;
    assert_eq!(
        source["capabilities"],
        json!(["edit_due", "create", "rename", "edit_scheduled"])
    );
    app.refresh("default").await;
    let group = app.group(source["id"].as_str().unwrap(), "inbox/dDE").await;
    let (status, body) = app
        .request(
            Method::PUT,
            &format!("/api/groups/{group}/due"),
            Some(json!({ "due": null })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}

/// The answer to a request Google refuses for what it asks, such as a
/// deadline on a repeating task.
fn invalid_argument() -> ResponseTemplate {
    ResponseTemplate::new(400).set_body_json(json!({
        "error": {
            "code": 400,
            "message": "Request contains an invalid argument.",
            "errors": [{
                "message": "Request contains an invalid argument.",
                "domain": "global",
                "reason": "badRequest",
            }],
            "status": "INVALID_ARGUMENT",
        },
    }))
}

/// Mocks `inbox` holding only `task`, on its own and in the list.
async fn mock_only_task(google: &MockServer, task: Value) {
    let path_of = |rest: &str| path(format!("/tasks/v1/lists/inbox/tasks{rest}"));
    let id = task["id"].as_str().unwrap().to_string();
    Mock::given(method("GET"))
        .and(path_of(""))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "items": [task] })))
        .mount(google)
        .await;
    Mock::given(method("GET"))
        .and(path_of(&format!("/{id}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(task))
        .mount(google)
        .await;
}

/// Mocks replacing (`PUT`) or changing (`PATCH`) the task `dDE` in `inbox`.
async fn mock_change(google: &MockServer, verb: &str, answer: ResponseTemplate, times: u64) {
    Mock::given(method(verb))
        .and(path("/tasks/v1/lists/inbox/tasks/dDE"))
        .respond_with(answer)
        .expect(times)
        .mount(google)
        .await;
}

/// An app showing `inbox`, with the group of its task `dDE`.
async fn app_with_task(google: &MockServer) -> (TestApp, i64) {
    let app = google_app(google).await;
    let id = connect(&app, google).await;
    mock_refresh(google).await;
    let (_, source) = add_tasks_source(&app, &id, "inbox").await;
    app.refresh("default").await;
    let group = app.group(source["id"].as_str().unwrap(), "inbox/dDE").await;
    (app, group)
}

/// Sets the `kind` (`due` or `scheduled`) date of a group.
async fn put_date(app: &TestApp, group: i64, kind: &str, date: Value) -> (StatusCode, Value) {
    app.request(
        Method::PUT,
        &format!("/api/groups/{group}/{kind}"),
        Some(json!({ kind: date })),
    )
    .await
}

fn assigned_task() -> Value {
    let mut task = task("dDE", "First", "2026-01-01T00:00:00Z");
    task["due"] = json!("2026-03-02T00:00:00.000Z");
    task["assignmentInfo"] = json!({
        "linkToTask": "https://docs.google.com/document/d/1DocIdAbCdEfGhIjKlMnOpQr/edit?disco=c1",
        "surfaceType": "DOCUMENT",
    });
    task
}

#[tokio::test]
async fn assigned_tasks_due_dates_are_kept_here() {
    let google = MockServer::start().await;
    mock_only_task(&google, assigned_task()).await;
    mock_change(&google, "PUT", ResponseTemplate::new(200), 0).await;
    mock_change(&google, "PATCH", ResponseTemplate::new(200), 0).await;
    let (app, group) = app_with_task(&google).await;
    // Like any task's, its date is when it's scheduled for.
    let item = &app.items("default").await[0];
    assert_eq!(item["due"], Value::Null);
    assert_eq!(item["scheduled"], "2026-03-02");

    for due in [json!("2026-03-04"), Value::Null] {
        let (status, body) = put_date(&app, group, "due", due.clone()).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        let item = &app.items("default").await[0];
        assert_eq!(item["due"], due);
        assert_eq!(item["scheduled"], "2026-03-02");
    }
}

#[tokio::test]
async fn repeating_tasks_due_dates_are_kept_here() {
    let google = MockServer::start().await;
    mock_only_task(&google, task("dDE", "First", "2026-01-01T00:00:00Z")).await;
    mock_change(&google, "PUT", invalid_argument(), 2).await;
    let (app, group) = app_with_task(&google).await;

    for due in [json!("2026-03-04"), Value::Null] {
        let (status, body) = put_date(&app, group, "due", due.clone()).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        app.refresh("default").await;
        assert_eq!(app.items("default").await[0]["due"], due);
    }
}

#[tokio::test]
async fn refused_changes_to_deadlines_are_errors() {
    let with_deadline = || {
        let mut task = task("dDE", "First", "2026-01-01T00:00:00Z");
        task["deadline"] = json!({ "date": { "year": 2026, "month": 2, "day": 1 } });
        task
    };
    let without = || task("dDE", "First", "2026-01-01T00:00:00Z");
    // A task with a deadline can have one, so that isn't what's wrong; nor
    // is it for any other error.
    for (task, answer, due) in [
        (with_deadline(), invalid_argument(), json!("2026-02-01")),
        (without(), ResponseTemplate::new(403), Value::Null),
    ] {
        let google = MockServer::start().await;
        mock_only_task(&google, task).await;
        mock_change(&google, "PUT", answer, 1).await;
        let (app, group) = app_with_task(&google).await;
        let (status, body) = put_date(&app, group, "due", json!("2026-03-04")).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        let error = body["error"].as_str().unwrap();
        assert!(
            error
                .starts_with("Couldn't change the due date of \"First\": Google Tasks returned 40"),
            "{error}"
        );
        assert_eq!(app.items("default").await[0]["due"], due);
    }
}

#[tokio::test]
async fn tasks_are_scheduled_for_their_due_dates() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    Mock::given(method("GET"))
        .and(path("/tasks/v1/lists/inbox/tasks"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items": [{
                "id": "dDE",
                "title": "First",
                "status": "needsAction",
                "due": "2026-03-02T00:00:00.000Z",
                "deadline": { "date": { "year": 2026, "month": 3, "day": 6 } },
                "updated": "2026-01-01T00:00:00Z",
            }],
        })))
        .mount(&google)
        .await;

    add_tasks_source(&app, &id, "inbox").await;
    app.refresh("default").await;
    let groups = app.get("/api/contexts/default/items").await;
    assert_eq!(groups[0]["items"][0]["due"], "2026-03-06");
    assert_eq!(groups[0]["items"][0]["scheduled"], "2026-03-02");
    assert_eq!(groups[0]["scheduled"], "2026-03-02");
}

/// Schedules the task `dDE`, one with a date, for `scheduled`, checking the
/// API is asked to change its due date to `due`. It answers with `now` as the
/// task's due date.
async fn schedule_task(scheduled: Value, due: Value, now: Value) -> (StatusCode, Value) {
    let google = MockServer::start().await;
    mock_only_task(&google, assigned_task()).await;
    let mut changed = assigned_task();
    changed["due"] = now;
    Mock::given(method("PATCH"))
        .and(path("/tasks/v1/lists/inbox/tasks/dDE"))
        .and(header("authorization", "Bearer access-token"))
        .and(body_json(json!({ "due": due })))
        .respond_with(ResponseTemplate::new(200).set_body_json(changed))
        .expect(1)
        .mount(&google)
        .await;
    let (app, group) = app_with_task(&google).await;
    let fetches_before = task_fetches(&google).await;
    let answer = put_date(&app, group, "scheduled", scheduled).await;
    // The source is refreshed if the task was changed.
    assert_eq!(
        task_fetches(&google).await > fetches_before,
        answer.0 == StatusCode::NO_CONTENT
    );
    // It's shown as the source has it, which the mock doesn't change.
    assert_eq!(app.items("default").await[0]["scheduled"], "2026-03-02");
    answer
}

#[tokio::test]
async fn schedules_tasks() {
    // Google moves a repeating task the same way.
    let day = json!("2026-03-04T00:00:00.000Z");
    let (status, body) = schedule_task(json!("2026-03-04"), day.clone(), day).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, body) = schedule_task(Value::Null, Value::Null, Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}

#[tokio::test]
async fn scheduling_google_ignores_is_an_error() {
    let day = json!("2026-03-04T00:00:00.000Z");
    let had = json!("2026-03-02T00:00:00.000Z");
    // Google answers as if it had removed a repeating task's date.
    for (scheduled, due, now, error) in [
        (
            Value::Null,
            Value::Null,
            had.clone(),
            "Google Tasks doesn't let a repeating task have no date",
        ),
        (
            json!("2026-03-04"),
            day.clone(),
            had,
            "Google Tasks gave the task the date 2026-03-02 rather than 2026-03-04",
        ),
        (
            json!("2026-03-04"),
            day,
            Value::Null,
            "Google Tasks didn't give the task the date 2026-03-04",
        ),
    ] {
        let (status, body) = schedule_task(scheduled, due, now).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(
            body["error"],
            format!("Couldn't change the scheduled date of \"First\": {error}")
        );
    }
}

#[tokio::test]
async fn every_item_of_a_group_is_scheduled() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_tasks(&google).await;
    Mock::given(method("PATCH"))
        .and(path("/tasks/v1/lists/inbox/tasks/dDE"))
        .and(body_json(json!({ "due": "2026-03-04T00:00:00.000Z" })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "due": "2026-03-04T00:00:00.000Z" })),
        )
        .expect(1)
        .mount(&google)
        .await;

    let (_, source) = add_tasks_source(&app, &id, "inbox").await;
    let tasks = source["id"].as_str().unwrap();
    // The test source can't store scheduled dates.
    let other = app.add_source("a", "default").await;
    app.source("a")
        .set_items(vec![common::item("other", 1, None)]);
    app.refresh("default").await;
    let task = app.group(tasks, "inbox/dDE").await;
    let (status, _) = app
        .request(
            Method::POST,
            &format!("/api/groups/{task}/join"),
            Some(json!({ "group": app.group(&other, "other").await })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let group = app.group(tasks, "inbox/dDE").await;

    let (status, body) = app
        .request(
            Method::PUT,
            &format!("/api/groups/{group}/scheduled"),
            Some(json!({ "scheduled": "2026-03-04" })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let groups = app.get("/api/contexts/default/items").await;
    let joined = groups
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["items"].as_array().unwrap().len() == 2)
        .unwrap();
    // The other's is kept here, and the task's is as the source has it (the
    // mock doesn't change it).
    let mut scheduled: Vec<(&str, &Value)> = joined["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| (item["id"].as_str().unwrap(), &item["scheduled"]))
        .collect();
    scheduled.sort_by_key(|(id, _)| *id);
    assert_eq!(
        scheduled,
        [("inbox/dDE", &Value::Null), ("other", &json!("2026-03-04"))]
    );
}

/// Mocks creating a task in `list`, with the body `task`.
async fn mock_insert_task(google: &MockServer, list: &str, task: Value) {
    Mock::given(method("POST"))
        .and(path(format!("/tasks/v1/lists/{list}/tasks")))
        .and(header("authorization", "Bearer access-token"))
        .and(body_json(task))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "dDQ" })))
        .expect(1)
        .mount(google)
        .await;
}

#[tokio::test]
async fn creates_tasks() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_tasks(&google).await;
    mock_insert_task(
        &google,
        "inbox",
        json!({ "title": "New task", "notes": "Some notes" }),
    )
    .await;

    let (_, source) = add_tasks_source(&app, &id, "inbox").await;
    app.refresh("default").await;
    let fetches_before = task_fetches(&google).await;
    let source = source["id"].as_str().unwrap();
    let (status, body) = app
        .request(
            Method::POST,
            &format!("/api/sources/{source}/items"),
            Some(json!({ "title": " New task ", "description": " Some notes ", "due": null })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    // The source was refreshed after creating the task.
    assert!(task_fetches(&google).await > fetches_before);
}

#[tokio::test]
async fn creates_tasks_with_deadlines_in_the_default_list() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_lists(&google).await;
    mock_tasks(&google).await;
    // Created in the default list by the id it's listed with, which items'
    // ids have.
    Mock::given(method("GET"))
        .and(path("/tasks/v1/users/@me/lists/@default"))
        .and(header("authorization", "Bearer access-token"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "id": "inbox", "title": "My Tasks" })),
        )
        .expect(1)
        .mount(&google)
        .await;
    mock_insert_task(
        &google,
        "inbox",
        json!({
            "title": "New task",
            "deadline": { "date": { "year": 2026, "month": 3, "day": 4 } },
        }),
    )
    .await;

    let (_, source) = add_tasks_source(&app, &id, "*").await;
    let source = source["id"].as_str().unwrap();
    let (status, body) = app
        .request(
            Method::POST,
            &format!("/api/sources/{source}/items"),
            // A blank description is none.
            Some(json!({ "title": "New task", "description": " ", "due": "2026-03-04" })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}

#[tokio::test]
async fn tasks_created_in_the_default_list_dont_notify() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_lists(&google).await;
    let tasks = |tasks: Value| ResponseTemplate::new(200).set_body_json(json!({ "items": tasks }));
    let inbox = Answer::new(tasks(json!([])));
    for (list, answer) in [
        ("inbox", inbox.clone()),
        ("shop", Answer::new(tasks(json!([])))),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("/tasks/v1/lists/{list}/tasks")))
            .respond_with(answer)
            .mount(&google)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/tasks/v1/users/@me/lists/@default"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "id": "inbox", "title": "My Tasks" })),
        )
        .mount(&google)
        .await;
    mock_insert_task(&google, "inbox", json!({ "title": "Mine" })).await;
    app.claim("default").await;
    let (status, source) = app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "google-tasks",
                "name": "Tasks",
                "contexts": ["default"],
                "config": { "account": account, "list": "*" },
                "notify": true,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{source}");
    app.refresh("default").await;

    // The one created here, and one added elsewhere meanwhile.
    inbox.set(tasks(json!([
        task("dDQ", "Mine", "2026-01-02T00:00:00Z"),
        task("t9", "Added elsewhere", "2026-01-02T00:00:00Z"),
    ])));
    let source = source["id"].as_str().unwrap();
    let (status, body) = app
        .request(
            Method::POST,
            &format!("/api/sources/{source}/items"),
            Some(json!({ "title": "Mine" })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let notifications = app.claim("default").await;
    let titles: Vec<&str> = notifications
        .iter()
        .map(|n| n["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Added elsewhere"]);
}

#[tokio::test]
async fn creates_scheduled_tasks() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_tasks(&google).await;
    mock_insert_task(
        &google,
        "inbox",
        json!({
            "title": "New task",
            "due": "2026-03-02T00:00:00.000Z",
            "deadline": { "date": { "year": 2026, "month": 3, "day": 4 } },
        }),
    )
    .await;

    let (_, source) = add_tasks_source(&app, &id, "inbox").await;
    let source = source["id"].as_str().unwrap();
    let (status, body) = app
        .request(
            Method::POST,
            &format!("/api/sources/{source}/items"),
            Some(json!({
                "title": "New task",
                "due": "2026-03-04",
                "scheduled": "2026-03-02",
            })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}

#[tokio::test]
async fn creating_tasks_needs_a_title() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_tasks(&google).await;

    let (_, source) = add_tasks_source(&app, &id, "inbox").await;
    let source = source["id"].as_str().unwrap();
    let (status, body) = app
        .request(
            Method::POST,
            &format!("/api/sources/{source}/items"),
            Some(json!({ "title": "  " })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "a title is required");
}

/// Mocks fetching the task `dDE` in `inbox`.
async fn mock_task(google: &MockServer) {
    let task = task("dDE", "First", "2026-01-01T00:00:00Z");
    Mock::given(method("GET"))
        .and(path("/tasks/v1/lists/inbox/tasks/dDE"))
        .and(header("authorization", "Bearer access-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(task))
        .mount(google)
        .await;
}

/// Expects the task `dDE` in `inbox` to be replaced once, by itself as
/// `mock_task` gives it with `deadline`.
async fn mock_update_task(google: &MockServer, deadline: Value) {
    let mut task = task("dDE", "First", "2026-01-01T00:00:00Z");
    task["deadline"] = deadline;
    Mock::given(method("PUT"))
        .and(path("/tasks/v1/lists/inbox/tasks/dDE"))
        .and(header("authorization", "Bearer access-token"))
        .and(body_json(task))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(google)
        .await;
}

/// How many times the inbox list's tasks were fetched.
async fn task_fetches(google: &MockServer) -> usize {
    google
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "GET" && r.url.path() == "/tasks/v1/lists/inbox/tasks")
        .count()
}

/// Mocks a Gmail search for `is:unread` finding a conversation of two
/// messages, one starred and one unread, in the inbox (`t1`), and a read,
/// archived one (`t2`).
async fn mock_gmail(google: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/gmail/v1/users/me/threads"))
        .and(header("authorization", "Bearer access-token"))
        .and(query_param("q", "is:unread"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "threads": [{ "id": "t1" }, { "id": "t2" }],
            "resultSizeEstimate": 2,
        })))
        .mount(google)
        .await;
    let message = |labels: Value, subject: &str| {
        json!({
            "labelIds": labels,
            "snippet": "Hello",
            "internalDate": "1795694773000",
            "payload": { "headers": [
                { "name": "Subject", "value": subject },
                { "name": "From", "value": "Alice <alice@example.com>" },
            ]},
        })
    };
    for (id, messages) in [
        (
            "t1",
            json!([
                message(json!(["INBOX", "STARRED"]), "Please review"),
                message(json!(["INBOX", "UNREAD"]), "Re: Please review"),
            ]),
        ),
        ("t2", json!([message(json!([]), "Old news")])),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("/gmail/v1/users/me/threads/{id}")))
            .and(query_param("format", "full"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "id": id, "messages": messages })),
            )
            .mount(google)
            .await;
    }
}

async fn add_gmail_source(app: &TestApp, account: &str) -> Value {
    let (status, source) = app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "gmail",
                "name": "Mail",
                "contexts": ["default"],
                "config": { "account": account, "query": "is:unread" },
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{source}");
    source
}

#[tokio::test]
async fn lists_gmail_conversations_with_actions() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_gmail(&google).await;
    add_gmail_source(&app, &id).await;
    app.refresh("default").await;

    let items = app.items("default").await;
    let items: Vec<(&str, &str, &str, Vec<&str>)> = items
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["id"].as_str().unwrap(),
                i["title"].as_str().unwrap(),
                i["url"].as_str().unwrap(),
                i["actions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|a| a["id"].as_str().unwrap())
                    .collect(),
            )
        })
        .collect();
    assert_eq!(
        items,
        [
            (
                "t1",
                "Please review",
                "https://mail.google.com/mail/?authuser=me%40example.com#all/t1",
                vec!["mark-read", "archive", "unstar"]
            ),
            (
                "t2",
                "Old news",
                "https://mail.google.com/mail/?authuser=me%40example.com#all/t2",
                vec![]
            ),
        ]
    );
}

#[tokio::test]
async fn marks_conversations_read_archives_and_unstars_them() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_gmail(&google).await;
    for label in ["UNREAD", "INBOX", "STARRED"] {
        Mock::given(method("POST"))
            .and(path("/gmail/v1/users/me/threads/t1/modify"))
            .and(header("authorization", "Bearer access-token"))
            .and(body_json(json!({ "removeLabelIds": [label] })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "t1" })))
            .expect(1)
            .mount(&google)
            .await;
    }
    let source = add_gmail_source(&app, &id).await;
    app.refresh("default").await;

    let source = source["id"].as_str().unwrap();
    for action in ["mark-read", "archive", "unstar"] {
        let (status, body) = app
            .request(
                Method::POST,
                &format!("/api/items/{source}/t1/actions/{action}"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{action}: {body}");
    }
}

/// Mocks a Gmail search and the conversation `t1` with answers the test
/// sets.
async fn mock_thread(google: &MockServer) -> [Answer; 2] {
    let list = Answer::new(ResponseTemplate::new(404));
    let thread = Answer::new(ResponseTemplate::new(404));
    Mock::given(method("GET"))
        .and(path("/gmail/v1/users/me/threads"))
        .respond_with(list.clone())
        .mount(google)
        .await;
    Mock::given(method("GET"))
        .and(path("/gmail/v1/users/me/threads/t1"))
        .respond_with(thread.clone())
        .mount(google)
        .await;
    [list, thread]
}

/// Answers with a Gmail search listing only `t1`, with `history_id` unless
/// it's `None`, and `t1` as one message in the inbox with `labels` and
/// `subject`.
fn set_thread(
    [list, thread]: &[Answer; 2],
    history_id: Option<&str>,
    labels: Value,
    subject: &str,
) {
    let mut listed = json!({ "id": "t1" });
    if let Some(history_id) = history_id {
        listed["historyId"] = json!(history_id);
    }
    list.set(ResponseTemplate::new(200).set_body_json(json!({ "threads": [listed] })));
    thread.set(ResponseTemplate::new(200).set_body_json(json!({
        "id": "t1",
        "historyId": history_id,
        "messages": [{
            "labelIds": labels,
            "snippet": "Hello",
            "internalDate": "1795694773000",
            "payload": { "headers": [{ "name": "Subject", "value": subject }] },
        }],
    })));
}

/// How many times `t1` was read.
async fn thread_reads(google: &MockServer) -> usize {
    google
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == "/gmail/v1/users/me/threads/t1")
        .count()
}

/// The items' titles and quick actions.
async fn titles_and_actions(app: &TestApp) -> Vec<(String, Vec<String>)> {
    app.items("default")
        .await
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            let actions = i["actions"].as_array().unwrap().iter();
            (
                i["title"].as_str().unwrap().to_string(),
                actions
                    .map(|a| a["id"].as_str().unwrap().to_string())
                    .collect(),
            )
        })
        .collect()
}

#[tokio::test]
async fn conversations_are_only_read_again_when_they_change() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;

    // Listed without a `historyId`, it's read on every fetch.
    let answers = mock_thread(&google).await;
    set_thread(&answers, None, json!(["INBOX"]), "Please review");
    add_gmail_source(&app, &id).await;
    app.refresh("default").await;
    assert_eq!(thread_reads(&google).await, 2);

    // With one, it's read once while that stays the same.
    set_thread(&answers, Some("100"), json!(["INBOX"]), "Please review");
    app.refresh("default").await;
    app.refresh("default").await;
    assert_eq!(thread_reads(&google).await, 3);
    assert_eq!(
        titles_and_actions(&app).await,
        [("Please review".to_string(), vec!["archive".to_string()])]
    );

    // And read again when it moves.
    set_thread(&answers, Some("101"), json!(["INBOX"]), "Changed");
    app.refresh("default").await;
    assert_eq!(thread_reads(&google).await, 4);
    assert_eq!(
        titles_and_actions(&app).await,
        [("Changed".to_string(), vec!["archive".to_string()])]
    );
}

#[tokio::test]
async fn quick_actions_read_the_conversation_again() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    Mock::given(method("POST"))
        .and(path("/gmail/v1/users/me/threads/t1/modify"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "t1" })))
        .expect(1)
        .mount(&google)
        .await;
    let answers = mock_thread(&google).await;
    set_thread(&answers, Some("100"), json!(["INBOX", "UNREAD"]), "Hi");
    let source = add_gmail_source(&app, &id).await;
    app.refresh("default").await;
    assert_eq!(thread_reads(&google).await, 1);

    // Read again after the action even though its `historyId` is the same.
    set_thread(&answers, Some("100"), json!(["INBOX"]), "Hi");
    let source = source["id"].as_str().unwrap();
    let (status, body) = app
        .request(
            Method::POST,
            &format!("/api/items/{source}/t1/actions/mark-read"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(thread_reads(&google).await, 2);
    assert_eq!(
        titles_and_actions(&app).await,
        [("Hi".to_string(), vec!["archive".to_string()])]
    );
}

const DOC: &str = "1DocIdAbCdEfGhIjKlMnOpQr";

/// Mocks the `docs` task list holding a task assigned in the Doc `DOC`.
async fn mock_assigned_task(google: &MockServer) {
    let mut task = task("dDE", "Reply to the comment", "2026-01-01T00:00:00Z");
    task["assignmentInfo"] = json!({
        "linkToTask": format!("https://docs.google.com/document/d/{DOC}/edit?disco=c1"),
        "surfaceType": "DOCUMENT",
    });
    Mock::given(method("GET"))
        .and(path("/tasks/v1/lists/docs/tasks"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "items": [task] })))
        .mount(google)
        .await;
}

/// Mocks a Gmail search for `is:unread` finding a conversation whose
/// message links to `DOC` in its body.
async fn mock_mail_linking_doc(google: &MockServer) {
    use base64::Engine as _;
    Mock::given(method("GET"))
        .and(path("/gmail/v1/users/me/threads"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "threads": [{ "id": "t1" }] })),
        )
        .mount(google)
        .await;
    let body = format!("Alice shared https://docs.google.com/document/d/{DOC}/edit?usp=sharing");
    Mock::given(method("GET"))
        .and(path("/gmail/v1/users/me/threads/t1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "t1",
            "messages": [{
                "labelIds": ["INBOX", "UNREAD"],
                "snippet": "Alice shared a document",
                "internalDate": "1795694773000",
                "payload": {
                    "mimeType": "text/plain",
                    "headers": [{ "name": "Subject", "value": "Document shared with you" }],
                    "body": { "data": base64::engine::general_purpose::URL_SAFE.encode(body) },
                },
            }],
        })))
        .mount(google)
        .await;
}

/// Mocks looking up `DOC` in Drive with the access token `token`.
fn drive_lookup(token: &str) -> wiremock::MockBuilder {
    Mock::given(method("GET"))
        .and(path(format!("/drive/v3/files/{DOC}")))
        .and(header("authorization", format!("Bearer {token}").as_str()))
        .and(query_param("fields", "name,webViewLink,iconLink"))
}

fn found_doc() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "name": "Plans",
        "webViewLink": format!("https://docs.google.com/document/d/{DOC}/edit"),
        "iconLink": "https://drive-thirdparty.googleusercontent.com/16/type/application/vnd.google-apps.document",
    }))
}

/// Each listed item's references, after its reference to itself (first).
async fn references(app: &TestApp) -> Vec<Value> {
    app.items("default")
        .await
        .as_array()
        .unwrap()
        .iter()
        .map(|item| json!(item["references"].as_array().unwrap()[1..]))
        .collect()
}

#[tokio::test]
async fn tasks_and_mail_refer_to_the_drive_files_they_link_to() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_assigned_task(&google).await;
    mock_mail_linking_doc(&google).await;
    // Looked up once, then known for a while.
    drive_lookup("access-token")
        .respond_with(found_doc())
        .expect(1)
        .mount(&google)
        .await;

    add_tasks_source(&app, &id, "docs").await;
    add_gmail_source(&app, &id).await;
    app.refresh("default").await;
    app.refresh("default").await;

    let doc = json!([{
        "source": "google_drive",
        "id": DOC,
        "name": "Plans",
        "url": format!("https://docs.google.com/document/d/{DOC}/edit"),
        "icon": "https://drive-thirdparty.googleusercontent.com/16/type/application/vnd.google-apps.document",
        "label": null,
    }]);
    // The task and the mail share the reference, so they're grouped.
    assert_eq!(references(&app).await, [doc.clone(), doc]);
}

#[tokio::test]
async fn drive_files_no_account_can_see_keep_generic_names() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_assigned_task(&google).await;
    // Not looked up again for a while either.
    drive_lookup("access-token")
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&google)
        .await;

    add_tasks_source(&app, &id, "docs").await;
    app.refresh("default").await;
    app.refresh("default").await;

    assert_eq!(
        references(&app).await,
        [json!([{
            "source": "google_drive",
            "id": DOC,
            "name": "Google Drive file",
            "url": format!("https://drive.google.com/open?id={DOC}"),
            "icon": "https://www.gstatic.com/images/branding/product/1x/drive_2020q4_48dp.png",
            "label": null,
        }])]
    );
}

#[tokio::test]
async fn failed_drive_lookups_are_tried_again() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    mock_assigned_task(&google).await;
    // On every fetch: when the source is added, and refreshed twice.
    drive_lookup("access-token")
        .respond_with(ResponseTemplate::new(500))
        .expect(3)
        .mount(&google)
        .await;

    add_tasks_source(&app, &id, "docs").await;
    app.refresh("default").await;
    app.refresh("default").await;
    assert_eq!(references(&app).await[0][0]["name"], "Google Drive file");
}

#[tokio::test]
async fn drive_files_are_looked_up_with_other_accounts_too() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let id = connect(&app, &google).await;
    mock_refresh(&google).await;
    // Another account, listed before the source's own.
    accounts::save_account(
        &app.pool,
        &accounts::NewAccount {
            provider: "google",
            subject: "456",
            name: "another@example.com",
            secret: "other-refresh",
            scopes: &format!("openid email {DRIVE_SCOPE}"),
            api_url: None,
            workspace_id: None,
        },
    )
    .await
    .unwrap();
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains("refresh_token=other-refresh"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "other-token",
            "expires_in": 3600,
        })))
        .mount(&google)
        .await;
    mock_assigned_task(&google).await;
    // The source's own account is tried first.
    drive_lookup("access-token")
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&google)
        .await;
    drive_lookup("other-token")
        .respond_with(found_doc())
        .expect(1)
        .mount(&google)
        .await;

    add_tasks_source(&app, &id, "docs").await;
    app.refresh("default").await;
    assert_eq!(references(&app).await[0][0]["name"], "Plans");
}
