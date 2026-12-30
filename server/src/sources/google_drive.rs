//! Lists what needs the user in Google Drive files: the comments assigned to
//! them, or the edits others suggest to their Docs.
//!
//! Only Google's MCP server for Drive can search for the files with either.
//! What it finds is then read with the Drive and Docs REST APIs.

use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

use anyhow::{Context as _, anyhow, bail};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::{StreamExt as _, TryStreamExt as _, stream};
use regex::Regex;
use reqwest::{StatusCode, Url};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Field, FieldKind, FieldOption, ITEM_REQUESTS, ItemKind, MAX_ORIGINAL, Source, SourceContext,
    SourceEntry, SourceError, SourceItem, SourceType, SummarizableString, cut, first_line, quoted,
    references, title,
};
use crate::accounts::{self, Accounts, GOOGLE};
use crate::google;
use crate::mcp::{Mcp, McpError};

pub const ICON: &str = "https://www.gstatic.com/images/branding/product/1x/drive_2020q4_48dp.png";
/// Searching for files, and reading their comments and suggestions.
const SCOPE: &str = "https://www.googleapis.com/auth/drive.readonly";
const SEARCH_TOOL: &str = "search_files";
/// Files per page of the search.
const PAGE_SIZE: u32 = 50;
/// The type of a file's follow-ups that are comments assigned to the user.
const ASSIGNMENT: &str = "ASSIGNMENT";
/// The type of those that are suggested edits.
const SUGGESTION: &str = "SUGGESTION";
/// The status of suggestions neither accepted nor rejected.
const OPEN: &str = "OPEN";
/// The fields of a comment read, which the API requires to be named.
const COMMENT_FIELDS: &str = "content,createdTime,modifiedTime,resolved,deleted,\
     assigneeEmailAddress,author(displayName),quotedFileContent(mimeType,value),\
     replies(content,createdTime,deleted,assigneeEmailAddress,author(displayName))";
/// The fields of a document read, leaving out its text.
const DOCUMENT_FIELDS: &str = "suggestions(suggestionId,status,summaryText,\
     headPost(author(displayName,me),createTime,updateTime),replies(createTime,updateTime))";
/// Shown when Google wouldn't search everything without approval.
const APPROVAL_WARNING: &str = "Some files may be missing: Google needs approval to show files \
     from outside your organisation, which Tributary can't give. Look in Google Drive itself for \
     what's waiting on you in those.";

/// The most of the text a comment is on that's given to the model, in
/// characters.
const MAX_QUOTE: usize = 300;
/// The most of each comment and reply in a thread that's given to the model,
/// in characters, so the first and the latest always fit in [`MAX_ORIGINAL`]
/// with the quote.
const MAX_POST: usize = 700;

/// What to list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum List {
    /// Comments assigned to the user.
    Comments,
    /// Edits others suggest to the user's Docs.
    Suggestions,
}

impl List {
    const ALL: [(&str, &str); 2] = [
        ("comments", "Comments assigned to you"),
        ("suggestions", "Suggested edits"),
    ];

    /// The search for the files with any.
    fn query(self) -> &'static str {
        match self {
            List::Comments => "followUp = 'assignedcomments'",
            // Only the Docs API gives suggestions.
            List::Suggestions => {
                "followUp = 'suggestions' and mimeType = 'application/vnd.google-apps.document'"
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct GoogleDriveConfig {
    account: String,
    list: List,
}

pub fn source_type() -> SourceType {
    SourceType::new(
        "google-drive",
        "Google Drive",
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
                key: "list",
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
            let config: GoogleDriveConfig = serde_json::from_value(config.clone())?;
            Ok(Arc::new(GoogleDriveSource::new(context, config)?))
        },
    )
    .with_icon(ICON)
    .with_scope(GOOGLE, SCOPE)
    .with_options(|_, _, _| {
        Box::pin(async {
            Ok(List::ALL
                .iter()
                .map(|(value, label)| FieldOption {
                    value: value.to_string(),
                    label: label.to_string(),
                })
                .collect())
        })
    })
}

/// A page of the search's results.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    #[serde(default)]
    files: Vec<File>,
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct File {
    id: String,
    title: Option<String>,
    view_url: String,
    #[serde(default)]
    follow_ups: Vec<FollowUp>,
}

/// Something in a file waiting on the user.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FollowUp {
    comment_id: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
}

/// A page of the search's results, if `result` is one. Empty lists may be
/// left out, but one with only something else isn't understood.
fn parse_page(result: Value) -> Result<Page, McpError> {
    let known = result.as_object().is_some_and(|page| {
        page.is_empty() || page.contains_key("files") || page.contains_key("nextPageToken")
    });
    if !known {
        return Err(McpError::Unexpected(
            "the search's result has no files".to_string(),
        ));
    }
    serde_json::from_value(result).map_err(|e| McpError::Unexpected(e.to_string()))
}

/// A comment on a file and its replies, oldest first.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Comment {
    #[serde(flatten)]
    post: Post,
    modified_time: DateTime<Utc>,
    #[serde(default)]
    resolved: bool,
    quoted_file_content: Option<Quote>,
    #[serde(default)]
    replies: Vec<Post>,
}

/// A comment or a reply to one.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Post {
    /// Plain text. None in deleted ones, and replies that only resolve or
    /// reopen the comment.
    content: Option<String>,
    created_time: DateTime<Utc>,
    #[serde(default)]
    deleted: bool,
    /// Who it assigns the comment to, if anyone.
    assignee_email_address: Option<String>,
    author: Option<Author>,
}

/// The text of the file a comment is on.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Quote {
    #[serde(default)]
    mime_type: String,
    #[serde(default)]
    value: String,
}

/// Who wrote a comment, a reply or a suggestion.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Author {
    display_name: Option<String>,
    /// Whether it's the user. Only read for suggestions.
    #[serde(default)]
    me: bool,
}

impl Author {
    fn name(author: &Option<Author>) -> Option<&str> {
        let name = author.as_ref()?.display_name.as_deref()?.trim();
        (!name.is_empty()).then_some(name)
    }
}

/// A mention of someone starting a comment, with any punctuation after it.
static LEADING_MENTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[@+][^\s@]+@[\w-]+(?:\.[\w-]+)+[\s,:;-]*").unwrap());

impl Post {
    /// Its text, if it has any.
    fn text(&self) -> Option<&str> {
        let text = self.content.as_deref()?.trim();
        (!self.deleted && !text.is_empty()).then_some(text)
    }

    /// Its text without mentions of people at its start, which is how
    /// comments are assigned, if that leaves any.
    fn request(&self) -> Option<&str> {
        let mut text = self.text()?;
        while let Some(mention) = LEADING_MENTION.find(text) {
            text = &text[mention.end()..];
        }
        (!text.is_empty()).then_some(text)
    }

    /// Its text cut to `length` characters, after what it is and who wrote
    /// it, for the model.
    fn labelled(&self, label: &str, length: usize) -> Option<String> {
        let text = cut(self.text()?, length);
        Some(match Author::name(&self.author) {
            Some(author) => format!("{label} by {author}: {text}"),
            None => format!("{label}: {text}"),
        })
    }
}

impl Comment {
    /// The comment or reply that assigned the thread to the user: the last to
    /// assign it to anyone. The search has said that's the user, so it isn't
    /// checked, as their address in the file may not be the account's.
    fn assigning(&self) -> &Post {
        std::iter::once(&self.post)
            .chain(&self.replies)
            .rfind(|post| !post.deleted && post.assignee_email_address.is_some())
            .unwrap_or(&self.post)
    }

    /// The thread as the model is given it: what it's on, the comment and as
    /// many of the latest replies as fit in [`MAX_ORIGINAL`] characters.
    fn thread(&self) -> String {
        let mut parts = Vec::new();
        if let Some(quote) = &self.quoted_file_content {
            let text = if quote.mime_type == "text/html" {
                references::decode_entities(&quote.value)
            } else {
                quote.value.clone()
            };
            let text = text.trim();
            if !text.is_empty() {
                parts.push(format!("Text commented on: \"{}\"", cut(text, MAX_QUOTE)));
            }
        }
        let replies: Vec<String> = self
            .replies
            .iter()
            .filter_map(|reply| reply.labelled("Reply", MAX_POST))
            .collect();
        let length = if replies.is_empty() {
            MAX_ORIGINAL
        } else {
            MAX_POST
        };
        parts.extend(self.post.labelled("Comment", length));

        const SEPARATOR: &str = "\n\n";
        const LEFT_OUT: &str = "[…]";
        let size = |part: &str| part.chars().count() + SEPARATOR.len();
        let used: usize = parts.iter().map(|part| size(part)).sum();
        let mut room = MAX_ORIGINAL.saturating_sub(used + size(LEFT_OUT));
        let mut first = replies.len();
        while first > 0 && size(&replies[first - 1]) <= room {
            first -= 1;
            room -= size(&replies[first]);
        }
        if first > 0 {
            parts.push(LEFT_OUT.to_string());
        }
        parts.extend_from_slice(&replies[first..]);
        parts.join(SEPARATOR)
    }

    /// The item for the comment `id` on `file`.
    fn into_item(self, file: &File, id: &str, email: &str) -> anyhow::Result<SourceItem> {
        let assigning = self.assigning();
        let from = Author::name(&assigning.author);
        // One assigned by only mentioning someone in a reply is asking for
        // what the comment did.
        let request = assigning.request().or_else(|| self.post.request());
        let fallback = request
            .and_then(first_line)
            .unwrap_or_else(|| "Assigned comment".to_string());
        let mut context = "The user was assigned a comment".to_string();
        if let Some(from) = from {
            context.push_str(&format!(" by {from}"));
        }
        if let Some(title) = file.title() {
            context.push_str(&format!(" in \"{title}\""));
        }
        if let Some(request) = request {
            context.push_str(&format!(": \"{}\"", quoted(request)));
        }
        let text: Vec<&str> = std::iter::once(&self.post)
            .chain(&self.replies)
            .filter_map(Post::text)
            .collect();
        Thread {
            id,
            kind: ItemKind::Task,
            // Even a short comment rarely says what it's about without what
            // it's on.
            title: SummarizableString::summarize(&self.thread(), fallback),
            from,
            created: assigning.created_time,
            modified: self.modified_time,
            context,
            text: Some(text.join("\n")),
        }
        .into_item(file, email)
    }
}

#[derive(Deserialize)]
struct Document {
    #[serde(default)]
    suggestions: Vec<Suggestion>,
}

/// A suggested edit and its replies.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Suggestion {
    suggestion_id: String,
    status: Option<String>,
    /// What it changes, in plain text.
    #[serde(default)]
    summary_text: String,
    head_post: SuggestionPost,
    #[serde(default)]
    replies: Vec<SuggestionPost>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SuggestionPost {
    author: Option<Author>,
    create_time: DateTime<Utc>,
    update_time: Option<DateTime<Utc>>,
}

impl Suggestion {
    /// Whether it's waiting for the user to accept or reject it. Their own
    /// aren't.
    fn is_waiting(&self) -> bool {
        let mine = self.head_post.author.as_ref().is_some_and(|a| a.me);
        self.status.as_deref() == Some(OPEN) && !mine
    }

    /// The item for the suggestion, to `file`.
    fn into_item(self, file: &File, email: &str) -> anyhow::Result<SourceItem> {
        let from = Author::name(&self.head_post.author);
        let mut context = "The user has to review an edit".to_string();
        if let Some(from) = from {
            context.push_str(&format!(" {from}"));
        }
        context.push_str(" suggested");
        if let Some(title) = file.title() {
            context.push_str(&format!(" to \"{title}\""));
        }
        let summary = quoted(&self.summary_text);
        if !summary.is_empty() {
            context.push_str(&format!(": \"{summary}\""));
        }
        let created = self.head_post.create_time;
        let modified = std::iter::once(&self.head_post)
            .chain(&self.replies)
            .flat_map(|post| [Some(post.create_time), post.update_time])
            .flatten()
            .max()
            .unwrap_or(created);
        Thread {
            id: &self.suggestion_id,
            kind: ItemKind::Review,
            title: title(&self.summary_text, "Suggested edit"),
            from,
            created,
            modified,
            context,
            text: None,
        }
        .into_item(file, email)
    }
}

impl File {
    fn title(&self) -> Option<&str> {
        self.title.as_deref().filter(|t| !t.trim().is_empty())
    }

    /// The link to a comment or suggestion in the file. It identifies the
    /// item, so whatever else the file's link has is left out.
    fn thread_url(&self, thread: &str) -> anyhow::Result<String> {
        let mut url = Url::parse(&self.view_url)
            .with_context(|| format!("unexpected link to a file `{}`", self.view_url))?;
        url.query_pairs_mut().clear().append_pair("disco", thread);
        url.set_fragment(None);
        Ok(url.into())
    }
}

/// What the items for comments and suggestions differ in.
struct Thread<'a> {
    id: &'a str,
    kind: ItemKind,
    title: SummarizableString,
    from: Option<&'a str>,
    created: DateTime<Utc>,
    modified: DateTime<Utc>,
    context: String,
    /// The text to find links in, if any.
    text: Option<String>,
}

impl Thread<'_> {
    fn into_item(self, file: &File, email: &str) -> anyhow::Result<SourceItem> {
        let url = file.thread_url(self.id)?;
        let description = match (file.title(), self.from) {
            (Some(title), Some(from)) => Some(format!("{title} · from {from}")),
            (Some(title), None) => Some(title.to_string()),
            (None, from) => from.map(|from| format!("from {from}")),
        };
        // The file groups everything waiting on the user in it.
        let mut refs = vec![
            references::google_drive_thread(&file.id, self.id),
            references::google_drive(&file.id),
        ];
        for reference in references::in_text(self.text.as_deref().unwrap_or_default()) {
            references::push(&mut refs, reference);
        }
        Ok(SourceItem {
            id: format!("{}/{}", file.id, self.id),
            kind: self.kind,
            title: self.title,
            link: Some(google::account_chooser(email, &url)),
            url,
            icon: None,
            modified: self.modified,
            created: Some(self.created),
            description: description.map(Into::into),
            due: None,
            scheduled: None,
            actions: Vec::new(),
            due_from: None,
            author_active: None,
            references: refs,
            context: Some(self.context),
            editable_description: None,
            links_text: self.text,
        })
    }
}

pub struct GoogleDriveSource {
    accounts: Arc<Accounts>,
    account: String,
    list: List,
    http: reqwest::Client,
    api_url: String,
    mcp_url: String,
    docs_api_url: String,
}

impl GoogleDriveSource {
    fn new(context: &SourceContext, config: GoogleDriveConfig) -> anyhow::Result<Self> {
        let google = context
            .accounts
            .google()
            .ok_or_else(|| anyhow!("Google isn't configured on the server"))?;
        let base = |url: &str| url.trim_end_matches('/').to_string();
        Ok(Self {
            accounts: context.accounts.clone(),
            account: config.account,
            list: config.list,
            http: google.http().clone(),
            api_url: base(&google.config.drive_api_url),
            mcp_url: base(&google.config.drive_mcp_url),
            docs_api_url: base(&google.config.docs_api_url),
        })
    }

    /// Every file the search finds at `endpoint` of the MCP server.
    async fn search_at(&self, endpoint: &str, token: &str) -> Result<Vec<File>, McpError> {
        let url = format!("{}/{endpoint}", self.mcp_url);
        let mcp = Mcp::connect(self.http.clone(), &url, token).await?;
        let mut files = Vec::new();
        let mut seen = HashSet::new();
        let mut page_token: Option<String> = None;
        loop {
            let mut arguments = json!({
                "query": self.list.query(),
                "excludeContentSnippets": true,
                "pageSize": PAGE_SIZE,
            });
            if let Some(page_token) = page_token {
                arguments["pageToken"] = page_token.into();
            }
            let page = parse_page(mcp.call_tool_json(SEARCH_TOOL, arguments).await?)?;
            // The tool says a page without files is the last, whether or not
            // it has a token for another.
            let last = page.files.is_empty();
            // It also says pages can repeat files.
            files.extend(page.files.into_iter().filter(|f| seen.insert(f.id.clone())));
            page_token = page.next_page_token.filter(|t| !t.is_empty());
            if last || page_token.is_none() {
                return Ok(files);
            }
        }
    }

    /// The files with comments or suggestions waiting on the user, and a
    /// warning if some may be missing.
    ///
    /// The access token isn't got with [`Accounts::call_google`], as the MCP
    /// server answers 401 for a good one too, when the OAuth client isn't
    /// marked as being for an AI agent. That would mark the account revoked,
    /// stopping all the sources using it. If access really was revoked,
    /// refreshing the token or a request to another API will find out.
    async fn search(&self) -> anyhow::Result<(Vec<File>, Option<String>)> {
        let token = self.accounts.access_token(&self.account).await?;
        let (found, warning) = match self.search_at("v1", &token).await {
            // This one leaves out what needs approval instead of asking.
            Err(McpError::ApprovalNeeded(_)) => (
                self.search_at("v1self", &token).await,
                Some(APPROVAL_WARNING.to_string()),
            ),
            found => (found, None),
        };
        match found {
            Ok(files) => Ok((files, warning)),
            Err(McpError::Rejected(reason)) => bail!(
                "Google Drive's MCP server refused access ({reason}). Check that \"Use this \
                 client for an AI-powered agent\" is ticked for the OAuth client in the Google \
                 Cloud console; it can take a while to apply"
            ),
            Err(McpError::NotEnabled) => bail!(
                "Google Drive's MCP server isn't enabled. Enable the Google Drive MCP API \
                 (drivemcp.googleapis.com) in the OAuth client's Google Cloud project; it can \
                 take a while to apply"
            ),
            Err(McpError::ApprovalNeeded(message)) => bail!(
                "Google Drive won't search for files without approval, which Tributary can't \
                 give: {message}"
            ),
            Err(error) => Err(anyhow!("Google Drive search failed: {error}")),
        }
    }

    /// Gets something from a REST API of Google's, `service`. None if it
    /// doesn't exist (any more).
    async fn get<T: serde::de::DeserializeOwned>(
        &self,
        service: &str,
        url: &str,
        query: &[(&str, &str)],
    ) -> anyhow::Result<Option<T>> {
        let response = self
            .accounts
            .send_google(&self.account, || self.http.get(url).query(query))
            .await?;
        let status = response.status();
        if status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            let body: Value = response.json().await.unwrap_or_default();
            let message = body["error"]["message"].as_str().unwrap_or_default();
            bail!("{service} returned {status}: {message}");
        }
        response
            .json()
            .await
            .map(Some)
            .with_context(|| format!("unexpected response from {service}"))
    }

    /// The items for the comments in `files` assigned to the user. Ones
    /// resolved or deleted since the search was indexed are left out.
    async fn comments(&self, files: Vec<File>, email: &str) -> anyhow::Result<Vec<SourceItem>> {
        let mut comments = Vec::new();
        for file in files {
            let file = Arc::new(file);
            for follow_up in &file.follow_ups {
                match follow_up.kind.as_deref() {
                    Some(ASSIGNMENT) => {
                        let id = follow_up.comment_id.clone().context(
                            "Google Drive's search gave an assigned comment without its id",
                        )?;
                        comments.push((file.clone(), id));
                    }
                    Some(SUGGESTION) => {}
                    // Skipped, assigned comments could go without a sign.
                    kind => bail!(
                        "Google Drive's search gave a follow-up of an unknown type ({})",
                        kind.unwrap_or("none")
                    ),
                }
            }
        }
        let items: Vec<Option<SourceItem>> = stream::iter(comments)
            .map(|(file, id)| async move {
                let url = format!("{}/files/{}/comments/{id}", self.api_url, file.id);
                self.get::<Comment>("Google Drive", &url, &[("fields", COMMENT_FIELDS)])
                    .await?
                    .filter(|comment| !comment.resolved && !comment.post.deleted)
                    .map(|comment| comment.into_item(&file, &id, email))
                    .transpose()
            })
            .buffered(ITEM_REQUESTS)
            .try_collect()
            .await?;
        Ok(items.into_iter().flatten().collect())
    }

    /// The items for the suggestions in `files` waiting for the user. All of
    /// each file's are looked at, as whether their ids are those the search
    /// gives isn't documented.
    async fn suggestions(&self, files: Vec<File>, email: &str) -> anyhow::Result<Vec<SourceItem>> {
        let items: Vec<Vec<SourceItem>> = stream::iter(files)
            .map(|file| async move {
                let url = format!("{}/documents/{}", self.docs_api_url, file.id);
                let query = [
                    ("includeTabsContent", "true"),
                    ("suggestionsViewMode", "SUGGESTIONS_INLINE"),
                    ("commentsViewMode", "COMMENTS_VIEW_MODE_INCLUDED"),
                    ("fields", DOCUMENT_FIELDS),
                ];
                let document: Option<Document> = self.get("Google Docs", &url, &query).await?;
                document
                    .into_iter()
                    .flat_map(|document| document.suggestions)
                    .filter(Suggestion::is_waiting)
                    .map(|suggestion| suggestion.into_item(&file, email))
                    .collect::<anyhow::Result<_>>()
            })
            .buffered(ITEM_REQUESTS)
            .try_collect()
            .await?;
        Ok(items.into_iter().flatten().collect())
    }

    async fn items(&self) -> anyhow::Result<(Vec<SourceItem>, Option<String>)> {
        let account = accounts::get_account(self.accounts.pool(), &self.account)
            .await?
            .ok_or_else(|| anyhow!("unknown account `{}`", self.account))?;
        let (files, warning) = self.search().await?;
        let items = match self.list {
            List::Comments => self.comments(files, &account.name).await?,
            List::Suggestions => self.suggestions(files, &account.name).await?,
        };
        Ok((items, warning))
    }
}

#[async_trait]
impl Source for GoogleDriveSource {
    fn icon(&self) -> String {
        ICON.to_string()
    }

    fn google_account(&self) -> Option<&str> {
        Some(&self.account)
    }

    async fn fetch(&self) -> Result<Vec<SourceEntry>, SourceError> {
        let (items, warning) = self
            .items()
            .await
            .map_err(|error| SourceError::Message(format!("{error:#}")))?;
        Ok(items
            .into_iter()
            .map(SourceEntry::Item)
            .chain(warning.map(SourceEntry::Warning))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file() -> File {
        serde_json::from_value(json!({
            "id": "1DocIdAbCdEfGhIjKlMnOpQr",
            "title": "Roadmap 2027",
            "viewUrl": "https://docs.google.com/document/d/1DocIdAbCdEfGhIjKlMnOpQr/edit?usp=drivesdk#heading=h.1",
        }))
        .unwrap()
    }

    fn comment_item(comment: Value) -> SourceItem {
        serde_json::from_value::<Comment>(comment)
            .unwrap()
            .into_item(&file(), "c1", "me@example.com")
            .unwrap()
    }

    fn suggestion(json: Value) -> Suggestion {
        serde_json::from_value(json).unwrap()
    }

    fn description(item: &SourceItem) -> Option<&str> {
        item.description.as_ref().map(|d| d.summarized.as_str())
    }

    #[test]
    fn maps_comments() {
        let item = comment_item(json!({
            "content": "@me@example.com, can you check this against https://bugzilla.mozilla.org/show_bug.cgi?id=42?\nBy Friday",
            "createdTime": "2026-12-01T10:00:00.000Z",
            "modifiedTime": "2026-12-02T10:00:00.000Z",
            "assigneeEmailAddress": "me@example.com",
            "author": { "displayName": "Alice" },
            "quotedFileContent": { "mimeType": "text/html", "value": "It&#39;s Q3 &amp; Q4" },
        }));
        assert_eq!(item.id, "1DocIdAbCdEfGhIjKlMnOpQr/c1");
        assert_eq!(item.kind, ItemKind::Task);
        // Without the mention assigning it.
        assert_eq!(
            item.title.summarized,
            "can you check this against https://bugzilla.mozilla.org/show_bug.cgi?id=42?"
        );
        assert!(item.title.needs_summarizing);
        assert_eq!(
            item.title.original,
            "Text commented on: \"It's Q3 & Q4\"\n\n\
             Comment by Alice: @me@example.com, can you check this against \
             https://bugzilla.mozilla.org/show_bug.cgi?id=42?\nBy Friday"
        );
        assert_eq!(description(&item), Some("Roadmap 2027 · from Alice"));
        assert_eq!(
            item.context.as_deref(),
            Some(
                "The user was assigned a comment by Alice in \"Roadmap 2027\": \"can you check \
                 this against https://bugzilla.mozilla.org/show_bug.cgi?id=42? By Friday\""
            )
        );
        assert_eq!(
            item.url,
            "https://docs.google.com/document/d/1DocIdAbCdEfGhIjKlMnOpQr/edit?disco=c1"
        );
        assert_eq!(
            item.link.as_deref(),
            Some(
                "https://accounts.google.com/AccountChooser?Email=me%40example.com\
                 &continue=https%3A%2F%2Fdocs.google.com%2Fdocument%2Fd%2F1DocIdAbCdEfGhIjKlMnOpQr%2Fedit%3Fdisco%3Dc1"
            )
        );
        assert_eq!(
            item.created.unwrap().to_rfc3339(),
            "2026-12-01T10:00:00+00:00"
        );
        assert_eq!(item.modified.to_rfc3339(), "2026-12-02T10:00:00+00:00");
        assert_eq!(
            item.references,
            [
                references::google_drive_thread("1DocIdAbCdEfGhIjKlMnOpQr", "c1"),
                references::google_drive("1DocIdAbCdEfGhIjKlMnOpQr"),
                references::bugzilla(42)
            ]
        );
        assert!(item.links_text.unwrap().contains("show_bug.cgi?id=42"));
    }

    #[test]
    fn comments_are_from_whoever_last_assigned_them() {
        let assigned = |content: &str| {
            comment_item(json!({
                "content": "+bob@example.com Is this right?",
                "createdTime": "2026-12-01T10:00:00Z",
                "modifiedTime": "2026-12-05T10:00:00Z",
                "assigneeEmailAddress": "bob@example.com",
                "author": { "displayName": "Alice" },
                "replies": [
                    {
                        "content": content,
                        "createdTime": "2026-12-03T10:00:00Z",
                        "assigneeEmailAddress": "me@example.com",
                        "author": { "displayName": "Bob" },
                    },
                    {
                        "content": "Thanks!",
                        "createdTime": "2026-12-04T10:00:00Z",
                        "author": { "displayName": "Alice" },
                    },
                ],
            }))
        };
        let item = assigned("@me@example.com You know this better");
        assert_eq!(item.title.summarized, "You know this better");
        assert_eq!(description(&item), Some("Roadmap 2027 · from Bob"));
        assert_eq!(
            item.created.unwrap().to_rfc3339(),
            "2026-12-03T10:00:00+00:00"
        );
        assert_eq!(item.modified.to_rfc3339(), "2026-12-05T10:00:00+00:00");

        // Only mentioning someone asks for what the comment did.
        let item = assigned("@me@example.com");
        assert_eq!(item.title.summarized, "Is this right?");
        assert_eq!(
            item.context.as_deref(),
            Some("The user was assigned a comment by Bob in \"Roadmap 2027\": \"Is this right?\"")
        );
    }

    #[test]
    fn maps_comments_with_little_in_them() {
        let mut file = file();
        file.title = None;
        let comment: Comment = serde_json::from_value(json!({
            "content": "@me@example.com",
            "createdTime": "2026-12-01T10:00:00Z",
            "modifiedTime": "2026-12-01T10:00:00Z",
        }))
        .unwrap();
        let item = comment.into_item(&file, "c1", "me@example.com").unwrap();
        assert_eq!(item.title.summarized, "Assigned comment");
        assert_eq!(description(&item), None);
        assert_eq!(
            item.context.as_deref(),
            Some("The user was assigned a comment")
        );
    }

    #[test]
    fn long_titles_are_cut() {
        let item = comment_item(json!({
            "content": "x".repeat(300),
            "createdTime": "2026-12-01T10:00:00Z",
            "modifiedTime": "2026-12-01T10:00:00Z",
        }));
        assert_eq!(item.title.summarized, format!("{}…", "x".repeat(200)));
        // Whole for the model, as there are no replies.
        assert_eq!(item.title.original, format!("Comment: {}", "x".repeat(300)));
    }

    #[test]
    fn threads_leave_out_replies_without_text() {
        let item = comment_item(json!({
            "content": "Check this",
            "createdTime": "2026-12-01T10:00:00Z",
            "modifiedTime": "2026-12-01T10:00:00Z",
            "author": { "displayName": "Alice" },
            "replies": [
                { "createdTime": "2026-12-02T10:00:00Z", "deleted": true, "author": { "displayName": "Bob" } },
                { "createdTime": "2026-12-03T10:00:00Z", "author": { "displayName": "Bob" } },
                { "content": "Still wrong", "createdTime": "2026-12-04T10:00:00Z", "author": { "displayName": "Carol" } },
            ],
        }));
        assert_eq!(
            item.title.original,
            "Comment by Alice: Check this\n\nReply by Carol: Still wrong"
        );
    }

    #[test]
    fn long_threads_keep_the_comment_and_latest_replies() {
        let reply = |n: usize| {
            json!({
                "content": format!("Reply {n} {}", "y".repeat(400)),
                "createdTime": "2026-12-02T10:00:00Z",
                "author": { "displayName": "Bob" },
            })
        };
        let thread = |replies: Vec<Value>| {
            comment_item(json!({
                "content": format!("The question {}", "x".repeat(2000)),
                "createdTime": "2026-12-01T10:00:00Z",
                "modifiedTime": "2026-12-01T10:00:00Z",
                "author": { "displayName": "Alice" },
                "quotedFileContent": { "mimeType": "text/plain", "value": "q".repeat(1000) },
                "replies": replies,
            }))
            .title
            .original
        };
        let original = thread((1..=6).map(reply).collect());
        assert!(original.chars().count() <= MAX_ORIGINAL);
        assert!(original.starts_with(&format!(
            "Text commented on: \"{}…\"\n\nComment by Alice: The question x",
            "q".repeat(MAX_QUOTE)
        )));
        // The middle ones are left out, and the last is there to its end.
        assert!(!original.contains("Reply 4"));
        assert!(original.contains("\n\n[…]\n\nReply by Bob: Reply 5 y"));
        assert!(original.ends_with(&format!("Reply 6 {}", "y".repeat(400))));

        // However long the latest is, there's room for it.
        let mut long = reply(2);
        long["content"] = "z".repeat(2000).into();
        let original = thread(vec![reply(1), long]);
        assert!(original.ends_with(&format!("Reply by Bob: {}…", "z".repeat(MAX_POST))));
    }

    #[test]
    fn maps_suggestions() {
        let item = suggestion(json!({
            "suggestionId": "suggest.1",
            "status": "OPEN",
            "summaryText": "Replace: \"Q3\" with \"Q4\"",
            "headPost": {
                "author": { "displayName": "Bob" },
                "createTime": "2026-12-01T10:00:00Z",
                "updateTime": "2026-12-02T10:00:00Z",
            },
            "replies": [
                { "createTime": "2026-12-04T10:00:00Z" },
                { "createTime": "2026-12-03T10:00:00Z" },
            ],
        }))
        .into_item(&file(), "me@example.com")
        .unwrap();
        assert_eq!(item.id, "1DocIdAbCdEfGhIjKlMnOpQr/suggest.1");
        assert_eq!(item.kind, ItemKind::Review);
        assert_eq!(item.title, "Replace: \"Q3\" with \"Q4\"".into());
        assert_eq!(description(&item), Some("Roadmap 2027 · from Bob"));
        assert_eq!(
            item.context.as_deref(),
            Some(
                "The user has to review an edit Bob suggested to \"Roadmap 2027\": \
                 \"Replace: \"Q3\" with \"Q4\"\""
            )
        );
        assert_eq!(
            item.url,
            "https://docs.google.com/document/d/1DocIdAbCdEfGhIjKlMnOpQr/edit?disco=suggest.1"
        );
        assert_eq!(
            item.created.unwrap().to_rfc3339(),
            "2026-12-01T10:00:00+00:00"
        );
        assert_eq!(item.modified.to_rfc3339(), "2026-12-04T10:00:00+00:00");
        assert_eq!(
            item.references,
            [
                references::google_drive_thread("1DocIdAbCdEfGhIjKlMnOpQr", "suggest.1"),
                references::google_drive("1DocIdAbCdEfGhIjKlMnOpQr"),
            ]
        );
        assert_eq!(item.links_text, None);
    }

    #[test]
    fn titles_suggestions_by_their_summary() {
        let titled = |summary: Option<&str>| {
            suggestion(json!({
                "suggestionId": "s",
                "status": "OPEN",
                "summaryText": summary.unwrap_or_default(),
                "headPost": { "createTime": "2026-12-01T10:00:00Z" },
            }))
            .into_item(&file(), "me@example.com")
            .unwrap()
        };
        let item = titled(None);
        assert_eq!(item.title, "Suggested edit".into());
        assert_eq!(description(&item), Some("Roadmap 2027"));
        assert_eq!(
            item.context.as_deref(),
            Some("The user has to review an edit suggested to \"Roadmap 2027\"")
        );
        // The model titles longer ones.
        let item = titled(Some("Add: \"One\nTwo\""));
        assert_eq!(item.title.summarized, "Add: \"One");
        assert_eq!(item.title.original, "Add: \"One\nTwo\"");
        assert!(item.title.needs_summarizing);
    }

    #[test]
    fn only_others_open_suggestions_are_waiting() {
        let waiting = |status: &str, author: Value| {
            suggestion(json!({
                "suggestionId": "s",
                "status": status,
                "headPost": { "author": author, "createTime": "2026-12-01T10:00:00Z" },
            }))
            .is_waiting()
        };
        assert!(waiting("OPEN", json!({ "displayName": "Bob" })));
        assert!(waiting("OPEN", json!({ "anonymous": true })));
        assert!(!waiting("OPEN", json!({ "displayName": "Me", "me": true })));
        assert!(!waiting("ACCEPTED", json!({ "displayName": "Bob" })));
        assert!(!waiting("REJECTED", json!({ "displayName": "Bob" })));
    }

    #[test]
    fn refuses_results_it_doesnt_understand() {
        assert!(parse_page(json!({})).unwrap().files.is_empty());
        let page = parse_page(json!({ "nextPageToken": "t" })).unwrap();
        assert_eq!(page.next_page_token.as_deref(), Some("t"));
        for result in [
            json!([]),
            json!("No files"),
            json!({ "result": "No files" }),
            json!({ "files": "none" }),
            // Without its link.
            json!({ "files": [{ "id": "f" }] }),
        ] {
            assert!(parse_page(result.clone()).is_err(), "{result}");
        }
    }
}
