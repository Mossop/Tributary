//! The Google Drive source, against a mocked Google.

mod common;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use common::{Answer, TestApp, start_with};
use tributary::{accounts, db};

const ROADMAP: &str = "1RoadmapAbCdEfGhIjKlMnOp";
const BUDGET: &str = "1BudgetAbCdEfGhIjKlMnOpQ";
const COMMENTS: &str = "followUp = 'assignedcomments'";
const SUGGESTIONS: &str =
    "followUp = 'suggestions' and mimeType = 'application/vnd.google-apps.document'";

async fn google_app(google: &MockServer) -> TestApp {
    let uri = google.uri();
    start_with(
        &format!(
            r#"
            [polling]
            active = "1h"
            idle = "1h"

            [google]
            client_id = "client"
            client_secret = "shh"
            token_url = "{uri}/token"
            drive_api_url = "{uri}/drive/v3"
            drive_mcp_url = "{uri}/mcp"
            docs_api_url = "{uri}/docs/v1"
            "#
        ),
        db::connect_in_memory().await.unwrap(),
    )
    .await
}

/// Adds a Google account with access tokens refreshed to `access-token`,
/// returning its id.
async fn add_account(app: &TestApp, google: &MockServer) -> String {
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "access-token",
            "expires_in": 3600,
        })))
        .mount(google)
        .await;
    accounts::save_account(
        &app.pool,
        &accounts::NewAccount {
            provider: "google",
            subject: "1",
            name: "me@example.com",
            secret: "refresh-me",
            scopes: "openid email https://www.googleapis.com/auth/drive.readonly",
            api_url: None,
            workspace_id: None,
        },
    )
    .await
    .unwrap()
}

/// Adds a source showing `list` for `account` and fetches it.
async fn add_source(app: &TestApp, account: &str, list: &str) {
    let (status, body) = app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "google-drive",
                "name": "Drive",
                "contexts": ["default"],
                "config": { "account": account, "list": list },
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    app.refresh("default").await;
}

fn rpc(result: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({ "jsonrpc": "2.0", "id": 2, "result": result }))
}

/// A search's result as structured content.
fn found(files: Value) -> ResponseTemplate {
    rpc(json!({ "structuredContent": { "files": files } }))
}

/// The error for a call that needs approval, with `status`.
fn needs_approval(status: u16) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "error": {
            "code": -32021,
            "message": "This action requires user confirmation.",
            "data": { "requiredCapabilities": { "elicitation": { "form": {} } } },
        },
    }))
}

/// A call of the search with `arguments` (matched partially) at `endpoint`.
fn search(endpoint: &str, arguments: Value) -> wiremock::MockBuilder {
    Mock::given(method("POST"))
        .and(path(format!("/mcp/{endpoint}")))
        .and(header("authorization", "Bearer access-token"))
        .and(body_partial_json(json!({
            "method": "tools/call",
            "params": { "name": "search_files", "arguments": arguments },
        })))
}

/// Mocks the MCP server's handshake at both of its endpoints.
async fn mock_mcp(google: &MockServer) {
    for endpoint in ["v1", "v1self"] {
        for (request, answer) in [
            ("initialize", rpc(json!({ "capabilities": {} }))),
            ("notifications/initialized", ResponseTemplate::new(202)),
        ] {
            Mock::given(method("POST"))
                .and(path(format!("/mcp/{endpoint}")))
                .and(body_partial_json(json!({ "method": request })))
                .respond_with(answer)
                .mount(google)
                .await;
        }
    }
}

/// Mocks the MCP server with an answer to every search at `/mcp/v1`.
async fn mock_search(google: &MockServer, answer: ResponseTemplate) -> Answer {
    mock_mcp(google).await;
    let answer = Answer::new(answer);
    search("v1", json!({ "excludeContentSnippets": true }))
        .respond_with(answer.clone())
        .mount(google)
        .await;
    answer
}

/// A file the search finds, with the comments `assigned` to the user.
fn file(id: &str, title: &str, assigned: &[&str]) -> Value {
    json!({
        "id": id,
        "title": title,
        "mimeType": "application/vnd.google-apps.document",
        "viewUrl": format!("https://docs.google.com/document/d/{id}/edit?usp=drivesdk"),
        "followUps": assigned
            .iter()
            .map(|comment| json!({ "commentId": comment, "type": "ASSIGNMENT" }))
            .collect::<Vec<_>>(),
    })
}

fn comment(content: &str) -> Value {
    json!({
        "content": content,
        "createdTime": "2026-12-01T10:00:00.000Z",
        "modifiedTime": "2026-12-02T10:00:00.000Z",
        "assigneeEmailAddress": "me@example.com",
        "author": { "displayName": "Alice" },
    })
}

/// Mocks the comment `id` on `file`, which the API only gives if its fields
/// are named.
async fn mock_comment(google: &MockServer, file: &str, id: &str, answer: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(format!("/drive/v3/files/{file}/comments/{id}")))
        .and(header("authorization", "Bearer access-token"))
        .and(query_param(
            "fields",
            "content,createdTime,modifiedTime,resolved,deleted,assigneeEmailAddress,\
             author(displayName),quotedFileContent(mimeType,value),\
             replies(content,createdTime,deleted,assigneeEmailAddress,author(displayName))",
        ))
        .respond_with(answer)
        .mount(google)
        .await;
}

fn ok(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

/// Mocks the suggestions in the Doc `id`.
async fn mock_document(google: &MockServer, id: &str, answer: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(format!("/docs/v1/documents/{id}")))
        .and(header("authorization", "Bearer access-token"))
        .and(query_param("includeTabsContent", "true"))
        .and(query_param("suggestionsViewMode", "SUGGESTIONS_INLINE"))
        .and(query_param(
            "commentsViewMode",
            "COMMENTS_VIEW_MODE_INCLUDED",
        ))
        .and(query_param(
            "fields",
            "suggestions(suggestionId,status,summaryText,\
             headPost(author(displayName,me),createTime,updateTime),\
             replies(createTime,updateTime))",
        ))
        .respond_with(answer)
        .mount(google)
        .await;
}

/// The ids of the items listed.
async fn ids(app: &TestApp) -> Vec<String> {
    let mut ids: Vec<String> = app
        .items("default")
        .await
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_string())
        .collect();
    ids.sort();
    ids
}

/// The source's status.
async fn status(app: &TestApp) -> Value {
    app.get("/api/sources").await[0]["status"].clone()
}

#[tokio::test]
async fn offers_comments_or_suggestions() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let (status, options) = app
        .request(
            Method::POST,
            "/api/source-types/google-drive/fields/list/options",
            Some(json!({ "config": {} })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{options}");
    assert_eq!(
        options,
        json!([
            { "value": "comments", "label": "Comments assigned to you" },
            { "value": "suggestions", "label": "Suggested edits" },
        ])
    );
}

#[tokio::test]
async fn lists_assigned_comments() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_mcp(&google).await;
    let mut roadmap = file(ROADMAP, "Roadmap 2027", &["c1", "c2"]);
    // A suggestion in the same file isn't an assigned comment.
    roadmap["followUps"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "commentId": "s1", "type": "SUGGESTION" }));
    search(
        "v1",
        json!({ "query": COMMENTS, "excludeContentSnippets": true }),
    )
    .respond_with(found(json!([roadmap])))
    .mount(&google)
    .await;
    let mut first = comment("@me@example.com Is this still right?\nIt was last year.");
    first["quotedFileContent"] = json!({ "mimeType": "text/html", "value": "Q3 &amp; Q4" });
    mock_comment(&google, ROADMAP, "c1", ok(first)).await;
    // Reassigned to the user in a reply.
    let mut second = comment("@bob@example.com Who owns this?");
    second["assigneeEmailAddress"] = "bob@example.com".into();
    second["replies"] = json!([
        {
            "content": "+me@example.com is it you?",
            "createdTime": "2026-12-01T12:00:00.000Z",
            "assigneeEmailAddress": "me@example.com",
            "author": { "displayName": "Bob" },
        },
        {
            "content": "See https://bugzilla.mozilla.org/show_bug.cgi?id=42",
            "createdTime": "2026-12-02T10:00:00.000Z",
            "author": { "displayName": "Alice" },
        },
    ]);
    mock_comment(&google, ROADMAP, "c2", ok(second)).await;
    let (created, body) = app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "google-drive",
                "name": "Drive",
                "contexts": ["default"],
                "config": { "account": account, "list": "comments" },
                "default_due": { "days": 7, "business_days": false, "from": "created" },
            })),
        )
        .await;
    assert_eq!(created, StatusCode::CREATED, "{body}");
    app.refresh("default").await;

    assert_eq!(status(&app).await["last_error"], Value::Null);
    assert_eq!(status(&app).await["warning"], Value::Null);
    let groups = app.get("/api/contexts/default/items").await;
    // The file groups them.
    assert_eq!(groups.as_array().unwrap().len(), 1, "{groups}");
    let items = groups[0]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let item = |id: &str| {
        let id = format!("{ROADMAP}/{id}");
        items.iter().find(|item| item["id"] == id).unwrap()
    };
    let first = item("c1");
    assert_eq!(first["kind"], "task");
    assert_eq!(first["title"], "Is this still right?");
    assert_eq!(first["description"], "Roadmap 2027 · from Alice");
    assert_eq!(
        first["url"],
        format!("https://docs.google.com/document/d/{ROADMAP}/edit?disco=c1")
    );
    assert_eq!(
        first["link"],
        format!(
            "https://accounts.google.com/AccountChooser?Email=me%40example.com\
             &continue=https%3A%2F%2Fdocs.google.com%2Fdocument%2Fd%2F{ROADMAP}%2Fedit%3Fdisco%3Dc1"
        )
    );
    assert_eq!(first["modified"], "2026-12-02T10:00:00Z");
    // A week after it was assigned.
    assert_eq!(first["due"], "2026-12-08");
    assert_eq!(first["actions"], json!([]));
    let second = item("c2");
    assert_eq!(second["title"], "is it you?");
    assert_eq!(second["description"], "Roadmap 2027 · from Bob");

    // The model titles both, from the whole thread.
    let originals: Vec<(String, bool)> =
        sqlx::query_as("SELECT title_original, title_summarizable FROM items ORDER BY item_id")
            .fetch_all(&app.pool)
            .await
            .unwrap();
    assert_eq!(
        originals,
        [
            (
                "Text commented on: \"Q3 & Q4\"\n\n\
                 Comment by Alice: @me@example.com Is this still right?\nIt was last year."
                    .to_string(),
                true
            ),
            (
                "Comment by Alice: @bob@example.com Who owns this?\n\n\
                 Reply by Bob: +me@example.com is it you?\n\n\
                 Reply by Alice: See https://bugzilla.mozilla.org/show_bug.cgi?id=42"
                    .to_string(),
                true
            ),
        ]
    );
    let references: String = sqlx::query_scalar("SELECT refs FROM items WHERE item_id LIKE '%/c2'")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&references).unwrap(),
        json!([
            { "source": "google_drive_thread", "id": format!("{ROADMAP}/c2") },
            { "source": "google_drive", "id": ROADMAP },
            { "source": "bugzilla", "id": "42" },
        ])
    );
}

#[tokio::test]
async fn lists_others_open_suggestions() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_mcp(&google).await;
    search("v1", json!({ "query": SUGGESTIONS }))
        .respond_with(found(json!([
            file(ROADMAP, "Roadmap 2027", &[]),
            // Removed since it was found.
            file(BUDGET, "Budget", &[]),
        ])))
        .mount(&google)
        .await;
    mock_document(&google, BUDGET, ResponseTemplate::new(404)).await;
    let suggestion = |id: &str, status: &str, author: Value, summary: &str| {
        json!({
            "suggestionId": id,
            "status": status,
            "summaryText": summary,
            "headPost": { "author": author, "createTime": "2026-12-01T10:00:00Z" },
        })
    };
    let bob = json!({ "displayName": "Bob" });
    let long = format!("Add: \"{}\"", "x".repeat(300));
    mock_document(
        &google,
        ROADMAP,
        ok(json!({ "suggestions": [
            suggestion("s1", "OPEN", bob.clone(), "Replace: \"Q3\" with \"Q4\""),
            suggestion("s2", "OPEN", bob.clone(), &long),
            suggestion("mine", "OPEN", json!({ "displayName": "Me", "me": true }), "Add: \"x\""),
            suggestion("accepted", "ACCEPTED", bob.clone(), "Add: \"x\""),
            suggestion("rejected", "REJECTED", bob, "Add: \"x\""),
        ] })),
    )
    .await;
    add_source(&app, &account, "suggestions").await;

    assert_eq!(status(&app).await["last_error"], Value::Null);
    let groups = app.get("/api/contexts/default/items").await;
    assert_eq!(groups.as_array().unwrap().len(), 1, "{groups}");
    assert_eq!(
        ids(&app).await,
        [format!("{ROADMAP}/s1"), format!("{ROADMAP}/s2")]
    );
    let items = groups[0]["items"].as_array().unwrap();
    let item = |id: &str| {
        let id = format!("{ROADMAP}/{id}");
        items.iter().find(|item| item["id"] == id).unwrap()
    };
    let first = item("s1");
    assert_eq!(first["kind"], "review");
    assert_eq!(first["title"], "Replace: \"Q3\" with \"Q4\"");
    assert_eq!(first["description"], "Roadmap 2027 · from Bob");
    assert_eq!(
        first["url"],
        format!("https://docs.google.com/document/d/{ROADMAP}/edit?disco=s1")
    );
    assert!(
        first["link"]
            .as_str()
            .unwrap()
            .starts_with("https://accounts.google.com/AccountChooser?Email=me%40example.com")
    );
    assert_eq!(first["modified"], "2026-12-01T10:00:00Z");
    assert_eq!(
        item("s2")["title"],
        format!("Add: \"{}…", "x".repeat(200 - 6))
    );
    // Only long ones are titled by the model.
    let summarizable: Vec<bool> =
        sqlx::query_scalar("SELECT title_summarizable FROM items ORDER BY item_id")
            .fetch_all(&app.pool)
            .await
            .unwrap();
    assert_eq!(summarizable, [false, true]);
}

#[tokio::test]
async fn reads_every_page_of_the_search_once() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_mcp(&google).await;
    // The second page as text, and repeating a file.
    let second = json!({
        "files": [file(ROADMAP, "Roadmap 2027", &["c1"]), file(BUDGET, "Budget", &["c2"])],
        "nextPageToken": "page-3",
    });
    search("v1", json!({ "pageToken": "page-2" }))
        .respond_with(rpc(json!({
            "content": [{ "type": "text", "text": second.to_string() }],
        })))
        .with_priority(1)
        .mount(&google)
        .await;
    // A page without files is the last, even with a token for another.
    search("v1", json!({ "pageToken": "page-3" }))
        .respond_with(rpc(
            json!({ "structuredContent": { "nextPageToken": "page-4" } }),
        ))
        .with_priority(1)
        .mount(&google)
        .await;
    search("v1", json!({}))
        .respond_with(rpc(json!({ "structuredContent": {
            "files": [file(ROADMAP, "Roadmap 2027", &["c1"])],
            "nextPageToken": "page-2",
        } })))
        .mount(&google)
        .await;
    mock_comment(&google, ROADMAP, "c1", ok(comment("One"))).await;
    mock_comment(&google, BUDGET, "c2", ok(comment("Two"))).await;
    add_source(&app, &account, "comments").await;

    assert_eq!(status(&app).await["last_error"], Value::Null);
    assert_eq!(
        ids(&app).await,
        [format!("{BUDGET}/c2"), format!("{ROADMAP}/c1")]
    );
    // The repeated file is only read once a fetch, as the other is.
    let requests = google.received_requests().await.unwrap();
    let reads = |comment: &str| {
        requests
            .iter()
            .filter(|r| r.url.path().ends_with(comment))
            .count()
    };
    assert_eq!(reads("/comments/c1"), reads("/comments/c2"));
}

#[tokio::test]
async fn empty_searches_clear_the_list_but_unknown_ones_dont() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    let answer = mock_search(
        &google,
        found(json!([file(ROADMAP, "Roadmap 2027", &["c1"])])),
    )
    .await;
    mock_comment(&google, ROADMAP, "c1", ok(comment("One"))).await;
    add_source(&app, &account, "comments").await;
    assert_eq!(ids(&app).await, [format!("{ROADMAP}/c1")]);

    for unknown in [
        json!({ "content": [{ "type": "text", "text": "No files found." }] }),
        json!({ "content": [] }),
        json!({ "structuredContent": { "message": "No files found." } }),
    ] {
        answer.set(rpc(unknown));
        app.refresh("default").await;
        let error = status(&app).await["last_error"].clone();
        assert!(
            error
                .as_str()
                .unwrap()
                .starts_with("Google Drive search failed: unexpected response"),
            "{error}"
        );
        assert_eq!(ids(&app).await, [format!("{ROADMAP}/c1")]);
    }

    answer.set(rpc(
        json!({ "content": [{ "type": "text", "text": "{}" }] }),
    ));
    app.refresh("default").await;
    assert_eq!(status(&app).await["last_error"], Value::Null);
    assert_eq!(ids(&app).await, Vec::<String>::new());
}

#[tokio::test]
async fn searches_without_approval_leave_files_out_with_a_warning() {
    for code in [200, 403] {
        let google = MockServer::start().await;
        let app = google_app(&google).await;
        let account = add_account(&app, &google).await;
        // Found on the first page, before the second needs approval.
        mock_mcp(&google).await;
        search("v1", json!({ "pageToken": "page-2" }))
            .respond_with(needs_approval(code))
            .with_priority(1)
            .mount(&google)
            .await;
        search("v1", json!({ "query": COMMENTS }))
            .respond_with(rpc(json!({ "structuredContent": {
                "files": [file(BUDGET, "Budget", &["c2"])],
                "nextPageToken": "page-2",
            } })))
            .mount(&google)
            .await;
        // Searched again from the start.
        search("v1self", json!({ "query": COMMENTS }))
            .respond_with(found(json!([file(ROADMAP, "Roadmap 2027", &["c1"])])))
            .mount(&google)
            .await;
        mock_comment(&google, ROADMAP, "c1", ok(comment("One"))).await;
        add_source(&app, &account, "comments").await;

        let status = status(&app).await;
        assert_eq!(status["last_error"], Value::Null, "{code}");
        assert_eq!(
            status["warning"],
            "Some files may be missing: Google needs approval to show files from outside your \
             organisation, which Tributary can't give. Look in Google Drive itself for what's \
             waiting on you in those."
        );
        assert_eq!(ids(&app).await, [format!("{ROADMAP}/c1")]);
    }
}

#[tokio::test]
async fn searches_needing_approval_everywhere_fail() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_search(&google, needs_approval(200)).await;
    search("v1self", json!({}))
        .respond_with(needs_approval(400))
        .mount(&google)
        .await;
    add_source(&app, &account, "comments").await;
    assert_eq!(
        status(&app).await["last_error"],
        "Google Drive won't search for files without approval, which Tributary can't give: \
         This action requires user confirmation."
    );
}

#[tokio::test]
async fn searches_refused_with_a_401_dont_mark_the_account_revoked() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    let answer = mock_search(
        &google,
        ResponseTemplate::new(401)
            .insert_header("www-authenticate", "Bearer error=\"invalid_token\""),
    )
    .await;
    add_source(&app, &account, "comments").await;
    let error = status(&app).await["last_error"].clone();
    let error = error.as_str().unwrap();
    assert!(error.contains("invalid_token"), "{error}");
    assert!(
        error.contains("Use this client for an AI-powered agent"),
        "{error}"
    );
    assert_eq!(app.get("/api/accounts").await[0]["revoked"], false);

    // Once the client is marked, it works without reconnecting.
    answer.set(found(json!([])));
    app.refresh("default").await;
    assert_eq!(status(&app).await["last_error"], Value::Null);
}

#[tokio::test]
async fn says_to_enable_the_mcp_server() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    let tools = json!({ "result": { "tools": [{ "name": "search_files" }] } });
    mock_search(&google, ResponseTemplate::new(403).set_body_json(tools)).await;
    add_source(&app, &account, "comments").await;
    assert_eq!(
        status(&app).await["last_error"],
        "Google Drive's MCP server isn't enabled. Enable the Google Drive MCP API \
         (drivemcp.googleapis.com) in the OAuth client's Google Cloud project; it can take a \
         while to apply"
    );
    assert_eq!(app.get("/api/accounts").await[0]["revoked"], false);
}

#[tokio::test]
async fn unknown_follow_ups_keep_the_previous_items() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    let answer = mock_search(
        &google,
        found(json!([file(ROADMAP, "Roadmap 2027", &["c1"])])),
    )
    .await;
    mock_comment(&google, ROADMAP, "c1", ok(comment("One"))).await;
    add_source(&app, &account, "comments").await;

    for (follow_up, kind) in [
        (json!({ "commentId": "c1" }), "none"),
        (json!({ "commentId": "c1", "type": "MENTION" }), "MENTION"),
    ] {
        let mut roadmap = file(ROADMAP, "Roadmap 2027", &[]);
        roadmap["followUps"] = json!([follow_up]);
        answer.set(found(json!([roadmap])));
        app.refresh("default").await;
        assert_eq!(
            status(&app).await["last_error"],
            format!("Google Drive's search gave a follow-up of an unknown type ({kind})")
        );
        assert_eq!(ids(&app).await, [format!("{ROADMAP}/c1")]);
    }

    // A file without any has nothing waiting on the user.
    let mut roadmap = file(ROADMAP, "Roadmap 2027", &[]);
    roadmap.as_object_mut().unwrap().remove("followUps");
    answer.set(found(json!([roadmap])));
    app.refresh("default").await;
    assert_eq!(status(&app).await["last_error"], Value::Null);
    assert_eq!(ids(&app).await, Vec::<String>::new());
}

#[tokio::test]
async fn revoked_access_is_found_reading_comments() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_search(
        &google,
        found(json!([file(ROADMAP, "Roadmap 2027", &["c1"])])),
    )
    .await;
    mock_comment(&google, ROADMAP, "c1", ResponseTemplate::new(401)).await;
    add_source(&app, &account, "comments").await;
    assert_eq!(
        status(&app).await["last_error"],
        "Google account me@example.com needs reconnecting in settings"
    );
    assert_eq!(app.get("/api/accounts").await[0]["revoked"], true);
}

#[tokio::test]
async fn leaves_out_comments_dealt_with_since_the_search() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_search(
        &google,
        found(json!([file(
            ROADMAP,
            "Roadmap 2027",
            &["resolved", "deleted", "gone", "open"]
        )])),
    )
    .await;
    let mut resolved = comment("Done");
    resolved["resolved"] = true.into();
    mock_comment(&google, ROADMAP, "resolved", ok(resolved)).await;
    let mut deleted = comment("");
    deleted["deleted"] = true.into();
    mock_comment(&google, ROADMAP, "deleted", ok(deleted)).await;
    mock_comment(&google, ROADMAP, "gone", ResponseTemplate::new(404)).await;
    mock_comment(&google, ROADMAP, "open", ok(comment("To do"))).await;
    add_source(&app, &account, "comments").await;
    assert_eq!(status(&app).await["last_error"], Value::Null);
    assert_eq!(ids(&app).await, [format!("{ROADMAP}/open")]);
}

#[tokio::test]
async fn failures_keep_the_previous_items() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_search(
        &google,
        found(json!([file(ROADMAP, "Roadmap 2027", &["c1", "c2"])])),
    )
    .await;
    mock_comment(&google, ROADMAP, "c1", ok(comment("One"))).await;
    let second = Answer::new(ok(comment("Two")));
    Mock::given(path(format!("/drive/v3/files/{ROADMAP}/comments/c2")))
        .respond_with(second.clone())
        .mount(&google)
        .await;
    add_source(&app, &account, "comments").await;
    let both = [format!("{ROADMAP}/c1"), format!("{ROADMAP}/c2")];
    assert_eq!(ids(&app).await, both);

    second.set(ResponseTemplate::new(403).set_body_json(json!({
        "error": { "message": "Rate Limit Exceeded" },
    })));
    app.refresh("default").await;
    assert_eq!(
        status(&app).await["last_error"],
        "Google Drive returned 403 Forbidden: Rate Limit Exceeded"
    );
    assert_eq!(ids(&app).await, both);
}

#[tokio::test]
async fn reports_failures_to_read_suggestions() {
    let google = MockServer::start().await;
    let app = google_app(&google).await;
    let account = add_account(&app, &google).await;
    mock_search(&google, found(json!([file(ROADMAP, "Roadmap 2027", &[])]))).await;
    mock_document(
        &google,
        ROADMAP,
        ResponseTemplate::new(403).set_body_json(json!({
            "error": { "message": "Google Docs API has not been used in project 1" },
        })),
    )
    .await;
    add_source(&app, &account, "suggestions").await;
    assert_eq!(
        status(&app).await["last_error"],
        "Google Docs returned 403 Forbidden: Google Docs API has not been used in project 1"
    );
}
