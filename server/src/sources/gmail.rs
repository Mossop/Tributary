//! Lists Gmail conversations matching a search, with quick actions to mark
//! them read, to archive them and to unstar them.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use anyhow::{Context as _, anyhow};
use async_trait::async_trait;
use chrono::DateTime;
use futures::{StreamExt as _, TryStreamExt as _, stream};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Field, FieldKind, ITEM_REQUESTS, ItemKind, QuickAction, Source, SourceContext, SourceEntry,
    SourceError, SourceItem, SourceType, SummarizableString, references,
};
use crate::accounts::{self, Accounts, GOOGLE};
use crate::google;

const ICON: &str = "https://www.gstatic.com/images/branding/product/1x/gmail_2020q4_48dp.png";
/// Reading messages and changing their labels, which marking them read,
/// archiving and unstarring them needs.
const SCOPE: &str = "https://www.googleapis.com/auth/gmail.modify";
const MARK_READ: &str = "mark-read";
const ARCHIVE: &str = "archive";
const UNSTAR: &str = "unstar";
const UNREAD: &str = "UNREAD";
const INBOX: &str = "INBOX";
const STARRED: &str = "STARRED";
/// Messages that aren't part of the conversation as others see it: the
/// user's unsent replies, and what was deleted or marked as spam.
const IGNORED: [&str; 3] = ["DRAFT", "TRASH", "SPAM"];
/// The most conversations a source lists.
const MAX_THREADS: &str = "100";

#[derive(Debug, Clone, Deserialize)]
pub struct GmailConfig {
    pub account: String,
    pub query: String,
}

pub fn source_type() -> SourceType {
    SourceType::new(
        "gmail",
        "Gmail",
        vec![
            Field {
                key: "account",
                label: "Google account",
                kind: FieldKind::Account,
                required: true,
                placeholder: None,
                help: None,
                provider: Some(GOOGLE),
                shown_when: None,
            },
            Field {
                key: "query",
                label: "Search",
                kind: FieldKind::Text,
                required: true,
                placeholder: Some("is:unread in:inbox"),
                help: Some("Any Gmail search. Shows up to 100 conversations, most recent first."),
                provider: None,
                shown_when: None,
            },
        ],
        |config, context| {
            let config: GmailConfig = serde_json::from_value(config.clone())?;
            Ok(Arc::new(GmailSource::new(context, config)?))
        },
    )
    .with_icon(ICON)
    .with_scope(GOOGLE, SCOPE)
}

#[derive(Deserialize)]
struct ThreadList {
    #[serde(default)]
    threads: Vec<ThreadRef>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadRef {
    id: String,
    /// The last change to the conversation, including to its messages'
    /// labels.
    history_id: Option<String>,
}

/// A conversation's item (`None` if it had no messages) as last read, for
/// the account's address, while it was listed with `history_id`.
struct Read {
    history_id: String,
    email: String,
    item: Option<SourceItem>,
}

/// A conversation, with its messages oldest first.
#[derive(Deserialize)]
struct Thread {
    id: String,
    #[serde(default)]
    messages: Vec<Message>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Message {
    #[serde(default)]
    label_ids: Vec<String>,
    #[serde(default)]
    snippet: String,
    /// Milliseconds since the epoch, as a string.
    internal_date: String,
    #[serde(default)]
    payload: Payload,
}

/// A message, or a part of a multipart one.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Payload {
    #[serde(default)]
    headers: Vec<Header>,
    #[serde(default)]
    mime_type: String,
    #[serde(default)]
    body: Body,
    #[serde(default)]
    parts: Vec<Payload>,
}

#[derive(Default, Deserialize)]
struct Body {
    /// Base64url encoded. Attachments have an id to fetch them by instead.
    data: Option<String>,
}

impl Payload {
    /// Its body's text, if it has one in this part.
    fn decoded(&self) -> Option<String> {
        use base64::Engine as _;
        let data = self.body.data.as_deref()?;
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(data.trim_end_matches('='))
            .ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Appends the text of its plain text and HTML parts to `text`.
    fn add_text(&self, text: &mut String) {
        if matches!(self.mime_type.as_str(), "text/plain" | "text/html")
            && let Some(decoded) = self.decoded()
        {
            text.push('\n');
            text.push_str(&decoded);
        }
        for part in &self.parts {
            part.add_text(text);
        }
    }

    /// The text of its first part of type `mime_type`.
    fn part(&self, mime_type: &str) -> Option<String> {
        if self.mime_type == mime_type
            && let Some(decoded) = self.decoded()
        {
            return Some(decoded);
        }
        self.parts.iter().find_map(|part| part.part(mime_type))
    }

    /// The message's text: its plain text part, or else its HTML part as
    /// text, without quoted lines (`> ...`) or blank ones.
    fn body_text(&self) -> String {
        let text = self
            .part("text/plain")
            .or_else(|| self.part("text/html").map(|html| html_text(&html)))
            .unwrap_or_default();
        text.lines()
            .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|line| !line.is_empty() && !line.starts_with('>'))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// What HTML hides: styles, scripts, its head and comments.
static HTML_HIDDEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?is)<style\b.*?</style\s*>|<script\b.*?</script\s*>|<head\b.*?</head\s*>|<!--.*?-->",
    )
    .unwrap()
});
/// Tags that end a line.
static HTML_BREAK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<br\b[^>]*>|</(p|div|tr|li|h[1-6]|table)\s*>").unwrap());
static HTML_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<[^>]*>").unwrap());

/// HTML's text, roughly: enough for the model to read.
fn html_text(html: &str) -> String {
    let text = HTML_HIDDEN.replace_all(html, "");
    let text = HTML_BREAK.replace_all(&text, "\n");
    let text = HTML_TAG.replace_all(&text, "");
    decode_entities(&text.replace("&nbsp;", " "))
}

#[derive(Deserialize)]
struct Header {
    name: String,
    value: String,
}

impl Message {
    fn header(&self, name: &str) -> Option<&str> {
        self.payload
            .headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name))
            .map(|h| h.value.as_str())
    }

    fn time(&self) -> DateTime<chrono::Utc> {
        self.internal_date
            .parse()
            .ok()
            .and_then(DateTime::from_timestamp_millis)
            .unwrap_or_default()
    }

    fn has_label(&self, label: &str) -> bool {
        self.label_ids.iter().any(|l| l == label)
    }
}

impl Thread {
    /// The item for a conversation in `email`'s mailbox, or `None` if it
    /// has no messages. Drafts, deleted messages and spam are left out of
    /// it, unless it has nothing else (a search may list such
    /// conversations).
    fn into_item(mut self, email: &str) -> Option<SourceItem> {
        let ignored = |m: &Message| IGNORED.iter().any(|label| m.has_label(label));
        if !self.messages.iter().all(ignored) {
            self.messages.retain(|m| !ignored(m));
        }
        let first = self.messages.first()?;
        let last = self.messages.last()?;
        let subject = first
            .header("Subject")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("(No subject)")
            .to_string();
        let snippet = decode_entities(&last.snippet);
        let from = last.header("From").map(sender);
        let mut context = format!("The user has to deal with an email thread \"{subject}\"");
        if let Some(from) = &from {
            context.push_str(&format!(" from {from}"));
        }
        if !snippet.is_empty() {
            context.push_str(&format!(": {snippet}"));
        }
        let description = match &from {
            Some(from) if snippet.is_empty() => from.clone(),
            Some(from) => format!("{from} · {snippet}"),
            None => snippet.clone(),
        };
        // The model writes the description from the latest message.
        let body = last.payload.body_text();
        let body = if body.is_empty() { &snippet } else { &body };
        let original = match &from {
            Some(from) => format!("From: {from}\n\n{body}"),
            None => body.clone(),
        };
        let description = (!description.is_empty())
            .then(|| SummarizableString::summarize(&original, description));
        let any = |label| self.messages.iter().any(|m| m.has_label(label));
        let mut actions = Vec::new();
        if any(UNREAD) {
            actions.push(QuickAction {
                id: MARK_READ.to_string(),
                label: "Mark as read".to_string(),
                icon: "symbol:mark_email_read".to_string(),
                url: None,
            });
        }
        if any(INBOX) {
            actions.push(QuickAction {
                id: ARCHIVE.to_string(),
                label: "Archive".to_string(),
                icon: "symbol:archive".to_string(),
                url: None,
            });
        }
        if any(STARRED) {
            actions.push(QuickAction {
                id: UNSTAR.to_string(),
                label: "Unstar".to_string(),
                icon: "symbol:star".to_string(),
                url: None,
            });
        }
        // Links in any message count, e.g. to a Doc shared in the
        // conversation.
        let mut text = format!("{subject}\n{snippet}");
        for message in &self.messages {
            message.payload.add_text(&mut text);
        }
        // Emails have too many other web links to show, e.g. tracking and
        // unsubscribe links.
        let mut refs = vec![references::gmail_thread(&self.id)];
        for reference in references::known_in_text(&text) {
            references::push(&mut refs, reference);
        }
        let created = first.time();
        let modified = last.time();
        let url = format!(
            "https://mail.google.com/mail/?authuser={}#all/{}",
            query_value(email),
            self.id
        );
        Some(SourceItem {
            editable_description: None,
            links_text: None,
            link: Some(google::account_chooser(email, &url)),
            url,
            id: self.id,
            kind: ItemKind::Task,
            title: subject.into(),
            icon: None,
            modified,
            created: Some(created),
            description,
            due: None,
            actions,
            scheduled: None,
            due_from: None,
            author_active: None,
            references: refs,
            context: Some(context),
        })
    }
}

/// The sender's name from a `From` header (`"Name" <address>`), or the
/// address if there's no name.
fn sender(from: &str) -> String {
    match from.split_once('<') {
        Some((name, address)) => {
            let name = name.trim().trim_matches('"').trim();
            if name.is_empty() {
                address.trim_end_matches('>').trim().to_string()
            } else {
                name.to_string()
            }
        }
        None => from.trim().to_string(),
    }
}

/// Gmail snippets escape HTML special characters.
fn decode_entities(text: &str) -> String {
    text.replace("&#39;", "'")
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// Percent-encodes a query string value.
fn query_value(value: &str) -> String {
    let mut url = reqwest::Url::parse("http://x/").unwrap();
    url.query_pairs_mut().append_pair("v", value);
    url.query().unwrap_or_default()[2..].to_string()
}

pub struct GmailSource {
    accounts: Arc<Accounts>,
    account: String,
    query: String,
    http: reqwest::Client,
    api_url: String,
    /// The conversations last listed with a `historyId`, by thread id, so
    /// they're only read again once it changes.
    read: Mutex<HashMap<String, Read>>,
}

impl GmailSource {
    pub fn new(context: &SourceContext, config: GmailConfig) -> anyhow::Result<Self> {
        let google = context
            .accounts
            .google()
            .ok_or_else(|| anyhow!("Google isn't configured on the server"))?;
        if config.query.trim().is_empty() {
            return Err(anyhow!("Search is required"));
        }
        Ok(Self {
            accounts: context.accounts.clone(),
            account: config.account,
            query: config.query,
            http: google.http().clone(),
            api_url: google
                .config
                .gmail_api_url
                .trim_end_matches('/')
                .to_string(),
            read: Mutex::new(HashMap::new()),
        })
    }

    async fn get<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> anyhow::Result<T> {
        let response = self
            .accounts
            .send_google(&self.account, || {
                self.http
                    .get(format!("{}/users/me{path}", self.api_url))
                    .query(query)
            })
            .await?;
        let response = check(response).await?;
        response
            .json()
            .await
            .context("unexpected response from Gmail")
    }

    async fn items(&self) -> anyhow::Result<Vec<SourceItem>> {
        let account = accounts::get_account(self.accounts.pool(), &self.account)
            .await?
            .ok_or_else(|| anyhow!("unknown account `{}`", self.account))?;
        let list: ThreadList = self
            .get(
                "/threads",
                &[("q", self.query.as_str()), ("maxResults", MAX_THREADS)],
            )
            .await?;
        let email = &account.name;
        let items: Vec<(ThreadRef, Option<SourceItem>)> = stream::iter(list.threads)
            .map(|thread| async move {
                let known = self
                    .read
                    .lock()
                    .unwrap()
                    .get(&thread.id)
                    .filter(|read| {
                        thread.history_id.as_ref() == Some(&read.history_id) && read.email == *email
                    })
                    .map(|read| read.item.clone());
                if let Some(item) = known {
                    return Ok((thread, item));
                }
                let full: Thread = self
                    .get(
                        &format!("/threads/{}", thread.id),
                        // With the messages' bodies, for links in them.
                        &[("format", "full")],
                    )
                    .await?;
                Ok::<_, anyhow::Error>((thread, full.into_item(email)))
            })
            .buffered(ITEM_REQUESTS)
            .try_collect()
            .await?;
        // Only what's listed now is kept.
        *self.read.lock().unwrap() = items
            .iter()
            .filter_map(|(thread, item)| {
                let read = Read {
                    history_id: thread.history_id.clone()?,
                    email: email.clone(),
                    item: item.clone(),
                };
                Some((thread.id.clone(), read))
            })
            .collect();
        Ok(items.into_iter().filter_map(|(_, item)| item).collect())
    }

    async fn run_action(&self, item_id: &str, action: &str) -> anyhow::Result<()> {
        let label = match action {
            MARK_READ => UNREAD,
            ARCHIVE => INBOX,
            UNSTAR => STARRED,
            _ => return Err(anyhow!("unknown action `{action}`")),
        };
        let response = self
            .accounts
            .send_google(&self.account, || {
                self.http
                    .post(format!(
                        "{}/users/me/threads/{item_id}/modify",
                        self.api_url
                    ))
                    .json(&json!({ "removeLabelIds": [label] }))
            })
            .await;
        // Read again next time, whether or not its `historyId` moves.
        self.read.lock().unwrap().remove(item_id);
        check(response?).await?;
        Ok(())
    }
}

/// Turns an unsuccessful response into an error with Gmail's message.
async fn check(response: reqwest::Response) -> anyhow::Result<reqwest::Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body: Value = response.json().await.unwrap_or_default();
    let message = body["error"]["message"].as_str().unwrap_or_default();
    Err(anyhow!("Gmail returned {status}: {message}"))
}

#[async_trait]
impl Source for GmailSource {
    fn icon(&self) -> String {
        ICON.to_string()
    }

    fn google_account(&self) -> Option<&str> {
        Some(&self.account)
    }

    async fn fetch(&self) -> Result<Vec<SourceEntry>, SourceError> {
        let items = self
            .items()
            .await
            .map_err(|error| SourceError::Message(format!("{error:#}")))?;
        Ok(items.into_iter().map(SourceEntry::Item).collect())
    }

    async fn perform(&self, item_id: &str, action: &str) -> Result<(), SourceError> {
        self.run_action(item_id, action)
            .await
            .map_err(|error| SourceError::Message(format!("{error:#}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(labels: &[&str], date: &str, subject: &str, from: &str, snippet: &str) -> Value {
        json!({
            "labelIds": labels,
            "snippet": snippet,
            "internalDate": date,
            "payload": { "headers": [
                { "name": "Subject", "value": subject },
                { "name": "From", "value": from },
            ]},
        })
    }

    fn thread(messages: Vec<Value>) -> Thread {
        serde_json::from_value(json!({ "id": "t1", "messages": messages })).unwrap()
    }

    /// A thread of a single message.
    fn single(labels: &[&str]) -> Thread {
        thread(vec![message(
            labels,
            "1795694773000",
            "Help",
            "Alice <alice@example.com>",
            "Hi",
        )])
    }

    #[test]
    fn maps_conversations() {
        let item = thread(vec![
            message(
                &["UNREAD"],
                "1795694773000",
                "Help with https://bugzilla.mozilla.org/show_bug.cgi?id=42",
                "\"Alice Example\" <alice@example.com>",
                "Can you look?",
            ),
            message(
                &["INBOX"],
                "1795698373000",
                "Re: Help with https://bugzilla.mozilla.org/show_bug.cgi?id=42",
                "Bob <bob@example.com>",
                "It&#39;s urgent &amp; important",
            ),
        ])
        .into_item("me+work@example.com")
        .unwrap();
        assert_eq!(item.id, "t1");
        assert_eq!(item.kind, ItemKind::Task);
        // The first message's subject, and the latest message's sender and
        // snippet.
        assert_eq!(
            item.title.summarized,
            "Help with https://bugzilla.mozilla.org/show_bug.cgi?id=42"
        );
        assert_eq!(
            item.description.as_ref().map(|d| d.summarized.as_str()),
            Some("Bob · It's urgent & important")
        );
        // The model writes the description from the latest message, here
        // only its snippet.
        let description = item.description.as_ref().unwrap();
        assert!(description.needs_summarizing);
        assert_eq!(description.original, "From: Bob\n\nIt's urgent & important");
        assert_eq!(
            item.context.as_deref(),
            Some(
                "The user has to deal with an email thread \
                 \"Help with https://bugzilla.mozilla.org/show_bug.cgi?id=42\" from Bob: \
                 It's urgent & important"
            )
        );
        assert_eq!(
            item.url,
            "https://mail.google.com/mail/?authuser=me%2Bwork%40example.com#all/t1"
        );
        assert_eq!(item.created.unwrap().timestamp(), 1_795_694_773);
        assert_eq!(item.modified.timestamp(), 1_795_698_373);
        assert_eq!(
            item.references,
            [references::gmail_thread("t1"), references::bugzilla(42)]
        );
        // Labels on any message count.
        let actions: Vec<_> = item.actions.into_iter().map(|a| a.id).collect();
        assert_eq!(actions, ["mark-read", "archive"]);
    }

    #[test]
    fn finds_references_in_every_message() {
        use base64::Engine as _;
        let encode = |text: &str| base64::engine::general_purpose::URL_SAFE.encode(text);
        let doc = "1DocIdAbCdEfGhIjKlMnOpQr";
        let mut first = message(&[], "1795694773000", "Plans", "Alice <a@example.com>", "");
        first["payload"]["mimeType"] = json!("multipart/alternative");
        first["payload"]["parts"] = json!([
            {
                "mimeType": "text/plain",
                "body": { "data": encode(&format!("See https://docs.google.com/document/d/{doc}/edit")) },
            },
            {
                "mimeType": "text/html",
                "body": { "data": encode(&format!(
                    "<a href=\"https://docs.google.com/document/d/{doc}/edit\">Plans</a> \
                     <a href=\"https://example.com/agenda\">Agenda</a>"
                )) },
            },
            // Attachments' data isn't included.
            { "mimeType": "application/pdf", "filename": "a.pdf", "body": { "attachmentId": "x" } },
        ]);
        let mut second = message(&[], "1795698373000", "Re: Plans", "Bob <b@example.com>", "");
        second["payload"]["mimeType"] = json!("text/plain");
        second["payload"]["body"] = json!({
            "data": encode("And https://bugzilla.mozilla.org/show_bug.cgi?id=42"),
        });
        let item = thread(vec![first, second])
            .into_item("me@example.com")
            .unwrap();
        // Itself, then only links to known places, not other web links.
        assert_eq!(
            item.references,
            [
                references::gmail_thread("t1"),
                references::google_drive(doc),
                references::bugzilla(42)
            ]
        );
    }

    #[test]
    fn describes_conversations_from_the_latest_message() {
        use base64::Engine as _;
        let encode = |text: &str| base64::engine::general_purpose::URL_SAFE.encode(text);
        let html = "<html><head><title>T</title><style>p { color: red }</style></head>\
                    <body><!-- hidden --><p>Hi&nbsp;Dave,</p><div>Can you <b>review</b> \
                    this &amp; that?</div><br>Thanks</body></html>";
        let first = message(
            &[],
            "1795694773000",
            "Plans",
            "Alice <a@example.com>",
            "Old",
        );
        let mut last = message(
            &[],
            "1795698373000",
            "Re: Plans",
            "Bob <b@example.com>",
            "p {",
        );
        last["payload"]["mimeType"] = json!("multipart/alternative");
        last["payload"]["parts"] = json!([
            { "mimeType": "text/html", "body": { "data": encode(html) } },
        ]);
        let item = thread(vec![first, last.clone()])
            .into_item("me@example.com")
            .unwrap();
        let description = item.description.unwrap();
        // Shown until the model writes one.
        assert_eq!(description.summarized, "Bob · p {");
        assert_eq!(
            description.original,
            "From: Bob\n\nHi Dave,\nCan you review this & that?\nThanks"
        );

        // A plain text part is preferred, without quoted lines.
        last["payload"]["parts"] = json!([
            { "mimeType": "text/html", "body": { "data": encode(html) } },
            {
                "mimeType": "text/plain",
                "body": { "data": encode("Please  review.\n\nOn Monday Alice wrote:\n> Old") },
            },
        ]);
        let item = thread(vec![last]).into_item("me@example.com").unwrap();
        assert_eq!(
            item.description.unwrap().original,
            "From: Bob\n\nPlease review.\nOn Monday Alice wrote:"
        );
    }

    #[test]
    fn offers_actions_by_label() {
        let ids = |labels: &[&str]| -> Vec<String> {
            single(labels)
                .into_item("me@example.com")
                .unwrap()
                .actions
                .into_iter()
                .map(|a| a.id)
                .collect()
        };
        assert_eq!(
            ids(&["INBOX", "UNREAD", "STARRED"]),
            ["mark-read", "archive", "unstar"]
        );
        assert_eq!(ids(&["INBOX"]), ["archive"]);
        assert_eq!(ids(&["UNREAD"]), ["mark-read"]);
        assert_eq!(ids(&["STARRED"]), ["unstar"]);
        assert_eq!(ids(&[]), Vec::<String>::new());
    }

    #[test]
    fn skips_empty_conversations() {
        assert!(thread(vec![]).into_item("me@example.com").is_none());
    }

    #[test]
    fn leaves_out_drafts_deleted_messages_and_spam() {
        let received = || {
            message(
                &["INBOX"],
                "1795694773000",
                "Help",
                "Alice <alice@example.com>",
                "Can you look?",
            )
        };
        for label in ["DRAFT", "TRASH", "SPAM"] {
            // Before and after the message: neither names nor describes the
            // conversation, and its labels offer no actions.
            let other = |date| {
                message(
                    &[label, "UNREAD", "STARRED"],
                    date,
                    "Other",
                    "Me <me@example.com>",
                    "Unsent",
                )
            };
            let item = thread(vec![
                other("1795694770000"),
                received(),
                other("1795694779000"),
            ])
            .into_item("me@example.com")
            .unwrap();
            assert_eq!(item.title.original, "Help", "{label}");
            assert_eq!(
                item.description.unwrap().summarized,
                "Alice · Can you look?",
                "{label}"
            );
            assert_eq!(item.created.unwrap().timestamp_millis(), 1795694773000);
            assert_eq!(item.modified.timestamp_millis(), 1795694773000);
            let actions: Vec<_> = item.actions.iter().map(|a| a.id.as_str()).collect();
            assert_eq!(actions, [ARCHIVE], "{label}");

            // With nothing else, the conversation is still shown.
            let item = thread(vec![other("1795694770000")])
                .into_item("me@example.com")
                .unwrap();
            assert_eq!(item.title.original, "Other", "{label}");
        }
    }

    #[test]
    fn reads_senders() {
        assert_eq!(sender("\"Alice\" <alice@example.com>"), "Alice");
        assert_eq!(sender("Bob Smith <bob@example.com>"), "Bob Smith");
        assert_eq!(sender("<carol@example.com>"), "carol@example.com");
        assert_eq!(sender("dan@example.com"), "dan@example.com");
    }

    #[test]
    fn titles_conversations_without_subjects() {
        let mut thread = single(&[]);
        thread.messages[0]
            .payload
            .headers
            .retain(|h| h.name != "Subject");
        assert_eq!(
            thread.into_item("me@example.com").unwrap().title.summarized,
            "(No subject)"
        );
    }
}
