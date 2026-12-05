//! Reference identifiers, which the dashboard uses to group related items.
//!
//! An item's references name what it is about, including the item itself
//! (first, where the item can be referenced). Each is a `source` and an `id`
//! within it: a bug is `bugzilla` `<id>`, a Phabricator revision `phab`
//! `D<id>` and a GitHub issue `github_issue` or pull request `github_pr`
//! `<owner>/<repo>#<number>`. `bugzilla` refers to Mozilla's Bugzilla. A
//! Google Drive file (a Doc, Sheet, Slides etc.) is `google_drive` `<file
//! id>`, whatever form its link took.
//! Known references also have a human readable name and a URL. Drive files'
//! names and icons are looked up (see [`crate::drive`]), so describing them
//! starts with generic ones.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

// GitHub's Octicons (see `octicons/LICENSE`) in GitHub's neutral grey, since
// a reference doesn't know whether what it names is open or closed.
const GITHUB_ISSUE: &str = include_str!("octicons/issue-opened.svg");
const GITHUB_PR: &str = include_str!("octicons/git-pull-request.svg");
const GITHUB_NEUTRAL: &str = "#59636e";
const DRIVE: &str = "google_drive";
const DRIVE_ICON: &str = "https://www.gstatic.com/images/branding/product/1x/drive_2020q4_48dp.png";

/// Something an item is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
}

impl Reference {
    fn new(source: &str, id: String) -> Self {
        Reference {
            source: source.to_string(),
            id,
        }
    }

    /// A human readable name, e.g. "Bug 123".
    pub fn name(&self) -> Option<String> {
        match self.source.as_str() {
            "bugzilla" => Some(format!("Bug {}", self.id)),
            "phab" | "github_issue" | "github_pr" => Some(self.id.clone()),
            DRIVE => Some("Google Drive file".to_string()),
            _ => None,
        }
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
            _ => None,
        }
    }

    /// The icon of the service it's in, the same as its source type's, or
    /// for GitHub the Octicon for an issue or pull request.
    pub fn icon(&self) -> Option<String> {
        let icon = match self.source.as_str() {
            "bugzilla" => super::bugzilla::ICON,
            "phab" => super::phabricator::ICON,
            "github_issue" => return Some(super::github::octicon(GITHUB_ISSUE, GITHUB_NEUTRAL)),
            "github_pr" => return Some(super::github::octicon(GITHUB_PR, GITHUB_NEUTRAL)),
            DRIVE => DRIVE_ICON,
            _ => return None,
        };
        Some(icon.to_string())
    }

    pub fn describe(self) -> Described {
        Described {
            name: self.name(),
            url: self.url(),
            icon: self.icon(),
            reference: self,
        }
    }

    /// The id of the Google Drive file it refers to, if it does.
    pub fn drive_file(&self) -> Option<&str> {
        (self.source == DRIVE).then_some(self.id.as_str())
    }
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

/// A GitHub issue in `owner/repo`.
pub fn github_issue(repo: &str, number: impl std::fmt::Display) -> Reference {
    Reference::new("github_issue", format!("{repo}#{number}"))
}

/// A GitHub pull request in `owner/repo`.
pub fn github_pr(repo: &str, number: impl std::fmt::Display) -> Reference {
    Reference::new("github_pr", format!("{repo}#{number}"))
}

static BUGZILLA_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\bhttps?://(?:bugzilla\.mozilla\.org/(?:show_bug\.cgi\?(?:[^\s#]*&)?id=)?|bugzil\.la/)(\d+)\b",
    )
    .unwrap()
});
static PHAB_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bhttps?://phabricator\.services\.mozilla\.com/D(\d+)\b").unwrap()
});
static GITHUB_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bhttps?://github\.com/([\w.-]+/[\w.-]+)/(issues|pull)/(\d+)\b").unwrap()
});
/// A Google Drive file's links: an editor's
/// (`docs.google.com/document/d/<id>/edit`, also with `/u/<n>/` for another
/// signed in account), Drive's (`drive.google.com/file/d/<id>/view`) or
/// `drive.google.com/open?id=<id>`. The `?` before `id=` may be an `&` or,
/// in HTML, `&amp;`. File ids are long, unlike e.g. the `e` of published
/// documents' `/d/e/<id>`, which are different ids.
static DRIVE_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)\bhttps?://(?:docs\.google\.com/(?:document|spreadsheets|presentation|forms|drawings)/(?:u/\d+/)?d/|drive\.google\.com/(?:(?:drive/)?(?:u/\d+/)?file/d/|open\?(?:[^\s#"'<>]*[&;])?id=))([\w-]{20,})"#,
    )
    .unwrap()
});
/// GitHub's closing keywords followed by `#N`, `owner/repo#N` or an issue
/// URL.
static GITHUB_CLOSING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?):?\s+(?:([\w.-]+/[\w.-]+)?#(\d+)|https?://github\.com/([\w.-]+/[\w.-]+)/issues/(\d+))\b",
    )
    .unwrap()
});

/// Adds `reference` unless it's already there.
pub fn push(references: &mut Vec<Reference>, reference: Reference) {
    if !references.contains(&reference) {
        references.push(reference);
    }
}

/// References found as links in free text, e.g. a task's notes.
pub fn in_text(text: &str) -> Vec<Reference> {
    let mut found: Vec<(usize, Reference)> = Vec::new();
    for c in BUGZILLA_URL.captures_iter(text) {
        found.push((c.get(0).unwrap().start(), bugzilla(&c[1])));
    }
    for c in PHAB_URL.captures_iter(text) {
        found.push((c.get(0).unwrap().start(), phab(&c[1])));
    }
    for c in GITHUB_URL.captures_iter(text) {
        let reference = if c[2].eq_ignore_ascii_case("pull") {
            github_pr(&c[1], &c[3])
        } else {
            github_issue(&c[1], &c[3])
        };
        found.push((c.get(0).unwrap().start(), reference));
    }
    for c in DRIVE_URL.captures_iter(text) {
        found.push((c.get(0).unwrap().start(), google_drive(&c[1])));
    }
    found.sort_by_key(|(start, _)| *start);
    let mut references = Vec::new();
    for (_, reference) in found {
        push(&mut references, reference);
    }
    references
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
        // Published documents' ids, folders and short ids aren't files'.
        assert!(
            in_text(&format!(
                "https://docs.google.com/document/d/e/{doc}/pub \
                 https://drive.google.com/drive/folders/{file} \
                 https://docs.google.com/document/d/short/edit"
            ))
            .is_empty()
        );
    }

    #[test]
    fn ignores_lookalikes_and_repeats() {
        assert!(
            in_text(
                "bug 123, https://bugzilla.example.com/123, https://phabricator.example.com/D1, \
                 https://github.com/owner/repo"
            )
            .is_empty()
        );
        assert_eq!(
            in_text("https://bugzil.la/1 https://bugzilla.mozilla.org/1"),
            [bugzilla(1)]
        );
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
        assert_eq!(google_drive("abc").icon().as_deref(), Some(DRIVE_ICON));
        assert_eq!(google_drive("abc").drive_file(), Some("abc"));
        assert_eq!(bugzilla(1).drive_file(), None);
        assert_eq!(
            describe(Reference::new("other", "x".into())),
            ("x".into(), None, None)
        );
    }
}
