//! A minimal MCP client over Streamable HTTP, authenticated with a bearer
//! token: enough to list and call a server's tools.

use std::sync::atomic::{AtomicU64, Ordering};

use reqwest::StatusCode;
use reqwest::header::{ACCEPT, CONTENT_TYPE, WWW_AUTHENTICATE};
use serde_json::{Value, json};

use crate::sources::cut;

const PROTOCOL_VERSION: &str = "2025-06-18";
const SESSION_HEADER: &str = "mcp-session-id";
/// The JSON-RPC error code of a `MissingRequiredClientCapability` error.
const MISSING_CAPABILITY: i64 = -32021;
const LIST_TOOLS: &str = "tools/list";
/// The most of a refusal's body given as the reason, in characters.
const MAX_REASON: usize = 500;

#[derive(Debug, thiserror::Error)]
pub enum McpError {
    /// The token is invalid or revoked (a 401). Holds what the server said
    /// about why.
    #[error("the MCP server didn't accept the token ({0})")]
    Rejected(String),
    /// The server doesn't know the session (a 404 to a request carrying its
    /// id): it expired or the server forgot it. The client is expected to
    /// connect again, with a new session.
    #[error("the MCP server ended the session")]
    SessionEnded,
    /// The call needs the user's approval, which the server can only ask for
    /// through a client that supports elicitation, as this one doesn't. Holds
    /// the server's message.
    #[error("the MCP server needs the user's approval ({0})")]
    ApprovalNeeded(String),
    /// A 403 with the server's tools for a body, which is how Google's
    /// servers answer when they aren't enabled in the Cloud project.
    #[error("the MCP server refused the request, giving its list of tools rather than a reason")]
    NotEnabled,
    #[error("{0}")]
    Api(String),
    #[error("unexpected response from the MCP server: {0}")]
    Unexpected(String),
    #[error(transparent)]
    Http(#[from] reqwest::Error),
}

pub struct Mcp {
    http: reqwest::Client,
    url: String,
    token: String,
    /// Set if the server keeps sessions.
    session: Option<String>,
    next_id: AtomicU64,
}

impl Mcp {
    /// Opens a session with the server at `url`.
    pub async fn connect(http: reqwest::Client, url: &str, token: &str) -> Result<Self, McpError> {
        let mut mcp = Self {
            http,
            url: url.to_string(),
            token: token.to_string(),
            session: None,
            next_id: AtomicU64::new(1),
        };
        let params = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": { "name": "tributary", "version": env!("CARGO_PKG_VERSION") },
        });
        let (_, session) = mcp.request("initialize", params).await?;
        mcp.session = session;
        mcp.notify("notifications/initialized").await?;
        Ok(mcp)
    }

    fn post(&self, body: &Value) -> reqwest::RequestBuilder {
        let request = self
            .http
            .post(&self.url)
            .bearer_auth(&self.token)
            .header(ACCEPT, "application/json, text/event-stream")
            .json(body);
        match &self.session {
            Some(session) => request.header(SESSION_HEADER, session),
            None => request,
        }
    }

    /// Sends a request, returning its result and any session id the server
    /// gave.
    async fn request(
        &self,
        method: &str,
        params: Value,
    ) -> Result<(Value, Option<String>), McpError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let body = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let response = self.post(&body).send().await?;
        let status = response.status();
        let challenge = challenge(&response);
        let session = response
            .headers()
            .get(SESSION_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let event_stream = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/event-stream"));
        let text = match response.text().await {
            Err(error) if status.is_success() => return Err(error.into()),
            // The status is the error; the body would only say more.
            text => text.unwrap_or_default(),
        };
        let message = if event_stream {
            event_stream_response(&text, id)
        } else {
            serde_json::from_str(&text).map_err(|e| McpError::Unexpected(e.to_string()))
        };
        // Before looking at the status, as Google doesn't say which it sends
        // this with.
        if let Ok(message) = &message
            && message["error"]["code"] == MISSING_CAPABILITY
        {
            return Err(McpError::ApprovalNeeded(error_message(&message["error"])));
        }
        if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            return Err(refused(method, status, challenge, &text));
        }
        if status == StatusCode::NOT_FOUND && self.session.is_some() {
            return Err(McpError::SessionEnded);
        }
        if !status.is_success() {
            return Err(McpError::Api(format!("the MCP server returned {status}")));
        }
        let message = message?;
        if let Some(error) = message.get("error") {
            return Err(McpError::Api(error_message(error)));
        }
        Ok((message["result"].clone(), session))
    }

    async fn notify(&self, method: &str) -> Result<(), McpError> {
        let body = json!({ "jsonrpc": "2.0", "method": method });
        let response = self.post(&body).send().await?;
        let status = response.status();
        if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            let challenge = challenge(&response);
            let text = response.text().await.unwrap_or_default();
            return Err(refused(method, status, challenge, &text));
        }
        Ok(())
    }

    /// The names of the server's tools.
    pub async fn tool_names(&self) -> Result<Vec<String>, McpError> {
        let (result, _) = self.request(LIST_TOOLS, json!({})).await?;
        Ok(result["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|tool| tool["name"].as_str().map(str::to_string))
            .collect())
    }

    /// Calls a tool, returning its text content.
    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<String, McpError> {
        let (_, text) = self.tool_result(name, arguments).await?;
        Ok(text)
    }

    /// Calls a tool that returns JSON: its structured content, or without
    /// any, its text content parsed.
    pub async fn call_tool_json(&self, name: &str, arguments: Value) -> Result<Value, McpError> {
        let (result, text) = self.tool_result(name, arguments).await?;
        match result.get("structuredContent") {
            Some(content) if !content.is_null() => Ok(content.clone()),
            _ => serde_json::from_str(&text).map_err(|e| McpError::Unexpected(e.to_string())),
        }
    }

    /// Calls a tool, returning its result and the text content in that.
    async fn tool_result(&self, name: &str, arguments: Value) -> Result<(Value, String), McpError> {
        let (result, _) = self
            .request(
                "tools/call",
                json!({ "name": name, "arguments": arguments }),
            )
            .await?;
        let text: Vec<&str> = result["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["type"] == "text")
            .filter_map(|c| c["text"].as_str())
            .collect();
        let text = text.join("\n");
        if result["isError"] == true {
            return Err(McpError::Api(text));
        }
        Ok((result, text))
    }
}

/// A JSON-RPC error's message.
fn error_message(error: &Value) -> String {
    let message = error["message"].as_str().unwrap_or("unknown error");
    message.to_string()
}

/// Why a response refuses the request, from its `WWW-Authenticate` header
/// (e.g. `error="insufficient_scope"`).
fn challenge(response: &reqwest::Response) -> Option<String> {
    let challenge = response.headers().get(WWW_AUTHENTICATE)?;
    challenge.to_str().ok().map(str::to_string)
}

/// The error for a response refusing a `method` request, with the status and
/// whatever the server gave as the reason: a [`challenge`] or the start of a
/// body. Only a 401 rejects the token; a 403 means the token may not do this,
/// not that it's bad.
fn refused(method: &str, status: StatusCode, challenge: Option<String>, body: &str) -> McpError {
    let has_tools =
        || serde_json::from_str::<Value>(body).is_ok_and(|body| body["result"]["tools"].is_array());
    if status == StatusCode::FORBIDDEN && method != LIST_TOOLS && has_tools() {
        return McpError::NotEnabled;
    }
    let mut reason = status.to_string();
    if let Some(challenge) = challenge {
        reason = format!("{reason}: {challenge}");
    }
    let body = body.trim();
    if !body.is_empty() {
        reason = format!("{reason}: {}", cut(body, MAX_REASON));
    }
    if status == StatusCode::UNAUTHORIZED {
        McpError::Rejected(reason)
    } else {
        McpError::Api(format!("the MCP server refused the request ({reason})"))
    }
}

/// The tool named `base`, which gateways may give a suffix (e.g.
/// `search__1a2b3c`).
pub fn find_tool<'a>(names: &'a [String], base: &str) -> Option<&'a str> {
    names
        .iter()
        .map(String::as_str)
        .find(|name| *name == base || name.strip_prefix(base).is_some_and(|s| s.starts_with("__")))
}

/// The message answering request `id` in a server-sent event stream.
fn event_stream_response(text: &str, id: u64) -> Result<Value, McpError> {
    for event in text.split("\n\n") {
        let data: Vec<&str> = event
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .map(str::trim_start)
            .collect();
        if data.is_empty() {
            continue;
        }
        if let Ok(message) = serde_json::from_str::<Value>(&data.join("\n"))
            && message["id"] == id
        {
            return Ok(message);
        }
    }
    Err(McpError::Unexpected(
        "the event stream had no response".to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use wiremock::matchers::body_partial_json;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    /// A client of a server without sessions that answers tool calls with
    /// `answer`.
    async fn answering(answer: ResponseTemplate) -> (MockServer, Mcp) {
        let server = MockServer::start().await;
        Mock::given(body_partial_json(json!({ "method": "initialize" })))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "jsonrpc": "2.0", "id": 1, "result": {} })),
            )
            .mount(&server)
            .await;
        Mock::given(body_partial_json(
            json!({ "method": "notifications/initialized" }),
        ))
        .respond_with(ResponseTemplate::new(202))
        .mount(&server)
        .await;
        Mock::given(body_partial_json(json!({ "method": "tools/call" })))
            .respond_with(answer)
            .mount(&server)
            .await;
        let mcp = Mcp::connect(reqwest::Client::new(), &server.uri(), "token")
            .await
            .unwrap();
        (server, mcp)
    }

    fn result(result: Value) -> ResponseTemplate {
        ResponseTemplate::new(200)
            .set_body_json(json!({ "jsonrpc": "2.0", "id": 2, "result": result }))
    }

    #[tokio::test]
    async fn reads_json_from_structured_or_text_content() {
        let text = |text: &str| json!([{ "type": "text", "text": text }]);
        for (answer, expected) in [
            // Structured content is used rather than the text.
            (
                json!({ "content": text("Found 1"), "structuredContent": { "n": 1 } }),
                json!({ "n": 1 }),
            ),
            (json!({ "structuredContent": {} }), json!({})),
            (json!({ "content": text("{\"n\": 2}") }), json!({ "n": 2 })),
        ] {
            let (_server, mcp) = answering(result(answer)).await;
            assert_eq!(mcp.call_tool_json("t", json!({})).await.unwrap(), expected);
        }

        let (_server, mcp) = answering(result(json!({ "content": text("Found 1") }))).await;
        assert!(matches!(
            mcp.call_tool_json("t", json!({})).await,
            Err(McpError::Unexpected(_))
        ));

        let failed = json!({ "content": text("No such thing"), "isError": true });
        let (_server, mcp) = answering(result(failed)).await;
        let error = mcp.call_tool_json("t", json!({})).await.unwrap_err();
        assert!(matches!(&error, McpError::Api(message) if message == "No such thing"));
    }

    #[tokio::test]
    async fn recognises_calls_needing_approval_whatever_the_status() {
        let error = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "error": { "code": -32021, "message": "Confirm it" },
        });
        let mut answers: Vec<ResponseTemplate> = [200, 400, 401, 403, 404]
            .map(|status| ResponseTemplate::new(status).set_body_json(&error))
            .into();
        answers.push(
            ResponseTemplate::new(403)
                .set_body_raw(format!("data: {error}\n\n"), "text/event-stream"),
        );
        for answer in answers {
            let (_server, mcp) = answering(answer).await;
            let error = mcp.call_tool("t", json!({})).await.unwrap_err();
            assert!(
                matches!(&error, McpError::ApprovalNeeded(message) if message == "Confirm it"),
                "{error:?}"
            );
        }
    }

    #[tokio::test]
    async fn only_a_401_rejects_the_token() {
        let body =
            json!({ "jsonrpc": "2.0", "id": 2, "error": { "code": -32000, "message": "No" } });
        let refusal = |status| {
            ResponseTemplate::new(status)
                .insert_header("www-authenticate", "Bearer error=\"invalid_token\"")
                .set_body_json(&body)
        };
        let (_server, mcp) = answering(refusal(401)).await;
        let error = mcp.call_tool("t", json!({})).await.unwrap_err();
        assert!(matches!(&error, McpError::Rejected(_)), "{error:?}");
        // With what the server said.
        let message = error.to_string();
        assert!(message.contains("invalid_token"), "{message}");
        assert!(message.contains("-32000"), "{message}");

        let (_server, mcp) = answering(refusal(403)).await;
        let error = mcp.call_tool("t", json!({})).await.unwrap_err();
        assert!(matches!(&error, McpError::Api(_)), "{error:?}");
    }

    #[tokio::test]
    async fn recognises_servers_that_arent_enabled() {
        let tools = json!({ "result": { "tools": [{ "name": "t" }] } });
        let answer = ResponseTemplate::new(403).set_body_json(&tools);
        let (server, mcp) = answering(answer.clone()).await;
        let error = mcp.call_tool("t", json!({})).await.unwrap_err();
        assert!(matches!(&error, McpError::NotEnabled), "{error:?}");

        // Already when connecting, whichever request is refused.
        for method in ["notifications/initialized", "initialize"] {
            Mock::given(body_partial_json(json!({ "method": method })))
                .respond_with(answer.clone())
                .with_priority(1)
                .mount(&server)
                .await;
            let error = Mcp::connect(reqwest::Client::new(), &server.uri(), "token")
                .await
                .err()
                .unwrap();
            assert!(matches!(&error, McpError::NotEnabled), "{error:?}");
        }
    }

    #[test]
    fn long_refusals_are_cut() {
        for status in [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN] {
            let error = refused("tools/call", status, None, &"x".repeat(5000)).to_string();
            let start = format!("{status}: {}…)", "x".repeat(MAX_REASON));
            assert!(error.ends_with(&start), "{error}");
        }
    }

    #[test]
    fn finds_tools_with_gateway_suffixes() {
        let names = vec![
            "search_public".to_string(),
            "search_public_and_private__1a2b".to_string(),
        ];
        assert_eq!(find_tool(&names, "search_public"), Some("search_public"));
        assert_eq!(
            find_tool(&names, "search_public_and_private"),
            Some("search_public_and_private__1a2b")
        );
        assert_eq!(find_tool(&names, "search"), None);
    }

    #[test]
    fn reads_responses_from_event_streams() {
        let stream = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"note\"}\n\n\
                      event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"ok\":true}}\n\n";
        assert_eq!(
            event_stream_response(stream, 3).unwrap()["result"]["ok"],
            true
        );
        assert!(event_stream_response(stream, 4).is_err());
    }
}
