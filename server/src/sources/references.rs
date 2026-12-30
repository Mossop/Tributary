//! Reference identifiers, which the dashboard uses to group related items.
//!
//! An item's references name what it is about, including the item itself
//! (first, where the item can be referenced). Each is a `source` and an `id`
//! within it: a bug is `bugzilla` `<id>`, a Phabricator revision `phab`
//! `D<id>` and a GitHub issue `github_issue` or pull request `github_pr`
//! `<owner>/<repo>#<number>`, with the owner and repository lowercased as
//! GitHub ignores their case. An issue and a pull request share their
//! repository's numbers, and text names either as `owner/repo#N`, so the two
//! with the same id are the same thing (see [`Reference::key`]). `bugzilla`
//! refers to Mozilla's Bugzilla, and GitHub's references to github.com. A
//! Google Drive file (a Doc, Sheet, Slides etc.) is `google_drive` `<file
//! id>`, whatever form its link took. A Slack message is `slack`
//! `<channel>/<ts>` and a channel `slack_channel` `<channel>`, whichever
//! workspace's host their link has. A Gmail conversation is `gmail`
//! `<thread id>`, a Google task `google_task` `<task id>`, a comment on a
//! Drive file or a suggested edit to it `google_drive_thread` `<file
//! id>/<comment or suggestion id>` and a Slack to-do that isn't a message
//! (e.g. a reminder) `slack_todo` `<to-do id>`; links to those aren't
//! recognised, so they only refer to the items themselves. A stack of
//! Phabricator revisions is `phab_stack` `<PHID of one of them>`, which only
//! groups them, as nothing links to a stack either. Any other web
//! link is `web` `<URL>`, without a fragment that's a place on the page (see
//! [`web`]), in the normal form of the URL parser browsers and the server's
//! HTTP client use, so that its host, as shown, as checked for shorteners and
//! as requested, is the one it really leads to. Links to link shorteners (`SHORTENERS`) are resolved after each
//! fetch (see
//! [`crate::short_links`]) and replaced with what they lead to;
//! `known_in_text` finds them as `short_link`s, kept only if they lead to a
//! known place.
//! Known references also have a human readable name and a URL. Drive files'
//! names and icons are looked up (see [`crate::drive`]), so describing them
//! starts with generic ones. Links with generic names may get labels from
//! the text they were found in (see [`crate::summaries`]).

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;
use reqwest::Url;
use serde::{Deserialize, Serialize};

// GitHub's Octicons (see `octicons/LICENSE`) in GitHub's neutral grey, since
// a reference doesn't know whether what it names is open or closed.
const GITHUB_ISSUE: &str = include_str!("octicons/issue-opened.svg");
const GITHUB_PR: &str = include_str!("octicons/git-pull-request.svg");
const GITHUB_NEUTRAL: &str = "#59636e";
const DRIVE: &str = "google_drive";
const FORMS_ICON: &str = "https://www.gstatic.com/images/branding/product/1x/forms_2020q4_48dp.png";
const WEB: &str = "web";
const SLACK: &str = "slack";
const SLACK_CHANNEL: &str = "slack_channel";
/// A link to a shortener found by `known_in_text`, which is kept only if it
/// leads to a known place. Never stored.
const SHORT_LINK: &str = "short_link";
/// Link shorteners' hosts, also matching their subdomains. `gle` is
/// Google's top level domain (`forms.gle`, `meet.gle`).
pub const SHORTENERS: [&str; 7] = [
    "bit.ly",
    "mzl.la",
    "goo.gl",
    "gle",
    "t.co",
    "tinyurl.com",
    "ow.ly",
];
/// Punctuation that ends a web link in text more likely belongs to the text.
const TRAILING: [char; 10] = ['.', ',', ';', ':', '!', '?', '\'', '"', '*', '`'];
/// Brackets, which end a web link in text only when it doesn't open them.
const BRACKETS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];

/// Something an item is about.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Reference {
    pub source: String,
    pub id: String,
}

/// A reference along with its name and URL, as the API sends it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Described {
    #[serde(flatten)]
    pub reference: Reference,
    pub name: Option<String>,
    pub url: Option<String>,
    /// The service's icon, as for items: a URL or `symbol:<name>`.
    pub icon: Option<String>,
    /// What the model says it is, from the text it was found in, for links
    /// to places it can't otherwise name (see [`crate::summaries`]).
    pub label: Option<String>,
}

impl Reference {
    fn new(source: &str, id: String) -> Self {
        Reference {
            source: source.to_string(),
            id,
        }
    }

    /// What identifies the thing it names: references with the same key are
    /// the same thing, for grouping items, jobs hiding them and not
    /// repeating one. A GitHub issue and a pull request with the same id are
    /// one, as only one of them can have that number.
    pub fn key(&self) -> String {
        let source = match self.source.as_str() {
            "github_issue" | "github_pr" => "github",
            source => source,
        };
        format!("{source}:{}", self.id)
    }

    /// A human readable name, e.g. "Bug 123".
    pub fn name(&self) -> Option<String> {
        match self.source.as_str() {
            "bugzilla" => Some(format!("Bug {}", self.id)),
            "phab" | "github_issue" | "github_pr" => Some(self.id.clone()),
            DRIVE => Some("Google Drive file".to_string()),
            SLACK => Some("Slack message".to_string()),
            SLACK_CHANNEL => Some("Slack channel".to_string()),
            WEB if self.is_published_form() => Some("Google Form".to_string()),
            WEB => Some(self.web_url()?.host_str()?.to_string()),
            _ => None,
        }
    }

    /// Whether it's a web link to a published Google Form, which is all a
    /// form's short link (`forms.gle`) leads to. Its id isn't the form's
    /// Drive file id, so it can't be looked up.
    fn is_published_form(&self) -> bool {
        self.source == WEB
            && self.web_url().is_some_and(|url| {
                url.host_str() == Some("docs.google.com") && url.path().starts_with("/forms/d/e/")
            })
    }

    /// A web link's id parsed (see [`parse_web`]).
    fn web_url(&self) -> Option<Url> {
        parse_web(&self.id)
    }

    /// Where to view what's referenced.
    pub fn url(&self) -> Option<String> {
        match self.source.as_str() {
            "bugzilla" => Some(format!(
                "https://bugzilla.mozilla.org/show_bug.cgi?id={}",
                self.id
            )),
            "phab" => Some(format!(
                "https://phabricator.services.mozilla.com/{}",
                self.id
            )),
            "github_issue" => {
                let (repo, number) = self.id.split_once('#')?;
                Some(format!("https://github.com/{repo}/issues/{number}"))
            }
            "github_pr" => {
                let (repo, number) = self.id.split_once('#')?;
                Some(format!("https://github.com/{repo}/pull/{number}"))
            }
            // Opens the file in whichever editor it needs.
            DRIVE => Some(format!("https://drive.google.com/open?id={}", self.id)),
            // The app's links work in any workspace.
            SLACK => {
                let (channel, ts) = self.id.split_once('/')?;
                Some(format!(
                    "https://app.slack.com/messages/{channel}/p{}",
                    ts.replace('.', "")
                ))
            }
            SLACK_CHANNEL => Some(format!("https://app.slack.com/archives/{}", self.id)),
            WEB => Some(self.id.clone()),
            _ => None,
        }
    }

    /// The icon of the service it's in, the same as its source type's, or
    /// for GitHub the Octicon for an issue or pull request. A web link's is
    /// its site's `/favicon.ico`, which the dashboard replaces with a generic
    /// icon if it fails to load.
    pub fn icon(&self) -> Option<String> {
        let icon = match self.source.as_str() {
            WEB if self.is_published_form() => FORMS_ICON,
            WEB => {
                let origin = self.web_url()?.origin().ascii_serialization();
                return Some(format!("{origin}/favicon.ico"));
            }
            "bugzilla" => super::bugzilla::ICON,
            "phab" => super::phabricator::ICON,
            "github_issue" => return Some(super::github::octicon(GITHUB_ISSUE, GITHUB_NEUTRAL)),
            "github_pr" => return Some(super::github::octicon(GITHUB_PR, GITHUB_NEUTRAL)),
            DRIVE => super::google_drive::ICON,
            SLACK | SLACK_CHANNEL => super::slack::ICON,
            _ => return None,
        };
        Some(icon.to_string())
    }

    pub fn describe(self) -> Described {
        Described {
            name: self.name(),
            url: self.url(),
            icon: self.icon(),
            label: None,
            reference: self,
        }
    }

    /// The link if it's to one of `shorteners` (as `SHORTENERS`), to be
    /// resolved.
    pub fn short_link(&self, shorteners: &[impl AsRef<str>]) -> Option<&str> {
        if self.source != WEB && self.source != SHORT_LINK {
            return None;
        }
        let url = self.web_url()?;
        is_shortened_url(&url, shorteners).then_some(self.id.as_str())
    }

    /// Replaces a link to a shortener with a reference to `target`, where it
    /// leads, if it's known. A web link to a shortener is otherwise kept, as
    /// a web link to `target` if there is one; a `short_link` is dropped.
    pub fn resolve(self, target: Option<&str>) -> Option<Reference> {
        match (self.source.as_str(), target) {
            (WEB, Some(target)) => Some(in_text(target).into_iter().next().unwrap_or(self)),
            (SHORT_LINK, Some(target)) => known_in_text(target).into_iter().next(),
            (SHORT_LINK, None) => None,
            _ => Some(self),
        }
    }

    /// The id of the Google Drive file it refers to, if it does.
    pub fn drive_file(&self) -> Option<&str> {
        (self.source == DRIVE).then_some(self.id.as_str())
    }
}

/// Any other web link, as found in text: HTML's character references (e.g.
/// `&amp;`) are decoded, the link ends at a `<`, `>` or `"` that was one,
/// and trailing punctuation that's more likely the text's than the link's
/// is dropped. A fragment that's a place on the page
/// (e.g. `#section-2`, `#L10`, a `#:~:text=` directive) is dropped, so links
/// to one page are one reference, but one that's the page in a web app, with
/// a `/` or starting with `!` (Gmail's `#inbox/<id>`, `#/projects/42`,
/// `#!/issue/7`), is kept. The rest is parsed (see [`parse_web`]) and the id
/// is its normal form, e.g. with the scheme and host lowercased, a default
/// port dropped and `/` for no path. `None` if it isn't an http(s) link with
/// a host.
pub fn web(link: &str) -> Option<Reference> {
    let link = decode_entities(link);
    // What ends a link in text ends it when it was escaped too, as in
    // HTML's `&lt;https://example.com&gt;`.
    let link = link.split(['<', '>', '"']).next().unwrap_or_default();
    let link = trim_trailing(link);
    let link = match link.split_once('#') {
        Some((page, fragment)) if !is_route(fragment) => trim_trailing(page),
        _ => link,
    };
    Some(Reference::new(WEB, parse_web(link)?.into()))
}

/// Whether a link's fragment is the page in a web app, e.g. Gmail's
/// `inbox/<id>` or `/projects/42`, rather than a place on the page. Text
/// fragment directives (`:~:text=`) are always places.
fn is_route(fragment: &str) -> bool {
    !fragment.contains(":~:") && (fragment.contains('/') || fragment.starts_with('!'))
}

static ENTITY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"&(#[0-9]+|#[xX][0-9a-fA-F]+|[a-zA-Z]+);").unwrap());

/// `text` with HTML's character references decoded, once (`&amp;amp;` is
/// `&amp;`).
pub(crate) fn decode_entities(text: &str) -> String {
    ENTITY
        .replace_all(text, |c: &regex::Captures| {
            let name = &c[1];
            let decoded = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ => match name.strip_prefix('#') {
                    Some(hex) if hex.starts_with(['x', 'X']) => u32::from_str_radix(&hex[1..], 16)
                        .ok()
                        .and_then(char::from_u32),
                    Some(decimal) => decimal.parse().ok().and_then(char::from_u32),
                    None => None,
                },
            };
            decoded.map_or_else(|| c[0].to_string(), String::from)
        })
        .into_owned()
}

/// `link` parsed as browsers and the server's HTTP client parse it, if it's
/// an http(s) link with a host, so that a web link's host is always the one
/// it would be requested from, however odd its spelling (e.g. `\` is `/`).
fn parse_web(link: &str) -> Option<Url> {
    // The parser takes e.g. `https:///x` as a link to the host `x`, but a
    // link written without a host is more likely a mistake.
    let (_, rest) = link.split_once("://")?;
    if rest.starts_with(['/', '\\']) {
        return None;
    }
    let url = Url::parse(link).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.host_str().is_some()).then_some(url)
}

/// A link found in text without the punctuation after it that's more likely
/// the text's than the link's.
fn trim_trailing(link: &str) -> &str {
    let mut link = link.trim_end_matches(TRAILING);
    // A closing bracket ends the link only when it doesn't open one, e.g.
    // Markdown's `[text](https://example.com)`.
    while let Some(rest) = BRACKETS
        .iter()
        .find_map(|&(open, close)| link.strip_suffix(close).filter(|rest| !rest.contains(open)))
    {
        link = rest.trim_end_matches(TRAILING);
    }
    link
}

/// Whether `host` (with any port) is one of `shorteners` or a subdomain of
/// one.
pub fn is_shortened(host: &str, shorteners: &[impl AsRef<str>]) -> bool {
    let host = host.rsplit_once(':').map_or(host, |(host, _)| host);
    shorteners.iter().any(|shortener| {
        let shortener = shortener.as_ref();
        host.eq_ignore_ascii_case(shortener)
            || host
                .len()
                .checked_sub(shortener.len() + 1)
                .is_some_and(|dot| {
                    host.as_bytes()[dot] == b'.' && host[dot + 1..].eq_ignore_ascii_case(shortener)
                })
    })
}

/// Whether `url`, parsed as it's requested, is an http(s) link to one of
/// `shorteners` or a subdomain of one.
pub fn is_shortened_url(url: &Url, shorteners: &[impl AsRef<str>]) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url
            .host_str()
            .is_some_and(|host| is_shortened(host, shorteners))
}

/// A Slack message in `channel`, by its `ts` (`<seconds>.<micros>`).
pub fn slack_message(channel: &str, ts: &str) -> Reference {
    Reference::new(SLACK, format!("{channel}/{ts}"))
}

/// A Slack channel (or DM), by its id.
pub fn slack_channel(channel: &str) -> Reference {
    Reference::new(SLACK_CHANNEL, channel.to_string())
}

/// A Gmail conversation, by its thread id.
pub fn gmail_thread(id: &str) -> Reference {
    Reference::new("gmail", id.to_string())
}

/// A Google task, by its id.
pub fn google_task(id: &str) -> Reference {
    Reference::new("google_task", id.to_string())
}

/// A Slack to-do that isn't a message, e.g. a reminder, by its id.
pub fn slack_todo(id: &str) -> Reference {
    Reference::new("slack_todo", id.to_string())
}

/// A comment on a Google Drive file or a suggested edit to it, by the file's
/// id and the thread's.
pub fn google_drive_thread(file: &str, thread: &str) -> Reference {
    Reference::new("google_drive_thread", format!("{file}/{thread}"))
}

/// A Google Drive file, by its id.
pub fn google_drive(id: &str) -> Reference {
    Reference::new(DRIVE, id.to_string())
}

pub fn bugzilla(id: impl std::fmt::Display) -> Reference {
    Reference::new("bugzilla", id.to_string())
}

/// A Phabricator revision, by its number without the `D`.
pub fn phab(id: impl std::fmt::Display) -> Reference {
    Reference::new("phab", format!("D{id}"))
}

/// A stack of Phabricator revisions, by the PHID of the revision chosen to
/// stand for it.
pub fn phab_stack(phid: &str) -> Reference {
    Reference::new("phab_stack", phid.to_string())
}

/// A GitHub issue in `owner/repo`, in any case.
pub fn github_issue(repo: &str, number: impl std::fmt::Display) -> Reference {
    Reference::new(
        "github_issue",
        format!("{}#{number}", repo.to_ascii_lowercase()),
    )
}

/// A GitHub pull request in `owner/repo`, in any case.
pub fn github_pr(repo: &str, number: impl std::fmt::Display) -> Reference {
    Reference::new(
        "github_pr",
        format!("{}#{number}", repo.to_ascii_lowercase()),
    )
}

// Ids are `[0-9]`, not `\d`, which matches any script's digits. The `&`
// before `id=` may be HTML's `&amp;`.
static BUGZILLA_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\bhttps?://(?:bugzilla\.mozilla\.org/(?:show_bug\.cgi\?(?:[^\s#]*[&;])?id=)?|bugzil\.la/)([0-9]+)\b",
    )
    .unwrap()
});
static PHAB_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bhttps?://phabricator\.services\.mozilla\.com/D([0-9]+)\b").unwrap()
});
static GITHUB_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bhttps?://github\.com/([\w.-]+/[\w.-]+)/(issues|pull)/([0-9]+)\b").unwrap()
});
/// A Google Drive file's links: an editor's
/// (`docs.google.com/document/d/<id>/edit`, also with `/u/<n>/` for another
/// signed in account), Drive's (`drive.google.com/file/d/<id>/view`) or
/// `drive.google.com/open?id=<id>`. The `?` before `id=` may be an `&` or,
/// in HTML, `&amp;`. File ids are long, unlike e.g. the `e` of published
/// documents' `/d/e/<id>`, which are different ids.
static DRIVE_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)\bhttps?://(?:docs\.google\.com/(?:document|spreadsheets|presentation|forms|drawings)/(?:u/[0-9]+/)?d/|drive\.google\.com/(?:(?:drive/)?(?:u/[0-9]+/)?file/d/|open\?(?:[^\s#"'<>]*[&;])?id=))([\w-]{20,})"#,
    )
    .unwrap()
});
/// A Slack message's link, `/archives/<channel>/p<ts without the dot>` (or
/// `/messages/...`, as `app.slack.com` has it) in any workspace, or a
/// channel's, without the message. Query parameters (a reply's `thread_ts`)
/// don't matter.
static SLACK_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\bhttps://(?:[\w-]+\.)*slack\.com/(?:archives|messages)/([A-Z0-9]+)(?:/p([0-9]{7,}))?\b",
    )
    .unwrap()
});
/// A channel in Slack's web client, `app.slack.com/client/<team>/<channel>`.
static SLACK_CLIENT_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bhttps://app\.slack\.com/client/[A-Z0-9]+/([A-Z0-9]+)\b").unwrap()
});
/// Any web link in text. Slack writes links as `<url|label>`, so `|` ends
/// one too.
static WEB_URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\b(https?://[^\s<>"'|]+)"#).unwrap());
/// GitHub's closing keywords followed by `#N`, `owner/repo#N` or an issue
/// URL.
static GITHUB_CLOSING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?):?\s+(?:([\w.-]+/[\w.-]+)?#([0-9]+)|https?://github\.com/([\w.-]+/[\w.-]+)/issues/([0-9]+))\b",
    )
    .unwrap()
});

/// Adds `reference` unless the same thing is already there (see
/// [`Reference::key`]). Of a GitHub issue and a pull request with the same
/// id, the pull request is kept, as that's what it must be.
pub fn push(references: &mut Vec<Reference>, reference: Reference) {
    let key = reference.key();
    match references.iter_mut().find(|r| r.key() == key) {
        Some(found) if reference.source == "github_pr" => *found = reference,
        Some(_) => {}
        None => references.push(reference),
    }
}

/// References found as links in free text, e.g. a task's notes: links to
/// known places, and any other web link.
pub fn in_text(text: &str) -> Vec<Reference> {
    links(text, true)
}

/// Only links to known places in free text, e.g. an email's, where other
/// web links would be too many, and links to shorteners as `short_link`s,
/// which are resolved and kept only if they lead to known places.
pub fn known_in_text(text: &str) -> Vec<Reference> {
    links(text, false)
}

/// Whether `text` is only links that `in_text` makes references of (and
/// whitespace or punctuation around them), so showing it would only repeat
/// them.
pub fn only_links(text: &str) -> bool {
    let mut rest = String::new();
    let mut last = 0;
    for c in WEB_URL.captures_iter(text) {
        let link = c.get(1).unwrap();
        if web(link.as_str()).is_some() {
            rest.push_str(&text[last..link.start()]);
            last = link.end();
        }
    }
    rest.push_str(&text[last..]);
    rest.chars()
        .all(|c| c.is_whitespace() || c.is_ascii_punctuation())
}

/// The links in `text` that `in_text` makes references of, each as it's
/// written there (without trailing punctuation, but with any fragment and
/// HTML escapes) after where it starts in `text`, in bytes, and before its
/// reference, in the order they appear. A reference written several times is
/// there each time.
pub(crate) fn written_links(text: &str) -> Vec<(usize, String, Reference)> {
    let web_links: Vec<Range<usize>> = WEB_URL
        .captures_iter(text)
        .map(|c| c.get(1).unwrap().range())
        .collect();
    found_links(text, true)
        .into_iter()
        .map(|(range, reference)| {
            // A known link's match may stop short of the whole link, e.g. at
            // a Drive file's id.
            let range = web_links
                .iter()
                .find(|link| link.start <= range.start && range.end <= link.end)
                .cloned()
                .unwrap_or(range);
            let start = range.start;
            (start, trim_trailing(&text[range]).to_string(), reference)
        })
        .collect()
}

/// Links to known places in `text`, and with `web_links` other web links.
fn links(text: &str, web_links: bool) -> Vec<Reference> {
    let mut references = Vec::new();
    for (_, reference) in found_links(text, web_links) {
        push(&mut references, reference);
    }
    references
}

/// Links to known places in `text`, and with `web_links` other web links,
/// with where they are in it, in order.
fn found_links(text: &str, web_links: bool) -> Vec<(Range<usize>, Reference)> {
    let mut found: Vec<(Range<usize>, Reference)> = Vec::new();
    for c in BUGZILLA_URL.captures_iter(text) {
        found.push((c.get(0).unwrap().range(), bugzilla(&c[1])));
    }
    for c in PHAB_URL.captures_iter(text) {
        found.push((c.get(0).unwrap().range(), phab(&c[1])));
    }
    for c in GITHUB_URL.captures_iter(text) {
        let reference = if c[2].eq_ignore_ascii_case("pull") {
            github_pr(&c[1], &c[3])
        } else {
            github_issue(&c[1], &c[3])
        };
        found.push((c.get(0).unwrap().range(), reference));
    }
    for c in DRIVE_URL.captures_iter(text) {
        found.push((c.get(0).unwrap().range(), google_drive(&c[1])));
    }
    for c in SLACK_URL.captures_iter(text) {
        let channel = c[1].to_ascii_uppercase();
        let reference = match c.get(2) {
            Some(digits) => {
                let (seconds, micros) = digits.as_str().split_at(digits.len() - 6);
                slack_message(&channel, &format!("{seconds}.{micros}"))
            }
            None => slack_channel(&channel),
        };
        found.push((c.get(0).unwrap().range(), reference));
    }
    for c in SLACK_CLIENT_URL.captures_iter(text) {
        let channel = c[1].to_ascii_uppercase();
        found.push((c.get(0).unwrap().range(), slack_channel(&channel)));
    }
    let known = found.len();
    for c in WEB_URL.captures_iter(text) {
        let link = c.get(1).unwrap();
        let overlaps = found[..known]
            .iter()
            .any(|(range, _)| range.start < link.end() && link.start() < range.end);
        let Some(mut reference) = web(link.as_str()).filter(|_| !overlaps) else {
            continue;
        };
        if !web_links {
            if reference.short_link(&SHORTENERS).is_none() {
                continue;
            }
            reference.source = SHORT_LINK.to_string();
        }
        found.push((link.range(), reference));
    }
    found.sort_by_key(|(range, _)| range.start);
    found
}

/// The GitHub issues a pull request in `repo` says it closes, e.g.
/// "Fixes #12".
pub fn github_closing(text: &str, repo: &str) -> Vec<Reference> {
    let mut references = Vec::new();
    for c in GITHUB_CLOSING.captures_iter(text) {
        let reference = match (c.get(1), c.get(2), c.get(3), c.get(4)) {
            (other, Some(number), _, _) => {
                github_issue(other.map_or(repo, |m| m.as_str()), number.as_str())
            }
            (_, _, Some(other), Some(number)) => github_issue(other.as_str(), number.as_str()),
            _ => continue,
        };
        push(&mut references, reference);
    }
    references
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_bugzilla_links() {
        assert_eq!(
            in_text(
                "See https://bugzilla.mozilla.org/show_bug.cgi?id=123 and \
                 http://bugzilla.mozilla.org/456, https://bugzil.la/789."
            ),
            [bugzilla(123), bugzilla(456), bugzilla(789)]
        );
        assert_eq!(
            in_text("https://bugzilla.mozilla.org/show_bug.cgi?format=default&id=5#c3"),
            [bugzilla(5)]
        );
        // As written in HTML.
        assert_eq!(
            in_text(
                "<a href=\"https://bugzilla.mozilla.org/show_bug.cgi?id=6&amp;foo=1\"> \
                 <a href=\"https://bugzilla.mozilla.org/show_bug.cgi?foo=1&amp;id=7\">"
            ),
            [bugzilla(6), bugzilla(7)]
        );
    }

    #[test]
    fn github_references_are_one_per_number() {
        // Owners and repositories in any case are the same.
        assert_eq!(
            in_text("https://github.com/Mozilla/Gecko-Dev/issues/5"),
            [github_issue("mozilla/gecko-dev", 5)]
        );
        assert_eq!(github_pr("Mozilla/Gecko-Dev", 5).id, "mozilla/gecko-dev#5");
        assert_eq!(
            github_closing("Fixes Other/Repo#3, fixes #4", "Owner/Repo"),
            [github_issue("other/repo", 3), github_issue("owner/repo", 4)]
        );
        // An issue and a pull request with the same number are the same
        // thing, and it's a pull request.
        assert_eq!(github_issue("o/r", 5).key(), github_pr("O/R", 5).key());
        assert_ne!(github_issue("o/r", 5).key(), github_issue("o/r", 6).key());
        assert_ne!(phab(5).key(), bugzilla(5).key());
        assert_eq!(
            in_text("https://github.com/o/r/issues/5 https://github.com/o/r/pull/5"),
            [github_pr("o/r", 5)]
        );
        let mut references = vec![github_pr("o/r", 5)];
        push(&mut references, github_issue("o/r", 5));
        assert_eq!(references, [github_pr("o/r", 5)]);
        // Each is still shown as what it is.
        assert_eq!(
            github_issue("o/r", 5).url().as_deref(),
            Some("https://github.com/o/r/issues/5")
        );
    }

    #[test]
    fn finds_phabricator_and_github_links() {
        assert_eq!(
            in_text(
                "Patch: https://phabricator.services.mozilla.com/D42 for \
                 https://github.com/owner/repo/issues/7 (also https://github.com/o/r.js/pull/8)"
            ),
            [
                phab(42),
                github_issue("owner/repo", 7),
                github_pr("o/r.js", 8)
            ]
        );
    }

    #[test]
    fn finds_google_drive_links() {
        let doc = "1AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_xyz";
        let file = "0B1aBcDeFgHiJkLmNoPqRsTuV";
        let text = format!(
            "https://docs.google.com/document/d/{doc}/edit?disco=c1 \
             https://docs.google.com/spreadsheets/u/1/d/{file}/edit#gid=0 \
             https://docs.google.com/presentation/d/{doc}/edit \
             https://drive.google.com/file/d/{file}/view?usp=sharing \
             <a href=\"https://drive.google.com/open?usp=x&amp;id={doc}\">"
        );
        // A file is the same reference whatever its link.
        assert_eq!(in_text(&text), [google_drive(doc), google_drive(file)]);
        assert_eq!(
            in_text(&format!(
                "https://drive.google.com/drive/u/0/file/d/{file} https://drive.google.com/open?id={doc}"
            )),
            [google_drive(file), google_drive(doc)]
        );
        // Published documents' ids, folders and short ids aren't files', so
        // they're only web links.
        let others = [
            format!("https://docs.google.com/document/d/e/{doc}/pub"),
            format!("https://drive.google.com/drive/folders/{file}"),
            "https://docs.google.com/document/d/short/edit".to_string(),
        ];
        assert_eq!(
            in_text(&others.join(" ")),
            others.iter().map(|l| web_link(l)).collect::<Vec<_>>()
        );
    }

    #[test]
    fn ignores_lookalikes_and_repeats() {
        // Lookalikes are only web links.
        let lookalikes = [
            "https://bugzilla.example.com/123",
            "https://phabricator.example.com/D1",
            "https://github.com/owner/repo",
        ];
        assert_eq!(
            in_text(&format!("bug 123, {}", lookalikes.join(", "))),
            lookalikes.map(web_link)
        );
        assert_eq!(
            in_text("https://bugzil.la/1 https://bugzilla.mozilla.org/1"),
            [bugzilla(1)]
        );
    }

    fn web_link(link: &str) -> Reference {
        web(link).unwrap()
    }

    #[test]
    fn finds_other_web_links() {
        assert_eq!(
            in_text(
                "See https://Example.COM/a?b=1#top, (http://example.org/x), \
                 [docs](https://docs.rs/regex). and <https://slack.example/p|label> \
                 https://en.wikipedia.org/wiki/Rust_(programming_language)."
            ),
            [
                web_link("https://example.com/a?b=1"),
                web_link("http://example.org/x"),
                web_link("https://docs.rs/regex"),
                web_link("https://slack.example/p"),
                web_link("https://en.wikipedia.org/wiki/Rust_(programming_language)")
            ]
        );
        // Ignoring fragments that are places on the page, these are the
        // same link.
        assert_eq!(
            in_text(
                "https://example.com/a#one https://example.com/a#two \
                 https://example.com/a#L10-L20 https://example.com/a#comment-123 \
                 https://example.com/a# https://example.com/a#:~:text=a/b"
            ),
            [web_link("https://example.com/a")]
        );
        // But a fragment that's a web app's page is kept.
        for link in [
            "https://mail.google.com/mail/u/0/#inbox/18c2f3a4b5d6e7f8",
            "https://mail.google.com/mail/u/0/#all/18c2f3a4b5d6e7f8",
            "https://app.example.com/#/projects/42",
            "https://example.com/app#!/issue/7",
            "https://example.com/app#!issue",
            "https://app.element.io/#/room/!abc:example.org",
        ] {
            assert_eq!(web_link(link).id, link, "{link}");
            assert_eq!(web_link(&format!("{link}.")).id, link, "{link}");
        }
        assert_eq!(
            in_text(
                "https://mail.google.com/mail/u/0/#inbox/1 https://mail.google.com/mail/u/0/#inbox/2"
            )
            .len(),
            2
        );
        // Brackets and backticks around links aren't theirs.
        assert_eq!(
            in_text(
                "`https://example.com/x` [see https://example.com/x] {https://example.com/x} \
                 (https://app.example.com/#/x)"
            ),
            [
                web_link("https://example.com/x"),
                web_link("https://app.example.com/#/x")
            ]
        );
        // Unless they open them too.
        assert_eq!(
            web_link("https://example.com/a[1]").id,
            "https://example.com/a[1]"
        );
        assert_eq!(
            web_link("https://example.com/a{1}.").id,
            "https://example.com/a%7B1%7D"
        );
        // Known links are only themselves, in the order they appear.
        assert_eq!(
            in_text("https://example.com https://bugzil.la/1 https://github.com/o/r/pull/2/files"),
            [
                web_link("https://example.com"),
                bugzilla(1),
                github_pr("o/r", 2)
            ]
        );
        assert_eq!(web("https://"), None);
        assert_eq!(web("https:///path"), None);
    }

    #[test]
    fn non_ascii_digits_arent_ids() {
        // Fullwidth digits aren't a message's timestamp, so this is only the
        // channel's link.
        let text = "https://app.slack.com/archives/C1/p1234\u{ff15}\u{ff16}7";
        assert_eq!(in_text(text), [slack_channel("C1")]);
        assert_eq!(written_links(text).len(), 1);
        assert_eq!(
            in_text("https://bugzil.la/12\u{ff13}"),
            [web_link("https://bugzil.la/12\u{ff13}")]
        );
    }

    #[test]
    fn finds_slack_links() {
        let message = slack_message("C05LE37D2GN", "1796432124.463369");
        let reply = slack_message("C05LE37D2GN", "1796335835.375169");
        let channel = slack_channel("C05LE37D2GN");
        // Whichever workspace's host, or the app's; a reply's thread doesn't
        // matter.
        assert_eq!(
            in_text(
                "https://mozilla.slack.com/archives/C05LE37D2GN/p1796432124463369 \
                 https://app.slack.com/messages/C05LE37D2GN/p1796432124463369 \
                 https://mozilla.slack.com/archives/C05LE37D2GN/p1796335835375169?thread_ts=1796334605.795909&cid=C05LE37D2GN \
                 https://app.slack.com/client/E07DB2PSS3W/C05LE37D2GN \
                 https://mozilla.enterprise.slack.com/archives/C05LE37D2GN"
            ),
            [message.clone(), reply, channel.clone()]
        );
        assert_eq!(
            describe_all(message),
            (
                Some("Slack message".into()),
                Some("https://app.slack.com/messages/C05LE37D2GN/p1796432124463369".into()),
                Some(super::super::slack::ICON.into())
            )
        );
        assert_eq!(
            describe_all(channel),
            (
                Some("Slack channel".into()),
                Some("https://app.slack.com/archives/C05LE37D2GN".into()),
                Some(super::super::slack::ICON.into())
            )
        );
        // Other Slack links are only web links.
        assert_eq!(
            in_text("https://mozilla.slack.com/files/U1/F1"),
            [web_link("https://mozilla.slack.com/files/U1/F1")]
        );
    }

    /// A reference's name, URL and icon.
    fn describe_all(reference: Reference) -> (Option<String>, Option<String>, Option<String>) {
        let d = reference.describe();
        (d.name, d.url, d.icon)
    }

    #[test]
    fn gmail_and_tasks_only_refer_to_themselves() {
        assert_eq!(describe_all(gmail_thread("t1")), (None, None, None));
        assert_eq!(describe_all(google_task("t1")), (None, None, None));
        assert_eq!(describe_all(slack_todo("t1")), (None, None, None));
        assert_eq!(
            describe_all(google_drive_thread("f1", "c1")),
            (None, None, None)
        );
    }

    #[test]
    fn stacks_have_no_name_or_link() {
        assert_eq!(describe_all(phab_stack("PHID-DREV-1")), (None, None, None));
    }

    #[test]
    fn finds_links_as_written() {
        let doc = "1AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_xyz";
        let text = format!(
            "See <a href=\"https://Example.com/a?b=1&amp;c=2#top\">the plan</a>, \
             https://example.org/x. and <https://slack.example/p|label> \
             (https://docs.google.com/document/d/{doc}/edit?usp=sharing) \
             https://bugzil.la/1! https://example.org/x#again"
        );
        let at = |link: &str| text.find(link).unwrap();
        assert_eq!(
            written_links(&text),
            [
                (
                    at("https://Example.com"),
                    "https://Example.com/a?b=1&amp;c=2#top".to_string(),
                    web_link("https://example.com/a?b=1&c=2")
                ),
                (
                    at("https://example.org/x."),
                    "https://example.org/x".to_string(),
                    web_link("https://example.org/x")
                ),
                (
                    at("https://slack.example"),
                    "https://slack.example/p".to_string(),
                    web_link("https://slack.example/p")
                ),
                // A known link is written in full, not only as far as its
                // match.
                (
                    at("https://docs.google.com"),
                    format!("https://docs.google.com/document/d/{doc}/edit?usp=sharing"),
                    google_drive(doc)
                ),
                (
                    at("https://bugzil.la"),
                    "https://bugzil.la/1".to_string(),
                    bugzilla(1)
                ),
                // Each time it's written, where it's written.
                (
                    at("https://example.org/x#again"),
                    "https://example.org/x#again".to_string(),
                    web_link("https://example.org/x")
                ),
            ]
        );
    }

    #[test]
    fn spots_text_of_only_links() {
        assert!(only_links(
            "https://bugzil.la/1\n - https://example.com/a#b,\n(https://x.example)"
        ));
        assert!(only_links(""));
        assert!(!only_links("See https://bugzil.la/1"));
        assert!(!only_links("https://"));
    }

    #[test]
    fn finds_only_known_links() {
        assert_eq!(
            known_in_text("https://example.com https://bugzil.la/1 https://example.org/x"),
            [bugzilla(1)]
        );
        // Except links to shorteners, which might lead to known places.
        assert_eq!(
            known_in_text("https://example.com https://mzl.la/abc"),
            [Reference::new(SHORT_LINK, "https://mzl.la/abc".to_string())]
        );
    }

    #[test]
    fn spots_shorteners() {
        for host in [
            "bit.ly",
            "Bit.LY",
            "forms.gle",
            "maps.app.goo.gl",
            "t.co:443",
        ] {
            assert!(is_shortened(host, &SHORTENERS), "{host}");
        }
        for host in ["notbit.ly", "gle.example", "example.com", "bugzil.la"] {
            assert!(!is_shortened(host, &SHORTENERS), "{host}");
        }
        assert_eq!(
            web_link("https://bit.ly/x").short_link(&SHORTENERS),
            Some("https://bit.ly/x")
        );
        assert_eq!(
            web_link("https://example.com/x").short_link(&SHORTENERS),
            None
        );
        assert_eq!(bugzilla(1).short_link(&SHORTENERS), None);
    }

    #[test]
    fn hosts_are_where_links_lead() {
        // Each link, and the host it's requested from and whether that's a
        // shortener's, or None if it isn't a reference.
        let links = [
            // `\` is `/` in http(s) links.
            ("https://bit.ly\\@evil.example/x", Some(("bit.ly", true))),
            (
                "https://evil.example\\@bit.ly/x",
                Some(("evil.example", false)),
            ),
            (
                "https://evil.example#@bit.ly/x",
                Some(("evil.example", false)),
            ),
            // User info isn't the host.
            (
                "https://bit.ly@evil.example/x",
                Some(("evil.example", false)),
            ),
            ("https://evil.example@bit.ly/x", Some(("bit.ly", true))),
            (
                "https://bit.ly:443@evil.example/",
                Some(("evil.example", false)),
            ),
            (
                "https://bit.ly%2f@evil.example/",
                Some(("evil.example", false)),
            ),
            ("https://BIT.LY/x", Some(("bit.ly", true))),
            ("https://bit.ly:8443/x", Some(("bit.ly", true))),
            ("https://bit%2Ely/x", Some(("bit.ly", true))),
            // Tabs and newlines are dropped, wherever they are.
            ("https://bit.\tly/x", Some(("bit.ly", true))),
            ("https://bit.ly./x", Some(("bit.ly.", false))),
            (
                "https://bit.ly.evil.example/x",
                Some(("bit.ly.evil.example", false)),
            ),
            ("https://notbit.ly/x", Some(("notbit.ly", false))),
            (
                "https://b\u{fc}cher.example/",
                Some(("xn--bcher-kva.example", false)),
            ),
            ("https://[::1]/x", Some(("[::1]", false))),
            ("http://127.0.0.1:8080/x", Some(("127.0.0.1", false))),
            ("http://0x7f.1/x", Some(("127.0.0.1", false))),
            ("https:///x", None),
            ("https://\\bit.ly/x", None),
            ("https://", None),
            ("https://bit .ly/x", None),
            ("https://evil.example:99999/x", None),
            ("ftp://bit.ly/x", None),
            ("javascript://bit.ly/%0aalert(1)", None),
        ];
        for (link, expected) in links {
            let reference = web(link);
            let Some((host, shortened)) = expected else {
                assert_eq!(reference, None, "{link}");
                continue;
            };
            let reference = reference.unwrap_or_else(|| panic!("{link}"));
            let parsed = Url::parse(&reference.id).unwrap();
            assert_eq!(parsed.host_str(), Some(host), "{link}");
            assert_eq!(reference.name().as_deref(), Some(host), "{link}");
            assert_eq!(
                reference.short_link(&SHORTENERS).is_some(),
                shortened,
                "{link}"
            );
            let icon = reference.icon().unwrap();
            assert_eq!(Url::parse(&icon).unwrap().host_str(), Some(host), "{link}");
        }
    }

    #[test]
    fn web_links_have_one_spelling() {
        // The same place however it's written.
        for link in [
            "https://example.com",
            "HTTPS://Example.COM/",
            "https://example.com:443",
            "https://example.com/#top",
        ] {
            assert_eq!(web_link(link).id, "https://example.com/", "{link}");
        }
        assert_eq!(
            web_link("https://example.com/caf\u{e9}?q=\u{e9}").id,
            web_link("https://example.com/caf%C3%A9?q=%C3%A9").id
        );
        assert_eq!(
            web_link("http://example.com:8080/a?b=1&amp;c").id,
            "http://example.com:8080/a?b=1&c"
        );
        // Any of HTML's character references, decoded once.
        for link in [
            "https://example.com/a?b=1&#38;c",
            "https://example.com/a?b=1&#x26;c",
            "https://example.com/a?b=1&c",
        ] {
            assert_eq!(web_link(link).id, "https://example.com/a?b=1&c", "{link}");
        }
        assert_eq!(
            web_link("https://example.com/a?b=1&amp;amp;c").id,
            "https://example.com/a?b=1&amp;c"
        );
        assert_eq!(
            web_link("https://example.com/a&#35;section").id,
            "https://example.com/a"
        );
        for link in [
            "https://example.com/a&gt;",
            "https://example.com/a&gt;, and more",
            "https://example.com/a&quot;&gt;link&lt;/a&gt;",
        ] {
            assert_eq!(web_link(link).id, "https://example.com/a", "{link}");
        }
    }

    #[test]
    fn resolves_short_links() {
        let short = web_link("https://bit.ly/x");
        let candidate = Reference::new(SHORT_LINK, short.id.clone());
        let bug = Some("https://bugzilla.mozilla.org/show_bug.cgi?id=5");
        let page = Some("https://example.com/page#top");
        assert_eq!(short.clone().resolve(bug), Some(bugzilla(5)));
        assert_eq!(
            short.clone().resolve(page),
            Some(web_link("https://example.com/page"))
        );
        assert_eq!(short.clone().resolve(None), Some(short.clone()));
        assert_eq!(candidate.clone().resolve(bug), Some(bugzilla(5)));
        assert_eq!(candidate.clone().resolve(page), None);
        assert_eq!(candidate.resolve(None), None);
        assert_eq!(bugzilla(1).resolve(page), Some(bugzilla(1)));
        // A web app's page in the fragment is kept.
        let app = "https://mail.google.com/mail/u/0/#inbox/18c2f3a4b5d6e7f8";
        assert_eq!(short.resolve(Some(app)), Some(web_link(app)));
    }

    #[test]
    fn finds_closed_github_issues() {
        let text = "Fixes #12. closes other/repo#3, Resolved: https://github.com/a/b/issues/4\n\
                    fix #12 again; relates to #99";
        assert_eq!(
            github_closing(text, "owner/repo"),
            [
                github_issue("owner/repo", 12),
                github_issue("other/repo", 3),
                github_issue("a/b", 4)
            ]
        );
        for keyword in [
            "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved",
        ] {
            assert_eq!(
                github_closing(&format!("{keyword} #1"), "o/r"),
                [github_issue("o/r", 1)],
                "{keyword}"
            );
        }
        assert!(github_closing("See #5 and prefix #6", "o/r").is_empty());
    }

    #[test]
    fn describes_references() {
        let describe = |r: Reference| {
            let d = r.describe();
            (d.reference.id, d.name, d.url)
        };
        assert_eq!(
            bugzilla(1).describe().icon.as_deref(),
            Some(super::super::bugzilla::ICON)
        );
        assert_eq!(
            phab(1).icon().as_deref(),
            Some(super::super::phabricator::ICON)
        );
        assert_eq!(
            github_issue("o/r", 1).icon(),
            Some(super::super::github::octicon(GITHUB_ISSUE, GITHUB_NEUTRAL))
        );
        assert_eq!(
            github_pr("o/r", 1).icon(),
            Some(super::super::github::octicon(GITHUB_PR, GITHUB_NEUTRAL))
        );
        assert_eq!(Reference::new("other", "x".into()).icon(), None);
        assert_eq!(
            describe(bugzilla(263547)),
            (
                "263547".into(),
                Some("Bug 263547".into()),
                Some("https://bugzilla.mozilla.org/show_bug.cgi?id=263547".into())
            )
        );
        assert_eq!(
            describe(phab(42)),
            (
                "D42".into(),
                Some("D42".into()),
                Some("https://phabricator.services.mozilla.com/D42".into())
            )
        );
        assert_eq!(
            describe(github_issue("owner/repo", 7)),
            (
                "owner/repo#7".into(),
                Some("owner/repo#7".into()),
                Some("https://github.com/owner/repo/issues/7".into())
            )
        );
        assert_eq!(
            describe(github_pr("owner/repo", 8)),
            (
                "owner/repo#8".into(),
                Some("owner/repo#8".into()),
                Some("https://github.com/owner/repo/pull/8".into())
            )
        );
        // Until the file is looked up.
        assert_eq!(
            describe(google_drive("abc")),
            (
                "abc".into(),
                Some("Google Drive file".into()),
                Some("https://drive.google.com/open?id=abc".into())
            )
        );
        assert_eq!(
            google_drive("abc").icon().as_deref(),
            Some(crate::sources::google_drive::ICON)
        );
        assert_eq!(google_drive("abc").drive_file(), Some("abc"));
        assert_eq!(bugzilla(1).drive_file(), None);
        let link = web_link("https://user@Example.com:8443/a/b?c");
        assert_eq!(
            link.icon().as_deref(),
            Some("https://example.com:8443/favicon.ico")
        );
        assert_eq!(
            describe(link),
            (
                "https://user@example.com:8443/a/b?c".into(),
                Some("example.com".into()),
                Some("https://user@example.com:8443/a/b?c".into())
            )
        );
        // Published forms can't be looked up, but are named anyway.
        let form = "https://docs.google.com/forms/d/e/1FAIpQLSfAbC/viewform?usp=send_form";
        assert_eq!(web_link(form).icon().as_deref(), Some(FORMS_ICON));
        assert_eq!(describe(web_link(form)).1.as_deref(), Some("Google Form"));
        let other = "https://docs.google.com/forms/about";
        assert_eq!(
            describe(web_link(other)).1.as_deref(),
            Some("docs.google.com")
        );
        assert_eq!(
            describe(Reference::new("other", "x".into())),
            ("x".into(), None, None)
        );
    }
}
