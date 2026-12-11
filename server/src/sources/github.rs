//! Lists GitHub issues and pull requests matching a search query, through
//! GitHub's GraphQL API, which returns when reviews were requested along
//! with the results rather than needing a request per pull request.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anyhow::{Context as _, anyhow, bail};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use reqwest::StatusCode;
use reqwest::header::{ACCEPT, HeaderMap, HeaderValue, RETRY_AFTER, USER_AGENT};
use serde::Deserialize;
use serde_json::json;
use tracing::warn;

use super::{
    Field, FieldKind, ItemKind, Source, SourceContext, SourceError, SourceItem, SourceType,
    references,
};
use crate::accounts::{Accounts, GITHUB};

pub const ICON: &str = "https://github.com/favicon.ico";

// Item icons are GitHub's Octicons (MIT licensed, see `octicons/LICENSE`) in
// the colours GitHub uses for each state.
const OPEN: &str = "#1a7f37";
const DONE: &str = "#8250df";
const CLOSED: &str = "#d1242f";
const NEUTRAL: &str = "#59636e";

const PR_OPEN: &str = include_str!("octicons/git-pull-request.svg");
const PR_DRAFT: &str = include_str!("octicons/git-pull-request-draft.svg");
const PR_CLOSED: &str = include_str!("octicons/git-pull-request-closed.svg");
const PR_MERGED: &str = include_str!("octicons/git-merge.svg");
const ISSUE_OPEN: &str = include_str!("octicons/issue-opened.svg");
const ISSUE_CLOSED: &str = include_str!("octicons/issue-closed.svg");
const ISSUE_NOT_PLANNED: &str = include_str!("octicons/skip.svg");
pub const DEFAULT_API_URL: &str = "https://api.github.com";

/// Search results per page. Pages of 100 with review requests can time out
/// on GitHub's side (502 Bad Gateway).
const PAGE_SIZE: u32 = 50;
/// Pages of results to fetch at most.
const SEARCH_PAGES: usize = 2;

/// The search, with review requests of pull requests when `$requested`.
/// `totalCount` would count all timeline items, ignoring `itemTypes`, so it
/// isn't asked for.
const SEARCH_QUERY: &str = r#"
query($q: String!, $first: Int!, $after: String, $requested: Boolean!) {
  search(type: ISSUE, query: $q, first: $first, after: $after) {
    pageInfo { hasNextPage endCursor }
    nodes {
      __typename
      ... on Issue {
        number title url updatedAt createdAt body state stateReason
        author { login }
        assignees(first: 10) { nodes { login } }
        repository { nameWithOwner }
      }
      ... on PullRequest {
        number title url updatedAt createdAt body state isDraft
        author { login }
        repository { nameWithOwner }
        timelineItems(
          itemTypes: [REVIEW_REQUESTED_EVENT, REVIEW_REQUEST_REMOVED_EVENT]
          last: 100
        ) @include(if: $requested) {
          nodes {
            __typename
            ... on ReviewRequestedEvent { createdAt requestedReviewer { ...reviewer } }
            ... on ReviewRequestRemovedEvent { createdAt requestedReviewer { ...reviewer } }
          }
        }
      }
    }
  }
}

fragment reviewer on RequestedReviewer {
  ... on User { login }
  ... on Team { slug }
}
"#;

#[derive(Debug, Clone, Deserialize)]
pub struct GithubConfig {
    /// A GitHub issue search query, e.g. `is:open is:pr author:@me`.
    pub query: String,
    /// The GitHub account to search as.
    pub account: String,
}

pub fn source_type() -> SourceType {
    SourceType::new(
        "github",
        "GitHub search",
        vec![
            Field {
                key: "account",
                label: "GitHub account",
                kind: FieldKind::Account,
                required: true,
                placeholder: None,
                help: None,
                provider: Some(GITHUB),
                shown_when: None,
            },
            Field {
                key: "query",
                label: "Search query",
                kind: FieldKind::Text,
                required: true,
                placeholder: Some("is:open is:pr author:@me"),
                help: Some("A GitHub issue and pull request search."),
                provider: None,
                shown_when: None,
            },
        ],
        |config, context| {
            let config: GithubConfig = serde_json::from_value(config.clone())?;
            Ok(Arc::new(GithubSource::new(context, config)?))
        },
    )
    .with_icon(ICON)
    .with_requested("Counted from review request (pull requests)")
}

/// The API URL to use, given an optional configured one.
pub fn api_url(configured: Option<&str>) -> String {
    configured
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .unwrap_or(DEFAULT_API_URL)
        .trim_end_matches('/')
        .to_string()
}

/// The GraphQL endpoint for a REST API URL: `<host>/api/graphql` for GitHub
/// Enterprise's `<host>/api/v3`, else `<api_url>/graphql`.
fn graphql_url(api_url: &str) -> String {
    match api_url.strip_suffix("/api/v3") {
        Some(host) => format!("{host}/api/graphql"),
        None => format!("{api_url}/graphql"),
    }
}

/// The search query, most recently updated first unless it says otherwise.
fn sorted(query: &str) -> String {
    if query.contains("sort:") {
        query.to_string()
    } else {
        format!("{query} sort:updated-desc")
    }
}

/// An HTTP client with the headers GitHub's API expects. Requests add the
/// token themselves.
pub fn client() -> reqwest::Result<reqwest::Client> {
    let mut headers = HeaderMap::new();
    headers.insert(
        ACCEPT,
        HeaderValue::from_static("application/vnd.github+json"),
    );
    headers.insert(USER_AGENT, HeaderValue::from_static("tributary"));
    headers.insert(
        "X-GitHub-Api-Version",
        HeaderValue::from_static("2022-11-28"),
    );
    reqwest::Client::builder().default_headers(headers).build()
}

/// The user a token belongs to.
#[derive(Debug, Deserialize)]
pub struct GithubUser {
    pub id: u64,
    pub login: String,
}

#[derive(Debug, thiserror::Error)]
pub enum TokenError {
    /// GitHub didn't accept the token.
    #[error("GitHub didn't accept the token")]
    Rejected,
    #[error("GitHub returned {0}")]
    Api(String),
    #[error(transparent)]
    Http(#[from] reqwest::Error),
}

/// Looks up the user a token belongs to, checking the token works.
pub async fn current_user(
    client: &reqwest::Client,
    api_url: &str,
    token: &str,
) -> Result<GithubUser, TokenError> {
    let response = client
        .get(format!("{api_url}/user"))
        .bearer_auth(token)
        .send()
        .await?;
    match response.status() {
        status if status.is_success() => Ok(response.json().await?),
        StatusCode::UNAUTHORIZED => Err(TokenError::Rejected),
        status => Err(TokenError::Api(error_message(status, response).await)),
    }
}

async fn error_message(status: StatusCode, response: reqwest::Response) -> String {
    let message = response
        .json::<ErrorResponse>()
        .await
        .map(|e| e.message)
        .unwrap_or_default();
    format!("{status}: {message}")
}

pub struct GithubSource {
    client: reqwest::Client,
    accounts: Arc<Accounts>,
    account: String,
    query: String,
    /// Work out when reviews of pull requests were requested.
    due_from: bool,
    /// Until when GitHub asked us, with `retry-after`, not to make requests.
    retry_after: Mutex<Option<DateTime<Utc>>>,
}

impl GithubSource {
    pub fn new(context: &SourceContext, config: GithubConfig) -> anyhow::Result<Self> {
        Ok(Self {
            client: client()?,
            accounts: context.accounts.clone(),
            account: config.account,
            query: config.query,
            due_from: context.wants_due_from,
            retry_after: Mutex::default(),
        })
    }

    /// Fails if GitHub asked us to wait, without making a request.
    fn check_retry_after(&self) -> anyhow::Result<()> {
        if let Some(until) = *self.retry_after.lock().unwrap()
            && Utc::now() < until
        {
            bail!(rate_limited(until));
        }
        Ok(())
    }

    /// Fails with an error for an unsuccessful response, first remembering
    /// how long to wait if it was rate limited.
    async fn fail(&self, response: reqwest::Response) -> anyhow::Error {
        let status = response.status();
        let headers = response.headers().clone();
        let message = error_message(status, response).await;
        match rate_limited_until(status, &headers, &message, Utc::now()) {
            Some(until) => self.back_off(until),
            None => anyhow!("GitHub returned {message}"),
        }
    }

    /// Remembers not to make requests until `until`, returning the error to
    /// report meanwhile.
    fn back_off(&self, until: DateTime<Utc>) -> anyhow::Error {
        *self.retry_after.lock().unwrap() = Some(until);
        anyhow!(rate_limited(until))
    }

    async fn search(&self) -> anyhow::Result<Vec<SourceItem>> {
        self.check_retry_after()?;
        let (account, token) = self.accounts.token(&self.account, GITHUB, "GitHub").await?;
        let url = graphql_url(&api_url(account.api_url.as_deref()));
        let query = sorted(&self.query);
        let mut items = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..SEARCH_PAGES {
            let response = self
                .client
                .post(&url)
                .bearer_auth(&token)
                .json(&json!({
                    "query": SEARCH_QUERY,
                    "variables": {
                        "q": query,
                        "first": PAGE_SIZE,
                        "after": after,
                        "requested": self.due_from,
                    },
                }))
                .send()
                .await?;

            let status = response.status();
            if status == StatusCode::UNAUTHORIZED {
                self.accounts.mark_revoked(&self.account);
                bail!(
                    "GitHub account {} needs reconnecting in settings",
                    account.name
                );
            }
            if !status.is_success() {
                return Err(self.fail(response).await);
            }
            let headers = response.headers().clone();
            let GraphqlResponse { data, errors } = response
                .json()
                .await
                .context("unexpected response from GitHub")?;

            // GraphQL reports running out of points in `errors`, not with a
            // status.
            if errors
                .iter()
                .any(|e| e.kind.as_deref() == Some("RATE_LIMITED"))
            {
                let now = Utc::now();
                return Err(
                    self.back_off(advised_wait(&headers, now).unwrap_or(now + RATE_LIMIT_WAIT))
                );
            }
            let Some(search) = data.and_then(|data| data.search) else {
                bail!("GitHub returned {}", messages(&errors));
            };
            // Results GitHub withheld, e.g. for SAML single sign-on, are null
            // and explained in `errors`.
            if !errors.is_empty() {
                warn!(
                    account = account.name,
                    errors = messages(&errors),
                    "skipping GitHub results"
                );
            }
            for issue in search.nodes.into_iter().flatten() {
                // Only present when `due_from` asked for them.
                let requested = issue
                    .timeline_items
                    .as_ref()
                    .and_then(|timeline| review_requested_at(&timeline.nodes, &account.name));
                let mut item = issue.into_item(&account.name);
                item.due_from = requested;
                items.push(item);
            }

            if !search.page_info.has_next_page {
                break;
            }
            after = search.page_info.end_cursor;
        }
        Ok(items)
    }
}

/// How long to wait when GitHub doesn't say but has rate limited us.
const RATE_LIMIT_WAIT: chrono::Duration = chrono::Duration::minutes(1);

/// When to try again after an unsuccessful response, if it was rate
/// limited, following GitHub's advice ([`advised_wait`]), else a minute.
fn rate_limited_until(
    status: StatusCode,
    headers: &HeaderMap,
    message: &str,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    advised_wait(headers, now).or_else(|| {
        let limited = status == StatusCode::TOO_MANY_REQUESTS
            || (status == StatusCode::FORBIDDEN && message.to_lowercase().contains("rate limit"));
        limited.then(|| now + RATE_LIMIT_WAIT)
    })
}

/// How long GitHub's headers say to wait: as long as `retry-after` says,
/// else until `x-ratelimit-reset` if no requests remain.
fn advised_wait(headers: &HeaderMap, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<i64>().ok())
    };
    if let Some(seconds) = header(RETRY_AFTER.as_str()) {
        return Some(now + chrono::Duration::seconds(seconds));
    }
    if header("x-ratelimit-remaining") == Some(0) {
        return header("x-ratelimit-reset").and_then(|s| DateTime::from_timestamp(s, 0));
    }
    None
}

/// The errors' messages, each once: GitHub repeats one for each place in
/// the query it applies to.
fn messages(errors: &[GraphqlError]) -> String {
    let mut messages: Vec<&str> = Vec::new();
    for error in errors {
        if !messages.contains(&error.message.as_str()) {
            messages.push(&error.message);
        }
    }
    if messages.is_empty() {
        "no results".to_string()
    } else {
        messages.join("; ")
    }
}

fn rate_limited(until: DateTime<Utc>) -> String {
    format!(
        "GitHub rate limited requests; waiting until {} before trying again",
        until.format("%H:%M:%S UTC")
    )
}

/// A review request of a pull request, or its removal.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TimelineEvent {
    #[serde(rename = "__typename")]
    kind: String,
    #[serde(default)]
    created_at: Option<DateTime<Utc>>,
    /// Null for deleted accounts; neither field for bots and mannequins.
    #[serde(default)]
    requested_reviewer: Option<Reviewer>,
}

/// A user (`login`) or team (`slug`) asked to review.
#[derive(Debug, Clone, Default, Deserialize)]
struct Reviewer {
    #[serde(default)]
    login: Option<String>,
    #[serde(default)]
    slug: Option<String>,
}

/// When review of a pull request was last asked of `login`, from its review
/// requests, oldest first: the latest request of them that wasn't removed
/// since, else the latest outstanding request of a team.
fn review_requested_at(events: &[TimelineEvent], login: &str) -> Option<DateTime<Utc>> {
    let mut mine = None;
    let mut teams: HashMap<&str, DateTime<Utc>> = HashMap::new();
    for event in events {
        let requested = match event.kind.as_str() {
            "ReviewRequestedEvent" => true,
            "ReviewRequestRemovedEvent" => false,
            _ => continue,
        };
        let Some(reviewer) = &event.requested_reviewer else {
            continue;
        };
        if let Some(reviewer) = &reviewer.login {
            if reviewer.eq_ignore_ascii_case(login) {
                mine = if requested { event.created_at } else { None };
            }
        } else if let Some(team) = &reviewer.slug {
            match (requested, event.created_at) {
                (true, Some(at)) => {
                    teams.insert(team.as_str(), at);
                }
                _ => {
                    teams.remove(team.as_str());
                }
            }
        }
    }
    mine.or_else(|| teams.into_values().max())
}

#[derive(Deserialize)]
struct GraphqlResponse {
    #[serde(default)]
    data: Option<SearchData>,
    #[serde(default)]
    errors: Vec<GraphqlError>,
}

#[derive(Deserialize)]
struct GraphqlError {
    #[serde(default, rename = "type")]
    kind: Option<String>,
    message: String,
}

#[derive(Deserialize)]
struct SearchData {
    search: Option<Search>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Search {
    page_info: PageInfo,
    /// Null for results GitHub withheld.
    nodes: Vec<Option<Issue>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

/// An issue or pull request.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Issue {
    /// `Issue` or `PullRequest`.
    #[serde(rename = "__typename")]
    kind: String,
    number: u64,
    title: String,
    url: String,
    repository: Repository,
    updated_at: DateTime<Utc>,
    #[serde(default)]
    created_at: Option<DateTime<Utc>>,
    /// Null for deleted accounts.
    author: Option<User>,
    /// Issues only: who they're assigned to.
    #[serde(default)]
    assignees: Option<Assignees>,
    /// `OPEN` or `CLOSED`, or `MERGED` for pull requests.
    state: String,
    /// Issues only: why one was closed (or reopened).
    #[serde(default)]
    state_reason: Option<String>,
    #[serde(default)]
    is_draft: bool,
    #[serde(default)]
    body: Option<String>,
    /// Pull requests' review requests, when asked for.
    #[serde(default)]
    timeline_items: Option<Timeline>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    name_with_owner: String,
}

#[derive(Deserialize)]
struct Timeline {
    nodes: Vec<TimelineEvent>,
}

#[derive(Debug, Clone, Deserialize)]
struct User {
    login: String,
}

#[derive(Deserialize)]
struct Assignees {
    nodes: Vec<User>,
}

#[derive(Deserialize)]
struct ErrorResponse {
    message: String,
}

/// Makes a `data:` URL for an Octicon SVG drawn in `color`.
pub(crate) fn octicon(svg: &str, color: &str) -> String {
    let svg = svg
        .trim()
        .replacen("<svg ", &format!("<svg fill=\"{color}\" "), 1);
    let mut url = String::from("data:image/svg+xml,");
    for c in svg.chars() {
        match c {
            '%' => url.push_str("%25"),
            '#' => url.push_str("%23"),
            '<' => url.push_str("%3C"),
            '>' => url.push_str("%3E"),
            '"' => url.push('\''),
            c => url.push(c),
        }
    }
    url
}

impl Issue {
    fn is_pull_request(&self) -> bool {
        self.kind == "PullRequest"
    }

    fn icon(&self) -> String {
        let closed = self.state != "OPEN";
        if self.is_pull_request() {
            match self.state.as_str() {
                "MERGED" => octicon(PR_MERGED, DONE),
                _ if closed => octicon(PR_CLOSED, CLOSED),
                _ if self.is_draft => octicon(PR_DRAFT, NEUTRAL),
                _ => octicon(PR_OPEN, OPEN),
            }
        } else if !closed {
            octicon(ISSUE_OPEN, OPEN)
        } else {
            match self.state_reason.as_deref() {
                Some("NOT_PLANNED" | "DUPLICATE") => octicon(ISSUE_NOT_PLANNED, NEUTRAL),
                _ => octicon(ISSUE_CLOSED, DONE),
            }
        }
    }

    /// The item, as `me` sees it: pull requests by someone else are reviews.
    fn into_item(self, me: &str) -> SourceItem {
        let icon = self.icon();
        let pull_request = self.is_pull_request();
        let repo = self.repository.name_with_owner;
        let (kind, item_kind) = if pull_request {
            let mine = self
                .author
                .as_ref()
                .is_some_and(|user| user.login.eq_ignore_ascii_case(me));
            (
                "PR",
                if mine {
                    ItemKind::Patch
                } else {
                    ItemKind::Review
                },
            )
        } else {
            ("Issue", ItemKind::Issue)
        };
        let named = format!("{repo}#{} \"{}\"", self.number, self.title);
        let context = match item_kind {
            ItemKind::Patch => {
                format!("The user's own pull request {named} needs their attention.")
            }
            ItemKind::Review => match &self.author {
                Some(user) => format!(
                    "The user is reviewing pull request {named} by {}.",
                    user.login
                ),
                None => format!("The user is reviewing pull request {named}."),
            },
            _ => {
                let assignees: Vec<&str> = self
                    .assignees
                    .iter()
                    .flat_map(|a| &a.nodes)
                    .map(|user| user.login.as_str())
                    .collect();
                if assignees.iter().any(|login| login.eq_ignore_ascii_case(me)) {
                    format!("The user is assigned to work on GitHub issue {named}.")
                } else if assignees.is_empty() {
                    format!(
                        "The user is involved in GitHub issue {named}, which nobody is assigned to."
                    )
                } else {
                    format!(
                        "The user is involved in GitHub issue {named}, assigned to {}.",
                        assignees.join(", ")
                    )
                }
            }
        };
        let description = match self.author {
            Some(user) => format!("{repo} #{} · {kind} by {}", self.number, user.login),
            None => format!("{repo} #{} · {kind}", self.number),
        };
        let mut refs = vec![if pull_request {
            references::github_pr(&repo, self.number)
        } else {
            references::github_issue(&repo, self.number)
        }];
        if pull_request {
            let body = self.body.as_deref().unwrap_or_default();
            for reference in references::github_closing(body, &repo) {
                references::push(&mut refs, reference);
            }
        }

        SourceItem {
            id: format!("{repo}#{}", self.number),
            kind: item_kind,
            title: self.title,
            url: self.url,
            icon: Some(icon),
            modified: self.updated_at,
            created: self.created_at,
            description: Some(description),
            due: None,
            actions: Vec::new(),
            due_from: None,
            references: refs,
            link: None,
            context: Some(context),
        }
    }
}

#[async_trait]
impl Source for GithubSource {
    fn icon(&self) -> String {
        ICON.to_string()
    }

    async fn fetch(&self) -> Result<Vec<SourceItem>, SourceError> {
        self.search()
            .await
            .map_err(|error| SourceError::Message(format!("{error:#}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue(state: &str, state_reason: Option<&str>) -> Issue {
        Issue {
            kind: "Issue".into(),
            number: 1,
            title: "Title".into(),
            url: "https://github.com/owner/repo/issues/1".into(),
            repository: Repository {
                name_with_owner: "owner/repo".into(),
            },
            updated_at: DateTime::UNIX_EPOCH,
            created_at: None,
            author: None,
            assignees: None,
            state: state.into(),
            state_reason: state_reason.map(Into::into),
            is_draft: false,
            body: None,
            timeline_items: None,
        }
    }

    fn pr(state: &str, draft: bool) -> Issue {
        Issue {
            kind: "PullRequest".into(),
            is_draft: draft,
            ..issue(state, None)
        }
    }

    #[test]
    fn references_the_issue_and_what_a_pr_closes() {
        assert_eq!(
            issue("OPEN", None).into_item("me").references,
            [references::github_issue("owner/repo", 1)]
        );
        let closing = Issue {
            body: Some("Fixes #3 and closes other/thing#4. See #5.".into()),
            ..pr("OPEN", false)
        };
        assert_eq!(
            closing.into_item("me").references,
            [
                references::github_pr("owner/repo", 1),
                references::github_issue("owner/repo", 3),
                references::github_issue("other/thing", 4)
            ]
        );
        // Issues' bodies don't close anything.
        let mentioning = Issue {
            body: Some("Fixes #3".into()),
            ..issue("OPEN", None)
        };
        assert_eq!(
            mentioning.into_item("me").references,
            [references::github_issue("owner/repo", 1)]
        );
    }

    #[test]
    fn prs_by_someone_else_are_reviews() {
        let by = |login: &str| Issue {
            author: Some(User {
                login: login.into(),
            }),
            ..pr("OPEN", false)
        };
        assert_eq!(by("Me").into_item("me").kind, ItemKind::Patch);
        assert_eq!(by("alice").into_item("me").kind, ItemKind::Review);
        // A deleted user's.
        assert_eq!(pr("OPEN", false).into_item("me").kind, ItemKind::Review);
        assert_eq!(issue("OPEN", None).into_item("me").kind, ItemKind::Issue);
    }

    const REQUESTED: &str = "ReviewRequestedEvent";
    const REMOVED: &str = "ReviewRequestRemovedEvent";

    fn event(kind: &str, at: u32, reviewer: Option<&str>, team: Option<&str>) -> TimelineEvent {
        TimelineEvent {
            kind: kind.into(),
            created_at: Some(DateTime::UNIX_EPOCH + chrono::Duration::days(at.into())),
            requested_reviewer: Some(Reviewer {
                login: reviewer.map(Into::into),
                slug: team.map(Into::into),
            }),
        }
    }

    fn day(at: u32) -> Option<DateTime<Utc>> {
        Some(DateTime::UNIX_EPOCH + chrono::Duration::days(at.into()))
    }

    #[test]
    fn finds_when_review_was_requested() {
        let deleted = TimelineEvent {
            requested_reviewer: None,
            ..event(REQUESTED, 6, None, None)
        };
        let events = [
            event(REQUESTED, 2, Some("Me"), None),
            event(REQUESTED, 3, Some("other"), None),
            // A bot.
            event(REQUESTED, 4, None, None),
            event(REQUESTED, 5, Some("me"), None),
            deleted,
        ];
        // The latest request of me, ignoring case.
        assert_eq!(review_requested_at(&events, "me"), day(5));

        let removed = [
            event(REQUESTED, 2, Some("me"), None),
            event(REMOVED, 3, Some("me"), None),
        ];
        assert_eq!(review_requested_at(&removed, "me"), None);

        // Teams are the fallback.
        let teams = [
            event(REQUESTED, 2, None, Some("a")),
            event(REQUESTED, 4, None, Some("b")),
            event(REMOVED, 5, None, Some("b")),
        ];
        assert_eq!(review_requested_at(&teams, "me"), day(2));
        let mut both = teams.to_vec();
        both.push(event(REQUESTED, 1, Some("me"), None));
        assert_eq!(review_requested_at(&both, "me"), day(1));
        assert_eq!(review_requested_at(&[], "me"), None);
    }

    #[test]
    fn finds_the_graphql_endpoint() {
        assert_eq!(
            graphql_url("https://api.github.com"),
            "https://api.github.com/graphql"
        );
        assert_eq!(
            graphql_url("https://ghe.example.com/api/v3"),
            "https://ghe.example.com/api/graphql"
        );
    }

    #[test]
    fn sorts_by_update_unless_asked_otherwise() {
        assert_eq!(sorted("is:pr"), "is:pr sort:updated-desc");
        assert_eq!(sorted("is:pr sort:created-asc"), "is:pr sort:created-asc");
    }

    #[test]
    fn waits_as_long_as_rate_limits_say() {
        let now = DateTime::from_timestamp(1_000_000, 0).unwrap();
        let headers = |pairs: &[(&'static str, &'static str)]| {
            let mut headers = HeaderMap::new();
            for (name, value) in pairs {
                headers.insert(*name, HeaderValue::from_static(value));
            }
            headers
        };
        let until = |status, pairs: &[_], message| {
            rate_limited_until(status, &headers(pairs), message, now)
                .map(|until| (until - now).num_seconds())
        };
        let forbidden = StatusCode::FORBIDDEN;

        assert_eq!(until(forbidden, &[("retry-after", "30")], ""), Some(30));
        assert_eq!(
            until(
                forbidden,
                &[
                    ("x-ratelimit-remaining", "0"),
                    ("x-ratelimit-reset", "1000600")
                ],
                ""
            ),
            Some(600)
        );
        assert_eq!(
            until(
                forbidden,
                &[],
                "403 Forbidden: You have exceeded a secondary rate limit"
            ),
            Some(60)
        );
        assert_eq!(until(StatusCode::TOO_MANY_REQUESTS, &[], ""), Some(60));
        // Requests remaining means the reset doesn't matter.
        assert_eq!(
            until(
                forbidden,
                &[
                    ("x-ratelimit-remaining", "10"),
                    ("x-ratelimit-reset", "1000600")
                ],
                "403 Forbidden: Resource not accessible"
            ),
            None
        );
        assert_eq!(
            until(StatusCode::NOT_FOUND, &[], "404 Not Found: Not Found"),
            None
        );
    }

    #[test]
    fn defaults_the_api_url() {
        assert_eq!(api_url(None), DEFAULT_API_URL);
        assert_eq!(api_url(Some(" ")), DEFAULT_API_URL);
        assert_eq!(
            api_url(Some("https://ghe.example.com/api/v3/")),
            "https://ghe.example.com/api/v3"
        );
    }

    #[test]
    fn issue_icons_reflect_state() {
        assert_eq!(issue("OPEN", None).icon(), octicon(ISSUE_OPEN, OPEN));
        assert_eq!(
            issue("OPEN", Some("REOPENED")).icon(),
            octicon(ISSUE_OPEN, OPEN)
        );
        assert_eq!(
            issue("CLOSED", Some("COMPLETED")).icon(),
            octicon(ISSUE_CLOSED, DONE)
        );
        assert_eq!(issue("CLOSED", None).icon(), octicon(ISSUE_CLOSED, DONE));
        assert_eq!(
            issue("CLOSED", Some("NOT_PLANNED")).icon(),
            octicon(ISSUE_NOT_PLANNED, NEUTRAL)
        );
        assert_eq!(
            issue("CLOSED", Some("DUPLICATE")).icon(),
            octicon(ISSUE_NOT_PLANNED, NEUTRAL)
        );
    }

    #[test]
    fn pull_request_icons_reflect_state() {
        assert_eq!(pr("OPEN", false).icon(), octicon(PR_OPEN, OPEN));
        assert_eq!(pr("OPEN", true).icon(), octicon(PR_DRAFT, NEUTRAL));
        assert_eq!(pr("CLOSED", false).icon(), octicon(PR_CLOSED, CLOSED));
        assert_eq!(pr("CLOSED", true).icon(), octicon(PR_CLOSED, CLOSED));
        assert_eq!(pr("MERGED", false).icon(), octicon(PR_MERGED, DONE));
    }

    #[test]
    fn octicons_are_data_urls() {
        let url = octicon(r#"<svg a="b"><path d="M1 1Z"/></svg>"#, "#123456");
        assert_eq!(
            url,
            "data:image/svg+xml,%3Csvg fill='%23123456' a='b'%3E%3Cpath d='M1 1Z'/%3E%3C/svg%3E"
        );
    }
}
