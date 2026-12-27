//! Slack accounts and sources, against a mocked MCP gateway.

mod common;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, header, header_exists, method, path};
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
    mock_session(gateway, TOKEN, "session-1").await;
}

/// Mocks a gateway's handshake, tools and profile at `/mcp`, giving the
/// session id `session` to `token`.
async fn mock_session(gateway: &MockServer, token: &str, session: &str) {
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(header("authorization", format!("Bearer {token}").as_str()))
        .and(body_partial_json(json!({ "method": "initialize" })))
        .respond_with(
            rpc(json!({
                "protocolVersion": "2025-06-18",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "Gateway", "version": "1" },
            }))
            .insert_header("mcp-session-id", session),
        )
        .mount(gateway)
        .await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(header("mcp-session-id", session))
        .and(body_partial_json(
            json!({ "method": "notifications/initialized" }),
        ))
        .respond_with(ResponseTemplate::new(202))
        .mount(gateway)
        .await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(header("mcp-session-id", session))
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
                "contexts": ["default"],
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

/// A page of `slack_list_todos`' output, as the tool writes it.
fn todos_page(todos: &[String], cursor: Option<&str>) -> String {
    let pagination = cursor
        .map(|c| {
            format!("More to-dos are available. Pass `cursor=\"{c}\"` to fetch the next page.\n")
        })
        .unwrap_or_default();
    let filters = "Filters applied: status=pending, sort_by=date_due, sort_direction=asc.";
    let text = match (todos, cursor) {
        ([], None) => format!(
            "## To-dos\n\nNo to-dos found.\n\n{filters} Widening or removing these filters may return to-dos.\n"
        ),
        ([], Some(_)) => format!(
            "## To-dos\n\nNo to-dos on this page.\n\n{filters} Widening or removing these filters may return to-dos.\n\n{pagination}"
        ),
        _ => format!(
            "## To-dos\n\n{} to-dos, sorted by due date, earliest first.\n{filters}\n\n{}{pagination}",
            todos.len(),
            todos.concat()
        ),
    };
    json!({ "result": text }).to_string()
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
    let results = match results {
        [] => "No results found.\n".to_string(),
        _ => format!("## Messages\n{}", results.concat()),
    };
    json!({
        "results": format!("# Search Results for: \n\n{results}"),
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

    // Their due dates are kept by the dashboard.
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
    let items = app.items("default").await;
    let item = items.as_array().unwrap().iter();
    let mut item = item.filter(|item| item["id"] == "C1/1795694701.000100");
    assert_eq!(item.next().unwrap()["due"], "2026-12-12");
}

/// The search's copy of to-do 1's message.
fn todo_message() -> String {
    result(
        1,
        "#general",
        "Review <https://bugzilla.mozilla.org/show_bug.cgi?id=42|the bug>",
    )
}

/// To-do 1, for a message the search finds.
fn first_todo() -> String {
    todo(
        1,
        "Review <https://bugzilla.mozilla.org/show_bug.cgi?id=42|the bug>",
        "pending",
        "2026-12-11 18:45:48 PST [OVERDUE]",
        "saved message in channel C1 (message ts 1795694701.000100)",
        Some(
            "https://example.slack.com/archives/C1/p1795694701000100?thread_ts=1795694700.000100&cid=C1",
        ),
    )
}

/// Mocks the search finding `results` for to-dos.
async fn mock_todos_search(gateway: &MockServer, results: &[String]) {
    call(SEARCH, json!({ "filters": "is:todos" }))
        .respond_with(tool_text(&page(results, None)))
        .mount(gateway)
        .await;
}

/// Mocks the to-dos: pending ones across three pages, the second empty (a
/// message the search also finds, then a message it doesn't, a completed
/// to-do and a Salesforce task), and snoozed ones (a reminder, and the
/// first to-do again). Every status but those is refused.
async fn mock_todos(gateway: &MockServer) {
    mock_todos_search(gateway, &[todo_message()]).await;
    call(LIST_TODOS, json!({ "status": "all" }))
        .respond_with(tool_text("not asked for"))
        .expect(0)
        .mount(gateway)
        .await;
    call(LIST_TODOS, json!({ "status": "pending", "limit": 50 }))
        .respond_with(tool_text(&todos_page(&[first_todo()], Some("p2"))))
        .mount(gateway)
        .await;
    call(LIST_TODOS, json!({ "status": "pending", "cursor": "p2" }))
        .respond_with(tool_text(&todos_page(&[], Some("p3="))))
        .with_priority(1)
        .mount(gateway)
        .await;
    call(LIST_TODOS, json!({ "status": "snoozed", "limit": 50 }))
        .respond_with(tool_text(&todos_page(
            &[
                todo(
                    2,
                    "Water the plants",
                    "snoozed",
                    "none set",
                    "manually created",
                    None,
                ),
                first_todo(),
            ],
            None,
        )))
        .mount(gateway)
        .await;
    call(LIST_TODOS, json!({ "status": "pending", "cursor": "p3=" }))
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
                // The to-do's link, not the search's.
                "https://example.slack.com/archives/C1/p1795694701000100?thread_ts=1795694700.000100&cid=C1",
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
        // At the time it's due already.
        json!({ "todo_id": "T1", "date_due": "2026-12-12 18:45:48" }),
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
    // It wasn't due, so it has no time to keep.
    call(
        UPDATE_TODO,
        json!({ "todo_id": "T3", "date_due": "2026-12-13 09:00:00" }),
    )
    .respond_with(tool_text("## To-do updated"))
    .expect(1)
    .mount(&gateway)
    .await;

    let (_, account) = add_account(&app, &gateway, TOKEN).await;
    let source = add_source(&app, &account, "todos").await;
    let source = source["id"].as_str().unwrap();
    app.refresh("default").await;

    for (todo, due) in [
        ("T1", json!("2026-12-12")),
        ("T1", Value::Null),
        ("T3", json!("2026-12-13")),
    ] {
        let group = app.group(source, todo).await;
        let (status, body) = app
            .request(
                Method::PUT,
                &format!("/api/groups/{group}/due"),
                Some(json!({ "due": due })),
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    }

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
async fn to_dos_keep_their_times_before_the_first_fetch() {
    let gateway = MockServer::start().await;
    let app = start().await;
    mock_gateway(&gateway).await;
    mock_todos(&gateway).await;
    let (_, account) = add_account(&app, &gateway, TOKEN).await;
    let source = add_source(&app, &account, "todos").await;
    let source = source["id"].as_str().unwrap();
    app.refresh("default").await;
    let (first, third) = (app.group(source, "T1").await, app.group(source, "T3").await);

    // After a restart, no fetch gets as far as the to-dos.
    let refuse = || ResponseTemplate::new(403).set_body_string("Blocked by policy");
    let mock = async || {
        gateway.reset().await;
        mock_gateway(&gateway).await;
        call(SEARCH, json!({}))
            .respond_with(refuse())
            .with_priority(1)
            .mount(&gateway)
            .await;
        call(UPDATE_TODO, json!({}))
            .respond_with(tool_text("## To-do updated"))
            .mount(&gateway)
            .await;
    };
    // The to-dos' listings and changes the gateway was asked for.
    let calls = async || {
        let requests = gateway.received_requests().await.unwrap();
        let calls = requests
            .iter()
            .filter_map(|r| serde_json::from_slice::<Value>(&r.body).ok())
            .map(|body| body["params"].clone());
        let (listed, changed): (Vec<Value>, Vec<Value>) = calls
            .filter(|call| call["name"] == LIST_TODOS || call["name"] == UPDATE_TODO)
            .partition(|call| call["name"] == LIST_TODOS);
        let changed: Vec<Value> = changed
            .iter()
            .map(|call| call["arguments"]["date_due"].clone())
            .collect();
        (listed.len(), changed)
    };
    let set_due = async |app: &TestApp, group: i64| {
        app.request(
            Method::PUT,
            &format!("/api/groups/{group}/due"),
            Some(json!({ "due": "2026-12-14" })),
        )
        .await
    };
    mock().await;
    call(LIST_TODOS, json!({}))
        .respond_with(refuse())
        .mount(&gateway)
        .await;
    let app = app.restart("").await;

    // Without its time, it isn't changed.
    let (status, body) = set_due(&app, first).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    let error = body["error"].as_str().unwrap();
    assert!(error.contains("Blocked by policy"), "{error}");
    assert_eq!(calls().await, (1, vec![]));

    mock().await;
    mock_todos(&gateway).await;
    let (status, body) = set_due(&app, first).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (listed, changed) = calls().await;
    assert!(listed > 0);
    assert_eq!(changed, ["2026-12-14 18:45:48"]);

    // One that has no time is known not to.
    let (status, body) = set_due(&app, third).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(
        calls().await,
        (
            listed,
            vec![json!("2026-12-14 18:45:48"), json!("2026-12-14 09:00:00")]
        )
    );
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

#[tokio::test]
async fn refused_requests_dont_need_reconnecting() {
    let gateway = MockServer::start().await;
    let app = start().await;
    mock_gateway(&gateway).await;
    let (_, account) = add_account(&app, &gateway, TOKEN).await;
    add_source(&app, &account, "saved").await;

    // The gateway's policy doesn't allow this, but the token is fine.
    gateway.reset().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .respond_with(ResponseTemplate::new(403).set_body_string("Blocked by policy"))
        .mount(&gateway)
        .await;
    app.refresh("default").await;
    let sources = app.get("/api/sources").await;
    assert_eq!(
        sources[0]["status"]["last_error"],
        "Slack request failed: the MCP server refused the request (403 Forbidden: Blocked by policy)"
    );
    assert_eq!(app.get("/api/accounts").await[0]["revoked"], false);
}

/// The stored URL and modified time of a source's item.
async fn url_and_modified(app: &TestApp, item: &str) -> (String, i64) {
    sqlx::query_as("SELECT url, modified FROM items WHERE item_id = ?1")
        .bind(item)
        .fetch_one(&app.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn output_it_cant_parse_fails_and_keeps_the_items() {
    let gateway = MockServer::start().await;
    let app = start().await;
    mock_gateway(&gateway).await;
    mock_todos(&gateway).await;
    let (_, account) = add_account(&app, &gateway, TOKEN).await;
    add_source(&app, &account, "todos").await;
    app.refresh("default").await;
    let before = todo_items(&app).await;
    assert_eq!(before.len(), 2);

    for output in [
        "<html>Bad gateway</html>".to_string(),
        todos_page(
            &[todo(
                1,
                "No ID",
                "pending",
                "soon",
                "manually created",
                None,
            )],
            None,
        )
        .replace("   ID: T1\n", ""),
    ] {
        gateway.reset().await;
        mock_gateway(&gateway).await;
        mock_todos_search(&gateway, &[todo_message()]).await;
        call(LIST_TODOS, json!({}))
            .respond_with(tool_text(&output))
            .mount(&gateway)
            .await;
        app.refresh("default").await;
        let sources = app.get("/api/sources").await;
        let error = sources[0]["status"]["last_error"].as_str().unwrap();
        assert!(
            error.starts_with("Slack request failed: unexpected response from the MCP server: "),
            "{error}"
        );
        assert_eq!(todo_items(&app).await, before);
        // The token's fine.
        assert_eq!(app.get("/api/accounts").await[0]["revoked"], false);
    }
}

#[tokio::test]
async fn to_dos_paging_cut_short_fails() {
    let gateway = MockServer::start().await;
    let app = start().await;
    mock_gateway(&gateway).await;
    mock_todos_search(&gateway, &[]).await;
    // Every page has another after it.
    call(LIST_TODOS, json!({ "status": "pending" }))
        .respond_with(tool_text(&todos_page(&[first_todo()], Some("more"))))
        .mount(&gateway)
        .await;
    let (_, account) = add_account(&app, &gateway, TOKEN).await;
    add_source(&app, &account, "todos").await;
    app.refresh("default").await;
    let sources = app.get("/api/sources").await;
    assert_eq!(
        sources[0]["status"]["last_error"],
        "Slack request failed: there are more than 20 pages of pending to-dos"
    );
    assert_eq!(app.items("default").await, json!([]));
}

#[tokio::test]
async fn saved_messages_paging_cut_short_fails() {
    let gateway = MockServer::start().await;
    let app = start().await;
    mock_gateway(&gateway).await;
    call(SEARCH, json!({ "filters": "is:saved" }))
        .respond_with(tool_text(&page(
            &[result(1, "#general", "Hi")],
            Some("more"),
        )))
        .mount(&gateway)
        .await;
    let (_, account) = add_account(&app, &gateway, TOKEN).await;
    add_source(&app, &account, "saved").await;
    app.refresh("default").await;
    let sources = app.get("/api/sources").await;
    assert_eq!(
        sources[0]["status"]["last_error"],
        "Slack request failed: there are more than 20 pages of saved messages"
    );
}

#[tokio::test]
async fn to_dos_search_cut_short_is_fine() {
    let gateway = MockServer::start().await;
    let app = start().await;
    mock_gateway(&gateway).await;
    // It only adds to the to-dos, and has every to-do's message, finished
    // or not.
    call(SEARCH, json!({ "filters": "is:todos" }))
        .respond_with(tool_text(&page(&[todo_message()], Some("more"))))
        .mount(&gateway)
        .await;
    call(LIST_TODOS, json!({ "status": "pending" }))
        .respond_with(tool_text(&todos_page(&[first_todo()], None)))
        .mount(&gateway)
        .await;
    call(LIST_TODOS, json!({ "status": "snoozed" }))
        .respond_with(tool_text(&todos_page(&[], None)))
        .mount(&gateway)
        .await;
    let (_, account) = add_account(&app, &gateway, TOKEN).await;
    add_source(&app, &account, "todos").await;
    app.refresh("default").await;
    let sources = app.get("/api/sources").await;
    assert_eq!(sources[0]["status"]["last_error"], Value::Null);
    let items = todo_items(&app).await;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].2, json!("#general · from Bob"));
}

#[tokio::test]
async fn to_dos_are_the_same_item_whether_the_search_finds_them_or_not() {
    let gateway = MockServer::start().await;
    let app = start().await;
    let mut seen = Vec::new();
    for found in [vec![todo_message()], vec![]] {
        gateway.reset().await;
        mock_gateway(&gateway).await;
        mock_todos_search(&gateway, &found).await;
        call(LIST_TODOS, json!({ "status": "pending" }))
            .respond_with(tool_text(&todos_page(&[first_todo()], None)))
            .mount(&gateway)
            .await;
        call(LIST_TODOS, json!({ "status": "snoozed" }))
            .respond_with(tool_text(&todos_page(&[], None)))
            .mount(&gateway)
            .await;
        if seen.is_empty() {
            let (_, account) = add_account(&app, &gateway, TOKEN).await;
            add_source(&app, &account, "todos").await;
        }
        app.refresh("default").await;
        let sources = app.get("/api/sources").await;
        assert_eq!(sources[0]["status"]["last_error"], Value::Null);
        seen.push(url_and_modified(&app, "T1").await);
    }
    assert_eq!(seen[0], seen[1]);
    assert_eq!(
        seen[0].0,
        "https://example.slack.com/archives/C1/p1795694701000100?thread_ts=1795694700.000100&cid=C1"
    );
}

/// The requests the gateway was sent for the MCP `method`, and their
/// tokens.
async fn requests(gateway: &MockServer, rpc_method: &str) -> Vec<String> {
    gateway
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| {
            serde_json::from_slice::<Value>(&r.body).is_ok_and(|b| b["method"] == rpc_method)
        })
        .map(|r| r.headers["authorization"].to_str().unwrap().to_string())
        .collect()
}

/// Mocks a search finding one saved message.
async fn mock_saved(gateway: &MockServer) {
    call(SEARCH, json!({ "filters": "is:saved" }))
        .respond_with(tool_text(&page(&[result(1, "#general", "Hi")], None)))
        .mount(gateway)
        .await;
}

#[tokio::test]
async fn polls_and_actions_share_one_session() {
    let gateway = MockServer::start().await;
    let app = start().await;
    mock_gateway(&gateway).await;
    mock_todos(&gateway).await;
    call(UPDATE_TODO, json!({ "todo_id": "T1" }))
        .respond_with(tool_text("## To-do updated"))
        .mount(&gateway)
        .await;
    let (_, account) = add_account(&app, &gateway, TOKEN).await;
    let source = add_source(&app, &account, "todos").await;
    let source = source["id"].as_str().unwrap();

    app.refresh("default").await;
    app.refresh("default").await;
    let group = app.group(source, "T1").await;
    let (status, body) = app
        .request(
            Method::PUT,
            &format!("/api/groups/{group}/due"),
            Some(json!({ "due": "2026-12-12" })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, body) = app
        .request(
            Method::POST,
            &format!("/api/items/{source}/T1/actions/complete"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    let sources = app.get("/api/sources").await;
    assert_eq!(sources[0]["status"]["last_error"], Value::Null);
    // One session to check the account's token, and one for the source's
    // first poll, both refreshes and the changes.
    assert_eq!(requests(&gateway, "initialize").await.len(), 2);
    assert_eq!(requests(&gateway, "tools/list").await.len(), 2);
}

#[tokio::test]
async fn ended_sessions_are_opened_again_once() {
    let gateway = MockServer::start().await;
    let app = start().await;
    mock_gateway(&gateway).await;
    mock_saved(&gateway).await;
    let (_, account) = add_account(&app, &gateway, TOKEN).await;
    add_source(&app, &account, "saved").await;
    app.refresh("default").await;

    // The gateway forgot session 1, and gives session 2.
    gateway.reset().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(header("mcp-session-id", "session-1"))
        .respond_with(ResponseTemplate::new(404))
        .with_priority(1)
        .expect(1)
        .mount(&gateway)
        .await;
    mock_session(&gateway, TOKEN, "session-2").await;
    mock_saved(&gateway).await;
    app.refresh("default").await;
    let sources = app.get("/api/sources").await;
    assert_eq!(sources[0]["status"]["last_error"], Value::Null);
    assert_eq!(app.items("default").await.as_array().unwrap().len(), 1);
    assert_eq!(requests(&gateway, "initialize").await.len(), 1);
    gateway.verify().await;

    // It forgets every session at once.
    gateway.reset().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(header_exists("mcp-session-id"))
        .and(body_partial_json(json!({ "method": "tools/call" })))
        .respond_with(ResponseTemplate::new(404))
        .with_priority(1)
        .mount(&gateway)
        .await;
    mock_gateway(&gateway).await;
    app.refresh("default").await;
    let sources = app.get("/api/sources").await;
    assert_eq!(
        sources[0]["status"]["last_error"],
        "Slack request failed: the MCP server ended the session"
    );
    assert_eq!(requests(&gateway, "initialize").await.len(), 1);
    assert_eq!(requests(&gateway, "tools/call").await.len(), 2);
}

#[tokio::test]
async fn changed_tokens_open_new_sessions() {
    let gateway = MockServer::start().await;
    let app = start().await;
    mock_gateway(&gateway).await;
    mock_saved(&gateway).await;
    let (_, account) = add_account(&app, &gateway, TOKEN).await;
    add_source(&app, &account, "saved").await;
    app.refresh("default").await;

    // Reconnected with another token, which the source isn't rebuilt for.
    gateway.reset().await;
    mock_session(&gateway, "pat-456", "session-2").await;
    mock_saved(&gateway).await;
    let (status, body) = app
        .request(
            Method::POST,
            "/api/accounts/slack",
            Some(json!({
                "token": "pat-456",
                "api_url": format!("{}/mcp", gateway.uri()),
                "account": account["id"],
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    app.refresh("default").await;
    let sources = app.get("/api/sources").await;
    assert_eq!(sources[0]["status"]["last_error"], Value::Null);
    // One to check the token, and one for the source.
    assert_eq!(
        requests(&gateway, "initialize").await,
        ["Bearer pat-456", "Bearer pat-456"]
    );
    let calls = requests(&gateway, "tools/call").await;
    assert!(calls.iter().any(|t| t == "Bearer pat-456"));
    assert!(calls.iter().all(|t| t == "Bearer pat-456"), "{calls:?}");
}
