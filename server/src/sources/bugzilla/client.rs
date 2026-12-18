//! A client for Bugzilla's REST API, authenticated with an API key.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::sources::RedirectRefused;

/// Mozilla's Bugzilla.
pub const DEFAULT_URL: &str = "https://bugzilla.mozilla.org";

/// Results per page of a search.
const PAGE_SIZE: usize = 500;
/// The most bugs a search may match; one matching more fails.
const MAX_BUGS: usize = 2500;
/// The error code for an invalid or revoked API key.
const INVALID_KEY: i64 = 306;

#[derive(Debug, thiserror::Error)]
pub enum BugzillaError {
    /// The API key is invalid or revoked.
    #[error("Bugzilla didn't accept the API key")]
    Rejected,
    #[error("Bugzilla returned {0}")]
    Api(String),
    #[error("unexpected response from Bugzilla: {0}")]
    Unexpected(String),
    /// A search matched more than [`MAX_BUGS`] bugs.
    #[error("the Bugzilla search matches more than {MAX_BUGS} bugs")]
    TooManyBugs,
    /// A redirect to another site was refused.
    #[error("{0}")]
    RedirectRefused(String),
    #[error(transparent)]
    Http(reqwest::Error),
}

impl From<reqwest::Error> for BugzillaError {
    fn from(error: reqwest::Error) -> Self {
        match RedirectRefused::of(&error) {
            Some(refused) => Self::RedirectRefused(refused),
            None => Self::Http(error),
        }
    }
}

/// The base URL to use, given an optional configured one.
pub fn base_url(configured: Option<&str>) -> String {
    configured
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .unwrap_or(DEFAULT_URL)
        .trim_end_matches('/')
        .to_string()
}

pub struct Bugzilla {
    http: reqwest::Client,
    base_url: String,
    key: String,
}

impl Bugzilla {
    pub fn new(http: reqwest::Client, base_url: &str, key: &str) -> Self {
        Self {
            http,
            base_url: base_url.trim_end_matches('/').to_string(),
            key: key.to_string(),
        }
    }

    pub fn bug_url(&self, id: u64) -> String {
        format!("{}/show_bug.cgi?id={id}", self.base_url)
    }

    /// GETs `/rest/<path>`.
    async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T, BugzillaError> {
        let response = self
            .http
            .get(format!("{}/rest/{path}", self.base_url))
            .header("X-BUGZILLA-API-KEY", &self.key)
            .query(query)
            .send()
            .await?;
        let status = response.status();
        let body: Value = response
            .json()
            .await
            .map_err(|error| BugzillaError::Unexpected(error.to_string()))?;
        // `error` is `true` or `1`.
        let failed = body["error"] == true || body["error"] == 1;
        if failed || !status.is_success() {
            // Not every 401: one also means a bug the user can't see.
            if body["code"] == INVALID_KEY {
                return Err(BugzillaError::Rejected);
            }
            let message = body["message"].as_str().unwrap_or_default();
            return Err(BugzillaError::Api(format!("{status}: {message}")));
        }
        serde_json::from_value(body).map_err(|error| BugzillaError::Unexpected(error.to_string()))
    }

    pub async fn whoami(&self) -> Result<WhoAmI, BugzillaError> {
        self.get("whoami", &[]).await
    }

    /// Searches bugs, following pages until an empty one. A page can be
    /// shorter than asked for without being the last (an instance may cap
    /// pages below `limit`), and nothing says how many there are, so the
    /// offset moves on by the bugs received.
    pub async fn search(&self, query: &[(&str, String)]) -> Result<Vec<Bug>, BugzillaError> {
        let mut bugs = Vec::new();
        loop {
            let mut query = query.to_vec();
            query.push(("order", "bug_id".to_string()));
            query.push(("limit", PAGE_SIZE.to_string()));
            query.push(("offset", bugs.len().to_string()));
            let result: Bugs = self.get("bug", &query).await?;
            if result.bugs.is_empty() {
                return Ok(bugs);
            }
            bugs.extend(result.bugs);
            if bugs.len() > MAX_BUGS {
                return Err(BugzillaError::TooManyBugs);
            }
        }
    }

    /// The flags on a bug's attachments that aren't obsolete.
    pub async fn attachment_flags(&self, bug: u64) -> Result<Vec<Flag>, BugzillaError> {
        let result: Value = self
            .get(
                &format!("bug/{bug}/attachment"),
                &[("include_fields", "id,is_obsolete,flags".to_string())],
            )
            .await?;
        // A bug without attachments has an empty list; a missing one means
        // the response isn't understood, and treating it as empty would drop
        // the bug from the list without a sign.
        let attachments = result["bugs"]
            .get(bug.to_string())
            .ok_or_else(|| BugzillaError::Unexpected(format!("no attachments for bug {bug}")))?;
        let attachments: Vec<Attachment> =
            serde_json::from_value(attachments.clone()).map_err(|error| {
                BugzillaError::Unexpected(format!("bug {bug}'s attachments: {error}"))
            })?;
        Ok(attachments
            .into_iter()
            .filter(|a| !a.is_obsolete)
            .flat_map(|a| a.flags)
            .collect())
    }

    /// The names of requestable flags recently requested of `login`.
    pub async fn requested_flag_names(&self, login: &str) -> Result<Vec<String>, BugzillaError> {
        let events: Vec<FlagActivity> = self
            .get(
                &format!("review/flag_activity/requestee/{}", path_segment(login)),
                &[("limit", "500".to_string())],
            )
            .await?;
        let names: BTreeSet<String> = events
            .into_iter()
            .filter(|e| e.r#type.is_requesteeble)
            .map(|e| e.r#type.name)
            .collect();
        Ok(names.into_iter().collect())
    }
}

/// Percent-encodes one URL path segment.
fn path_segment(segment: &str) -> String {
    let mut url = reqwest::Url::parse("http://x/").unwrap();
    url.path_segments_mut().unwrap().push(segment);
    url.path()[1..].to_string()
}

/// The user an API key belongs to.
#[derive(Debug, Deserialize)]
pub struct WhoAmI {
    pub id: Value,
    /// The login, usually the email address.
    pub name: String,
}

#[derive(Deserialize)]
struct Bugs {
    bugs: Vec<Bug>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Bug {
    pub id: u64,
    pub summary: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub product: String,
    #[serde(default)]
    pub component: String,
    #[serde(default)]
    pub creation_time: Option<DateTime<Utc>>,
    pub last_change_time: DateTime<Utc>,
    #[serde(default)]
    pub flags: Vec<Flag>,
    /// Only when a search asks for [`REVISION_FIELDS`].
    #[serde(default)]
    attachments: Vec<BugAttachment>,
}

/// The content type of an attachment linking to a Phabricator revision.
const PHABRICATOR_REQUEST: &str = "text/x-phabricator-request";

/// Fields for a search's `include_fields`, to know a bug's revisions with
/// [`Bug::revisions`].
pub const REVISION_FIELDS: &str =
    "attachments.content_type,attachments.file_name,attachments.is_obsolete";

impl Bug {
    /// The ids of the bug's Phabricator revisions that aren't obsolete
    /// (abandoned revisions' attachments are made obsolete). The attachments
    /// are named `phabricator-D<id>-url.txt`.
    pub fn revisions(&self) -> Vec<u64> {
        self.attachments
            .iter()
            .filter(|a| a.content_type == PHABRICATOR_REQUEST && !a.is_obsolete)
            .filter_map(|a| {
                let id = a.file_name.strip_prefix("phabricator-D")?;
                id.strip_suffix("-url.txt")?.parse().ok()
            })
            .collect()
    }
}

#[derive(Debug, Clone, Deserialize)]
struct BugAttachment {
    #[serde(default)]
    content_type: String,
    #[serde(default)]
    file_name: String,
    #[serde(default, deserialize_with = "truthy")]
    is_obsolete: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Flag {
    pub name: String,
    pub status: String,
    #[serde(default)]
    pub setter: Option<String>,
    #[serde(default)]
    pub requestee: Option<String>,
    pub creation_date: DateTime<Utc>,
    pub modification_date: DateTime<Utc>,
}

#[derive(Deserialize)]
struct Attachment {
    #[serde(default, deserialize_with = "truthy")]
    is_obsolete: bool,
    #[serde(default)]
    flags: Vec<Flag>,
}

#[derive(Deserialize)]
struct FlagActivity {
    r#type: FlagType,
}

#[derive(Deserialize)]
struct FlagType {
    name: String,
    #[serde(default, deserialize_with = "truthy")]
    is_requesteeble: bool,
}

/// Bugzilla sends booleans as `true`/`false` or `1`/`0`.
fn truthy<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    let value = Value::deserialize(deserializer)?;
    Ok(value == true || value == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_the_base_url() {
        assert_eq!(base_url(None), DEFAULT_URL);
        assert_eq!(
            base_url(Some(" https://bugzilla.example.com/ ")),
            "https://bugzilla.example.com"
        );
    }

    #[test]
    fn encodes_logins_in_paths() {
        assert_eq!(path_segment("me@example.com"), "me@example.com");
        assert_eq!(path_segment("a/b c"), "a%2Fb%20c");
    }
}
