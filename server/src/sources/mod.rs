//! The source API contract.
//!
//! A source is anything that can produce a list of items, calendar events
//! for the agenda, or jobs the user is waiting on, for the dashboard. Each
//! configured source is polled periodically by the scheduler which calls
//! [`Source::fetch`] and stores the result, replacing whatever items, events
//! and jobs the source previously returned.
//!
//! Sources are configured at runtime through the settings UI. Settings common
//! to all sources (name, context) are handled by the
//! dashboard. Settings specific to a source type are stored as a JSON object
//! described by the type's [`Field`]s, from which the settings UI builds its
//! form.
//!
//! # Adding a new source type
//!
//! 1. Create a module in `sources/` with a `Deserialize` config struct and a
//!    type implementing [`Source`].
//! 2. Register a [`SourceType`] in [`Registry::builtin`] describing its
//!    fields and how to build it from its JSON config.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::bail;
use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use chrono_tz::Tz;
use futures::future::BoxFuture;
use reqwest::{Url, redirect};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::accounts::Accounts;
use crate::due::DueFrom;

pub mod bugzilla;
pub mod github;
pub mod gmail;
mod google_calendar;
mod google_drive;
pub mod google_tasks;
pub mod phabricator;
pub mod references;
pub mod slack;
pub mod stub;
mod treeherder;

/// What kind of thing an item is. Every item is one of these, so the
/// dashboard can show or hide each kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemKind {
    /// Something to do, e.g. a Google task.
    Task,
    /// A reported problem or request, e.g. a GitHub issue.
    Issue,
    /// A proposed change of my own, e.g. a GitHub pull request I opened.
    Patch,
    /// Someone else's proposed change, e.g. a GitHub pull request I'm
    /// asked to review.
    Review,
}

impl ItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ItemKind::Task => "task",
            ItemKind::Issue => "issue",
            ItemKind::Patch => "patch",
            ItemKind::Review => "review",
        }
    }

    pub fn parse(kind: &str) -> Option<Self> {
        match kind {
            "task" => Some(ItemKind::Task),
            "issue" => Some(ItemKind::Issue),
            "patch" => Some(ItemKind::Patch),
            "review" => Some(ItemKind::Review),
            _ => None,
        }
    }
}

/// How many per-item requests (e.g. a Gmail thread) a source makes
/// at once, to be quick without tripping services' rate limits.
pub(crate) const ITEM_REQUESTS: usize = 8;

/// The longest a source's HTTP request may take, so a connection that dies
/// mid-request fails the fetch instead of stalling the source. Generous, as
/// some requests are slow but working (e.g. GitHub searches with review
/// requests).
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// The longest a source's HTTP client may take to connect.
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Checks an account's API URL is one its secret may be sent to: `https`,
/// or `http` to this machine (a local gateway, or the tests' mock servers),
/// so a typo or a copied internal URL doesn't send it in clear text.
pub(crate) fn check_api_url(url: &str) -> Result<(), String> {
    let Ok(parsed) = Url::parse(url) else {
        return Err(format!(
            "The API URL `{url}` isn't a valid URL; it must be an https URL"
        ));
    };
    // `host_str` gives IPv6 addresses in brackets; domains can't have them.
    let loopback = parsed.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    match parsed.scheme() {
        "https" if parsed.has_host() => Ok(()),
        "http" if loopback => Ok(()),
        _ => Err(format!(
            "The API URL `{url}` must be an https URL; http is only allowed to this machine \
             (localhost, 127.0.0.1 or [::1])"
        )),
    }
}

/// The most redirects a [`same_origin_redirects`] client follows, as many
/// as reqwest's default policy.
const MAX_REDIRECTS: usize = 10;

/// The redirect policy for clients that send a credential other than in
/// `Authorization` (a custom header or the body), which reqwest would pass
/// on to wherever a redirect leads: redirects within the origin are
/// followed, and one to another fails the request with [`RedirectRefused`].
pub(crate) fn same_origin_redirects() -> redirect::Policy {
    redirect::Policy::custom(|attempt| {
        let to = attempt.url().origin();
        let from = attempt.previous().last().map(Url::origin);
        if from.is_some_and(|from| from != to) {
            attempt.error(RedirectRefused(to.ascii_serialization()))
        } else if attempt.previous().len() > MAX_REDIRECTS {
            attempt.error("too many redirects")
        } else {
            attempt.follow()
        }
    })
}

/// A redirect to another site, refused by [`same_origin_redirects`].
#[derive(Debug, thiserror::Error)]
#[error("refused a redirect to another site ({0}), so as not to send it the credential")]
pub(crate) struct RedirectRefused(String);

impl RedirectRefused {
    /// The message for the refused redirect that failed a request, if
    /// that's why it failed. reqwest's own message doesn't say why.
    pub(crate) fn of(error: &reqwest::Error) -> Option<String> {
        let mut source = std::error::Error::source(error);
        while let Some(error) = source {
            if let Some(refused) = error.downcast_ref::<Self>() {
                return Some(refused.to_string());
            }
            source = error.source();
        }
        None
    }
}

/// An item's title or description, which the model may rewrite (see
/// [`crate::summaries`]) from fuller source text when the text a source can
/// show directly is poor, e.g. an email's snippet or a Slack message's first
/// line.
///
/// Deserializes from a plain string too, as one that needs no summarizing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "SummarizableStringRepr")]
pub struct SummarizableString {
    /// The source text the model works from.
    pub original: String,
    /// What the source shows until the model has written something, or
    /// without a model.
    pub summarized: String,
    /// Whether the model should write what's shown from `original`. It's
    /// written again whenever anything it's told changes.
    pub needs_summarizing: bool,
}

/// Originals are cut to this many characters, which is plenty for the
/// model and keeps long emails out of the database.
const MAX_ORIGINAL: usize = 2000;

impl SummarizableString {
    /// Text the model should rewrite from `original` (cut to
    /// [`MAX_ORIGINAL`] characters), showing `fallback` until it has.
    pub fn summarize(original: &str, fallback: impl Into<String>) -> Self {
        Self {
            original: original.trim().chars().take(MAX_ORIGINAL).collect(),
            summarized: fallback.into(),
            needs_summarizing: true,
        }
    }
}

/// Text shown as it is.
impl From<String> for SummarizableString {
    fn from(text: String) -> Self {
        Self {
            original: text.clone(),
            summarized: text,
            needs_summarizing: false,
        }
    }
}

impl From<&str> for SummarizableString {
    fn from(text: &str) -> Self {
        text.to_string().into()
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SummarizableStringRepr {
    Plain(String),
    Full {
        original: String,
        summarized: String,
        needs_summarizing: bool,
    },
}

impl From<SummarizableStringRepr> for SummarizableString {
    fn from(repr: SummarizableStringRepr) -> Self {
        match repr {
            SummarizableStringRepr::Plain(text) => text.into(),
            SummarizableStringRepr::Full {
                original,
                summarized,
                needs_summarizing,
            } => Self {
                original,
                summarized,
                needs_summarizing,
            },
        }
    }
}

/// The longest title, in characters; longer ones are cut.
const TITLE_LENGTH: usize = 200;

/// `text`, cut to `length` characters.
pub(crate) fn cut(text: &str, length: usize) -> String {
    let mut cut: String = text.chars().take(length).collect();
    if text.chars().count() > length {
        cut.push('…');
    }
    cut
}

/// Plain text's words on one line, cut to [`TITLE_LENGTH`], for a context.
fn quoted(text: &str) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    cut(&words, TITLE_LENGTH)
}

/// Plain text's first line that isn't blank, cut to [`TITLE_LENGTH`].
fn first_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    Some(cut(line, TITLE_LENGTH))
}

/// Plain text's first line, cut to [`TITLE_LENGTH`], or `fallback` if it has
/// none. If that leaves anything out the model writes the title from the
/// whole text.
fn title(text: &str, fallback: &str) -> SummarizableString {
    match first_line(text) {
        None => fallback.into(),
        Some(first) if first == text.trim() => first.into(),
        Some(first) => SummarizableString::summarize(text, first),
    }
}

/// An item produced by a source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceItem {
    /// Identifier, unique within the source and stable across fetches.
    pub id: String,
    pub kind: ItemKind,
    pub title: SummarizableString,
    /// Where to view the full details of the item. It identifies the item,
    /// so it must be unique to it (see CONTRIBUTING.md).
    pub url: String,
    /// What the dashboard links to instead of `url`, if anything, e.g. `url`
    /// through Google's account chooser.
    #[serde(default)]
    pub link: Option<String>,
    /// A custom icon for this item. When absent the source's icon is used.
    #[serde(default)]
    pub icon: Option<String>,
    pub modified: DateTime<Utc>,
    /// When the item was created, if the source knows. Only used to count
    /// default due dates from.
    #[serde(default)]
    pub created: Option<DateTime<Utc>>,
    #[serde(default)]
    pub description: Option<SummarizableString>,
    /// The date the item is due on.
    #[serde(default)]
    pub due: Option<NaiveDate>,
    /// The date the item is scheduled for, i.e. when the user means to work
    /// on it.
    #[serde(default)]
    pub scheduled: Option<NaiveDate>,
    /// Quick actions offered for this item, performed by [`Source::perform`].
    #[serde(default)]
    pub actions: Vec<QuickAction>,
    /// The source specific time a default due date can count from (e.g.
    /// when a review was requested), set when
    /// [`SourceContext::wants_due_from`]. Ignored when `due` is set.
    #[serde(default)]
    pub due_from: Option<DateTime<Utc>>,
    /// When the author of someone else's patch the user is reviewing last
    /// acted on it (commented, replied or pushed). Only review items set it;
    /// with it, the item's group can be snoozed until the author replies.
    #[serde(default)]
    pub author_active: Option<DateTime<Utc>>,
    /// What the item is about, including itself (first), e.g. bug 123 or
    /// revision D456 (see [`references`]). Items sharing any are grouped in
    /// the dashboard.
    #[serde(default)]
    pub references: Vec<references::Reference>,
    /// Why the item is on the dashboard, as a sentence for the model that
    /// summarizes groups (see [`crate::summaries`]), naming the item and
    /// what the user has to do.
    #[serde(default)]
    pub context: Option<String>,
    /// The description as the user edits it, for sources that can change it
    /// when renaming ([`Source::rename`]), e.g. a Google task's notes, which
    /// `description` may show differently.
    #[serde(default)]
    pub editable_description: Option<String>,
    /// The text the item's links were found in, as the source wrote it
    /// (e.g. a task's notes, or a Slack message's mrkdwn), from which the
    /// model labels links to places it can't name (see
    /// [`crate::summaries`]).
    #[serde(default)]
    pub links_text: Option<String>,
}

/// What a source fetches: items for the dashboard's list, events for its
/// agenda, or jobs the user is waiting on; or a warning shown on the source
/// that the fetch knowingly left something out, for a reason the user can
/// act on.
#[derive(Debug, Clone, PartialEq)]
pub enum SourceEntry {
    Item(SourceItem),
    Event(SourceEvent),
    Job(SourceJob),
    Warning(String),
}

impl From<SourceItem> for SourceEntry {
    fn from(item: SourceItem) -> Self {
        SourceEntry::Item(item)
    }
}

impl From<SourceEvent> for SourceEntry {
    fn from(event: SourceEvent) -> Self {
        SourceEntry::Event(event)
    }
}

impl From<SourceJob> for SourceEntry {
    fn from(job: SourceJob) -> Self {
        SourceEntry::Job(job)
    }
}

/// Something the user is waiting on rather than doing, e.g. a CI run or an
/// AI task. Jobs aren't items: they have no groups, dates, kinds or
/// summaries. While one is in progress, the items referring to what it
/// refers to are left out of the dashboard's list (see [`crate::jobs`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceJob {
    /// Identifier, unique within the source and stable across fetches.
    pub id: String,
    pub name: String,
    /// Where to view the job.
    pub url: String,
    /// A URL, or `symbol:<name>` for a Material Symbol, for the kind of job.
    /// When absent the source's icon is used.
    #[serde(default)]
    pub icon: Option<String>,
    pub status: JobStatus,
    pub started: DateTime<Utc>,
    /// When it ended, if the source knows. When it doesn't, the dashboard
    /// works it out (see [`crate::jobs::replace_jobs`]).
    #[serde(default)]
    pub finished: Option<DateTime<Utc>>,
    /// How long after it finished the job is kept, even if the source goes on
    /// returning it. None for as long as the source returns it. Counted from
    /// when it finished as stored (see [`crate::jobs::replace_jobs`]), as a
    /// source doesn't remember across restarts when it saw a job finish. Not
    /// part of the API.
    #[serde(skip)]
    pub keep_finished: Option<TimeDelta>,
    /// What the job is about (see [`references`]). Unlike items', there's no
    /// reference to the job itself. Not serialized: the API sends them
    /// described, through [`crate::jobs::Job`].
    #[serde(default, skip_serializing)]
    pub references: Vec<references::Reference>,
}

/// How a job is getting on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    InProgress,
    Complete,
    Failed,
    Cancelled,
}

impl JobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            JobStatus::InProgress => "in_progress",
            JobStatus::Complete => "complete",
            JobStatus::Failed => "failed",
            JobStatus::Cancelled => "cancelled",
        }
    }

    pub fn parse(status: &str) -> Option<Self> {
        match status {
            "in_progress" => Some(JobStatus::InProgress),
            "complete" => Some(JobStatus::Complete),
            "failed" => Some(JobStatus::Failed),
            "cancelled" => Some(JobStatus::Cancelled),
            _ => None,
        }
    }
}

/// A calendar event produced by a source, shown in the dashboard's agenda.
/// Events aren't items: they have no groups, snoozes or dates to change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceEvent {
    /// Identifier, unique within the source and stable across fetches. Each
    /// occurrence of a recurring event has its own.
    pub id: String,
    pub title: String,
    /// Where to view the event.
    pub url: String,
    /// What the dashboard links to instead of `url`, if anything, e.g. `url`
    /// through Google's account chooser.
    #[serde(default)]
    pub link: Option<String>,
    /// A CSS colour, e.g. `#7986cb`.
    #[serde(default)]
    pub color: Option<String>,
    /// The iCalendar UID, shared by the copies of an event in several
    /// calendars (and by every occurrence of a recurring event).
    #[serde(default)]
    pub ical_uid: Option<String>,
    /// Where to join the event's video call, if it has one.
    #[serde(default)]
    pub conference_url: Option<String>,
    /// The user's answer to the invitation.
    #[serde(default)]
    pub response: EventResponse,
    /// Whether this is an occurrence of a recurring event.
    #[serde(default)]
    pub recurring: bool,
    /// The source's id for the recurring event this is an occurrence of,
    /// which [`Source::series_ended`] is asked about to drop a hide of it
    /// once it has ended. Not serialized.
    #[serde(default, skip_serializing)]
    pub series_id: Option<String>,
    /// What the event links to, e.g. its attachments and the links in its
    /// description (see [`references`]). Unlike items', there's no
    /// reference to the event itself. Not serialized: the API sends them
    /// described, through [`crate::agenda::AgendaEvent`].
    #[serde(default, skip_serializing)]
    pub references: Vec<references::Reference>,
    /// The text the event's links were found in, as the source wrote it, as
    /// for items' [`SourceItem::links_text`]. Not serialized.
    #[serde(default, skip_serializing)]
    pub links_text: Option<String>,
    /// The names and icons of attached Drive files, by file id, for those
    /// the Drive lookup can't name. Not serialized.
    #[serde(default, skip_serializing)]
    pub attachments: BTreeMap<String, EventAttachment>,
    /// When the event happens: `all_day`, `start` and `end` in JSON.
    #[serde(flatten)]
    pub time: EventTime,
}

/// A Drive file attached to an event, as the event names it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventAttachment {
    pub name: String,
    /// A URL.
    #[serde(default)]
    pub icon: Option<String>,
}

/// The user's answer to an event's invitation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventResponse {
    Accepted,
    Tentative,
    /// Invited but not answered yet.
    Unanswered,
    Declined,
    /// The user isn't an attendee, e.g. of their own event without guests.
    #[default]
    None,
}

impl EventResponse {
    pub fn as_str(self) -> &'static str {
        match self {
            EventResponse::Accepted => "accepted",
            EventResponse::Tentative => "tentative",
            EventResponse::Unanswered => "unanswered",
            EventResponse::Declined => "declined",
            EventResponse::None => "none",
        }
    }

    pub fn parse(response: &str) -> Option<Self> {
        match response {
            "accepted" => Some(EventResponse::Accepted),
            "tentative" => Some(EventResponse::Tentative),
            "unanswered" => Some(EventResponse::Unanswered),
            "declined" => Some(EventResponse::Declined),
            "none" => Some(EventResponse::None),
            _ => None,
        }
    }
}

/// When an event happens.
///
/// In JSON it's `all_day` with `start` and `end`: instants (RFC 3339) for
/// timed events, `YYYY-MM-DD` dates for all-day ones, whose `end` is the day
/// after their last, as Google gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "EventTimeRepr", try_from = "EventTimeRepr")]
pub enum EventTime {
    Timed {
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    },
    /// `end` is exclusive.
    AllDay { start: NaiveDate, end: NaiveDate },
}

#[derive(Serialize, Deserialize)]
struct EventTimeRepr {
    #[serde(default)]
    all_day: bool,
    start: String,
    end: String,
}

impl From<EventTime> for EventTimeRepr {
    fn from(time: EventTime) -> Self {
        match time {
            EventTime::Timed { start, end } => Self {
                all_day: false,
                start: start.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                end: end.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            },
            EventTime::AllDay { start, end } => Self {
                all_day: true,
                start: start.to_string(),
                end: end.to_string(),
            },
        }
    }
}

impl TryFrom<EventTimeRepr> for EventTime {
    type Error = String;

    fn try_from(repr: EventTimeRepr) -> Result<Self, String> {
        if repr.all_day {
            let date = |s: &str| s.parse::<NaiveDate>().map_err(|e| format!("{e}: `{s}`"));
            Ok(EventTime::AllDay {
                start: date(&repr.start)?,
                end: date(&repr.end)?,
            })
        } else {
            let time = |s: &str| {
                DateTime::parse_from_rfc3339(s)
                    .map(|t| t.to_utc())
                    .map_err(|e| format!("{e}: `{s}`"))
            };
            Ok(EventTime::Timed {
                start: time(&repr.start)?,
                end: time(&repr.end)?,
            })
        }
    }
}

/// Something that can be done to an item directly from the dashboard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuickAction {
    /// Identifies the action to [`Source::perform`].
    pub id: String,
    /// Describes the action, e.g. "Mark complete".
    pub label: String,
    /// Either a URL or `symbol:<name>` for a Material Symbol.
    pub icon: String,
    /// Makes the action a link: the dashboard opens this URL in a new tab
    /// instead of asking the source to perform the action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error("{0}")]
    Message(String),
    #[error(transparent)]
    Http(#[from] reqwest::Error),
}

#[async_trait]
pub trait Source: Send + Sync {
    /// The icon representing this source and its items. Either a URL or
    /// `symbol:<name>` for a Material Symbol.
    fn icon(&self) -> String;

    /// The Google account the source uses, if any, which is tried first when
    /// looking up the Drive files its items and events refer to.
    fn google_account(&self) -> Option<&str> {
        None
    }

    /// What this source can do, if less than its type's
    /// [`SourceType::capabilities`] (e.g. because of its settings). `None`
    /// means all of them.
    fn capabilities(&self) -> Option<Capabilities> {
        None
    }

    /// Fetches the current complete list of items and events.
    async fn fetch(&self) -> Result<Vec<SourceEntry>, SourceError>;

    /// Performs one of an item's quick actions. The source is refreshed
    /// afterwards.
    async fn perform(&self, _item_id: &str, _action: &str) -> Result<(), SourceError> {
        Err(SourceError::Message(
            "this source has no quick actions".to_string(),
        ))
    }

    /// Answers an event's invitation for the user: only
    /// [`EventResponse::Accepted`] or [`EventResponse::Declined`], with an
    /// optional note to the organizer. The source is refreshed afterwards.
    async fn respond(
        &self,
        _event_id: &str,
        _response: EventResponse,
        _note: Option<&str>,
    ) -> Result<(), SourceError> {
        Err(SourceError::Message(
            "this source can't answer invitations".to_string(),
        ))
    }

    /// Whether the recurring event with this [`SourceEvent::series_id`] has
    /// no occurrences left, when the user hid it and none is among the
    /// events fetched. Asked at most once a day per hidden series; when it
    /// has ended the hide is dropped. The default never drops one.
    async fn series_ended(&self, _series_id: &str) -> Result<bool, SourceError> {
        Ok(false)
    }

    /// Changes (or with `None` removes) an item's due date in the source
    /// itself. Only called for types with [`Capabilities::EDIT_DUE`]. Returns
    /// whether the item could hold it: when it can't, the dashboard keeps the
    /// date itself, as for sources without the capability. The source is
    /// refreshed afterwards if it could.
    async fn set_due(&self, _item_id: &str, _due: Option<NaiveDate>) -> Result<bool, SourceError> {
        Err(SourceError::Message(
            "this source can't change due dates".to_string(),
        ))
    }

    /// Changes (or with `None` removes) the date an item is scheduled for in
    /// the source itself, as [`Source::set_due`] does its due date. Only
    /// called for types with [`Capabilities::EDIT_SCHEDULED`].
    async fn set_scheduled(
        &self,
        _item_id: &str,
        _scheduled: Option<NaiveDate>,
    ) -> Result<bool, SourceError> {
        Err(SourceError::Message(
            "this source can't change scheduled dates".to_string(),
        ))
    }

    /// Changes an item's title in the source itself, and its description
    /// if `description` is given (empty to remove it). Only called for types
    /// with [`Capabilities::RENAME`]; the user's names for others' items are
    /// kept in Tributary instead. The source is refreshed afterwards.
    async fn rename(
        &self,
        _item_id: &str,
        _title: &str,
        _description: Option<&str>,
    ) -> Result<(), SourceError> {
        Err(SourceError::Message(
            "this source can't rename items".to_string(),
        ))
    }

    /// Creates an item titled `title`, described by `description`, due on
    /// `due` and scheduled for `scheduled` if given. Only called for types
    /// with [`Capabilities::CREATE`]. The source is refreshed afterwards.
    /// Returns the item's id, the same as [`Source::fetch`] gives it, so the
    /// user isn't notified of their own item.
    async fn create(
        &self,
        _title: &str,
        _description: Option<&str>,
        _due: Option<NaiveDate>,
        _scheduled: Option<NaiveDate>,
    ) -> Result<String, SourceError> {
        Err(SourceError::Message(
            "this source can't create items".to_string(),
        ))
    }
}

/// Optional things a source type's sources can do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Capabilities(u32);

impl Capabilities {
    /// Items' due dates can be changed and removed in the source
    /// ([`Source::set_due`]), at least for some items.
    pub const EDIT_DUE: Self = Self(1);
    /// Items can be created from the dashboard ([`Source::create`]).
    pub const CREATE: Self = Self(2);
    /// Items can be renamed, and their descriptions changed, in the source
    /// ([`Source::rename`]).
    pub const RENAME: Self = Self(4);
    /// The days items are scheduled for can be changed and removed in the
    /// source ([`Source::set_scheduled`]), at least for some items.
    pub const EDIT_SCHEDULED: Self = Self(8);

    /// Each capability with the name the API gives it.
    const NAMES: &[(Self, &str)] = &[
        (Self::EDIT_DUE, "edit_due"),
        (Self::CREATE, "create"),
        (Self::RENAME, "rename"),
        (Self::EDIT_SCHEDULED, "edit_scheduled"),
    ];

    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for Capabilities {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// Serialized as the names of the capabilities, e.g. `["edit_due"]`.
impl Serialize for Capabilities {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(
            Self::NAMES
                .iter()
                .filter(|(capability, _)| self.contains(*capability))
                .map(|(_, name)| name),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldKind {
    Text,
    Url,
    /// The id of a connected account with the field's `provider`.
    Account,
    /// One of the options returned by the source type's options function.
    Select,
    /// On or off, stored as a JSON boolean. Missing means off, so it's never
    /// required.
    Checkbox,
}

/// A setting specific to a source type.
#[derive(Debug, Clone, Serialize)]
pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub kind: FieldKind,
    pub required: bool,
    pub placeholder: Option<&'static str>,
    pub help: Option<&'static str>,
    /// For account fields, the account provider (e.g. `google`).
    pub provider: Option<&'static str>,
    /// Only shown, and only used, while another field has a value.
    pub shown_when: Option<ShownWhen>,
}

/// The value another field must have for a field to be shown.
#[derive(Debug, Clone, Serialize)]
pub struct ShownWhen {
    pub field: &'static str,
    pub value: &'static str,
}

/// A choice for a select field.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FieldOption {
    pub value: String,
    pub label: String,
}

/// What sources can use while building and fetching.
#[derive(Clone)]
pub struct SourceContext {
    pub accounts: Arc<Accounts>,
    /// The source has a default due date counting from the requested time,
    /// so items should set `due_from`.
    /// Sources can skip work needed only for that otherwise.
    pub wants_due_from: bool,
    /// The server's time zone (`[server] timezone`), for reading local times
    /// a source prints without a usable zone.
    pub timezone: Tz,
}

type BuildFn = dyn Fn(&Value, &SourceContext) -> anyhow::Result<Arc<dyn Source>> + Send + Sync;

/// Lists the options of a select field (`field`) given the rest of a
/// possibly incomplete config.
pub type OptionsFn = dyn Fn(&'static str, Value, SourceContext) -> BoxFuture<'static, anyhow::Result<Vec<FieldOption>>>
    + Send
    + Sync;

/// A kind of source that can be configured.
#[derive(Clone)]
pub struct SourceType {
    pub id: String,
    pub name: String,
    /// Whether the type is offered in the settings UI.
    pub listed: bool,
    pub fields: Vec<Field>,
    /// A URL, or `symbol:<name>` for a Material Symbol, shown when choosing
    /// a type. Usually the same as its sources' icon.
    pub icon: Option<&'static str>,
    /// OAuth scopes needed from the accounts of each provider.
    pub scopes: Vec<(&'static str, &'static str)>,
    /// Labels counting from items' `due_from`, e.g. "Counted from request",
    /// for types that set it, offering it as a time default due dates count
    /// from.
    pub requested: Option<&'static str>,
    /// Whether items have a `created` time.
    pub has_created: bool,
    /// Whether sources only produce events, so default due dates have
    /// nothing to apply to.
    pub events_only: bool,
    /// Whether sources only produce jobs, so default due dates have nothing
    /// to apply to. Unlike `events_only`, it doesn't change how often they're
    /// polled.
    pub jobs_only: bool,
    pub capabilities: Capabilities,
    build: Arc<BuildFn>,
    options: Option<Arc<OptionsFn>>,
}

impl SourceType {
    pub fn new(
        id: &str,
        name: &str,
        fields: Vec<Field>,
        build: impl Fn(&Value, &SourceContext) -> anyhow::Result<Arc<dyn Source>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            id: id.to_string(),
            name: name.to_string(),
            listed: true,
            fields,
            icon: None,
            scopes: Vec::new(),
            requested: None,
            has_created: true,
            events_only: false,
            jobs_only: false,
            capabilities: Capabilities::default(),
            build: Arc::new(build),
            options: None,
        }
    }

    pub fn unlisted(mut self) -> Self {
        self.listed = false;
        self
    }

    pub fn with_icon(mut self, icon: &'static str) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Items set `due_from`. `label` offers counting from it, e.g. "Counted
    /// from request".
    pub fn with_requested(mut self, label: &'static str) -> Self {
        self.requested = Some(label);
        self
    }

    /// Items don't have a `created` time.
    pub fn without_created(mut self) -> Self {
        self.has_created = false;
        self
    }

    /// Sources only produce events, not items.
    pub fn events_only(mut self) -> Self {
        self.events_only = true;
        self
    }

    /// Sources only produce jobs, not items.
    pub fn jobs_only(mut self) -> Self {
        self.jobs_only = true;
        self
    }

    /// Sources can also do `capabilities`.
    pub fn with_capabilities(mut self, capabilities: Capabilities) -> Self {
        self.capabilities = self.capabilities | capabilities;
        self
    }

    /// The times default due dates can count from, with labels offering to
    /// count from them.
    pub fn due_from_choices(&self) -> Vec<(DueFrom, &'static str)> {
        let mut choices = Vec::new();
        if let Some(requested) = self.requested {
            choices.push((DueFrom::Requested, requested));
        }
        if self.has_created {
            choices.push((DueFrom::Created, "Counted from creation"));
        }
        choices.push((DueFrom::Modified, "Counted from last change"));
        choices
    }

    /// Declares an OAuth scope needed from `provider` accounts.
    pub fn with_scope(mut self, provider: &'static str, scope: &'static str) -> Self {
        self.scopes.push((provider, scope));
        self
    }

    /// Sets the function listing the options of select fields.
    pub fn with_options(
        mut self,
        options: impl Fn(
            &'static str,
            Value,
            SourceContext,
        ) -> BoxFuture<'static, anyhow::Result<Vec<FieldOption>>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.options = Some(Arc::new(options));
        self
    }

    /// The OAuth scopes needed from `provider` accounts.
    pub fn scopes_for<'a>(&'a self, provider: &'a str) -> impl Iterator<Item = &'static str> + 'a {
        self.scopes
            .iter()
            .filter(move |(p, _)| *p == provider)
            .map(|(_, scope)| *scope)
    }

    /// Lists the options of the select field `key`. None if there is no
    /// such field.
    pub async fn options(
        &self,
        key: &str,
        config: Value,
        context: SourceContext,
    ) -> Option<anyhow::Result<Vec<FieldOption>>> {
        let field = self
            .fields
            .iter()
            .find(|f| f.key == key && f.kind == FieldKind::Select)?;
        let options = self.options.as_ref()?;
        Some(options(field.key, config, context).await)
    }

    /// Checks required fields and builds the source from its config.
    pub fn build(
        &self,
        config: &Value,
        context: &SourceContext,
    ) -> anyhow::Result<Arc<dyn Source>> {
        for field in self
            .fields
            .iter()
            .filter(|f| f.required && f.kind != FieldKind::Checkbox)
        {
            let present = match config.get(field.key) {
                Some(Value::String(s)) => !s.trim().is_empty(),
                Some(Value::Null) | None => false,
                Some(_) => true,
            };
            if !present {
                bail!("{} is required", field.label);
            }
        }
        (self.build)(config, context)
    }
}

/// The source types available to this dashboard.
#[derive(Clone, Default)]
pub struct Registry {
    types: Vec<SourceType>,
}

impl Registry {
    pub fn builtin() -> Self {
        let mut registry = Self::default();
        registry.register(github::source_type());
        registry.register(google_tasks::source_type());
        registry.register(google_calendar::source_type());
        registry.register(gmail::source_type());
        registry.register(google_drive::source_type());
        registry.register(phabricator::source_type());
        registry.register(bugzilla::source_type());
        registry.register(slack::source_type());
        registry.register(treeherder::source_type());
        registry.register(stub::source_type());
        registry
    }

    pub fn register(&mut self, source_type: SourceType) {
        self.types.retain(|t| t.id != source_type.id);
        self.types.push(source_type);
    }

    pub fn get(&self, id: &str) -> Option<&SourceType> {
        self.types.iter().find(|t| t.id == id)
    }

    pub fn listed(&self) -> impl Iterator<Item = &SourceType> {
        self.types.iter().filter(|t| t.listed)
    }

    /// Every OAuth scope that listed source types need from `provider`
    /// accounts, and for Google, looking up Drive files that items refer to.
    pub fn scopes_for(&self, provider: &str) -> Vec<&'static str> {
        let mut scopes: Vec<&'static str> =
            self.listed().flat_map(|t| t.scopes_for(provider)).collect();
        if provider == crate::accounts::GOOGLE {
            scopes.push(crate::drive::SCOPE);
        }
        scopes.sort_unstable();
        scopes.dedup();
        scopes
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn allows_https_api_urls_to_any_host() {
        assert!(check_api_url("https://bugzilla.example.com").is_ok());
        assert!(check_api_url("https://ghe.example.com:8443/api/v3").is_ok());
        assert!(check_api_url("https://203.0.113.5/api").is_ok());
    }

    #[test]
    fn allows_http_api_urls_only_to_this_machine() {
        for url in [
            "http://localhost",
            "http://localhost:8080/mcp",
            "http://LOCALHOST/",
            "http://127.0.0.1",
            "http://127.0.0.1:1234/api",
            "http://127.4.5.6/",
            "http://[::1]",
            "http://[::1]:9000/rest",
        ] {
            assert!(check_api_url(url).is_ok(), "{url} should be allowed");
        }
        for url in [
            "http://example.com",
            "http://localhost.example.com",
            "http://example.com/localhost",
            "http://127.0.0.1.example.com",
            "http://10.0.0.1",
            "http://[::2]",
        ] {
            let error = check_api_url(url).unwrap_err();
            assert!(error.contains("must be an https URL"), "{url}: {error}");
        }
    }

    #[test]
    fn refuses_other_api_urls() {
        for url in [
            "ftp://localhost/",
            "file:///tmp/api",
            "mailto:me@example.com",
            "data:text/plain,hi",
            "https:",
            "localhost:8080",
            "bugzilla.example.com",
            "",
            "not a url",
        ] {
            assert!(check_api_url(url).is_err(), "{url} should be refused");
        }
    }

    fn test_type() -> SourceType {
        SourceType::new(
            "t",
            "Test",
            vec![
                Field {
                    key: "query",
                    label: "Query",
                    kind: FieldKind::Text,
                    required: true,
                    placeholder: None,
                    help: None,
                    provider: None,
                    shown_when: None,
                },
                Field {
                    key: "token",
                    label: "Token",
                    kind: FieldKind::Text,
                    required: true,
                    placeholder: None,
                    help: None,
                    provider: None,
                    shown_when: None,
                },
            ],
            |_, _| Ok(Arc::new(stub::StubSource::new(Vec::new()))),
        )
    }

    fn context() -> SourceContext {
        let pool = sqlx::SqlitePool::connect_lazy("sqlite::memory:").unwrap();
        SourceContext {
            accounts: Arc::new(Accounts::new(pool, None, crate::events::channel())),
            wants_due_from: false,
            timezone: Tz::UTC,
        }
    }

    #[tokio::test]
    async fn build_checks_required_fields() {
        let t = test_type();
        let cx = context();
        let err = t
            .build(&json!({ "query": " ", "token": "x" }), &cx)
            .err()
            .unwrap();
        assert_eq!(err.to_string(), "Query is required");
        let err = t.build(&json!({ "query": "q" }), &cx).err().unwrap();
        assert_eq!(err.to_string(), "Token is required");
        assert!(t.build(&json!({ "query": "q", "token": "x" }), &cx).is_ok());
    }

    #[tokio::test]
    async fn checkboxes_are_never_required() {
        let mut t = test_type();
        t.fields.push(Field {
            key: "flag",
            label: "Flag",
            kind: FieldKind::Checkbox,
            required: true,
            placeholder: None,
            help: None,
            provider: None,
            shown_when: None,
        });
        let cx = context();
        assert!(t.build(&json!({ "query": "q", "token": "x" }), &cx).is_ok());
        assert!(
            t.build(&json!({ "query": "q", "token": "x", "flag": false }), &cx)
                .is_ok()
        );
        assert_eq!(json!(FieldKind::Checkbox), json!("checkbox"));
    }

    #[test]
    fn types_can_be_events_only() {
        assert!(!test_type().events_only);
        assert!(test_type().events_only().events_only);
    }

    #[test]
    fn types_can_be_jobs_only() {
        assert!(!test_type().jobs_only);
        assert!(test_type().jobs_only().jobs_only);
    }

    #[test]
    fn jobs_serialize_their_status_in_snake_case() {
        let job: SourceJob = serde_json::from_value(json!({
            "id": "j",
            "name": "J",
            "url": "https://example.com/j",
            "status": "in_progress",
            "started": "2026-01-05T08:00:00Z",
        }))
        .unwrap();
        assert_eq!(job.status, JobStatus::InProgress);
        assert_eq!(job.finished, None);
        assert_eq!(job.keep_finished, None);
        assert!(job.references.is_empty());
        let kept = SourceJob {
            keep_finished: Some(TimeDelta::days(1)),
            ..job
        };
        assert_eq!(json!(kept).get("keep_finished"), None);
        for status in [
            JobStatus::InProgress,
            JobStatus::Complete,
            JobStatus::Failed,
            JobStatus::Cancelled,
        ] {
            assert_eq!(json!(status), json!(status.as_str()));
            assert_eq!(JobStatus::parse(status.as_str()), Some(status));
        }
        assert_eq!(JobStatus::parse("running"), None);
    }

    #[test]
    fn event_times_serialize_with_all_day() {
        let event = |time| SourceEvent {
            id: "e".into(),
            title: "E".into(),
            url: "https://example.com/e".into(),
            link: None,
            color: None,
            ical_uid: None,
            conference_url: None,
            recurring: false,
            series_id: None,
            response: EventResponse::Unanswered,
            references: Vec::new(),
            links_text: None,
            attachments: Default::default(),
            time,
        };
        let start = DateTime::parse_from_rfc3339("2026-01-05T09:00:00+01:00")
            .unwrap()
            .to_utc();
        let timed = event(EventTime::Timed {
            start,
            end: start + chrono::Duration::hours(1),
        });
        let value = json!(timed);
        assert_eq!(value["all_day"], false);
        assert_eq!(value["start"], "2026-01-05T08:00:00Z");
        assert_eq!(value["end"], "2026-01-05T09:00:00Z");
        assert_eq!(value["response"], "unanswered");
        assert_eq!(serde_json::from_value::<SourceEvent>(value).unwrap(), timed);

        let day = |d| NaiveDate::from_ymd_opt(2026, 1, d).unwrap();
        let all_day = event(EventTime::AllDay {
            start: day(5),
            end: day(6),
        });
        let value = json!(all_day);
        assert_eq!(value["all_day"], true);
        assert_eq!(value["start"], "2026-01-05");
        assert_eq!(value["end"], "2026-01-06");
        assert_eq!(
            serde_json::from_value::<SourceEvent>(value).unwrap(),
            all_day
        );

        // `all_day` and `response` can be left out, e.g. in a stub's config.
        let parsed: SourceEvent = serde_json::from_value(json!({
            "id": "e",
            "title": "E",
            "url": "https://example.com/e",
            "start": "2026-01-05T08:00:00Z",
            "end": "2026-01-05T09:00:00Z",
        }))
        .unwrap();
        assert_eq!(parsed.response, EventResponse::None);
        assert!(matches!(parsed.time, EventTime::Timed { .. }));
    }

    #[tokio::test]
    async fn lists_select_options() {
        let mut t = test_type();
        t.fields.push(Field {
            key: "choice",
            label: "Choice",
            kind: FieldKind::Select,
            required: true,
            placeholder: None,
            help: None,
            provider: None,
            shown_when: None,
        });
        let t = t.with_options(|key, config, _| {
            Box::pin(async move {
                Ok(vec![FieldOption {
                    value: key.to_string(),
                    label: config["query"].as_str().unwrap_or_default().to_string(),
                }])
            })
        });
        let options = t
            .options("choice", json!({ "query": "q" }), context())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            options,
            [FieldOption {
                value: "choice".into(),
                label: "q".into()
            }]
        );
        assert!(t.options("query", json!({}), context()).await.is_none());
        assert!(t.options("missing", json!({}), context()).await.is_none());
    }

    #[test]
    fn collects_scopes_of_listed_types() {
        let mut registry = Registry::default();
        registry.register(
            test_type()
                .with_scope("google", "b")
                .with_scope("other", "x"),
        );
        registry.register(
            SourceType::new("u", "U", vec![], |_, _| bail!("unused"))
                .with_scope("google", "a")
                .with_scope("google", "b"),
        );
        registry.register(
            SourceType::new("hidden", "H", vec![], |_, _| bail!("unused"))
                .with_scope("google", "c")
                .unlisted(),
        );
        // Google accounts also look up Drive files.
        assert_eq!(
            registry.scopes_for("google"),
            ["a", "b", crate::drive::SCOPE]
        );
        assert_eq!(registry.scopes_for("other"), ["x"]);
    }

    #[test]
    fn capabilities_serialize_as_names() {
        assert_eq!(json!(Capabilities::default()), json!([]));
        assert_eq!(json!(Capabilities::EDIT_DUE), json!(["edit_due"]));
        assert_eq!(
            json!(Capabilities::EDIT_DUE | Capabilities::CREATE),
            json!(["edit_due", "create"])
        );
        let t = test_type().with_capabilities(Capabilities::EDIT_DUE);
        assert!(t.capabilities.contains(Capabilities::EDIT_DUE));
    }
}
