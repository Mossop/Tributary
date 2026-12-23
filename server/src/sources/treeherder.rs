//! Try pushes from Mozilla's Treeherder, as jobs: the author's pushes to
//! `firefox-dev` from the last 48 hours, named after the commits they test.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

use anyhow::{Context as _, anyhow};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use futures::{StreamExt as _, TryStreamExt as _, stream};
use regex::Regex;
use reqwest::StatusCode;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tracing::warn;

use super::{
    CONNECT_TIMEOUT, Field, FieldKind, ITEM_REQUESTS, JobStatus, REQUEST_TIMEOUT, Source,
    SourceEntry, SourceError, SourceJob, SourceType, references,
};

/// Treeherder's favicon, which its pages only have inline, not at a URL.
pub const ICON: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAACAAAAAgCAYAAABzenr0AAAB3UlEQVRYCe1Wy43CMBT0LpwAUQQXOEAX3KGDNAAioQFEBSR8CqADklskuoAzDcCFCrwZpKwc/21gtSttpAi/j2fGz3lPEPKXn/F4TPGez2f64+cYDoe00+k8Xqx9RXy4KgdRGIbkcrlUthZiyPF4dMb7rKAYjNPpJCXHNgjyqYS1AJBHUSScnNUMEagOclm/bm1dMpyOL7sKGNcRxzHp9/tGfGMCSEajES1OpeKT+geDAUnT1IhvdQWtVktKonO2221d2D+23++/269sw/IXMVdkY4lYQBAsl0vWJawXiwUJgsAa1zpxs9nQ1WolEMoc8/mcTCYTK2yrJBfyUhBadjqdGvGNCev1mqKlfB4bEdou2O123uQQjCvbbrfaD1NZgSzLHmPX5+T8HggpZomUS1mBer1OGo0Gj+VsA6NWqyn3SVXJsm1asNzn0opWAlzIXUUYBTzTBbPZjBSvlkMbfIa8rIRJhPIjfAU5RCRJQjDISkH8r1QAetd3+PAEsNGGmCmymHAFh8OBYpa/45HNA6ECr+p//gCYB5RKi8Cn6u08z5X/BxDT7xajQgXElKrnfr9XHYylizFplaWzgNvtVgFgjev1yppWa2cB3W6XNJtNARy+Xq8n+P8dv74CX7af1O/M1vwsAAAAAElFTkSuQmCC";

/// The repository Try pushes go to.
const REPO: &str = "firefox-dev";
/// Treeherder's site, where jobs link, whatever `api_url` is.
const SITE_URL: &str = "https://treeherder.mozilla.org";
const DEFAULT_API_URL: &str = SITE_URL;
const DEFAULT_LANDO_URL: &str = "https://lando.moz.tools";
/// Pushes older than this aren't jobs, so they leave the dashboard: their
/// tasks' 24 hour deadline has passed, so they've finished.
const RECENT: Duration = Duration::hours(48);
/// Pushes asked for at most.
const PUSHES: usize = 20;
/// In the message of the try syntax commit `mach try` adds at the tip, e.g.
/// "Pushed via `mach try fuzzy`".
const MACH_TRY: &str = "Pushed via `mach try";
/// The results of failed jobs.
const FAILURES: [&str; 3] = ["testfailed", "busted", "exception"];
/// Failure classifications of known problems, whose failures don't fail a
/// push: 2 (fixed by commit), 3 (expected fail), 4 (intermittent) and 7
/// (autoclassified intermittent). 1 (not classified), 5 (infra), 6 (new
/// failure not classified) and 8 (intermittent needs bugid) do fail it.
/// This choice may need adjusting.
const KNOWN_FAILURES: [i64; 4] = [2, 3, 4, 7];

/// "Bug 123" at the start of a commit's first line, after any "WIP:", as
/// Phabricator's revision titles are read.
static BUG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*(?:wip\b[\s\p{Pd}\p{Po}]*)?bug\s+(\d+)\b").unwrap());
/// That "Bug 123" with any punctuation after it (e.g. "Bug 123:" or
/// "Bug 123 -"), left out of a job's name as it's shown as a reference
/// instead, as in Phabricator's revision titles. The "WIP:" is kept.
static BUG_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(\s*wip\b[\s\p{Pd}\p{Po}]*)?bug\s+\d+\b[\s\p{Pd}\p{Po}]*").unwrap()
});

pub fn source_type() -> SourceType {
    SourceType::new(
        "try",
        "Try pushes",
        vec![Field {
            key: "author",
            label: "Author",
            kind: FieldKind::Text,
            required: true,
            placeholder: None,
            help: Some("The email address your pushes are made with."),
            provider: None,
            shown_when: None,
        }],
        |config, _| {
            // `api_url` and `lando_url` aren't fields: only tests set them.
            let url = |key: &str, default: &str| {
                config[key]
                    .as_str()
                    .unwrap_or(default)
                    .trim_end_matches('/')
                    .to_string()
            };
            Ok(Arc::new(TreeherderSource {
                // Lando answers reqwest's HTTP/2 requests with 406 Not
                // Acceptable (curl's are fine), so HTTP/1.1 it is.
                http: reqwest::Client::builder()
                    .user_agent("tributary")
                    .http1_only()
                    .timeout(REQUEST_TIMEOUT)
                    .connect_timeout(CONNECT_TIMEOUT)
                    .build()?,
                author: config["author"]
                    .as_str()
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
                api_url: url("api_url", DEFAULT_API_URL),
                lando_url: url("lando_url", DEFAULT_LANDO_URL),
                cancelled: Mutex::new(HashSet::new()),
                tested: Mutex::new(HashMap::new()),
            }))
        },
    )
    .with_icon(ICON)
    .jobs_only()
}

pub struct TreeherderSource {
    http: reqwest::Client,
    author: String,
    api_url: String,
    lando_url: String,
    /// Pushes found cancelled, which can't change, so aren't asked about
    /// again.
    cancelled: Mutex<HashSet<u64>>,
    /// How many of each push's commits (after any try syntax commit) are
    /// tested, once Lando has answered for it.
    tested: Mutex<HashMap<u64, usize>>,
}

#[derive(Debug, Clone, Deserialize)]
struct Pushes {
    results: Vec<Push>,
}

#[derive(Debug, Clone, Deserialize)]
struct Push {
    id: u64,
    revision: String,
    /// Newest first: the tip, then the rest, at most the newest 20.
    #[serde(default)]
    revisions: Vec<Commit>,
    push_timestamp: i64,
}

#[derive(Debug, Clone, Deserialize)]
struct Commit {
    revision: String,
    #[serde(default)]
    comments: String,
}

impl Commit {
    fn first_line(&self) -> &str {
        self.comments.lines().next().unwrap_or_default().trim()
    }

    /// Whether it's the try syntax commit `mach try` adds.
    fn is_mach_try(&self) -> bool {
        self.comments.contains(MACH_TRY)
    }

    /// The first line without its bug, which is among the references.
    fn name(&self) -> String {
        BUG_PREFIX.replace(self.first_line(), "$1").into_owned()
    }
}

/// A push's job counts, leaving out tier 3 jobs and failures classified as
/// anything but "not classified".
#[derive(Debug, Clone, Default, Deserialize)]
struct Counts {
    completed: u64,
    pending: u64,
    running: u64,
    #[serde(default)]
    unscheduled: u64,
    #[serde(default)]
    usercancel: u64,
    #[serde(default)]
    testfailed: u64,
    #[serde(default)]
    busted: u64,
    #[serde(default)]
    exception: u64,
}

impl Counts {
    /// The status the counts decide alone: cancelled, else failed if there
    /// are unclassified failures.
    fn decided(&self) -> Option<JobStatus> {
        if self.usercancel > 0 {
            Some(JobStatus::Cancelled)
        } else if self.testfailed + self.busted + self.exception > 0 {
            Some(JobStatus::Failed)
        } else {
            None
        }
    }

    /// Whether tasks are still to run, or haven't been created yet.
    fn progress(&self) -> JobStatus {
        if self.pending + self.running + self.unscheduled > 0 || self.completed == 0 {
            JobStatus::InProgress
        } else {
            JobStatus::Complete
        }
    }
}

/// A page of the jobs list: each result is its values in
/// `job_property_names`' order.
#[derive(Deserialize)]
struct JobsPage {
    next: Option<String>,
    job_property_names: Vec<String>,
    results: Vec<Vec<Value>>,
}

/// Whether a failure classified as `classification` fails its push.
fn fails_push(classification: Option<i64>) -> bool {
    !classification.is_some_and(|c| KNOWN_FAILURES.contains(&c))
}

/// The commits that may be tested: all but a `mach try` syntax commit at the
/// tip.
fn candidates(revisions: &[Commit]) -> &[Commit] {
    match revisions.split_first() {
        Some((tip, rest)) if tip.is_mach_try() => rest,
        _ => revisions,
    }
}

/// The bug a commit's first line starts with, e.g. "Bug 123 - Fix it".
fn bug(first_line: &str) -> Option<u64> {
    BUG.captures(first_line)?[1].parse().ok()
}

/// The references of the commits describing a push, in order: each one's bug,
/// then the known links in its message.
fn commit_references(commits: &[&Commit]) -> Vec<references::Reference> {
    let mut found = Vec::new();
    for commit in commits {
        if let Some(id) = bug(commit.first_line()) {
            references::push(&mut found, references::bugzilla(id));
        }
        // Shortened links aren't resolved for jobs, so they're left out.
        for reference in references::known_in_text(&commit.comments)
            .into_iter()
            .filter(|r| r.short_link(&references::SHORTENERS).is_none())
        {
            references::push(&mut found, reference);
        }
    }
    found
}

impl TreeherderSource {
    async fn get<T: DeserializeOwned>(
        &self,
        url: &str,
        query: &[(&str, String)],
    ) -> anyhow::Result<T> {
        let response = self.http.get(url).query(query).send().await?;
        let status = response.status();
        if !status.is_success() {
            return Err(anyhow!("Treeherder returned {status}"));
        }
        Ok(response.json().await?)
    }

    async fn jobs(&self) -> anyhow::Result<Vec<SourceJob>> {
        let since = Utc::now() - RECENT;
        let pushes: Pushes = self
            .get(
                &format!("{}/api/project/{REPO}/push/", self.api_url),
                &[
                    ("author", self.author.clone()),
                    ("push_timestamp__gte", since.timestamp().to_string()),
                    ("count", PUSHES.to_string()),
                ],
            )
            .await
            .context("couldn't list pushes")?;
        // Only the listed pushes are remembered.
        let listed: HashSet<u64> = pushes.results.iter().map(|push| push.id).collect();
        self.cancelled
            .lock()
            .unwrap()
            .retain(|push| listed.contains(push));
        self.tested
            .lock()
            .unwrap()
            .retain(|push, _| listed.contains(push));
        stream::iter(pushes.results)
            .map(|push| self.job(push))
            .buffered(ITEM_REQUESTS)
            .try_collect()
            .await
    }

    async fn job(&self, push: Push) -> anyhow::Result<SourceJob> {
        let status = self
            .status(push.id)
            .await
            .with_context(|| format!("couldn't get the status of push {}", push.id))?;
        let candidates = candidates(&push.revisions);
        let tested = &candidates[..self.tested(push.id, candidates).await];
        // Commits can have no message (e.g. an undescribed jj change). When
        // no tested commit gives a name the try syntax commit describes the
        // push, as `mach try -m` can put the patch's description there.
        let mut described: Vec<&Commit> = tested.iter().collect();
        if tested.iter().all(|commit| commit.name().is_empty()) {
            described.extend(push.revisions.first().filter(|tip| tip.is_mach_try()));
        }
        let name = described
            .iter()
            .map(|commit| commit.name())
            .chain(push.revisions.first().map(|tip| tip.first_line().into()))
            .find(|name| !name.is_empty())
            .unwrap_or_else(|| push.revision.clone());
        Ok(SourceJob {
            id: push.id.to_string(),
            name,
            url: format!("{SITE_URL}/jobs?repo={REPO}&revision={}", push.revision),
            icon: Some("symbol:experiment".into()),
            status,
            started: DateTime::from_timestamp(push.push_timestamp, 0).unwrap_or_default(),
            finished: None,
            keep_finished: None,
            references: commit_references(&described),
        })
    }

    /// A push's status. Only a cancelled one is remembered: a finished push
    /// can still change, with retriggered, backfilled or added jobs or with
    /// failures classified, and nothing in the push list says when it has.
    async fn status(&self, push: u64) -> anyhow::Result<JobStatus> {
        if self.cancelled.lock().unwrap().contains(&push) {
            return Ok(JobStatus::Cancelled);
        }
        let counts: Counts = self
            .get(
                &format!("{}/api/project/{REPO}/push/{push}/status/", self.api_url),
                &[],
            )
            .await?;
        match counts.decided() {
            Some(JobStatus::Cancelled) => {
                self.cancelled.lock().unwrap().insert(push);
                return Ok(JobStatus::Cancelled);
            }
            Some(status) => return Ok(status),
            None => {}
        }
        // The counts leave classified failures out, so look for those that
        // still fail the push.
        for result in FAILURES {
            if self.failing_job(push, result).await? {
                return Ok(JobStatus::Failed);
            }
        }
        Ok(counts.progress())
    }

    /// Whether the push has a tier 1 or 2 job with `result` whose
    /// classification fails the push.
    async fn failing_job(&self, push: u64, result: &str) -> anyhow::Result<bool> {
        let mut page: JobsPage = self
            .get(
                &format!("{}/api/jobs/", self.api_url),
                &[
                    ("push_id", push.to_string()),
                    ("tier__lt", "3".to_string()),
                    ("result", result.to_string()),
                ],
            )
            .await?;
        loop {
            let index = page
                .job_property_names
                .iter()
                .position(|name| name == "failure_classification_id")
                .context("jobs have no failure_classification_id")?;
            if page
                .results
                .iter()
                .any(|job| fails_push(job.get(index).and_then(Value::as_i64)))
            {
                return Ok(true);
            }
            match page.next {
                Some(next) => page = self.get(&next, &[]).await?,
                None => return Ok(false),
            }
        }
    }

    /// How many of `candidates` (newest first) are tested: those before the
    /// first that has landed in the main repository, asking Lando once per
    /// push. When Lando fails, all of them, for this fetch.
    async fn tested(&self, push: u64, candidates: &[Commit]) -> usize {
        if let Some(&count) = self.tested.lock().unwrap().get(&push) {
            return count.min(candidates.len());
        }
        for (index, commit) in candidates.iter().enumerate() {
            match self.landed(&commit.revision).await {
                Ok(false) => {}
                Ok(true) => {
                    self.tested.lock().unwrap().insert(push, index);
                    return index;
                }
                Err(error) => {
                    warn!(push, revision = %commit.revision, "couldn't ask Lando about a commit: {error:#}");
                    return candidates.len();
                }
            }
        }
        self.tested.lock().unwrap().insert(push, candidates.len());
        candidates.len()
    }

    /// Whether a commit has landed in the main repository.
    async fn landed(&self, revision: &str) -> anyhow::Result<bool> {
        let response = self
            .http
            .get(format!("{}/api/git2hg/firefox/{revision}", self.lando_url))
            .send()
            .await?;
        match response.status() {
            StatusCode::OK => Ok(true),
            StatusCode::NOT_FOUND => Ok(false),
            status => Err(anyhow!("Lando returned {status}")),
        }
    }
}

#[async_trait]
impl Source for TreeherderSource {
    fn icon(&self) -> String {
        ICON.to_string()
    }

    async fn fetch(&self) -> Result<Vec<SourceEntry>, SourceError> {
        let jobs = self
            .jobs()
            .await
            .map_err(|error| SourceError::Message(format!("{error:#}")))?;
        Ok(jobs.into_iter().map(SourceEntry::Job).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(comments: &str) -> Commit {
        Commit {
            revision: "abc".into(),
            comments: comments.into(),
        }
    }

    #[test]
    fn decides_from_counts() {
        let counts = |json: Value| serde_json::from_value::<Counts>(json).unwrap();
        let base = serde_json::json!({ "completed": 10, "pending": 0, "running": 0 });
        let with = |key: &str, n: u64| {
            let mut json = base.clone();
            json[key] = n.into();
            counts(json)
        };
        // Cancelled beats failed.
        let mut json = base.clone();
        json["usercancel"] = 1.into();
        json["testfailed"] = 2.into();
        assert_eq!(counts(json).decided(), Some(JobStatus::Cancelled));
        for failure in FAILURES {
            assert_eq!(with(failure, 1).decided(), Some(JobStatus::Failed));
        }
        assert_eq!(with("retry", 1).decided(), None);
        assert_eq!(counts(base.clone()).progress(), JobStatus::Complete);
        for key in ["pending", "running", "unscheduled"] {
            assert_eq!(with(key, 1).progress(), JobStatus::InProgress);
        }
        assert_eq!(with("completed", 0).progress(), JobStatus::InProgress);
    }

    #[test]
    fn known_failures_dont_fail_pushes() {
        for c in [2, 3, 4, 7] {
            assert!(!fails_push(Some(c)));
        }
        for c in [1, 5, 6, 8] {
            assert!(fails_push(Some(c)));
        }
        assert!(fails_push(None));
    }

    #[test]
    fn leaves_the_bug_out_of_names() {
        for (line, expected) in [
            ("Bug 123 - Fix it r=alice", "Fix it r=alice"),
            ("bug 123: Fix it", "Fix it"),
            ("WIP: Bug 123 - Fix it", "WIP: Fix it"),
            ("Fix bug 123 properly", "Fix bug 123 properly"),
            ("Bug 1234x: Fix it", "Bug 1234x: Fix it"),
        ] {
            assert_eq!(BUG_PREFIX.replace(line, "$1"), expected);
        }
    }

    #[test]
    fn matches_bugs_at_the_start() {
        assert_eq!(bug("Bug 123 - Fix it"), Some(123));
        assert_eq!(bug("bug 45: lower case"), Some(45));
        assert_eq!(bug("Fix bug 123"), None);
        assert_eq!(bug("Bug 12a"), None);
        assert_eq!(bug("Bugs everywhere"), None);
    }

    #[test]
    fn leaves_out_mach_try_commits() {
        let commits = [
            commit("try: -b do\n\nPushed via `mach try fuzzy`"),
            commit("Bug 1 - A"),
        ];
        assert_eq!(candidates(&commits).len(), 1);
        let commits = [commit("Bug 1 - A"), commit("Bug 2 - B")];
        assert_eq!(candidates(&commits).len(), 2);
        assert!(candidates(&[]).is_empty());
    }

    #[test]
    fn leaves_out_short_links() {
        let commits = [commit(
            "Bug 1 - A\n\nSee https://bit.ly/x and https://example.com/y\n\nDifferential Revision: https://phabricator.services.mozilla.com/D5",
        )];
        assert_eq!(
            commit_references(&commits.iter().collect::<Vec<_>>()),
            [references::bugzilla(1), references::phab(5)]
        );
    }
}
