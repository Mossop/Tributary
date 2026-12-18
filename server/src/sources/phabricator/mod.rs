//! Lists Phabricator revisions: those waiting for my review, my own that
//! need work, and my own that are ready to land, with those revisions'
//! landings in Lando as jobs.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

use anyhow::{Context as _, anyhow, bail};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::{StreamExt as _, TryStreamExt as _, stream};
use regex::Regex;
use serde::Deserialize;
use serde_json::json;
use tracing::warn;

use super::{
    CONNECT_TIMEOUT, Field, FieldKind, FieldOption, ITEM_REQUESTS, ItemKind, JobStatus,
    QuickAction, REQUEST_TIMEOUT, Source, SourceContext, SourceEntry, SourceError, SourceItem,
    SourceJob, SourceType, check_api_url, references, same_origin_redirects,
};
use crate::accounts::{Accounts, PHABRICATOR};

pub mod conduit;

use conduit::{Conduit, ConduitError, Project, Reviewer, Revision, Transaction, User};

pub const ICON: &str = "https://phabricator.services.mozilla.com/file/data/kcrevgcjzkxey3mpl4ww/PHID-FILE-v7mjs2z5uqokqat33d4p/favicon";
const LANDO_URL: &str = "https://lando.moz.tools";

/// Reviewer statuses meaning a review is still wanted. `-older` means the
/// review was of an earlier diff.
const PENDING: &[&str] = &[
    "added",
    "blocking",
    "commented",
    "accepted-older",
    "rejected-older",
];

/// Which revisions to list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum List {
    /// Waiting for my review, directly or through one of my groups.
    Review,
    /// Mine, needing more work.
    Work,
    /// Mine, accepted.
    Land,
}

impl List {
    const ALL: [(List, &str, &str); 3] = [
        (List::Review, "review", "Patches to review"),
        (List::Work, "work", "Patches to work on"),
        (List::Land, "land", "Patches ready to land"),
    ];
}

#[derive(Debug, Clone, Deserialize)]
pub struct PhabricatorConfig {
    pub account: String,
    pub list: List,
    /// Lando's base URL, whatever Phabricator's is. Not a field: only tests
    /// set it.
    #[serde(default)]
    lando_url: Option<String>,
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
        ],
        |config, context| {
            let config: PhabricatorConfig = serde_json::from_value(config.clone())
                .map_err(|_| anyhow!("Choose what to show"))?;
            Ok(Arc::new(PhabricatorSource::new(context, config)?))
        },
    )
    .with_icon(ICON)
    .with_requested("Counted from review request or acceptance")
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
    /// Work out when reviews were requested and patches accepted, which
    /// costs a call per revision.
    due_from: bool,
    lando_url: Option<String>,
    /// Landing jobs' details by job id and the Lando status they were asked
    /// for with, so they're asked for once per status.
    landing_jobs: Mutex<HashMap<(u64, String), LandingJob>>,
    histories: Histories,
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
        })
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
        let conduit = Conduit::new(self.http.clone(), &api_url, &token);
        let result = async {
            let me = conduit.whoami().await?.phid;
            let histories = self.due_from.then_some(&self.histories);
            match self.list {
                List::Review => reviews(&conduit, &me, histories).await,
                List::Work => {
                    let statuses = ["draft", "needs-revision", "changes-planned"];
                    authored(&conduit, &me, List::Work, &statuses, None, None).await
                }
                List::Land => {
                    let statuses = ["accepted"];
                    let lando = lando.as_deref();
                    authored(&conduit, &me, List::Land, &statuses, lando, histories).await
                }
            }
        }
        .await;
        let items = match result {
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
        let listed: HashSet<u64> = items
            .iter()
            .filter_map(|item| item.id.strip_prefix('D')?.parse().ok())
            .collect();
        self.histories
            .lock()
            .unwrap()
            .retain(|id, _| listed.contains(id));
        let jobs = match (self.list, lando) {
            (List::Land, Some(lando)) => self.landings(&lando, &items).await?,
            _ => Vec::new(),
        };
        Ok(items
            .into_iter()
            .map(SourceEntry::Item)
            .chain(jobs.into_iter().map(SourceEntry::Job))
            .collect())
    }

    /// GETs JSON from Lando.
    async fn lando_get<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        query: &[(&str, &str)],
    ) -> anyhow::Result<T> {
        let response = self.lando.get(url).query(query).send().await?;
        let status = response.status();
        if !status.is_success() {
            bail!("Lando returned {status}");
        }
        Ok(response.json().await?)
    }

    /// The landing jobs of the accepted revisions (`items`): one for each
    /// revision's latest job, shared by the revisions of a stack landed
    /// together.
    async fn landings(&self, lando: &str, items: &[SourceItem]) -> anyhow::Result<Vec<SourceJob>> {
        let revisions: BTreeMap<u64, &SourceItem> = items
            .iter()
            .filter_map(|item| Some((item.id.strip_prefix('D')?.parse().ok()?, item)))
            .collect();
        if revisions.is_empty() {
            self.landing_jobs.lock().unwrap().clear();
            return Ok(Vec::new());
        }
        let query: Vec<(&str, &str)> = items
            .iter()
            .map(|item| ("revision_id", item.id.as_str()))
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
        let jobs: Vec<SourceJob> = stream::iter(jobs)
            .map(|(job, (status, lando_status, reporting))| async move {
                let details = self.landing_job(lando, job, &lando_status).await?;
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
                    for reference in &revisions[revision].references {
                        references::push(&mut refs, reference.clone());
                    }
                }
                Ok::<_, anyhow::Error>(SourceJob {
                    id: job.to_string(),
                    name: revisions[&tip].title.summarized.clone(),
                    url: format!("{lando}/D{tip}/"),
                    status,
                    started: details.created_at,
                    finished: (status != JobStatus::InProgress).then_some(details.updated_at),
                    references: refs,
                })
            })
            .buffered(ITEM_REQUESTS)
            .try_collect()
            .await?;
        self.landing_jobs
            .lock()
            .unwrap()
            .retain(|key, _| current.contains(key));
        Ok(jobs)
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
    let latest = |pick: &dyn Fn(&Transaction) -> bool| {
        transactions
            .iter()
            .filter(|t| pick(t))
            .map(|t| t.date_created)
            .max()
    };
    latest(&|t| t.kind.as_deref() == Some("status") && t.fields["new"] == "accepted")
        .or_else(|| latest(&|t| t.kind.as_deref() == Some("accept")))
        .unwrap_or(fallback)
}

/// Revisions waiting for my review, with when review was requested if
/// given `histories` to read their transactions through.
async fn reviews(
    conduit: &Conduit,
    me: &str,
    histories: Option<&Histories>,
) -> Result<Vec<SourceItem>, ConduitError> {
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
            if let Some(histories) = histories {
                let (reviewer, older) = match reason {
                    ReviewReason::Direct => {
                        let mine = revision.attachments.reviewers.reviewers.iter();
                        let status = mine.filter(|r| r.phid == me).map(|r| r.status.as_str());
                        (me, status.into_iter().any(|s| s.ends_with("-older")))
                    }
                    ReviewReason::Group(group) => (group.as_str(), false),
                };
                let transactions = history(conduit, histories, revision).await?;
                let asked = review_requested_at(
                    &transactions,
                    reviewer,
                    older,
                    revision.fields.date_created,
                );
                item.due_from = Some(timestamp(asked));
            }
            Ok(item)
        })
        .buffered(ITEM_REQUESTS)
        .try_collect()
        .await
}

/// My revisions in `list`, those with one of `statuses`, with a quick action
/// to open them in Lando if given its URL, and with when they were accepted
/// if given `histories` to read their transactions through.
async fn authored(
    conduit: &Conduit,
    me: &str,
    list: List,
    statuses: &[&str],
    lando: Option<&str>,
    histories: Option<&Histories>,
) -> Result<Vec<SourceItem>, ConduitError> {
    let revisions: Vec<Revision> = conduit
        .search(
            "differential.revision.search",
            json!({
                "constraints": { "authorPHIDs": [me], "statuses": statuses },
                "order": "updated",
            }),
        )
        .await?;
    // Owned items, as in `reviews`.
    stream::iter(revisions)
        .map(|revision| async move {
            let mut item = authored_item(&revision, list, lando);
            if let Some(histories) = histories {
                let transactions = history(conduit, histories, &revision).await?;
                let accepted = accepted_at(&transactions, revision.fields.date_modified);
                item.due_from = Some(timestamp(accepted));
            }
            Ok(item)
        })
        .buffered(ITEM_REQUESTS)
        .try_collect()
        .await
}

/// The item for one of my revisions in `list`, with a link to land it in
/// Lando if given Lando's URL.
fn authored_item(revision: &Revision, list: List, lando: Option<&str>) -> SourceItem {
    let status = &revision.fields.status.name;
    let description = format!("D{} · {status}", revision.id);
    let mut item = item(revision, description);
    let named = format!(
        "The user's revision D{} \"{}\"",
        revision.id, item.title.summarized
    );
    item.context = Some(match list {
        List::Land => format!("{named} has been accepted and is ready for them to land."),
        _ => format!("{named} needs more work from them (status: {status})."),
    });
    if let Some(lando) = lando {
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
        for status in ["accepted", "rejected", "resigned"] {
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
        accepted.fields.status.name = "Accepted".into();
        let item = authored_item(&accepted, List::Land, Some(LANDO_URL));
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
        assert!(
            authored_item(&accepted, List::Land, None)
                .actions
                .is_empty()
        );
    }

    #[test]
    fn revisions_to_work_on_need_work() {
        let mut revision = revision(ME, &[]);
        revision.id = 43;
        revision.fields.title = "Fix it".into();
        revision.fields.status.name = "Changes Planned".into();
        assert_eq!(
            authored_item(&revision, List::Work, None)
                .context
                .as_deref(),
            Some(
                "The user's revision D43 \"Fix it\" needs more work from them (status: Changes Planned)."
            )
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
            kind: Some(kind.into()),
            date_created: at,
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
