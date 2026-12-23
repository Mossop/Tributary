//! Lists Phabricator revisions: those waiting for my review, or my own open
//! ones, with my revisions' current reviews and my accepted revisions'
//! landings in Lando as jobs. Given a GitHub account, my revisions landed on
//! autoland in the last week are jobs too, in progress until they're merged
//! to mozilla-central and kept for a day after.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

use anyhow::{Context as _, anyhow, bail};
use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use futures::{StreamExt as _, TryStreamExt as _, stream};
use regex::Regex;
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::json;
use tracing::warn;

use super::{
    CONNECT_TIMEOUT, Field, FieldKind, FieldOption, ITEM_REQUESTS, ItemKind, JobStatus,
    QuickAction, REQUEST_TIMEOUT, ShownWhen, Source, SourceContext, SourceEntry, SourceError,
    SourceItem, SourceJob, SourceType, check_api_url, github, references, same_origin_redirects,
};
use crate::accounts::{Accounts, GITHUB, PHABRICATOR};

pub mod conduit;

use conduit::{Conduit, ConduitError, Project, Reviewer, Revision, Transaction, User};

pub const ICON: &str = "https://phabricator.services.mozilla.com/file/data/kcrevgcjzkxey3mpl4ww/PHID-FILE-v7mjs2z5uqokqat33d4p/favicon";
const LANDO_URL: &str = "https://lando.moz.tools";
/// Lando's repository for landings on autoland.
const AUTOLAND: &str = "firefox-autoland";
/// The GitHub repository whose `autoland` branch Lando's commit ids are on,
/// and whose `main` is mozilla-central.
const FIREFOX: &str = "mozilla-firefox/firefox";
/// How long after it was last modified a landed revision is followed.
const MERGE_WINDOW: TimeDelta = TimeDelta::days(7);
/// How long a landing's job is kept once it's seen merged.
const KEEP_MERGED: TimeDelta = TimeDelta::days(1);

/// Reviewer statuses meaning a review is still wanted, on a revision that
/// needs review. A rejection that still stood would make the revision need
/// revision instead, so `rejected` means review was asked for again since
/// (`rejected-older` is what Phabricator used to call that). Accepting is
/// final, even if the revision is updated afterwards.
const PENDING: &[&str] = &[
    "added",
    "blocking",
    "commented",
    "rejected",
    "rejected-older",
];

/// Which revisions to list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum List {
    /// Waiting for my review, directly or through one of my groups.
    Review,
    /// Mine, open.
    Mine,
}

impl List {
    const ALL: [(List, &str, &str); 2] = [
        (List::Review, "review", "Patches to review"),
        (List::Mine, "mine", "My patches"),
    ];
}

/// The statuses of my revisions listed: all the open ones, named rather
/// than asked for with an `open()` token.
const MINE: [&str; 5] = [
    "draft",
    "needs-review",
    "needs-revision",
    "changes-planned",
    "accepted",
];

#[derive(Debug, Clone, Deserialize)]
pub struct PhabricatorConfig {
    pub account: String,
    pub list: List,
    /// Lando's base URL, whatever Phabricator's is. Not a field: only tests
    /// set it.
    #[serde(default)]
    lando_url: Option<String>,
    /// The GitHub account to check whether landings were merged with. Empty
    /// for none.
    #[serde(default)]
    github_account: Option<String>,
}

pub fn source_type() -> SourceType {
    SourceType::new(
        "phabricator",
        "Phabricator",
        vec![
            Field {
                key: "account",
                label: "Phabricator account",
                kind: FieldKind::Account,
                required: true,
                placeholder: None,
                help: None,
                provider: Some(PHABRICATOR),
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
            Field {
                key: "github_account",
                label: "GitHub account",
                kind: FieldKind::Account,
                required: false,
                placeholder: None,
                help: Some(
                    "Keeps patches landed on autoland hidden until they're merged to \
                     mozilla-central.",
                ),
                provider: Some(GITHUB),
                shown_when: Some(ShownWhen {
                    field: "list",
                    value: "mine",
                }),
            },
        ],
        |config, context| {
            let config: PhabricatorConfig = serde_json::from_value(config.clone())
                .map_err(|_| anyhow!("Choose what to show"))?;
            Ok(Arc::new(PhabricatorSource::new(context, config)?))
        },
    )
    .with_icon(ICON)
    .with_requested("Counted from review request, or when your patch was accepted or sent back")
    .with_options(|_, _, _| {
        Box::pin(async {
            Ok(List::ALL
                .iter()
                .map(|(_, value, label)| FieldOption {
                    value: value.to_string(),
                    label: label.to_string(),
                })
                .collect())
        })
    })
}

/// Why a revision needs my review.
#[derive(Debug, PartialEq)]
pub enum ReviewReason {
    /// I'm a reviewer myself.
    Direct,
    /// One of my groups is, and no other member of it is a reviewer.
    Group(String),
}

/// Whether `revision` is waiting for my review. `groups` maps each of my
/// groups to its members.
pub fn review_reason(
    revision: &Revision,
    me: &str,
    groups: &HashMap<String, HashSet<String>>,
) -> Option<ReviewReason> {
    if revision.fields.author_phid == me {
        return None;
    }
    let reviewers = &revision.attachments.reviewers.reviewers;
    let pending = |reviewer: &Reviewer| PENDING.contains(&reviewer.status.as_str());
    if let Some(mine) = reviewers.iter().find(|r| r.phid == me) {
        return pending(mine).then_some(ReviewReason::Direct);
    }
    reviewers.iter().filter(|r| pending(r)).find_map(|group| {
        let members = groups.get(&group.phid)?;
        // Someone else from the group is reviewing it themselves.
        let covered = reviewers.iter().any(|other| {
            other.phid != me && other.status != "resigned" && members.contains(&other.phid)
        });
        (!covered).then(|| ReviewReason::Group(group.phid.clone()))
    })
}

pub struct PhabricatorSource {
    http: reqwest::Client,
    /// For Lando, which answers reqwest's HTTP/2 requests with 406 Not
    /// Acceptable, so HTTP/1.1 only. Nothing is sent to authenticate.
    lando: reqwest::Client,
    accounts: Arc<Accounts>,
    account: String,
    list: List,
    /// Work out when reviews were requested. Histories are read anyway, for
    /// when reviews' authors last acted and for my revisions' review jobs.
    due_from: bool,
    lando_url: Option<String>,
    /// Landing jobs' details by job id and the Lando status they were asked
    /// for with, so they're asked for once per status.
    landing_jobs: Mutex<HashMap<(u64, String), LandingJob>>,
    histories: Histories,
    /// For GitHub, to check whether landings were merged.
    github: reqwest::Client,
    github_account: Option<String>,
    /// Commits known to be merged to mozilla-central, so they're asked about
    /// once.
    merged: Mutex<HashSet<String>>,
}

/// What's needed to ask GitHub whether a landing was merged.
struct GithubCheck {
    account: String,
    name: String,
    api_url: String,
    token: String,
}

/// Revisions' transactions by revision id, with the `dateModified` they were
/// asked for at: adding a transaction moves it, so they're asked for again
/// only then.
type Histories = Mutex<HashMap<u64, (i64, Vec<Transaction>)>>;

/// A revision's transactions, from `histories` while its `dateModified`
/// hasn't moved.
async fn history(
    conduit: &Conduit,
    histories: &Histories,
    revision: &Revision,
) -> Result<Vec<Transaction>, ConduitError> {
    let modified = revision.fields.date_modified;
    let known = histories
        .lock()
        .unwrap()
        .get(&revision.id)
        .filter(|(at, _)| *at == modified)
        .map(|(_, transactions)| transactions.clone());
    if let Some(transactions) = known {
        return Ok(transactions);
    }
    let transactions = conduit.transactions(revision.id).await?;
    histories
        .lock()
        .unwrap()
        .insert(revision.id, (modified, transactions.clone()));
    Ok(transactions)
}

/// One of a revision's landing jobs, from Lando's `revision_landings`.
#[derive(Debug, Deserialize)]
struct Landing {
    landing_job_id: u64,
    landing_job_status: String,
}

/// A landing job's details, from Lando's `landing_jobs/{id}/`.
#[derive(Debug, Clone, Deserialize)]
struct LandingJob {
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    /// Lando's repository, e.g. `firefox-autoland`.
    #[serde(default)]
    repository: Option<String>,
    /// The landed commit's git SHA, once landed.
    #[serde(default)]
    commit_id: Option<String>,
    /// In stack order, the tip last. Missing for an unlanded job touching a
    /// non-public bug.
    #[serde(default)]
    revisions: Vec<LandingRevision>,
}

#[derive(Debug, Clone, Deserialize)]
struct LandingRevision {
    url: String,
}

/// The job status for a Lando landing status, if it's one we know.
fn landing_status(status: &str) -> Option<JobStatus> {
    Some(match status {
        "CREATED" | "SUBMITTED" | "IN_PROGRESS" | "DEFERRED" | "WAITING" => JobStatus::InProgress,
        "LANDED" => JobStatus::Complete,
        "FAILED" | "ABORTED" => JobStatus::Failed,
        "CANCELLED" => JobStatus::Cancelled,
        _ => return None,
    })
}

/// The revision number at the end of a revision's URL, e.g. ".../D123".
fn revision_number(url: &str) -> Option<u64> {
    let last = url.trim_end_matches('/').rsplit('/').next()?;
    last.strip_prefix('D')?.parse().ok()
}

impl PhabricatorSource {
    pub fn new(context: &SourceContext, config: PhabricatorConfig) -> anyhow::Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder()
                .user_agent("tributary")
                // The token is in the body, which a 307 or 308 sends on.
                .redirect(same_origin_redirects())
                .timeout(REQUEST_TIMEOUT)
                .connect_timeout(CONNECT_TIMEOUT)
                .build()?,
            lando: reqwest::Client::builder()
                .user_agent("tributary")
                .http1_only()
                .timeout(REQUEST_TIMEOUT)
                .connect_timeout(CONNECT_TIMEOUT)
                .build()?,
            accounts: context.accounts.clone(),
            account: config.account,
            list: config.list,
            due_from: context.wants_due_from,
            lando_url: config
                .lando_url
                .map(|url| url.trim_end_matches('/').to_string()),
            landing_jobs: Mutex::new(HashMap::new()),
            histories: Mutex::new(HashMap::new()),
            github: github::client()?,
            github_account: config.github_account.filter(|a| !a.is_empty()),
            merged: Mutex::new(HashSet::new()),
        })
    }

    /// What's needed to ask GitHub about merges, given a GitHub account.
    async fn github_check(&self) -> anyhow::Result<Option<GithubCheck>> {
        let Some(id) = &self.github_account else {
            return Ok(None);
        };
        let (account, token) = self.accounts.token(id, GITHUB, "GitHub").await?;
        let api_url = github::api_url(account.api_url.as_deref());
        check_api_url(&api_url).map_err(anyhow::Error::msg)?;
        Ok(Some(GithubCheck {
            account: account.id,
            name: account.name,
            api_url,
            token,
        }))
    }

    async fn entries(&self) -> anyhow::Result<Vec<SourceEntry>> {
        let (account, token) = self
            .accounts
            .token(&self.account, PHABRICATOR, "Phabricator")
            .await?;
        let api_url = conduit::api_url(account.api_url.as_deref());
        check_api_url(&api_url).map_err(anyhow::Error::msg)?;
        // Lando only knows about Mozilla's Phabricator.
        let lando = self
            .lando_url
            .clone()
            .or_else(|| (api_url == conduit::DEFAULT_API_URL).then(|| LANDO_URL.to_string()));
        // Landings are only followed to mozilla-central with Lando.
        let github = match (self.list, &lando) {
            (List::Mine, Some(_)) => self.github_check().await?,
            _ => None,
        };
        let conduit = Conduit::new(self.http.clone(), &api_url, &token);
        let result = async {
            let me = conduit.whoami().await?.phid;
            match self.list {
                List::Review => {
                    let listed = reviews(&conduit, &me, &self.histories, self.due_from).await?;
                    Ok((listed, Vec::new()))
                }
                List::Mine => {
                    let listed = mine(&conduit, &me, lando.as_deref(), &self.histories).await?;
                    let published = match github {
                        Some(_) => published(&conduit, &me).await?,
                        None => Vec::new(),
                    };
                    Ok((listed, published))
                }
            }
        }
        .await;
        let (listed, published) = match result {
            Err(ConduitError::Rejected) => {
                self.accounts.mark_revoked(&self.account);
                bail!(
                    "Phabricator account {} needs reconnecting in settings",
                    account.name
                )
            }
            result => result?,
        };
        // Only the listed revisions' histories are kept.
        let ids: HashSet<u64> = listed
            .iter()
            .filter_map(|listed| listed.item.id.strip_prefix('D')?.parse().ok())
            .collect();
        self.histories
            .lock()
            .unwrap()
            .retain(|id, _| ids.contains(id));
        let landings = match (self.list, lando) {
            (List::Mine, Some(lando)) => {
                let accepted: Vec<&SourceItem> = listed
                    .iter()
                    .filter(|listed| listed.accepted)
                    .map(|listed| &listed.item)
                    .collect();
                let published: Vec<&SourceItem> = published.iter().collect();
                self.landings(&lando, &accepted, &published, &ids, github.as_ref())
                    .await?
            }
            _ => Vec::new(),
        };
        let mut items = Vec::new();
        let mut reviews = Vec::new();
        for mut listed in listed {
            if let Some(stack) = listed.stack {
                references::push(&mut listed.item.references, stack);
            }
            items.push(SourceEntry::Item(listed.item));
            reviews.extend(listed.review.map(SourceEntry::Job));
        }
        items.extend(reviews);
        items.extend(landings.into_iter().map(SourceEntry::Job));
        Ok(items)
    }

    /// GETs JSON from Lando.
    async fn lando_get<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        query: &[(&str, String)],
    ) -> anyhow::Result<T> {
        let response = self.lando.get(url).query(query).send().await?;
        let status = response.status();
        if !status.is_success() {
            bail!("Lando returned {status}");
        }
        Ok(response.json().await?)
    }

    /// The landing jobs of the accepted revisions: one for each revision's
    /// latest job, shared by the revisions of a stack landed together. With
    /// `github`, also those of the `published` revisions (landed) that are
    /// on autoland, in progress until they're merged to mozilla-central and
    /// complete after, unless one of the job's revisions is `open` again
    /// (backed out).
    async fn landings(
        &self,
        lando: &str,
        accepted: &[&SourceItem],
        published: &[&SourceItem],
        open: &HashSet<u64>,
        github: Option<&GithubCheck>,
    ) -> anyhow::Result<Vec<SourceJob>> {
        // Each revision's item and whether it's accepted.
        let revisions: BTreeMap<u64, (&SourceItem, bool)> = published
            .iter()
            .map(|&item| (item, false))
            .chain(accepted.iter().map(|&item| (item, true)))
            .filter_map(|(item, accepted)| {
                Some((item.id.strip_prefix('D')?.parse().ok()?, (item, accepted)))
            })
            .collect();
        if revisions.is_empty() {
            self.landing_jobs.lock().unwrap().clear();
            self.merged.lock().unwrap().clear();
            return Ok(Vec::new());
        }
        let query: Vec<(&str, String)> = revisions
            .keys()
            .map(|id| ("revision_id", format!("D{id}")))
            .collect();
        let landings: HashMap<String, Vec<Landing>> = self
            .lando_get(&format!("{lando}/api/revision_landings/"), &query)
            .await
            .context("couldn't ask Lando for landings")?;
        // Each latest job's status and the revisions reporting it, ascending.
        let mut jobs: BTreeMap<u64, (JobStatus, String, Vec<u64>)> = BTreeMap::new();
        for &revision in revisions.keys() {
            let latest = landings
                .get(&format!("D{revision}"))
                .and_then(|jobs| jobs.iter().max_by_key(|job| job.landing_job_id));
            let Some(latest) = latest else { continue };
            // An old job with a new status mustn't break the source, so it's
            // left out and its patches stay listed.
            let Some(status) = landing_status(&latest.landing_job_status) else {
                warn!(
                    job = latest.landing_job_id,
                    status = latest.landing_job_status,
                    "unknown Lando landing status"
                );
                continue;
            };
            jobs.entry(latest.landing_job_id)
                .or_insert_with(|| (status, latest.landing_job_status.clone(), Vec::new()))
                .2
                .push(revision);
        }
        let current: HashSet<(u64, String)> = jobs
            .iter()
            .map(|(&job, (_, lando_status, _))| (job, lando_status.clone()))
            .collect();
        let revisions = &revisions;
        // Owned items, as in `reviews`.
        let jobs: Vec<Option<SourceJob>> = stream::iter(jobs)
            .map(|(job, (status, lando_status, reporting))| async move {
                let details = self.landing_job(lando, job, &lando_status).await?;
                let (accepted, landed): (Vec<u64>, Vec<u64>) =
                    reporting.iter().partition(|revision| revisions[revision].1);
                // One of the job's revisions open again was backed out, and
                // must stay listed rather than be hidden by its bug.
                let reopened = details
                    .revisions
                    .iter()
                    .filter_map(|revision| revision_number(&revision.url))
                    .chain(reporting.iter().copied())
                    .any(|revision| open.contains(&revision));
                // A job of landed revisions is only of interest if it landed on
                // autoland, to follow its merge.
                let (id, name, icon, status, finished, keep_finished, reporting) =
                    if landed.is_empty() || reopened {
                        if accepted.is_empty() {
                            return Ok(None);
                        }
                        (
                            job.to_string(),
                            "Landing",
                            "symbol:flight_takeoff",
                            status,
                            (status != JobStatus::InProgress).then_some(details.updated_at),
                            None,
                            accepted,
                        )
                    } else {
                        let commit = details.commit_id.as_deref().filter(|_| {
                            lando_status == "LANDED"
                                && details.repository.as_deref() == Some(AUTOLAND)
                        });
                        let (Some(github), Some(commit)) = (github, commit) else {
                            return Ok(None);
                        };
                        let status = if self.merged(github, commit).await? {
                            JobStatus::Complete
                        } else {
                            JobStatus::InProgress
                        };
                        // Not the landing's id, so the user's state for the
                        // finished landing doesn't carry over.
                        (
                            format!("merge-{job}"),
                            "Merging",
                            "symbol:flight_land",
                            status,
                            // GitHub doesn't say when it was merged, and Lando's
                            // `updated_at` is when it landed on autoland.
                            None,
                            Some(KEEP_MERGED),
                            landed,
                        )
                    };
                // Lando's tip if it's one of these, else the highest number.
                let tip = details
                    .revisions
                    .last()
                    .and_then(|revision| revision_number(&revision.url))
                    .filter(|tip| reporting.contains(tip))
                    .or(reporting.last().copied())
                    .context("a landing without revisions")?;
                let mut refs = Vec::new();
                for revision in &reporting {
                    for reference in &revisions[revision].0.references {
                        references::push(&mut refs, reference.clone());
                    }
                }
                Ok::<_, anyhow::Error>(Some(SourceJob {
                    id,
                    name: format!("{name}: {}", revisions[&tip].0.title.summarized),
                    url: format!("{lando}/D{tip}/"),
                    icon: Some(icon.into()),
                    status,
                    started: details.created_at,
                    finished,
                    keep_finished,
                    references: refs,
                }))
            })
            .buffered(ITEM_REQUESTS)
            .try_collect()
            .await?;
        let mut landing_jobs = self.landing_jobs.lock().unwrap();
        landing_jobs.retain(|key, _| current.contains(key));
        // Only commits of landings still followed are remembered.
        let commits: HashSet<&String> = landing_jobs
            .values()
            .filter_map(|job| job.commit_id.as_ref())
            .collect();
        self.merged
            .lock()
            .unwrap()
            .retain(|commit| commits.contains(commit));
        Ok(jobs.into_iter().flatten().collect())
    }

    /// Whether GitHub says `commit` (on autoland) is merged to
    /// mozilla-central, remembering merged ones.
    async fn merged(&self, github: &GithubCheck, commit: &str) -> anyhow::Result<bool> {
        if self.merged.lock().unwrap().contains(commit) {
            return Ok(true);
        }
        let url = format!("{}/repos/{FIREFOX}/compare/main...{commit}", github.api_url);
        let response = self
            .github
            .get(url)
            // Only `status` is read, not the commits and files compared.
            .query(&[("per_page", "1")])
            .bearer_auth(&github.token)
            .send()
            .await
            .with_context(|| format!("couldn't ask GitHub whether {commit} was merged"))?;
        match response.status() {
            status if status.is_success() => {}
            StatusCode::UNAUTHORIZED => {
                self.accounts.mark_revoked(&github.account);
                bail!(
                    "GitHub account {} needs reconnecting in settings",
                    github.name
                );
            }
            status => bail!("GitHub returned {status} when asked whether {commit} was merged"),
        }
        #[derive(Deserialize)]
        struct Comparison {
            status: String,
        }
        let comparison: Comparison = response
            .json()
            .await
            .with_context(|| format!("unexpected response from GitHub comparing {commit}"))?;
        // `behind` or `identical`: main has the commit.
        let merged = match comparison.status.as_str() {
            "behind" | "identical" => true,
            "ahead" | "diverged" => false,
            other => bail!("GitHub compared {commit} with an unknown status, {other:?}"),
        };
        if merged {
            self.merged.lock().unwrap().insert(commit.to_string());
        }
        Ok(merged)
    }

    /// A landing job's details, asked for once per Lando status.
    async fn landing_job(&self, lando: &str, job: u64, status: &str) -> anyhow::Result<LandingJob> {
        let key = (job, status.to_string());
        let known = self.landing_jobs.lock().unwrap().get(&key).cloned();
        if let Some(details) = known {
            return Ok(details);
        }
        let details: LandingJob = self
            .lando_get(&format!("{lando}/landing_jobs/{job}/"), &[])
            .await
            .with_context(|| format!("couldn't get landing job {job} from Lando"))?;
        self.landing_jobs
            .lock()
            .unwrap()
            .insert(key, details.clone());
        Ok(details)
    }
}

static TITLE_BUG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*(?:wip\b[\s\p{Pd}\p{Po}]*)?bug\s+(\d+)\b").unwrap());
/// "Bug N" starting a title, after any "WIP:", with the separator after it
/// (e.g. "Bug N:", "Bug N," or "Bug N -"), which is shown as a reference
/// instead. The "WIP:" is kept. Only spaces, dashes and a `:`, `,` or `.`
/// before a space are separators, so the title's own text (".eslintrc",
/// "#include", "'foo'") is kept, and brackets stay balanced.
static TITLE_BUG_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(\s*wip\b(?:[\s\p{Pd}]|[:,.](?:\s|$))*)?bug\s+[0-9]+\b(?:[\s\p{Pd}]|[:,.](?:\s|$))*",
    )
    .unwrap()
});

/// A revision's title without the "Bug N" starting it (see
/// [`TITLE_BUG_PREFIX`]), unless that's all there is.
fn title_without_bug(title: &str) -> String {
    match TITLE_BUG_PREFIX.find(title) {
        Some(prefix) if title[prefix.end()..].trim().is_empty() => title.to_string(),
        _ => TITLE_BUG_PREFIX.replace(title, "$1").into_owned(),
    }
}

/// The bug a revision is for: Mozilla's bug field, or else a title starting
/// "Bug N".
fn bug_of(revision: &Revision) -> Option<String> {
    let field = match &revision.fields.bug_id {
        Some(serde_json::Value::String(id)) => Some(id.trim().to_string()),
        Some(serde_json::Value::Number(id)) => Some(id.to_string()),
        _ => None,
    };
    field
        .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()))
        .or_else(|| {
            TITLE_BUG
                .captures(&revision.fields.title)
                .map(|c| c[1].to_string())
        })
}

/// The stack a revision is in, if it's with others: named by the lowest of
/// their PHIDs, so each of them gives the same one.
fn stack_of(revision: &Revision) -> Option<references::Reference> {
    let stack = revision.fields.stack_graph.as_object()?;
    if stack.len() < 2 {
        return None;
    }
    stack.keys().min().map(|phid| references::phab_stack(phid))
}

fn item(revision: &Revision, description: String) -> SourceItem {
    let mut refs = vec![references::phab(revision.id)];
    if let Some(bug) = bug_of(revision) {
        refs.push(references::bugzilla(bug));
    }
    SourceItem {
        editable_description: None,
        links_text: None,
        id: format!("D{}", revision.id),
        kind: ItemKind::Patch,
        title: title_without_bug(&revision.fields.title).into(),
        url: revision.fields.uri.clone(),
        icon: None,
        modified: DateTime::from_timestamp(revision.fields.date_modified, 0).unwrap_or_default(),
        created: DateTime::from_timestamp(revision.fields.date_created, 0),
        description: Some(description.into()),
        due: None,
        actions: Vec::new(),
        scheduled: None,
        due_from: None,
        author_active: None,
        references: refs,
        link: None,
        context: None,
    }
}

fn timestamp(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(seconds, 0).unwrap_or_default()
}

/// When a review was last asked of `reviewer` (me, or the group the
/// request came through), in epoch seconds: the latest of being added as a
/// reviewer, the author requesting review again, and, if `older` (my
/// review was of an earlier diff), a new diff. `created` is the fallback.
pub fn review_requested_at(
    transactions: &[Transaction],
    reviewer: &str,
    older: bool,
    created: i64,
) -> i64 {
    transactions
        .iter()
        .filter(|t| match t.kind.as_deref() {
            Some("reviewers") => t.fields["operations"].as_array().is_some_and(|ops| {
                ops.iter()
                    .any(|op| op["operation"] == "add" && op["phid"] == reviewer)
            }),
            Some("request-review") => true,
            Some("update") => older,
            _ => false,
        })
        .map(|t| t.date_created)
        .max()
        .unwrap_or(created)
}

/// When a revision last became accepted, in epoch seconds: its latest
/// change of status to accepted, else its latest acceptance, else
/// `fallback`.
pub fn accepted_at(transactions: &[Transaction], fallback: i64) -> i64 {
    latest(transactions, |t| became(t, "accepted"))
        .or_else(|| latest(transactions, |t| t.kind.as_deref() == Some("accept")))
        .map_or(fallback, |t| t.date_created)
}

/// The transaction latest by time, then id, that `pick` chooses.
fn latest(
    transactions: &[Transaction],
    pick: impl Fn(&Transaction) -> bool,
) -> Option<&Transaction> {
    transactions
        .iter()
        .filter(|t| pick(t))
        .max_by_key(|t| (t.date_created, t.id))
}

/// Whether `t` changed the revision's status to `status`.
fn became(t: &Transaction, status: &str) -> bool {
    t.kind.as_deref() == Some("status") && t.fields["new"] == status
}

/// When a revision's latest review round started, in epoch seconds: when it
/// last came to need review, else `created`. The history is replayed, as
/// Phabricator writes no `status` transaction when asking for review or a
/// new diff puts a revision back in review.
pub fn review_started_at(transactions: &[Transaction], created: i64) -> i64 {
    let mut ordered: Vec<&Transaction> = transactions.iter().collect();
    ordered.sort_by_key(|t| (t.date_created, t.id));
    let mut status: Option<&str> = None;
    let mut started = None;
    for t in ordered {
        let next = match t.kind.as_deref() {
            Some("request-review" | "reclaim" | "reopen") => Some("needs-review"),
            Some("plan-changes") => Some("changes-planned"),
            Some("abandon") => Some("abandoned"),
            Some("status") => t.fields["new"].as_str(),
            Some("update")
                if matches!(
                    status,
                    Some("needs-revision" | "changes-planned" | "abandoned")
                ) =>
            {
                Some("needs-review")
            }
            _ => None,
        };
        let Some(next) = next else { continue };
        if next == "needs-review" && status != Some("needs-review") {
            started = Some(t.date_created);
        }
        status = Some(next);
    }
    started.unwrap_or(created)
}

/// When a revision was last sent back to its author, in epoch seconds: its
/// latest change of status to needs-revision, else its latest request for
/// changes, else `fallback`.
pub fn sent_back_at(transactions: &[Transaction], fallback: i64) -> i64 {
    latest(transactions, |t| became(t, "needs-revision"))
        .or_else(|| {
            latest(transactions, |t| {
                t.kind.as_deref() == Some("request-changes")
            })
        })
        .map_or(fallback, |t| t.date_created)
}

/// When a revision's author last acted on it, in epoch seconds: their latest
/// comment, inline comment or new diff, else `created`.
fn author_active_at(transactions: &[Transaction], author: &str, created: i64) -> i64 {
    transactions
        .iter()
        .filter(|t| t.author_phid.as_deref() == Some(author))
        .filter(|t| matches!(t.kind.as_deref(), Some("comment" | "inline" | "update")))
        .map(|t| t.date_created)
        .max()
        .unwrap_or(created)
}

/// Revisions waiting for my review, with when their authors last acted, and
/// with `due_from`, when review was requested.
async fn reviews(
    conduit: &Conduit,
    me: &str,
    histories: &Histories,
    due_from: bool,
) -> Result<Vec<Listed>, ConduitError> {
    let projects: Vec<Project> = conduit
        .search(
            "project.search",
            json!({
                "constraints": { "members": [me] },
                "attachments": { "members": true },
            }),
        )
        .await?;
    let groups: HashMap<String, HashSet<String>> = projects
        .iter()
        .map(|p| {
            let members = p.attachments.members.members.iter();
            (p.phid.clone(), members.map(|m| m.phid.clone()).collect())
        })
        .collect();
    let group_names: HashMap<&str, String> = projects
        .iter()
        .map(|p| {
            let name = match &p.fields.slug {
                Some(slug) => format!("#{slug}"),
                None => p.fields.name.clone(),
            };
            (p.phid.as_str(), name)
        })
        .collect();

    let mut reviewers = vec![me.to_string()];
    reviewers.extend(groups.keys().cloned());
    let revisions: Vec<Revision> = conduit
        .search(
            "differential.revision.search",
            json!({
                "constraints": { "reviewerPHIDs": reviewers, "statuses": ["needs-review"] },
                "attachments": { "reviewers": true },
                "order": "updated",
            }),
        )
        .await?;
    let wanted: Vec<(Revision, ReviewReason)> = revisions
        .into_iter()
        .filter_map(|revision| {
            let reason = review_reason(&revision, me, &groups)?;
            Some((revision, reason))
        })
        .collect();

    let authors = user_names(conduit, wanted.iter().map(|(r, _)| &r.fields.author_phid)).await?;
    let (authors, group_names) = (&authors, &group_names);
    // Owned items: borrowed ones trip a compiler limitation in the
    // `async_trait` future.
    stream::iter(wanted)
        .map(|(revision, reason)| async move {
            let (revision, reason) = (&revision, &reason);
            let author = &revision.fields.author_phid;
            let author = authors.get(author).unwrap_or(author);
            let mut description = format!("D{} · by {author}", revision.id);
            let mut item = item(revision, String::new());
            let mut context = format!(
                "The user has been asked to review revision D{} \"{}\" by {author}",
                revision.id, item.title.summarized
            );
            if let ReviewReason::Group(group) = reason {
                let group = group_names.get(group.as_str()).unwrap_or(group);
                description.push_str(&format!(" · for {group}"));
                context.push_str(&format!(" on behalf of the group {group}"));
            }
            context.push('.');
            item.description = Some(description.into());
            item.context = Some(context);
            item.kind = ItemKind::Review;
            let transactions = history(conduit, histories, revision).await?;
            let created = revision.fields.date_created;
            let active = author_active_at(&transactions, &revision.fields.author_phid, created);
            item.author_active = Some(timestamp(active));
            if due_from {
                let (reviewer, older) = match reason {
                    ReviewReason::Direct => {
                        let mine = revision.attachments.reviewers.reviewers.iter();
                        let status = mine.filter(|r| r.phid == me).map(|r| r.status.as_str());
                        (
                            me,
                            status
                                .into_iter()
                                .any(|s| s == "rejected" || s.ends_with("-older")),
                        )
                    }
                    ReviewReason::Group(group) => (group.as_str(), false),
                };
                let asked = review_requested_at(&transactions, reviewer, older, created);
                item.due_from = Some(timestamp(asked));
            }
            Ok(Listed::new(item, revision))
        })
        .buffered(ITEM_REQUESTS)
        .try_collect()
        .await
}

/// A listed revision's item, its stack, whether it's one of my accepted
/// ones, and the job for its current review if it's mine and has one.
struct Listed {
    item: SourceItem,
    /// Kept out of [`item`], which landed patches' "Merging" jobs take their
    /// references from too, as those would hide the rest of the stack. Only
    /// added to the item once its own jobs are made, as the jobs drawer
    /// would list it without a name.
    stack: Option<references::Reference>,
    accepted: bool,
    review: Option<SourceJob>,
}

impl Listed {
    fn new(item: SourceItem, revision: &Revision) -> Self {
        Self {
            item,
            stack: stack_of(revision),
            accepted: false,
            review: None,
        }
    }
}

/// My open revisions, with a quick action to open the accepted ones in
/// Lando if given its URL, and their reviews as jobs.
async fn mine(
    conduit: &Conduit,
    me: &str,
    lando: Option<&str>,
    histories: &Histories,
) -> Result<Vec<Listed>, ConduitError> {
    let revisions: Vec<Revision> = conduit
        .search(
            "differential.revision.search",
            json!({
                "constraints": { "authorPHIDs": [me], "statuses": MINE },
                "order": "updated",
            }),
        )
        .await?;
    // Owned items, as in `reviews`.
    stream::iter(revisions)
        .map(|revision| async move {
            let mut item = authored_item(&revision, lando);
            let status = revision.fields.status.value.as_str();
            let accepted = status == "accepted";
            if !matches!(status, "needs-review" | "accepted" | "needs-revision") {
                return Ok(Listed::new(item, &revision));
            }
            let transactions = history(conduit, histories, &revision).await?;
            let modified = revision.fields.date_modified;
            let (status, finished) = match status {
                "needs-review" => (JobStatus::InProgress, None),
                "accepted" => (
                    JobStatus::Complete,
                    Some(accepted_at(&transactions, modified)),
                ),
                _ => (
                    JobStatus::Failed,
                    Some(sent_back_at(&transactions, modified)),
                ),
            };
            let finished = finished.map(timestamp);
            item.due_from = finished;
            let started = review_started_at(&transactions, revision.fields.date_created);
            let review = SourceJob {
                // A new round is a new job, so the user's state for the last
                // one doesn't carry over.
                id: format!("review-D{}-{started}", revision.id),
                name: format!("Review: {}", item.title.summarized),
                url: revision.fields.uri.clone(),
                icon: Some("symbol:visibility".into()),
                status,
                started: timestamp(started),
                finished,
                keep_finished: None,
                references: item.references.clone(),
            };
            Ok(Listed {
                accepted,
                review: Some(review),
                ..Listed::new(item, &revision)
            })
        })
        .buffered(ITEM_REQUESTS)
        .try_collect()
        .await
}

/// My landed (`published`) revisions modified in the last week, as items
/// only to follow their landings with, never listed.
async fn published(conduit: &Conduit, me: &str) -> Result<Vec<SourceItem>, ConduitError> {
    let since = (Utc::now() - MERGE_WINDOW).timestamp();
    let revisions: Vec<Revision> = conduit
        .search(
            "differential.revision.search",
            json!({
                "constraints": {
                    "authorPHIDs": [me],
                    "statuses": ["published"],
                    "modifiedStart": since,
                },
                "order": "updated",
            }),
        )
        .await?;
    Ok(revisions
        .iter()
        .map(|revision| item(revision, String::new()))
        .collect())
}

/// The item for one of my revisions, with a link to land it in Lando if it's
/// accepted and given Lando's URL.
fn authored_item(revision: &Revision, lando: Option<&str>) -> SourceItem {
    let status = &revision.fields.status.name;
    let description = format!("D{} · {status}", revision.id);
    let mut item = item(revision, description);
    let named = format!(
        "The user's revision D{} \"{}\"",
        revision.id, item.title.summarized
    );
    let accepted = revision.fields.status.value == "accepted";
    item.context = Some(match revision.fields.status.value.as_str() {
        "accepted" => format!("{named} has been accepted and is ready for them to land."),
        "needs-review" => format!("{named} is waiting for review."),
        _ => format!("{named} needs more work from them (status: {status})."),
    });
    if let Some(lando) = lando.filter(|_| accepted) {
        item.actions.push(QuickAction {
            id: "lando".to_string(),
            label: "Open in Lando".to_string(),
            icon: "symbol:flight_takeoff".to_string(),
            url: Some(format!("{lando}/D{}/", revision.id)),
        });
    }
    item
}

/// Usernames for user PHIDs.
async fn user_names<'a>(
    conduit: &Conduit,
    phids: impl Iterator<Item = &'a String>,
) -> Result<HashMap<String, String>, ConduitError> {
    let phids: HashSet<&String> = phids.collect();
    if phids.is_empty() {
        return Ok(HashMap::new());
    }
    let users: Vec<User> = conduit
        .search("user.search", json!({ "constraints": { "phids": phids } }))
        .await?;
    Ok(users
        .into_iter()
        .map(|user| (user.phid, user.fields.username))
        .collect())
}

#[async_trait]
impl Source for PhabricatorSource {
    fn icon(&self) -> String {
        ICON.to_string()
    }

    async fn fetch(&self) -> Result<Vec<SourceEntry>, SourceError> {
        self.entries()
            .await
            .map_err(|error| SourceError::Message(format!("{error:#}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conduit::{Reviewers, RevisionAttachments, RevisionFields, RevisionStatus};

    const ME: &str = "PHID-USER-me";
    const GROUP: &str = "PHID-PROJ-group";

    fn revision(author: &str, reviewers: &[(&str, &str)]) -> Revision {
        Revision {
            id: 1,
            fields: RevisionFields {
                title: "Title".into(),
                uri: "https://phab.test/D1".into(),
                author_phid: author.into(),
                status: RevisionStatus {
                    value: "needs-review".into(),
                    name: "Needs Review".into(),
                    closed: false,
                },
                date_modified: 0,
                date_created: 0,
                bug_id: None,
                stack_graph: json!(null),
            },
            attachments: RevisionAttachments {
                reviewers: Reviewers {
                    reviewers: reviewers
                        .iter()
                        .map(|(phid, status)| Reviewer {
                            phid: phid.to_string(),
                            status: status.to_string(),
                        })
                        .collect(),
                },
            },
        }
    }

    fn groups() -> HashMap<String, HashSet<String>> {
        let members = [ME, "PHID-USER-colleague"].map(String::from);
        HashMap::from([(GROUP.to_string(), members.into_iter().collect())])
    }

    fn reason(author: &str, reviewers: &[(&str, &str)]) -> Option<ReviewReason> {
        review_reason(&revision(author, reviewers), ME, &groups())
    }

    #[test]
    fn direct_reviews_until_reviewed() {
        let other = "PHID-USER-author";
        for status in PENDING {
            assert_eq!(reason(other, &[(ME, status)]), Some(ReviewReason::Direct));
        }
        for status in ["accepted", "accepted-older", "resigned"] {
            assert_eq!(reason(other, &[(ME, status)]), None, "{status}");
        }
        // Reviewing directly takes precedence over a group request.
        assert_eq!(reason(other, &[(ME, "accepted"), (GROUP, "added")]), None);
    }

    #[test]
    fn group_reviews_unless_another_member_is_reviewing() {
        let other = "PHID-USER-author";
        assert_eq!(
            reason(other, &[(GROUP, "added")]),
            Some(ReviewReason::Group(GROUP.into()))
        );
        assert_eq!(
            reason(
                other,
                &[(GROUP, "blocking"), ("PHID-USER-colleague", "added")]
            ),
            None
        );
        // A member who resigned doesn't count.
        assert_eq!(
            reason(
                other,
                &[(GROUP, "added"), ("PHID-USER-colleague", "resigned")]
            ),
            Some(ReviewReason::Group(GROUP.into()))
        );
        // Nor does someone outside the group.
        assert_eq!(
            reason(other, &[(GROUP, "added"), ("PHID-USER-stranger", "added")]),
            Some(ReviewReason::Group(GROUP.into()))
        );
        // The group already reviewed it.
        assert_eq!(reason(other, &[(GROUP, "accepted")]), None);
        // Groups I'm not in.
        assert_eq!(reason(other, &[("PHID-PROJ-other", "added")]), None);
    }

    #[test]
    fn links_to_lando() {
        let mut accepted = revision(ME, &[]);
        accepted.id = 42;
        accepted.fields.status.value = "accepted".into();
        accepted.fields.status.name = "Accepted".into();
        let item = authored_item(&accepted, Some(LANDO_URL));
        assert_eq!(item.id, "D42");
        assert_eq!(
            item.description.as_ref().map(|d| d.summarized.as_str()),
            Some("D42 · Accepted")
        );
        assert_eq!(
            item.context.as_deref(),
            Some(&*format!(
                "The user's revision D42 \"{}\" has been accepted and is ready for them to land.",
                item.title.summarized
            ))
        );
        assert_eq!(
            item.actions,
            [QuickAction {
                id: "lando".into(),
                label: "Open in Lando".into(),
                icon: "symbol:flight_takeoff".into(),
                url: Some("https://lando.moz.tools/D42/".into()),
            }]
        );
        assert!(authored_item(&accepted, None).actions.is_empty());
        // Only accepted revisions can be landed.
        for status in ["draft", "needs-review", "needs-revision", "changes-planned"] {
            accepted.fields.status.value = status.into();
            assert!(
                authored_item(&accepted, Some(LANDO_URL)).actions.is_empty(),
                "{status}"
            );
        }
    }

    #[test]
    fn revisions_to_work_on_need_work() {
        let mut revision = revision(ME, &[]);
        revision.id = 43;
        revision.fields.title = "Fix it".into();
        revision.fields.status.value = "changes-planned".into();
        revision.fields.status.name = "Changes Planned".into();
        assert_eq!(
            authored_item(&revision, None).context.as_deref(),
            Some(
                "The user's revision D43 \"Fix it\" needs more work from them (status: Changes Planned)."
            )
        );
    }

    #[test]
    fn revisions_waiting_for_review_say_so() {
        let mut revision = revision(ME, &[]);
        revision.id = 44;
        revision.fields.title = "Fix it".into();
        assert_eq!(
            authored_item(&revision, None).context.as_deref(),
            Some("The user's revision D44 \"Fix it\" is waiting for review.")
        );
    }

    #[test]
    fn references_the_revision_and_its_bug() {
        let mut r = revision(ME, &[]);
        r.id = 7;
        assert_eq!(item(&r, String::new()).references, [references::phab(7)]);

        r.fields.title = "Bug 123 - Fix it r=alice".into();
        assert_eq!(
            item(&r, String::new()).references,
            [references::phab(7), references::bugzilla(123)]
        );

        r.fields.title = "WIP: Bug 124: Fix it".into();
        assert_eq!(
            item(&r, String::new()).references,
            [references::phab(7), references::bugzilla(124)]
        );

        // Mozilla's bug field wins over the title.
        r.fields.bug_id = Some(json!("456"));
        assert_eq!(
            item(&r, String::new()).references,
            [references::phab(7), references::bugzilla(456)]
        );
        r.fields.bug_id = Some(json!(""));
        r.fields.title = "No bug here".into();
        assert_eq!(item(&r, String::new()).references, [references::phab(7)]);
    }

    #[test]
    fn names_a_stack_by_its_lowest_phid() {
        let stack = |graph: serde_json::Value| {
            let mut r = revision(ME, &[]);
            r.fields.stack_graph = graph;
            stack_of(&r)
        };
        assert_eq!(
            stack(json!({
                "PHID-DREV-c": ["PHID-DREV-b"],
                "PHID-DREV-a": ["PHID-DREV-c"],
                "PHID-DREV-b": [],
            })),
            Some(references::phab_stack("PHID-DREV-a"))
        );
        // On its own, without the field, or as PHP writes an empty one.
        for graph in [json!({ "PHID-DREV-a": [] }), json!(null), json!([])] {
            assert_eq!(stack(graph), None);
        }
    }

    #[test]
    fn strips_the_bug_from_titles() {
        let mut r = revision(ME, &[]);
        for (title, expected) in [
            ("Bug 123: Fix it", "Fix it"),
            ("bug 12345678 - Fix it r=alice", "Fix it r=alice"),
            ("Bug 123 -Fix it", "Fix it"),
            ("Bug 123 Fix it", "Fix it"),
            ("Bug 123 — Fix it", "Fix it"),
            ("Bug 123, part 2: Fix it", "part 2: Fix it"),
            ("Bug 123 (part 2) Fix it", "(part 2) Fix it"),
            ("WIP: Bug 123: Fix it", "WIP: Fix it"),
            ("wip bug 123 - Fix it", "wip Fix it"),
            ("WIPE: Bug 123: Fix it", "WIPE: Bug 123: Fix it"),
            ("Bug 1234x: Fix it", "Bug 1234x: Fix it"),
            ("Fix bug 123: properly", "Fix bug 123: properly"),
            // Punctuation that's the title's own is kept.
            ("Bug 123 - .eslintrc: enable rule", ".eslintrc: enable rule"),
            ("Bug 123: #include cleanup", "#include cleanup"),
            ("Bug 123 /dev/null handling", "/dev/null handling"),
            ("Bug 123 - 'foo' is misnamed", "'foo' is misnamed"),
            ("Bug 123: @media query fix", "@media query fix"),
            ("Bug 123. Fix it", "Fix it"),
            // A title that's only the bug is kept.
            ("Bug 123", "Bug 123"),
            ("Bug 123:", "Bug 123:"),
            ("Bug 123 - ", "Bug 123 - "),
            ("WIP: Bug 123", "WIP: Bug 123"),
        ] {
            r.fields.title = title.into();
            assert_eq!(
                item(&r, String::new()).title.summarized,
                expected,
                "{title}"
            );
        }
    }

    fn transaction(kind: &str, at: i64, fields: serde_json::Value) -> Transaction {
        Transaction {
            id: 0,
            kind: Some(kind.into()),
            date_created: at,
            author_phid: None,
            fields,
        }
    }

    fn added(phid: &str, at: i64) -> Transaction {
        transaction(
            "reviewers",
            at,
            json!({ "operations": [{ "operation": "add", "phid": phid, "newStatus": "added" }] }),
        )
    }

    #[test]
    fn finds_when_review_was_requested() {
        let history = [
            transaction("create", 100, json!({})),
            transaction("update", 100, json!({})),
            added("PHID-USER-other", 110),
            added(ME, 120),
            added(GROUP, 130),
            transaction("update", 150, json!({})),
            transaction("comment", 160, json!({})),
        ];
        // When I was added; later diffs don't count while I haven't reviewed.
        assert_eq!(review_requested_at(&history, ME, false, 1), 120);
        // Through a group.
        assert_eq!(review_requested_at(&history, GROUP, false, 1), 130);
        // My review was of an older diff, so the new diff asks again.
        assert_eq!(review_requested_at(&history, ME, true, 1), 150);

        let mut rerequested = history.to_vec();
        rerequested.push(transaction("request-review", 170, json!({})));
        assert_eq!(review_requested_at(&rerequested, ME, false, 1), 170);

        // Never added (e.g. added when the revision was created).
        assert_eq!(
            review_requested_at(&history, "PHID-USER-nobody", false, 99),
            99
        );

        // Removing someone isn't asking them.
        let removed = [transaction(
            "reviewers",
            200,
            json!({ "operations": [{ "operation": "remove", "phid": ME }] }),
        )];
        assert_eq!(review_requested_at(&removed, ME, false, 7), 7);
    }

    #[test]
    fn finds_when_a_revision_was_accepted() {
        let history = [
            transaction("accept", 100, json!({})),
            transaction(
                "status",
                100,
                json!({ "old": "needs-review", "new": "accepted" }),
            ),
            transaction("update", 150, json!({})),
            transaction(
                "status",
                150,
                json!({ "old": "accepted", "new": "needs-review" }),
            ),
            transaction("accept", 200, json!({})),
            transaction(
                "status",
                200,
                json!({ "old": "needs-review", "new": "accepted" }),
            ),
            // A further acceptance that didn't change the status.
            transaction("accept", 300, json!({})),
        ];
        assert_eq!(accepted_at(&history, 1), 200);
        assert_eq!(accepted_at(&history[..1], 1), 100);
        assert_eq!(accepted_at(&[], 42), 42);
    }

    fn status(at: i64, old: &str, new: &str) -> Transaction {
        transaction("status", at, json!({ "old": old, "new": new }))
    }

    fn kind(kind: &str, at: i64) -> Transaction {
        transaction(kind, at, json!({}))
    }

    #[test]
    fn finds_when_a_review_round_started() {
        let started = |history: &[Transaction]| review_started_at(history, 1);
        // Published from a draft.
        let published = [kind("create", 100), kind("request-review", 110)];
        assert_eq!(started(&published), 110);
        // Sent back, then a new diff.
        let mut updated = published.to_vec();
        updated.push(kind("request-changes", 150));
        updated.push(status(150, "needs-review", "needs-revision"));
        assert_eq!(started(&updated), 110);
        updated.push(kind("update", 200));
        assert_eq!(started(&updated), 200);
        // The round's start is kept once it's reviewed.
        updated.push(status(300, "needs-review", "accepted"));
        assert_eq!(started(&updated), 200);
        // Sent back, then asked for review again.
        let mut requested = published.to_vec();
        requested.push(status(150, "needs-review", "needs-revision"));
        requested.push(kind("request-review", 160));
        assert_eq!(started(&requested), 160);
        // Acceptance lost, then a newer round.
        let lost = [
            kind("request-review", 100),
            status(150, "needs-review", "accepted"),
            status(160, "accepted", "needs-review"),
            status(170, "needs-review", "needs-revision"),
            kind("update", 180),
        ];
        assert_eq!(started(&lost[..3]), 160);
        assert_eq!(started(&lost), 180);
        // Changes planned, then a new diff.
        let planned = [
            kind("request-review", 100),
            kind("plan-changes", 150),
            kind("update", 160),
        ];
        assert_eq!(started(&planned), 160);
        // A new diff while accepted or in review asks nothing.
        let unchanged = [
            kind("request-review", 100),
            kind("update", 120),
            status(150, "needs-review", "accepted"),
            kind("update", 160),
        ];
        assert_eq!(started(&unchanged), 100);
        // Abandoned and reclaimed.
        let reclaimed = [
            kind("request-review", 100),
            kind("abandon", 150),
            kind("reclaim", 160),
        ];
        assert_eq!(started(&reclaimed), 160);
        // Created needing review, or nothing recognised.
        assert_eq!(review_started_at(&[kind("create", 100)], 100), 100);
        assert_eq!(review_started_at(&[kind("update", 120)], 100), 100);
        assert_eq!(review_started_at(&[kind("comment", 120)], 100), 100);
        assert_eq!(review_started_at(&[], 42), 42);
    }

    #[test]
    fn finds_when_a_revision_was_sent_back() {
        let history = [
            transaction("request-changes", 100, json!({})),
            status(100, "needs-review", "needs-revision"),
            status(150, "needs-revision", "needs-review"),
            transaction("request-changes", 200, json!({})),
            status(200, "needs-review", "needs-revision"),
            // Further changes asked for that didn't change the status.
            transaction("request-changes", 300, json!({})),
        ];
        assert_eq!(sent_back_at(&history, 1), 200);
        assert_eq!(sent_back_at(&history[..1], 1), 100);
        assert_eq!(sent_back_at(&[], 42), 42);
    }

    #[test]
    fn replays_transactions_of_one_second_in_id_order() {
        let mut requested = kind("request-review", 100);
        requested.id = 1;
        let mut update = kind("update", 200);
        update.id = 6;
        let mut sent_back = status(200, "needs-review", "needs-revision");
        sent_back.id = 5;
        // Sent back, then updated, in the same second, listed newest first.
        assert_eq!(review_started_at(&[update, sent_back, requested], 1), 200);
    }

    #[test]
    fn finds_when_the_author_last_acted() {
        const AUTHOR: &str = "PHID-USER-author";
        let by = |phid: &str, kind: &str, at: i64| Transaction {
            author_phid: Some(phid.into()),
            ..transaction(kind, at, json!({}))
        };
        for counted in ["comment", "inline", "update"] {
            let history = [by(AUTHOR, "create", 100), by(AUTHOR, counted, 150)];
            assert_eq!(author_active_at(&history, AUTHOR, 1), 150, "{counted}");
        }
        // Others' actions, and the author's of other kinds, don't count.
        let history = [
            by(AUTHOR, "comment", 120),
            by(ME, "comment", 200),
            by("PHID-USER-other", "update", 210),
            by(AUTHOR, "request-review", 220),
            by(AUTHOR, "reviewers", 230),
            transaction("comment", 240, json!({})),
        ];
        assert_eq!(author_active_at(&history, AUTHOR, 1), 120);
        // Nothing by the author: when it was created.
        assert_eq!(author_active_at(&history[1..], AUTHOR, 42), 42);
        assert_eq!(author_active_at(&[], AUTHOR, 42), 42);
    }

    #[test]
    fn maps_landing_statuses() {
        for status in ["CREATED", "SUBMITTED", "IN_PROGRESS", "DEFERRED", "WAITING"] {
            assert_eq!(landing_status(status), Some(JobStatus::InProgress));
        }
        assert_eq!(landing_status("LANDED"), Some(JobStatus::Complete));
        assert_eq!(landing_status("FAILED"), Some(JobStatus::Failed));
        assert_eq!(landing_status("ABORTED"), Some(JobStatus::Failed));
        assert_eq!(landing_status("CANCELLED"), Some(JobStatus::Cancelled));
        assert_eq!(landing_status("BOGUS"), None);
    }

    #[test]
    fn reads_revision_numbers_from_urls() {
        assert_eq!(
            revision_number("https://phabricator.services.mozilla.com/D343519"),
            Some(343519)
        );
        assert_eq!(revision_number("https://phab.test/D7/"), Some(7));
        assert_eq!(revision_number("https://phab.test/T7"), None);
    }

    #[test]
    fn skips_my_own_revisions() {
        assert_eq!(reason(ME, &[(ME, "added")]), None);
        assert_eq!(reason(ME, &[(GROUP, "added")]), None);
    }
}
