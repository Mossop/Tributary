//! Slack accounts and sources, against a mocked MCP gateway.

mod common;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use common::{TestApp, start};

const TOKEN: &str = "pat-123";
const SEARCH: &str = "slack_search_public_and_private__abc";
const PROFILE: &str = "slack_read_user_profile__def";
const LIST_TODOS: &str = "slack_list_todos__ghi";
const UPDATE_TODO: &str = "slack_update_todo__jkl";

fn rpc(result: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({ "jsonrpc": "2.0", "id": 1, "result": result }))
}

/// A tool result whose text is `text`.
fn tool_text(text: &str) -> ResponseTemplate {
    rpc(json!({ "content": [{ "type": "text", "text": text }], "isError": false }))
}

/// Mocks a gateway's handshake, tools and profile at `/mcp`. Requests after
/// `initialize` must carry its session id.
async fn mock_gateway(gateway: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(header("authorization", format!("Bearer {TOKEN}").as_str()))
        .and(body_partial_json(json!({ "method": "initialize" })))
        .respond_with(
            rpc(json!({
                "protocolVersion": "2025-06-18",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "Gateway", "version": "1" },
            }))
            .insert_header("mcp-session-id", "session-1"),
        )
        .mount(gateway)
        .await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(header("mcp-session-id", "session-1"))
        .and(body_partial_json(
            json!({ "method": "notifications/initialized" }),
        ))
        .respond_with(ResponseTemplate::new(202))
        .mount(gateway)
        .await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(header("mcp-session-id", "session-1"))
        .and(body_partial_json(json!({ "method": "tools/list" })))
        .respond_with(rpc(json!({ "tools": [
            { "name": "slack_search_public__xyz" },
            { "name": SEARCH },
            { "name": PROFILE },
            { "name": LIST_TODOS },
            { "name": UPDATE_TODO },
        ]})))
        .mount(gateway)
        .await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(body_partial_json(
            json!({ "method": "tools/call", "params": { "name": PROFILE } }),
        ))
        .respond_with(tool_text(
            &json!({ "result": "alice (Alice Example)\nExample Org\n" }).to_string(),
        ))
        .mount(gateway)
        .await;
}

async fn add_account(app: &TestApp, gateway: &MockServer, token: &str) -> (StatusCode, Value) {
    add_account_in(app, gateway, token, None).await
}

async fn add_account_in(
    app: &TestApp,
    gateway: &MockServer,
    token: &str,
    workspace_id: Option<&str>,
) -> (StatusCode, Value) {
    app.request(
        Method::POST,
        "/api/accounts/slack",
        Some(json!({
            "token": token,
            "api_url": format!("{}/mcp", gateway.uri()),
            "workspace_id": workspace_id,
        })),
    )
    .await
}

/// Adds a Slack source showing `show` (`saved` or `todos`) for `account`.
async fn add_source(app: &TestApp, account: &Value, show: &str) -> Value {
    let (status, body) = app
        .request(
            Method::POST,
            "/api/sources",
            Some(json!({
                "type": "slack",
                "name": "Slack",
                "context": "default",
                "config": { "account": account["id"], "show": show },
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body
}

/// Mocks a tool call with `arguments` (matched partially).
fn call(tool: &str, arguments: Value) -> wiremock::MockBuilder {
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(body_partial_json(json!({
            "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        })))
}

/// A to-do block in `slack_list_todos`'s output.
fn todo(
    n: usize,
    title: &str,
    status: &str,
    due: &str,
    source: &str,
    link: Option<&str>,
) -> String {
    let link = link.map(|l| format!("   Link: {l}\n")).unwrap_or_default();
    format!(
        "{n}. **{title}**\n   ID: T{n}\n   Status: {status}\n   Due: {due}\n   Source: {source}\n\
         Created: 2026-11-2{n} 10:00:00 GMT\n{link}\n"
    )
}

fn todos_page(todos: &[String], cursor: Option<&str>) -> String {
    let pagination = cursor
        .map(|c| format!("More to-dos available. Use cursor `{c}`.\n"))
        .unwrap_or_default();
    json!({
        "result": format!(
            "## To-dos\n\n{} to-dos, sorted by due date, earliest first.\n\n{}{pagination}",
            todos.len(),
            todos.concat()
        ),
    })
    .to_string()
}

/// A search result block.
fn result(n: usize, channel: &str, text: &str) -> String {
    let ts = format!("17956947{n:02}.000100");
    let id = ts.replace('.', "");
    format!(
        "### Result {n} of 2\nChannel: {channel} (ID: C{n})\nFrom: Bob <bob@example.com> (ID: U{n})\n\
         Time: 2026-11-26 12:00:00 GMT\nMessage_ts: {ts}\n\
         Permalink: [link](https://example.slack.com/archives/C{n}/p{id})\nText: \n> {text}\n\n---\n\n"
    )
}

fn page(results: &[String], cursor: Option<&str>) -> String {
    let pagination = match cursor {
        Some(cursor) => format!("For the next page of results use cursor `{cursor}`\n"),
        None => "End of results - No more pages available.\n".to_string(),
    };
    json!({
        "results": format!("# Search Results for: \n\n## Messages\n{}", results.concat()),
        "pagination_info": pagination,
    })
    .to_string()
}

#[tokio::test]
async fn adds_accounts_from_tokens() {
    let gateway = MockServer::start().await;
    let app = start().await;
    mock_gateway(&gateway).await;

    let (status, body) = add_account(&app, &gateway, TOKEN).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["provider"], "slack");
    assert_eq!(body["name"], "alice");
    assert_eq!(body["api_url"], format!("{}/mcp", gateway.uri()));
}

#[tokio::test]
async fn rejects_bad_tokens_and_missing_urls() {
    let gateway = MockServer::start().await;
    let app = start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&gateway)
        .await;

    let (status, body) = add_account(&app, &gateway, "wrong").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "The MCP server didn't accept the token");

    let (status, body) = app
        .request(
            Method::POST,
            "/api/accounts/slack",
            Some(json!({ "token": TOKEN, "api_url": " " })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "The MCP server URL is required");
    assert_eq!(app.get("/api/accounts").await, json!([]));
}

#[tokio::test]
async fn lists_saved_messages() {
    let gateway = MockServer::start().await;
    let app = start().await;
    mock_gateway(&gateway).await;
    call(
        SEARCH,
        json!({ "filters": "is:saved", "sort": "timestamp", "include_context": false }),
    )
    .respond_with(tool_text(&page(
        &[result(
            1,
            "#general",
            "Review <https://bugzilla.mozilla.org/show_bug.cgi?id=42|the bug>",
        )],
        Some("next"),
    )))
    .mount(&gateway)
    .await;
    call(SEARCH, json!({ "filters": "is:saved", "cursor": "next" }))
        .respond_with(tool_text(&page(
            &[result(2, "DM", "Ping <@U9|Carol>")],
            None,
        )))
        .with_priority(1)
        .mount(&gateway)
        .await;

    let (_, account) = add_account(&app, &gateway, TOKEN).await;
    let source = add_source(&app, &account, "saved").await;
    // Saved messages have no due dates in Slack to change.
    assert_eq!(source["capabilities"], json!([]));
    app.refresh("default").await;
    let sources = app.get("/api/sources").await;
    assert_eq!(sources[0]["status"]["last_error"], Value::Null);

    let items = app.items("default").await;
    let items: Vec<(&str, &str, &str, &str)> = items
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["id"].as_str().unwrap(),
                i["title"].as_str().unwrap(),
                i["description"].as_str().unwrap(),
                i["url"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        items,
        [
            (
                "C2/1795694702.000100",
                "Ping @Carol",
                "DM · from Bob",
                "https://example.slack.com/archives/C2/p1795694702000100"
            ),
            (
                "C1/1795694701.000100",
                "Review the bug",
                "#general · from Bob",
                "https://example.slack.com/archives/C1/p1795694701000100"
            ),
        ]
    );

    // Links are found in the raw text.
    assert_eq!(
        links_texts(&app).await,
        [
            (
                "C1/1795694701.000100".to_string(),
                Some(
                    "Review <https://bugzilla.mozilla.org/show_bug.cgi?id=42|the bug>".to_string()
                )
            ),
            (
                "C2/1795694702.000100".to_string(),
                Some("Ping <@U9|Carol>".to_string())
            ),
        ]
    );

    // Their due dates are the dashboard's own.
    let group = app
        .group(source["id"].as_str().unwrap(), "C1/1795694701.000100")
        .await;
    let (status, body) = app
        .request(
            Method::PUT,
            &format!("/api/groups/{group}/due"),
            Some(json!({ "due": "2026-12-12" })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(app.due_override(group).await.as_deref(), Some("2026-12-12"));
}

/// Mocks a to-do list across two pages: a message the search also finds, a
/// reminder, then a message it doesn't, a completed to-do and a Salesforce
/// task.
async fn mock_todos(gateway: &MockServer) {
    call(SEARCH, json!({ "filters": "is:todos" }))
        .respond_with(tool_text(&page(
            &[result(
                1,
                "#general",
                "Review <https://bugzilla.mozilla.org/show_bug.cgi?id=42|the bug>",
            )],
            None,
        )))
        .mount(gateway)
        .await;
    call(LIST_TODOS, json!({ "status": "all", "limit": 50 }))
        .respond_with(tool_text(&todos_page(
            &[
                todo(
                    1,
                    "Review <https://bugzilla.mozilla.org/show_bug.cgi?id=42|the bug>",
                    "pending",
                    "2026-12-11 18:45:48 PST [OVERDUE]",
                    "saved message in channel C1 (message ts 1795694701.000100)",
                    Some("https://example.slack.com/archives/C1/p1795694701000100"),
                ),
                todo(
                    2,
                    "Water the plants",
                    "snoozed",
                    "none set",
                    "manually created",
                    None,
                ),
            ],
            Some("next"),
        )))
        .mount(gateway)
        .await;
    call(LIST_TODOS, json!({ "cursor": "next" }))
        .respond_with(tool_text(&todos_page(
            &[
                todo(
                    3,
                    "See <https://bugzilla.mozilla.org/show_bug.cgi?id=7|this>",
                    "pending",
                    "none set",
                    "saved message in channel C9 (message ts 1795694709.000100)",
                    Some("https://example.slack.com/archives/C9/p1795694709000100"),
                ),
                todo(
                    4,
                    "Done already",
                    "completed",
                    "none set",
                    "saved message in channel C8 (message ts 1795694708.000100)",
                    Some("https://example.slack.com/archives/C8/p1795694708000100"),
                ),
                todo(
                    5,
                    "A Salesforce task",
                    "pending",
                    "none set",
                    "Salesforce task",
                    Some("https://example.slack.com/salesforce"),
                ),
            ],
            None,
        )))
        .with_priority(1)
        .mount(gateway)
        .await;
}

/// The id, title, description, URL and due date of a context's items.
async fn todo_items(app: &TestApp) -> Vec<(String, String, Value, String, Value)> {
    app.items("default")
        .await
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["id"].as_str().unwrap().to_string(),
                i["title"].as_str().unwrap().to_string(),
                i["description"].clone(),
                i["url"].as_str().unwrap().to_string(),
                i["due"].clone(),
            )
        })
        .collect()
}

#[tokio::test]
async fn lists_to_dos_across_pages() {
    let gateway = MockServer::start().await;
    let app = start().await;
    mock_gateway(&gateway).await;
    mock_todos(&gateway).await;

    let (_, account) = add_account_in(&app, &gateway, TOKEN, Some("E1")).await;
    assert_eq!(account["workspace_id"], "E1");
    let source = add_source(&app, &account, "todos").await;
    assert_eq!(source["capabilities"], json!(["edit_due"]));
    app.refresh("default").await;
    let sources = app.get("/api/sources").await;
    assert_eq!(sources[0]["status"]["last_error"], Value::Null);

    let items = todo_items(&app).await;
    let items: Vec<_> = items
        .iter()
        .map(|(id, title, description, url, due)| {
            (id.as_str(), title.as_str(), description, url.as_str(), due)
        })
        .collect();
    assert_eq!(
        items,
        [
            (
                "T1",
                "Review the bug",
                &json!("#general · from Bob"),
                "https://example.slack.com/archives/C1/p1795694701000100",
                &json!("2026-12-11"),
            ),
            (
                "T3",
                "See this",
                &json!("C9"),
                "https://example.slack.com/archives/C9/p1795694709000100",
                &Value::Null,
            ),
            (
                "T2",
                "Water the plants",
                &Value::Null,
                "https://app.slack.com/client/E1/to-dos#T2",
                &Value::Null,
            ),
        ]
    );
    let first = &app.items("default").await[0];
    assert_eq!(first["actions"][0]["id"], "complete");
    // Links are found in the raw text.
    assert_eq!(
        links_texts(&app).await,
        [
            (
                "T1".to_string(),
                Some(
                    "Review <https://bugzilla.mozilla.org/show_bug.cgi?id=42|the bug>".to_string()
                )
            ),
            ("T2".to_string(), Some("Water the plants".to_string())),
            (
                "T3".to_string(),
                Some("See <https://bugzilla.mozilla.org/show_bug.cgi?id=7|this>".to_string())
            ),
        ]
    );
}

/// Each stored item's id and the text its links were found in.
async fn links_texts(app: &TestApp) -> Vec<(String, Option<String>)> {
    sqlx::query_as("SELECT item_id, links_text FROM items ORDER BY item_id")
        .fetch_all(&app.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn skips_reminders_without_a_workspace() {
    let gateway = MockServer::start().await;
    let app = start().await;
    mock_gateway(&gateway).await;
    mock_todos(&gateway).await;

    let (_, account) = add_account(&app, &gateway, TOKEN).await;
    assert_eq!(account["workspace_id"], Value::Null);
    add_source(&app, &account, "todos").await;
    app.refresh("default").await;
    let ids: Vec<String> = todo_items(&app).await.into_iter().map(|i| i.0).collect();
    assert_eq!(ids, ["T1", "T3"]);
}

#[tokio::test]
async fn completes_and_reschedules_to_dos() {
    let gateway = MockServer::start().await;
    let app = start().await;
    mock_gateway(&gateway).await;
    mock_todos(&gateway).await;
    call(
        UPDATE_TODO,
        json!({ "todo_id": "T1", "status": "completed" }),
    )
    .respond_with(tool_text("## To-do updated"))
    .expect(1)
    .mount(&gateway)
    .await;
    call(
        UPDATE_TODO,
        json!({ "todo_id": "T1", "date_due": "2026-12-12 09:00:00" }),
    )
    .respond_with(tool_text("## To-do updated"))
    .expect(1)
    .mount(&gateway)
    .await;
    call(UPDATE_TODO, json!({ "todo_id": "T1", "date_due": "0" }))
        .respond_with(tool_text("## To-do updated"))
        .expect(1)
        .mount(&gateway)
        .await;

    let (_, account) = add_account(&app, &gateway, TOKEN).await;
    let source = add_source(&app, &account, "todos").await;
    let source = source["id"].as_str().unwrap();
    app.refresh("default").await;

    let group = app.group(source, "T1").await;
    for due in [json!("2026-12-12"), Value::Null] {
        let (status, body) = app
            .request(
                Method::PUT,
                &format!("/api/groups/{group}/due"),
                Some(json!({ "due": due })),
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    }
    // Changed in Slack, not overridden.
    assert_eq!(app.due_override(group).await, None);

    let (status, body) = app
        .request(
            Method::POST,
            &format!("/api/items/{source}/T1/actions/complete"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}

#[tokio::test]
async fn rejected_tokens_need_reconnecting() {
    let gateway = MockServer::start().await;
    let app = start().await;
    mock_gateway(&gateway).await;
    let (_, account) = add_account(&app, &gateway, TOKEN).await;
    add_source(&app, &account, "saved").await;

    // The token is revoked.
    gateway.reset().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&gateway)
        .await;
    app.refresh("default").await;
    let sources = app.get("/api/sources").await;
    assert_eq!(
        sources[0]["status"]["last_error"],
        "Slack account alice needs reconnecting in settings"
    );
    assert_eq!(app.get("/api/accounts").await[0]["revoked"], true);
}
