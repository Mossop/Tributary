//! Lists Slack messages: saved ones or to-dos. Slack is reached through an
//! MCP gateway (e.g. Runlayer) offering Slack's MCP tools, authenticated with
//! a personal access token, as workspaces may not allow adding a Slack app.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, bail};
use async_trait::async_trait;
use chrono::{NaiveDate, NaiveTime};
use chrono_tz::Tz;
use serde_json::{Value, json};

use super::{
    CONNECT_TIMEOUT, Capabilities, Field, FieldKind, FieldOption, ItemKind, QuickAction,
    REQUEST_TIMEOUT, Source, SourceEntry, SourceError, SourceItem, SourceType, SummarizableString,
    check_api_url, references,
};
use crate::accounts::{Account, Accounts, SLACK};
use crate::mcp::{self, Mcp, McpError};

pub mod results;
pub mod todos;

use results::Message;
use todos::{Todo, TodoSource};

pub const ICON: &str = "https://slack.com/favicon.ico";

/// The search tool, which sees every channel and DM the user can.
const SEARCH_TOOL: &str = "slack_search_public_and_private";
/// Gives the current user's profile.
const PROFILE_TOOL: &str = "slack_read_user_profile";
/// Lists the current user's to-dos.
const LIST_TODOS_TOOL: &str = "slack_list_todos";
/// Completes or reschedules one of the current user's to-dos.
const UPDATE_TODO_TOOL: &str = "slack_update_todo";
/// To-dos per page, the most the tool returns.
const TODOS_PAGE_SIZE: u32 = 50;
/// The quick action completing a to-do.
const COMPLETE: &str = "complete";
/// The `show` value listing to-dos.
const TODOS: &str = "todos";
/// Results per page, the most the tool returns.
const PAGE_SIZE: u32 = 20;
/// Stops runaway paging. Reaching it with more pages to come fails the fetch
/// (except for the search enriching to-dos), rather than leaving items out
/// without a sign; pages can be short or even empty, so it's generous.
const MAX_PAGES: usize = 20;
/// The pages of the search enriching to-dos that are read: it finds
/// completed to-dos' messages too, newest first, so it only ever grows.
const ENRICHING_PAGES: usize = 5;
/// The statuses of unfinished to-dos, each listed with its own paging.
const UNFINISHED: &[&str] = &["pending", "snoozed"];

/// What a source shows: `(value, search filter, label, what the user did to
/// its messages, for their context)`.
const SHOW: &[(&str, &str, &str, &str)] = &[
    (
        "saved",
        "is:saved",
        "Saved messages",
        "saved a Slack message",
    ),
    (
        "todos",
        "is:todos",
        "To-dos",
        "marked a Slack message as a to-do",
    ),
];

pub fn source_type() -> SourceType {
    SourceType::new(
        "slack",
        "Slack",
        vec![
            Field {
                key: "account",
                label: "Slack account",
                kind: FieldKind::Account,
                required: true,
                placeholder: None,
                help: None,
                provider: Some(SLACK),
                shown_when: None,
            },
            Field {
                key: "show",
                label: "Show",
                kind: FieldKind::Select,
                required: true,
                placeholder: None,
                help: None,
                provider: None,
                shown_when: None,
            },
        ],
        |config, context| {
            let account = config["account"].as_str().unwrap_or_default().to_string();
            let (show, filter, done) = config["show"]
                .as_str()
                .and_then(|show| SHOW.iter().find(|(value, ..)| *value == show))
                .map(|(show, filter, _, done)| (*show, *filter, *done))
                .ok_or_else(|| anyhow!("Choose what to show"))?;
            Ok(Arc::new(SlackSource {
                accounts: context.accounts.clone(),
                account,
                filter,
                done,
                todos: show == TODOS,
                timezone: context.timezone,
                due_times: Mutex::new(None),
                session: tokio::sync::Mutex::new(None),
            }))
        },
    )
    .with_icon(ICON)
    .with_capabilities(Capabilities::EDIT_DUE)
    .with_options(|_, _, _| {
        Box::pin(async {
            Ok(SHOW
                .iter()
                .map(|(value, _, label, _)| FieldOption {
                    value: value.to_string(),
                    label: label.to_string(),
                })
                .collect())
        })
    })
}

pub fn http() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent("tributary")
        .timeout(REQUEST_TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        .build()
}

/// A connection to the gateway at `url`, and the names of its tools.
async fn connect(url: &str, token: &str) -> Result<(Mcp, Vec<String>), McpError> {
    let mcp = Mcp::connect(http()?, url, token).await?;
    let names = mcp.tool_names().await?;
    Ok((mcp, names))
}

/// An open session with a gateway, reused by a source's requests until the
/// token or URL changes or the gateway ends it.
struct Session {
    url: String,
    token: String,
    mcp: Mcp,
    /// The gateway's tools, listed once per session.
    names: Vec<String>,
}

/// The name of the tool `base` among `names`, or an error saying the
/// gateway lacks `what`.
fn tool(names: &[String], base: &str, what: &str) -> Result<String, McpError> {
    mcp::find_tool(names, base)
        .map(str::to_string)
        .ok_or_else(|| McpError::Api(format!("the MCP server doesn't offer Slack {what}")))
}

/// Checks a gateway and token, returning the Slack user's handle.
pub async fn current_user(url: &str, token: &str) -> Result<String, McpError> {
    let (mcp, names) = connect(url, token).await?;
    tool(&names, SEARCH_TOOL, "search")?;
    let profile = tool(&names, PROFILE_TOOL, "profiles")?;
    let output = mcp
        .call_tool(&profile, json!({ "response_format": "concise" }))
        .await?;
    handle(&output).ok_or_else(|| McpError::Unexpected("no user in the profile".to_string()))
}

/// The handle in a concise profile, whose first line is `handle (Name)`.
fn handle(output: &str) -> Option<String> {
    let text = serde_json::from_str::<Value>(output)
        .ok()
        .and_then(|json| json["result"].as_str().map(str::to_string))
        .unwrap_or_else(|| output.to_string());
    let first = text.lines().next()?.trim();
    let handle = first.split_once(" (").map_or(first, |(handle, _)| handle);
    (!handle.is_empty()).then(|| handle.to_string())
}

pub struct SlackSource {
    accounts: Arc<Accounts>,
    account: String,
    filter: &'static str,
    /// What the user did to the messages, e.g. "saved a Slack message".
    done: &'static str,
    /// Lists to-dos (with `slack_list_todos`) rather than saved messages.
    todos: bool,
    /// The server's time zone, which to-dos' local times are read in.
    timezone: Tz,
    /// The time of day each to-do was due when last fetched, by its id, which
    /// changing its due date keeps. None until they've been listed.
    due_times: Mutex<Option<HashMap<String, NaiveTime>>>,
    /// The session with the gateway, kept across polls so each doesn't open
    /// another. The lock is held while connecting, so callers at the same
    /// time share one session; it's not held while the session is used.
    session: tokio::sync::Mutex<Option<Arc<Session>>>,
}

impl SlackSource {
    /// The messages the search finds with `filter`. For to-dos, whose
    /// messages it just enriches, only the first [`ENRICHING_PAGES`] pages
    /// are read; otherwise more than [`MAX_PAGES`] is an error.
    async fn messages(&self, session: &Session) -> Result<Vec<Message>, McpError> {
        let (mcp, names) = (&session.mcp, &session.names);
        let search = tool(names, SEARCH_TOOL, "search")?;
        let mut messages = Vec::new();
        let mut cursor = None;
        let pages = if self.todos {
            ENRICHING_PAGES
        } else {
            MAX_PAGES
        };
        for _ in 0..pages {
            let mut arguments = json!({
                "filters": self.filter,
                "natural_language_query": "",
                "sort": "timestamp",
                "limit": PAGE_SIZE,
                "include_context": false,
            });
            if let Some(cursor) = cursor {
                arguments["cursor"] = json!(cursor);
            }
            let page = results::parse_page(&mcp.call_tool(&search, arguments).await?)
                .map_err(McpError::Unexpected)?;
            messages.extend(page.messages);
            cursor = page.cursor;
            if cursor.is_none() {
                break;
            }
        }
        if cursor.is_some() && !self.todos {
            return Err(McpError::Api(format!(
                "there are more than {MAX_PAGES} pages of saved messages"
            )));
        }
        Ok(messages)
    }

    /// The unfinished to-dos, pending or snoozed, noting their `due_times`.
    async fn list_todos(&self, session: &Session) -> Result<Vec<Todo>, McpError> {
        let (mcp, names) = (&session.mcp, &session.names);
        let list = tool(names, LIST_TODOS_TOOL, "to-dos")?;
        let mut todos: Vec<Todo> = Vec::new();
        for status in UNFINISHED {
            // A cursor is only valid for the status it was given for.
            let mut cursor = None;
            for _ in 0..MAX_PAGES {
                let mut arguments = json!({ "status": status, "limit": TODOS_PAGE_SIZE });
                if let Some(cursor) = cursor {
                    arguments["cursor"] = json!(cursor);
                }
                let page =
                    todos::parse_page(&mcp.call_tool(&list, arguments).await?, self.timezone)
                        .map_err(McpError::Unexpected)?;
                for todo in page.todos {
                    if !todos.iter().any(|t| t.id == todo.id) {
                        todos.push(todo);
                    }
                }
                cursor = page.cursor;
                if cursor.is_none() {
                    break;
                }
            }
            if cursor.is_some() {
                return Err(McpError::Api(format!(
                    "there are more than {MAX_PAGES} pages of {status} to-dos"
                )));
            }
        }
        *self.due_times.lock().unwrap() = Some(
            todos
                .iter()
                .filter_map(|todo| Some((todo.id.clone(), todo.due_time?)))
                .collect(),
        );
        Ok(todos)
    }

    /// The session for `url` and `token`: the open one if it was made with
    /// them, or a new one.
    async fn session(&self, url: &str, token: &str) -> Result<Arc<Session>, McpError> {
        let mut current = self.session.lock().await;
        if let Some(session) = current.as_ref()
            && session.url == url
            && session.token == token
        {
            return Ok(session.clone());
        }
        let (mcp, names) = connect(url, token).await?;
        let session = Arc::new(Session {
            url: url.to_string(),
            token: token.to_string(),
            mcp,
            names,
        });
        *current = Some(session.clone());
        Ok(session)
    }

    /// Runs `requests` in the session for `url` and `token`. If the gateway
    /// ended the session, they run once more in a new one.
    async fn in_session<T, F, Fut>(
        &self,
        url: &str,
        token: &str,
        requests: F,
    ) -> Result<T, McpError>
    where
        F: Fn(Arc<Session>) -> Fut,
        Fut: Future<Output = Result<T, McpError>>,
    {
        let session = self.session(url, token).await?;
        match requests(session.clone()).await {
            Err(McpError::SessionEnded) => {
                self.forget(&session).await;
                requests(self.session(url, token).await?).await
            }
            Err(error @ McpError::Rejected(_)) => {
                // Reconnecting the account may save the same token again.
                self.forget(&session).await;
                Err(error)
            }
            result => result,
        }
    }

    /// Forgets `session` if it's still the open one; another caller may have
    /// replaced it already.
    async fn forget(&self, session: &Arc<Session>) {
        let mut current = self.session.lock().await;
        if current.as_ref().is_some_and(|s| Arc::ptr_eq(s, session)) {
            *current = None;
        }
    }

    async fn fetch_items(
        &self,
        account: &Account,
        session: &Session,
    ) -> Result<Vec<SourceItem>, McpError> {
        let messages = self.messages(session).await?;
        if !self.todos {
            return Ok(messages.iter().map(|m| item(m, self.done)).collect());
        }
        let todos = self.list_todos(session).await?;
        let messages: HashMap<(&str, &str), &Message> = messages
            .iter()
            .map(|m| ((m.channel_id.as_str(), m.ts.as_str()), m))
            .collect();
        let workspace = account.workspace_id.as_deref();
        Ok(todos
            .iter()
            // A guard, as only unfinished ones are asked for.
            .filter(|todo| !todo.completed)
            .filter_map(|todo| todo_item(todo, &messages, self.done, workspace))
            .collect())
    }

    /// The account and its token and MCP server URL.
    async fn connection(&self) -> anyhow::Result<(Account, String, String)> {
        let (account, token) = self.accounts.token(&self.account, SLACK, "Slack").await?;
        let Some(url) = account.api_url.clone() else {
            bail!("Slack account {} has no MCP server URL", account.name);
        };
        check_api_url(&url).map_err(anyhow::Error::msg)?;
        Ok((account, token, url))
    }

    /// The error for a failed request, marking the account revoked if the
    /// token was rejected.
    fn failed(&self, account: &Account, error: McpError) -> anyhow::Error {
        match error {
            McpError::Rejected(_) => {
                self.accounts.mark_revoked(&self.account);
                anyhow!(
                    "Slack account {} needs reconnecting in settings",
                    account.name
                )
            }
            error => anyhow!("Slack request failed: {error}"),
        }
    }

    async fn items(&self) -> anyhow::Result<Vec<SourceItem>> {
        let (account, token, url) = self.connection().await?;
        let account = &account;
        self.in_session(&url, &token, |session| async move {
            self.fetch_items(account, &session).await
        })
        .await
        .map_err(|error| self.failed(account, error))
    }

    /// The time of day the to-do `id` is due, if it has one. The to-dos are
    /// listed if they haven't been yet, as before the source's first fetch.
    async fn due_time(&self, id: &str) -> anyhow::Result<Option<NaiveTime>> {
        let known = |times: &Option<HashMap<String, NaiveTime>>| {
            times.as_ref().map(|times| times.get(id).copied())
        };
        if let Some(time) = known(&self.due_times.lock().unwrap()) {
            return Ok(time);
        }
        let (account, token, url) = self.connection().await?;
        self.in_session(&url, &token, |session| async move {
            self.list_todos(&session).await
        })
        .await
        .map_err(|error| self.failed(&account, error))?;
        Ok(known(&self.due_times.lock().unwrap()).flatten())
    }

    /// Calls `slack_update_todo` for the to-do `id` with `changes`.
    async fn update_todo(&self, id: &str, changes: Value) -> anyhow::Result<()> {
        let (account, token, url) = self.connection().await?;
        let mut arguments = changes;
        arguments["todo_id"] = json!(id);
        self.in_session(&url, &token, |session| {
            let arguments = arguments.clone();
            async move {
                let update = tool(&session.names, UPDATE_TODO_TOOL, "to-do updates")?;
                session.mcp.call_tool(&update, arguments).await
            }
        })
        .await
        .map(|_| ())
        .map_err(|error| self.failed(&account, error))
    }
}

/// A to-do's quick actions.
fn todo_actions() -> Vec<QuickAction> {
    vec![QuickAction {
        id: COMPLETE.to_string(),
        label: "Mark complete".to_string(),
        icon: "symbol:check_circle".to_string(),
        url: None,
    }]
}

/// The item for a to-do, using the search's copy of its message if it has
/// one. Salesforce tasks are left out, and so are to-dos without a link
/// unless the account's `workspace` id gives them one.
///
/// A to-do's URL and times are always its own, so it stays the same item
/// (with its group's state) whether or not its message is in the search's
/// results; the search's copy only adds the channel, sender and whole text.
fn todo_item(
    todo: &Todo,
    messages: &HashMap<(&str, &str), &Message>,
    done: &str,
    workspace: Option<&str>,
) -> Option<SourceItem> {
    let mut item = match &todo.source {
        TodoSource::Salesforce => return None,
        TodoSource::Message { channel_id, ts } => {
            let url = todo.link.clone().unwrap_or_else(|| {
                references::slack_message(channel_id, ts)
                    .url()
                    .unwrap_or_default()
            });
            let mut item = match messages.get(&(channel_id.as_str(), ts.as_str())) {
                Some(message) => item(message, done),
                // Only what the to-do says about it.
                None => item(
                    &Message {
                        channel_id: channel_id.clone(),
                        channel: channel_id.clone(),
                        from: None,
                        ts: ts.clone(),
                        time: todo.created,
                        permalink: url.clone(),
                        text: todo.title.clone(),
                    },
                    done,
                ),
            };
            item.url = url;
            item.modified = todo.created;
            item.created = Some(todo.created);
            item
        }
        TodoSource::Other => {
            let url = todo.link.clone().or_else(|| {
                workspace.map(|id| format!("https://app.slack.com/client/{id}/to-dos#{}", todo.id))
            })?;
            let text = results::plain_text(&todo.title);
            let mut refs = vec![references::slack_todo(&todo.id)];
            for reference in references::in_text(&todo.title) {
                references::push(&mut refs, reference);
            }
            SourceItem {
                editable_description: None,
                id: String::new(),
                kind: ItemKind::Task,
                title: title(&text, "Slack to-do"),
                url,
                icon: None,
                modified: todo.created,
                created: Some(todo.created),
                description: None,
                due: None,
                actions: Vec::new(),
                scheduled: None,
                due_from: None,
                author_active: None,
                references: refs,
                link: None,
                context: Some(format!(
                    "The user made a Slack to-do: \"{}\"",
                    quoted(&text)
                )),
                links_text: Some(todo.title.clone()),
            }
        }
    };
    item.id = todo.id.clone();
    item.due = todo.due;
    item.actions = todo_actions();
    Some(item)
}

/// The longest title, in characters; longer ones are cut.
const TITLE_LENGTH: usize = 200;

/// Plain text's words on one line, cut to [`TITLE_LENGTH`], for a context.
fn quoted(text: &str) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut quoted: String = words.chars().take(TITLE_LENGTH).collect();
    if words.chars().count() > TITLE_LENGTH {
        quoted.push('…');
    }
    quoted
}

/// Plain text's first line, cut to [`TITLE_LENGTH`], or `fallback` if it has
/// none. If that leaves anything out the model writes the title from the
/// whole text.
fn title(text: &str, fallback: &str) -> SummarizableString {
    let first = match text.lines().map(str::trim).find(|l| !l.is_empty()) {
        Some(line) if line.chars().count() > TITLE_LENGTH => {
            format!("{}…", line.chars().take(TITLE_LENGTH).collect::<String>())
        }
        Some(line) => line.to_string(),
        None => return fallback.into(),
    };
    if first == text.trim() {
        first.into()
    } else {
        SummarizableString::summarize(text, first)
    }
}

/// The item for a message the user `done` something to, e.g. "saved a
/// Slack message".
fn item(message: &Message, done: &str) -> SourceItem {
    let text = results::plain_text(&message.text);
    let mut context = format!("The user {done}");
    if let Some(from) = &message.from {
        context.push_str(&format!(" from {from}"));
    }
    context.push_str(&format!(" in {}", message.channel));
    let quoted = quoted(&text);
    if !quoted.is_empty() {
        context.push_str(&format!(": \"{quoted}\""));
    }
    let title = title(&text, &format!("Message in {}", message.channel));
    let description = match &message.from {
        Some(from) => format!("{} · from {from}", message.channel),
        None => message.channel.clone(),
    };
    let itself = references::slack_message(&message.channel_id, &message.ts);
    // Opens in the app, whichever workspace it's in.
    let link = itself.url();
    let mut refs = vec![itself];
    // The raw text, which has the URLs that links hide.
    for reference in references::in_text(&message.text) {
        references::push(&mut refs, reference);
    }
    SourceItem {
        editable_description: None,
        id: format!("{}/{}", message.channel_id, message.ts),
        kind: ItemKind::Task,
        title,
        url: message.permalink.clone(),
        icon: None,
        modified: message.time,
        created: Some(message.time),
        description: Some(description.into()),
        due: None,
        actions: Vec::new(),
        scheduled: None,
        due_from: None,
        author_active: None,
        references: refs,
        link,
        context: Some(context),
        links_text: Some(message.text.clone()),
    }
}

#[async_trait]
impl Source for SlackSource {
    fn icon(&self) -> String {
        ICON.to_string()
    }

    fn capabilities(&self) -> Option<Capabilities> {
        Some(if self.todos {
            Capabilities::EDIT_DUE
        } else {
            Capabilities::default()
        })
    }

    async fn fetch(&self) -> Result<Vec<SourceEntry>, SourceError> {
        let items = self
            .items()
            .await
            .map_err(|error| SourceError::Message(format!("{error:#}")))?;
        Ok(items.into_iter().map(SourceEntry::Item).collect())
    }

    async fn perform(&self, item_id: &str, action: &str) -> Result<(), SourceError> {
        if !self.todos || action != COMPLETE {
            return Err(SourceError::Message(format!("unknown action {action}")));
        }
        self.update_todo(item_id, json!({ "status": "completed" }))
            .await
            .map_err(|error| SourceError::Message(format!("{error:#}")))
    }

    async fn set_due(&self, item_id: &str, due: Option<NaiveDate>) -> Result<bool, SourceError> {
        if !self.todos {
            return Ok(false);
        }
        let update = async {
            let time = match due {
                Some(_) => self.due_time(item_id).await?,
                None => None,
            };
            self.update_todo(item_id, json!({ "date_due": date_due(due, time) }))
                .await
        };
        update
            .await
            .map(|()| true)
            .map_err(|error| SourceError::Message(format!("{error:#}")))
    }
}

/// `slack_update_todo`'s `date_due`, or "0" to clear it, at `time` on the date
/// or else 9am. Slack reads a time without a zone as local time in the user's
/// Slack time zone, the one it prints to-dos' times in, so those can be sent
/// back as they are.
fn date_due(due: Option<NaiveDate>, time: Option<NaiveTime>) -> String {
    match due {
        Some(due) => match time {
            Some(time) => format!("{due} {}", time.format("%H:%M:%S")),
            None => format!("{due} 09:00:00"),
        },
        None => "0".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use chrono::DateTime;

    use super::*;

    #[test]
    fn reads_the_handle_from_a_profile() {
        assert_eq!(
            handle(r#"{"result":"alice (Alice Example)\nExample Org\n"}"#).as_deref(),
            Some("alice")
        );
        assert_eq!(handle("bob\n").as_deref(), Some("bob"));
        assert_eq!(handle(r#"{"result":""}"#), None);
    }

    #[test]
    fn formats_due_dates_for_slack() {
        let due = NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
        let time = NaiveTime::from_hms_opt(18, 45, 48);
        assert_eq!(date_due(Some(due), time), "2026-12-12 18:45:48");
        assert_eq!(date_due(Some(due), None), "2026-12-12 09:00:00");
        assert_eq!(date_due(None, time), "0");
    }

    fn todo(source: TodoSource, link: Option<&str>) -> Todo {
        Todo {
            id: "T1".into(),
            title: "Read <https://bugzilla.mozilla.org/show_bug.cgi?id=7|the bug>".into(),
            completed: false,
            due: NaiveDate::from_ymd_opt(2026, 12, 12),
            due_time: None,
            source,
            created: DateTime::from_timestamp(1_795_600_000, 0).unwrap(),
            link: link.map(str::to_string),
        }
    }

    #[test]
    fn maps_to_dos_to_items() {
        let message = Message {
            channel_id: "C1".into(),
            channel: "#general".into(),
            from: Some("Alice".into()),
            ts: "1795694773.642799".into(),
            time: DateTime::from_timestamp(1_795_694_773, 0).unwrap(),
            permalink: "https://example.slack.com/archives/C1/p1795694773642799".into(),
            text: "The whole message".into(),
        };
        let found = HashMap::from([(("C1", "1795694773.642799"), &message)]);
        let done = "marked a Slack message as a to-do";
        let in_c1 = TodoSource::Message {
            channel_id: "C1".into(),
            ts: "1795694773.642799".into(),
        };

        // The search's copy of the message.
        let item = todo_item(&todo(in_c1.clone(), None), &found, done, None).unwrap();
        assert_eq!(item.id, "T1");
        assert_eq!(item.title.summarized, "The whole message");
        // The first line is all of it.
        assert!(!item.title.needs_summarizing);
        assert_eq!(
            item.description.as_ref().map(|d| d.summarized.as_str()),
            Some("#general · from Alice")
        );
        assert_eq!(item.due, NaiveDate::from_ymd_opt(2026, 12, 12));
        assert_eq!(item.actions, todo_actions());

        // Identified and dated by the to-do, found or not.
        let linked = todo(
            in_c1.clone(),
            Some("https://example.slack.com/archives/C1/p1"),
        );
        let found_item = todo_item(&linked, &found, done, None).unwrap();
        let alone_item = todo_item(&linked, &HashMap::new(), done, None).unwrap();
        for item in [&found_item, &alone_item] {
            assert_eq!(item.url, "https://example.slack.com/archives/C1/p1");
            assert_eq!(item.created, Some(linked.created));
            assert_eq!(item.modified, linked.created);
            assert_eq!(
                item.link.as_deref(),
                Some("https://app.slack.com/messages/C1/p1795694773642799")
            );
        }
        // Without a link of its own, the message's in the app.
        let item = todo_item(&todo(in_c1.clone(), None), &found, done, None).unwrap();
        assert_eq!(
            item.url,
            "https://app.slack.com/messages/C1/p1795694773642799"
        );

        // Only the to-do.
        let item = todo_item(
            &todo(in_c1, Some("https://example.slack.com/archives/C1/p1")),
            &HashMap::new(),
            done,
            None,
        )
        .unwrap();
        assert_eq!(item.id, "T1");
        assert_eq!(item.title.summarized, "Read the bug");
        assert_eq!(
            item.description.as_ref().map(|d| d.summarized.as_str()),
            Some("C1")
        );
        assert_eq!(item.url, "https://example.slack.com/archives/C1/p1");
        assert_eq!(
            item.references,
            [
                references::slack_message("C1", "1795694773.642799"),
                references::bugzilla(7)
            ]
        );

        // Reminders link to the to-dos page, if the workspace is known.
        let reminder = todo(TodoSource::Other, None);
        assert_eq!(todo_item(&reminder, &found, done, None), None);
        let item = todo_item(&reminder, &found, done, Some("E1")).unwrap();
        assert_eq!(item.url, "https://app.slack.com/client/E1/to-dos#T1");
        assert_eq!(item.title.summarized, "Read the bug");
        assert_eq!(item.link, None);
        assert_eq!(
            item.references,
            [references::slack_todo("T1"), references::bugzilla(7)]
        );
        assert_eq!(
            item.context.as_deref(),
            Some("The user made a Slack to-do: \"Read the bug\"")
        );
        assert_eq!(item.actions, todo_actions());

        assert_eq!(
            todo_item(
                &todo(TodoSource::Salesforce, Some("https://x.test")),
                &found,
                done,
                Some("E1")
            ),
            None
        );
    }

    #[test]
    fn maps_messages_to_items() {
        let message = Message {
            channel_id: "C1".into(),
            channel: "#general".into(),
            from: Some("Alice".into()),
            ts: "1795694773.642799".into(),
            time: DateTime::from_timestamp(1_795_694_773, 0).unwrap(),
            permalink: "https://example.slack.com/archives/C1/p1795694773642799".into(),
            text: "\nSee <https://bugzilla.mozilla.org/show_bug.cgi?id=123|the bug>\nmore".into(),
        };
        let item = item(&message, "saved a Slack message");
        assert_eq!(item.id, "C1/1795694773.642799");
        // The model writes the title from the whole message, as the first
        // line leaves some out.
        assert_eq!(item.title.summarized, "See the bug");
        assert_eq!(item.title.original, "See the bug\nmore");
        assert!(item.title.needs_summarizing);
        assert_eq!(
            item.description.as_ref().map(|d| d.summarized.as_str()),
            Some("#general · from Alice")
        );
        assert_eq!(
            item.context.as_deref(),
            Some("The user saved a Slack message from Alice in #general: \"See the bug more\"")
        );
        assert_eq!(item.url, message.permalink);
        assert_eq!(
            item.link.as_deref(),
            Some("https://app.slack.com/messages/C1/p1795694773642799")
        );
        assert_eq!(item.created, Some(message.time));
        // Itself first.
        assert_eq!(
            item.references,
            [
                references::slack_message("C1", "1795694773.642799"),
                references::bugzilla(123)
            ]
        );

        let empty = Message {
            text: String::new(),
            from: None,
            ..message
        };
        let item = super::item(&empty, "marked a Slack message as a to-do");
        assert_eq!(item.title.summarized, "Message in #general");
        assert_eq!(
            item.description.as_ref().map(|d| d.summarized.as_str()),
            Some("#general")
        );
        assert_eq!(
            item.context.as_deref(),
            Some("The user marked a Slack message as a to-do in #general")
        );
    }
}
