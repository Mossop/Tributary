//! GitHub accounts and the GitHub search source, against a mocked GitHub.

mod common;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use common::{TestApp, start};

/// Mocks `/user` for `token`, as user `alice`.
async fn mock_user(github: &MockServer, token: &str) {
    Mock::given(method("GET"))
        .and(path("/user"))
        .and(header("authorization", format!("Bearer {token}").as_str()))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "id": 42, "login": "alice" })),
        )
        .mount(github)
        .await;
}

async fn add_account(app: &TestApp, github: &MockServer, token: &str) -> (StatusCode, Value) {
    app.request(
        Method::POST,
        "/api/accounts/github",
        Some(json!({ "token": token, "api_url": github.uri() })),
    )
    .await
}

/// Adds an account for `secret` and a source searching with it.
async fn add_source(app: &TestApp, github: &MockServer, query: &str) -> String {
    add_source_with(app, github, query, Value::Null).await
}

/// Adds an account for `secret` and a source searching with it, with
/// `default_due`.
async fn add_source_with(
    app: &TestApp,
    github: &MockServer,
    query: &str,
    default_due: Value,
) -> String {
    mock_user(github, "secret").await;
    let (status, account) = add_account(app, github, "secret").await;
    assert_eq!(status, StatusCode::CREATED, "{account}");
    let (status, source) = app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "github",
                "name": "PRs",
                "contexts": ["default"],
                "config": { "account": account["id"], "query": query },
                "default_due": default_due,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{source}");
    source["id"].as_str().unwrap().to_string()
}

async fn last_error(app: &TestApp) -> Value {
    app.get("/api/sources").await[0]["status"]["last_error"].clone()
}

/// The ids of the default context's items.
async fn item_ids(app: &TestApp) -> Vec<String> {
    let items = app.items("default").await;
    items
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_string())
        .collect()
}

async fn warning(app: &TestApp) -> Value {
    app.get("/api/sources").await[0]["status"]["warning"].clone()
}

/// A search result for pull request `number` in `owner/repo`.
fn pr(number: u64, updated_at: &str) -> Value {
    json!({
        "__typename": "PullRequest",
        "number": number,
        "title": format!("PR {number}"),
        "url": format!("https://github.com/owner/repo/pull/{number}"),
        "repository": { "nameWithOwner": "owner/repo" },
        "updatedAt": updated_at,
        "createdAt": "2026-02-27T08:00:00Z",
        "author": { "login": "bob" },
        "state": "OPEN",
        "isDraft": false,
        "body": "",
    })
}

/// A page of search results, the last unless `next` gives the next cursor.
fn page(nodes: Value, next: Option<&str>) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({ "data": { "search": {
        "pageInfo": { "hasNextPage": next.is_some(), "endCursor": next },
        "nodes": nodes,
    }}}))
}

/// Mocks GitHub's GraphQL endpoint, answering every search with `response`.
async fn mock_search(github: &MockServer, response: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .respond_with(response)
        .mount(github)
        .await;
}

async fn searches(github: &MockServer) -> usize {
    github
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == "/graphql")
        .count()
}

#[tokio::test]
async fn adds_accounts_from_tokens() {
    let github = MockServer::start().await;
    let app = start().await;
    mock_user(&github, "secret").await;
    mock_user(&github, "newer").await;

    let (status, body) = add_account(&app, &github, " secret ").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["id"].as_str().unwrap().to_string();
    assert_eq!(
        app.get("/api/accounts").await,
        json!([{
            "id": id,
            "provider": "github",
            "name": "alice",
            "api_url": github.uri(),
            "workspace_id": null,
            "missing_scopes": false,
            "revoked": false,
        }])
    );

    // A new token for the same user updates the account.
    let (status, body) = add_account(&app, &github, "newer").await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["id"], id);
    assert_eq!(app.get("/api/accounts").await.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn reconnecting_needs_a_token_for_the_same_account() {
    let github = MockServer::start().await;
    let app = start().await;
    mock_user(&github, "secret").await;
    mock_user(&github, "newer").await;
    Mock::given(method("GET"))
        .and(path("/user"))
        .and(header("authorization", "Bearer bobs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": 7, "login": "bob" })))
        .mount(&github)
        .await;
    let (_, body) = add_account(&app, &github, "secret").await;
    let id = body["id"].as_str().unwrap().to_string();
    let reconnect = |token: &str, api_url: String| {
        app.request(
            Method::POST,
            "/api/accounts/github",
            Some(json!({ "token": token, "api_url": api_url, "account": id })),
        )
    };
    let stored_token = || async {
        sqlx::query_scalar::<_, String>("SELECT secret FROM accounts WHERE id = ?1")
            .bind(&id)
            .fetch_one(&app.pool)
            .await
            .unwrap()
    };

    // Another user's token changes nothing.
    let (status, body) = reconnect("bobs", github.uri()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"],
        "This token belongs to bob, but you were reconnecting alice. Nothing was changed; \
         use a token for alice, or add bob as a new account."
    );
    assert_eq!(app.get("/api/accounts").await.as_array().unwrap().len(), 1);
    assert_eq!(stored_token().await, "secret");

    // Nor does a token for the same user on another instance.
    let other = MockServer::start().await;
    mock_user(&other, "newer").await;
    let (status, body) = reconnect("newer", other.uri()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let host = |server: &MockServer| server.uri().trim_start_matches("http://").to_string();
    assert_eq!(
        body["error"],
        format!(
            "This token belongs to alice on {}, but you were reconnecting alice on {}. Nothing \
             was changed; use a token for alice on {}, or add alice on {} as a new account.",
            host(&other),
            host(&github),
            host(&github),
            host(&other),
        )
    );
    assert_eq!(app.get("/api/accounts").await.as_array().unwrap().len(), 1);
    assert_eq!(stored_token().await, "secret");

    // The same user's token updates it.
    let (status, body) = reconnect("newer", github.uri()).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["id"], id);
    assert_eq!(stored_token().await, "newer");
}

#[tokio::test]
async fn reconnecting_a_removed_account_adds_one() {
    let github = MockServer::start().await;
    let app = start().await;
    mock_user(&github, "secret").await;
    let (status, body) = app
        .request(
            Method::POST,
            "/api/accounts/github",
            Some(json!({ "token": "secret", "api_url": github.uri(), "account": "gone" })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["name"], "alice");
}

#[tokio::test]
async fn rejects_bad_tokens() {
    let github = MockServer::start().await;
    let app = start().await;
    Mock::given(method("GET"))
        .and(path("/user"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({
            "message": "Bad credentials",
        })))
        .mount(&github)
        .await;

    let (status, body) = add_account(&app, &github, "wrong").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"],
        "GitHub didn't accept the token; check it hasn't expired"
    );
    let (status, body) = add_account(&app, &github, " ").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Token is required");
    assert_eq!(app.get("/api/accounts").await, json!([]));
}

#[tokio::test]
async fn lists_github_as_a_token_provider() {
    let app = start().await;
    let providers = app.get("/api/account-providers").await;
    assert_eq!(providers[0]["id"], "github");
    assert_eq!(providers[0]["connect"], "token");
    assert_eq!(providers[0]["configured"], true);
    assert_eq!(providers[1]["connect"], "oauth");
}

#[tokio::test]
async fn searches_and_maps_items() {
    let github = MockServer::start().await;
    let app = start().await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(header("authorization", "Bearer secret"))
        // Without a default due date, review requests aren't asked for.
        .and(body_partial_json(json!({ "variables": {
            "q": "is:open author:@me sort:updated-desc",
            "first": 50,
            "after": null,
            "requested": false,
        }})))
        .respond_with(page(
            json!([
                {
                    "__typename": "PullRequest",
                    "number": 12,
                    "title": "Fix the thing",
                    "url": "https://github.com/owner/repo/pull/12",
                    "repository": { "nameWithOwner": "owner/repo" },
                    "updatedAt": "2026-03-04T05:06:07Z",
                    "createdAt": "2026-03-01T00:00:00Z",
                    "author": { "login": "alice" },
                    "state": "OPEN",
                    "isDraft": false,
                    "body": "",
                },
                {
                    "__typename": "Issue",
                    "number": 3,
                    "title": "Broken",
                    "url": "https://github.com/owner/other/issues/3",
                    "repository": { "nameWithOwner": "owner/other" },
                    "updatedAt": "2026-02-01T00:00:00Z",
                    "createdAt": "2026-01-01T00:00:00Z",
                    "author": null,
                    "state": "CLOSED",
                    "stateReason": "COMPLETED",
                    "body": null,
                },
            ]),
            None,
        ))
        .mount(&github)
        .await;

    add_source(&app, &github, "is:open author:@me").await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    assert_eq!(
        app.get("/api/sources").await[0]["icon"],
        "https://github.com/favicon.ico"
    );

    let items = app.items("default").await;
    // Most recently updated first.
    let (pr, issue) = (&items[0], &items[1]);
    assert_eq!(pr["id"], "owner/repo#12");
    assert_eq!(pr["kind"], "patch");
    assert_eq!(pr["title"], "Fix the thing");
    assert_eq!(pr["url"], "https://github.com/owner/repo/pull/12");
    assert_eq!(pr["modified"], "2026-03-04T05:06:07Z");
    assert_eq!(pr["description"], "owner/repo #12 · PR by alice");
    assert_eq!(pr["due"], Value::Null);
    assert_eq!(pr["icon"], Value::Null);

    let mut reference = pr["references"][0].clone();
    assert!(
        reference["icon"]
            .as_str()
            .unwrap()
            .starts_with("data:image/svg+xml,%3Csvg fill='%2359636e' ")
    );
    reference.as_object_mut().unwrap().remove("icon");
    assert_eq!(pr["references"].as_array().unwrap().len(), 1);
    assert_eq!(
        reference,
        json!({
            "source": "github_pr",
            "id": "owner/repo#12",
            "name": "owner/repo#12",
            "url": "https://github.com/owner/repo/pull/12",
            "label": null,
        })
    );
    assert_eq!(issue["id"], "owner/other#3");
    assert_eq!(issue["references"][0]["id"], "owner/other#3");
    assert_eq!(issue["kind"], "issue");
    assert_eq!(issue["description"], "owner/other #3 · Issue");
    assert_eq!(issue["icon"], Value::Null);
    assert_eq!(
        app.context("owner/repo#12").await.as_deref(),
        Some("The user's own pull request owner/repo#12 \"Fix the thing\" needs their attention.")
    );
    assert_eq!(
        app.context("owner/other#3").await.as_deref(),
        Some(
            "The user is involved in GitHub issue owner/other#3 \"Broken\", which nobody is assigned to."
        )
    );
}

#[tokio::test]
async fn contexts_say_who_reviews_and_who_is_assigned() {
    let github = MockServer::start().await;
    let app = start().await;
    let issue = |number: u64, assignees: &[&str]| {
        let nodes: Vec<Value> = assignees.iter().map(|a| json!({ "login": a })).collect();
        json!({
            "__typename": "Issue",
            "number": number,
            "title": format!("Issue {number}"),
            "url": format!("https://github.com/owner/repo/issues/{number}"),
            "repository": { "nameWithOwner": "owner/repo" },
            "updatedAt": "2026-02-01T00:00:00Z",
            "author": null,
            "assignees": { "nodes": nodes },
            "state": "OPEN",
            "body": null,
        })
    };
    mock_search(
        &github,
        page(
            json!([
                pr(1, "2026-03-01T00:00:00Z"),
                issue(2, &["bob", "Alice"]),
                issue(3, &["bob", "carol"]),
            ]),
            None,
        ),
    )
    .await;

    add_source(&app, &github, "involves:@me").await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    assert_eq!(
        app.context("owner/repo#1").await.as_deref(),
        Some("The user is reviewing pull request owner/repo#1 \"PR 1\" by bob.")
    );
    assert_eq!(
        app.context("owner/repo#2").await.as_deref(),
        Some("The user is assigned to work on GitHub issue owner/repo#2 \"Issue 2\".")
    );
    assert_eq!(
        app.context("owner/repo#3").await.as_deref(),
        Some(
            "The user is involved in GitHub issue owner/repo#3 \"Issue 3\", assigned to bob, carol."
        )
    );
}

#[tokio::test]
async fn fetches_a_second_page() {
    let github = MockServer::start().await;
    let app = start().await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_partial_json(json!({ "variables": { "after": null } })))
        .respond_with(page(json!([pr(1, "2026-03-04T00:00:00Z")]), Some("one")))
        .mount(&github)
        .await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_partial_json(
            json!({ "variables": { "after": "one" } }),
        ))
        .respond_with(page(json!([pr(2, "2026-03-03T00:00:00Z")]), None))
        .mount(&github)
        .await;

    add_source(&app, &github, "is:open").await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    assert_eq!(item_ids(&app).await, ["owner/repo#1", "owner/repo#2"]);
}

#[tokio::test]
async fn fails_when_the_search_matches_more_than_two_pages() {
    let github = MockServer::start().await;
    let app = start().await;
    mock_search(&github, page(json!([pr(1, "2026-03-04T00:00:00Z")]), None)).await;
    add_source(&app, &github, "is:open").await;
    app.refresh("default").await;
    assert_eq!(item_ids(&app).await, ["owner/repo#1"]);

    // Every page has another after it.
    github.reset().await;
    mock_search(
        &github,
        page(json!([pr(2, "2026-03-03T00:00:00Z")]), Some("more")),
    )
    .await;
    app.refresh("default").await;
    assert_eq!(
        last_error(&app).await,
        "the search matches more than 100 results; narrow the query"
    );
    // The third page isn't asked for.
    assert_eq!(searches(&github).await, 2);
    // What was stored is kept.
    assert_eq!(item_ids(&app).await, ["owner/repo#1"]);
}

#[tokio::test]
async fn reports_api_errors() {
    let github = MockServer::start().await;
    let app = start().await;
    // GraphQL reports bad queries with a 200.
    mock_search(
        &github,
        ResponseTemplate::new(200).set_body_json(json!({
            // Repeated for each place in the query it applies to.
            "errors": [
                { "message": "Something went wrong" },
                { "message": "Something went wrong" },
            ],
        })),
    )
    .await;

    add_source(&app, &github, "is:open").await;
    app.refresh("default").await;
    assert_eq!(
        last_error(&app).await,
        "GitHub returned Something went wrong"
    );
}

#[tokio::test]
async fn reports_http_errors() {
    let github = MockServer::start().await;
    let app = start().await;
    mock_search(
        &github,
        ResponseTemplate::new(502).set_body_json(json!({ "message": "Bad gateway" })),
    )
    .await;

    add_source(&app, &github, "is:open").await;
    app.refresh("default").await;
    assert_eq!(
        last_error(&app).await,
        "GitHub returned 502 Bad Gateway: Bad gateway"
    );
}

const SSO_MESSAGE: &str = "Resource protected by organization SAML enforcement. You must \
     grant your OAuth token access to this organization.";

/// An error for a result withheld for an organization's SAML single sign-on.
fn withheld_for_sso(node: u64) -> Value {
    json!({
        "type": "FORBIDDEN",
        "path": ["search", "nodes", node],
        "extensions": { "saml_failure": true },
        "locations": [{ "line": 4, "column": 5 }],
        "message": SSO_MESSAGE,
    })
}

/// A last page of results with `errors`.
fn page_with_errors(nodes: Value, errors: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "data": { "search": {
            "pageInfo": { "hasNextPage": false, "endCursor": null },
            "nodes": nodes,
        }},
        "errors": errors,
    }))
}

#[tokio::test]
async fn skips_results_withheld_for_sso_with_a_warning() {
    let github = MockServer::start().await;
    let app = start().await;
    mock_search(
        &github,
        page_with_errors(
            json!([null, pr(12, "2026-03-04T05:06:07Z"), null]),
            json!([withheld_for_sso(0), withheld_for_sso(2)]),
        ),
    )
    .await;

    add_source(&app, &github, "is:open").await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    assert_eq!(
        warning(&app).await,
        format!(
            "Some results are hidden until the GitHub account's token is authorized for an \
             organization's single sign-on. GitHub said: {SSO_MESSAGE}"
        )
    );
    assert_eq!(item_ids(&app).await, ["owner/repo#12"]);

    // A clean fetch of the same results clears the warning.
    github.reset().await;
    mock_search(&github, page(json!([pr(12, "2026-03-04T05:06:07Z")]), None)).await;
    app.refresh("default").await;
    assert_eq!(warning(&app).await, Value::Null);
    assert_eq!(item_ids(&app).await, ["owner/repo#12"]);
}

#[tokio::test]
async fn skips_null_results_without_errors() {
    let github = MockServer::start().await;
    let app = start().await;
    mock_search(
        &github,
        page(json!([null, pr(12, "2026-03-04T05:06:07Z")]), None),
    )
    .await;

    add_source(&app, &github, "is:open").await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    assert_eq!(warning(&app).await, Value::Null);
    assert_eq!(item_ids(&app).await, ["owner/repo#12"]);
}

#[tokio::test]
async fn fails_on_other_errors_with_results() {
    let timeout = json!({
        "type": "SERVICE_UNAVAILABLE",
        "path": ["search", "nodes", 0, "timelineItems"],
        "message": "Timeout on validation of query",
    });
    for errors in [
        json!([timeout.clone()]),
        json!([withheld_for_sso(1), timeout.clone()]),
    ] {
        let github = MockServer::start().await;
        let app = start().await;
        mock_search(&github, page(json!([pr(1, "2026-03-04T05:06:07Z")]), None)).await;
        add_source(&app, &github, "is:open").await;
        app.refresh("default").await;
        assert_eq!(item_ids(&app).await, ["owner/repo#1"]);

        github.reset().await;
        mock_search(
            &github,
            page_with_errors(
                json!([null, null, pr(2, "2026-03-04T05:06:07Z")]),
                errors.clone(),
            ),
        )
        .await;
        app.refresh("default").await;
        let error = last_error(&app).await;
        let error = error.as_str().unwrap();
        assert!(error.starts_with("GitHub returned "), "{error}");
        assert!(error.contains("Timeout on validation of query"), "{error}");
        assert_eq!(warning(&app).await, Value::Null);
        // What was stored is kept.
        assert_eq!(item_ids(&app).await, ["owner/repo#1"]);
    }
}

#[tokio::test]
async fn waits_as_long_as_github_asks() {
    let github = MockServer::start().await;
    let app = start().await;
    mock_search(
        &github,
        ResponseTemplate::new(403)
            .insert_header("retry-after", "60")
            .set_body_json(json!({
                "message": "You have exceeded a secondary rate limit",
            })),
    )
    .await;

    add_source(&app, &github, "is:open").await;
    app.refresh("default").await;
    let error = last_error(&app).await;
    assert!(
        error
            .as_str()
            .unwrap()
            .starts_with("GitHub rate limited requests; waiting until "),
        "{error}"
    );

    // Refreshing again within the minute doesn't ask GitHub.
    app.refresh("default").await;
    assert_eq!(searches(&github).await, 1);
    assert_eq!(last_error(&app).await, error);
}

#[tokio::test]
async fn waits_when_graphql_points_run_out() {
    let github = MockServer::start().await;
    let app = start().await;
    let reset = chrono::Utc::now().timestamp() + 600;
    mock_search(
        &github,
        ResponseTemplate::new(200)
            .insert_header("x-ratelimit-remaining", "0")
            .insert_header("x-ratelimit-reset", reset.to_string().as_str())
            .set_body_json(json!({
                "errors": [{
                    "type": "RATE_LIMITED",
                    "message": "API rate limit exceeded for user ID 42.",
                }],
            })),
    )
    .await;

    add_source(&app, &github, "is:open").await;
    app.refresh("default").await;
    let until = chrono::DateTime::from_timestamp(reset, 0).unwrap();
    assert_eq!(
        last_error(&app).await,
        format!(
            "GitHub rate limited requests; waiting until {} before trying again",
            until.format("%H:%M:%S UTC")
        )
    );
    app.refresh("default").await;
    assert_eq!(searches(&github).await, 1);
}

#[tokio::test]
async fn reports_malformed_responses() {
    let github = MockServer::start().await;
    let app = start().await;
    mock_search(
        &github,
        ResponseTemplate::new(200).set_body_string("not json"),
    )
    .await;

    add_source(&app, &github, "is:open").await;
    app.refresh("default").await;
    assert!(
        last_error(&app)
            .await
            .as_str()
            .unwrap()
            .starts_with("unexpected response from GitHub")
    );
}

#[tokio::test]
async fn rejected_tokens_need_reconnecting() {
    let github = MockServer::start().await;
    let app = start().await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(header("authorization", "Bearer secret"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({
            "message": "Bad credentials",
        })))
        .mount(&github)
        .await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(header("authorization", "Bearer newer"))
        .respond_with(page(json!([]), None))
        .mount(&github)
        .await;

    add_source(&app, &github, "is:open").await;
    app.refresh("default").await;
    assert_eq!(
        last_error(&app).await,
        "GitHub account alice needs reconnecting in settings"
    );
    assert_eq!(app.get("/api/accounts").await[0]["revoked"], true);

    // A new token clears it and refreshes the source.
    mock_user(&github, "newer").await;
    add_account(&app, &github, "newer").await;
    assert_eq!(app.get("/api/accounts").await[0]["revoked"], false);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while last_error(&app).await != Value::Null {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting");
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn sources_need_a_github_account() {
    let app = start().await;
    let (status, body) = app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "github",
                "name": "PRs",
                "contexts": ["default"],
                "config": { "account": "missing", "query": "is:pr" },
            })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "unknown account `missing`");
}

#[tokio::test]
async fn reviews_are_due_after_they_were_requested() {
    let github = MockServer::start().await;
    let app = start().await;
    let mut requested = pr(12, "2026-03-04T05:06:07Z");
    requested["timelineItems"] = json!({ "nodes": [
        {
            "__typename": "ReviewRequestedEvent",
            "createdAt": "2026-03-01T10:00:00Z",
            "requestedReviewer": { "login": "carol" },
        },
        {
            "__typename": "ReviewRequestedEvent",
            "createdAt": "2026-03-02T10:00:00Z",
            "requestedReviewer": { "login": "alice" },
        },
    ]});
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_partial_json(
            json!({ "variables": { "requested": true } }),
        ))
        .respond_with(page(
            json!([
                requested,
                {
                    "__typename": "Issue",
                    "number": 3,
                    "title": "Broken",
                    "url": "https://github.com/owner/repo/issues/3",
                    "repository": { "nameWithOwner": "owner/repo" },
                    "updatedAt": "2026-03-01T00:00:00Z",
                    "author": null,
                    "state": "OPEN",
                    "stateReason": null,
                },
            ]),
            None,
        ))
        .mount(&github)
        .await;

    add_source_with(
        &app,
        &github,
        "is:open",
        json!({ "days": 2, "business_days": false, "from": "requested" }),
    )
    .await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    let items = app.items("default").await;
    let pr = items
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "owner/repo#12")
        .unwrap();
    assert_eq!(pr["due"], "2026-03-04");
    // Issues have no review to count from.
    let issue = items
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "owner/repo#3")
        .unwrap();
    assert_eq!(issue["due"], Value::Null);
}

#[tokio::test]
async fn items_can_be_due_after_they_were_created() {
    let github = MockServer::start().await;
    let app = start().await;
    // Review requests aren't needed.
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_partial_json(
            json!({ "variables": { "requested": false } }),
        ))
        .respond_with(page(json!([pr(12, "2026-03-04T05:06:07Z")]), None))
        .mount(&github)
        .await;

    add_source_with(
        &app,
        &github,
        "is:open",
        json!({ "days": 1, "business_days": true, "from": "created" }),
    )
    .await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    let items = app.items("default").await;
    // Friday + 1 business day.
    assert_eq!(items[0]["due"], "2026-03-02");
}

#[tokio::test]
async fn reviews_say_when_their_author_was_last_active() {
    let github = MockServer::start().await;
    let app = start().await;
    let mut review = pr(12, "2026-03-04T05:06:07Z");
    review["activity"] = json!({ "nodes": [
        { "createdAt": "2026-03-01T10:00:00Z", "author": { "login": "bob" } },
        { "submittedAt": "2026-03-02T10:00:00Z", "author": { "login": "bob" } },
        { "createdAt": "2026-03-03T10:00:00Z", "author": { "login": "alice" } },
    ]});
    let quiet = pr(13, "2026-03-03T05:06:07Z");
    let mut mine = pr(14, "2026-03-02T05:06:07Z");
    mine["author"] = json!({ "login": "alice" });
    mine["activity"] = json!({ "nodes": [
        { "createdAt": "2026-03-01T10:00:00Z", "author": { "login": "alice" } },
    ]});
    // Asked for whether or not review requests are.
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .and(body_partial_json(
            json!({ "variables": { "requested": false } }),
        ))
        .respond_with(page(json!([review, quiet, mine]), None))
        .mount(&github)
        .await;

    add_source(&app, &github, "is:open").await;
    app.refresh("default").await;
    assert_eq!(last_error(&app).await, Value::Null);
    let items = app.items("default").await;
    let active = |id: &str| {
        let item = items.as_array().unwrap().iter().find(|i| i["id"] == id);
        item.unwrap()["author_active"].clone()
    };
    assert_eq!(active("owner/repo#12"), "2026-03-02T10:00:00Z");
    // Nothing of the author's: when it was created.
    assert_eq!(active("owner/repo#13"), "2026-02-27T08:00:00Z");
    // My own pull requests aren't reviews.
    assert_eq!(active("owner/repo#14"), Value::Null);
}
