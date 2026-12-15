//! Parses the text results of the Slack MCP server's `slack_list_todos`.
//!
//! The tool returns JSON whose `result` is markdown meant for an LLM, with a
//! numbered block of labelled lines per to-do:
//!
//! ```text
//! 1. **the title, in Slack's mrkdwn**
//!    ID: bWVzc2FnZTpD...
//!    Status: pending
//!    Due: 2026-12-11 18:45:48 GMT [OVERDUE]
//!    Source: saved message in channel C123 (message ts 1796939475.724679)
//!    Created: 2026-12-11 07:28:06 GMT
//!    Link: https://example.slack.com/archives/C123/p1796939475724679
//! ```
//!
//! `Due` is `none set` without a due date. Reminders the user created have
//! `Source: manually created` and no `Link`.
//!
//! Times are local times in the user's Slack time zone, labelled with its
//! abbreviation (e.g. `PST`), which doesn't reliably say which zone it is.
//! The due date is taken as printed, and the creation time is read in the
//! server's time zone (`[server] timezone`), ignoring the label.

use std::sync::LazyLock;

use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use regex::Regex;
use serde_json::Value;
use tracing::warn;

/// One of the user's to-dos.
#[derive(Debug, Clone, PartialEq)]
pub struct Todo {
    /// Opaque, given back to `slack_update_todo`.
    pub id: String,
    /// In Slack's mrkdwn.
    pub title: String,
    pub completed: bool,
    pub due: Option<NaiveDate>,
    pub source: TodoSource,
    pub created: DateTime<Utc>,
    pub link: Option<String>,
}

/// What a to-do came from.
#[derive(Debug, Clone, PartialEq)]
pub enum TodoSource {
    /// A message the user saved.
    Message { channel_id: String, ts: String },
    /// A Salesforce task.
    Salesforce,
    /// Anything else, e.g. a reminder the user created.
    Other,
}

/// One page of to-dos.
#[derive(Debug, Default, PartialEq)]
pub struct Page {
    pub todos: Vec<Todo>,
    /// For the next page, if there is one.
    pub cursor: Option<String>,
}

/// The start of each to-do's block: `1. **`.
static BLOCK_START: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\d+\. \*\*").unwrap());

static MESSAGE_SOURCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^saved message in channel (\S+) \(message ts ([0-9.]+)\)").unwrap()
});

/// Parses a page of the tool's output, reading its local times in
/// `timezone`.
pub fn parse_page(output: &str, timezone: Tz) -> Page {
    let text = serde_json::from_str::<Value>(output)
        .ok()
        .and_then(|json| json["result"].as_str().map(str::to_string))
        .unwrap_or_else(|| output.to_string());
    let starts: Vec<usize> = BLOCK_START.find_iter(&text).map(|m| m.end()).collect();
    let todos = starts
        .iter()
        .enumerate()
        .filter_map(|(i, &start)| {
            let end = starts.get(i + 1).map_or(text.len(), |&next| {
                // Back to the start of the next block's number.
                text[..next].rfind('\n').unwrap_or(next)
            });
            let block = &text[start..end];
            let todo = parse_todo(block, timezone);
            if todo.is_none() {
                warn!(block, "skipping a Slack to-do that didn't parse");
            }
            todo
        })
        .collect();
    Page {
        todos,
        cursor: cursor(&text),
    }
}

/// The value of the line starting `label: `.
fn field<'a>(block: &'a str, label: &str) -> Option<&'a str> {
    block
        .lines()
        .find_map(|line| line.trim_start().strip_prefix(label)?.strip_prefix(':'))
        .map(str::trim)
}

/// Parses a block, which starts just after the title's opening `**`.
fn parse_todo(block: &str, timezone: Tz) -> Option<Todo> {
    let (title, rest) = block.split_once("\n   ID:")?;
    let title = title.trim_end().strip_suffix("**")?;
    let rest = format!("ID:{rest}");
    let id = field(&rest, "ID").filter(|id| !id.is_empty())?;
    let completed = field(&rest, "Status")? == "completed";
    let due = match field(&rest, "Due")? {
        "none set" => None,
        due => Some(parse_date(due)?),
    };
    let source = match field(&rest, "Source").unwrap_or_default() {
        source if source.starts_with("Salesforce") => TodoSource::Salesforce,
        source => match MESSAGE_SOURCE.captures(source) {
            Some(c) => TodoSource::Message {
                channel_id: c[1].to_string(),
                ts: c[2].to_string(),
            },
            None => TodoSource::Other,
        },
    };
    Some(Todo {
        id: id.to_string(),
        title: title.trim().to_string(),
        completed,
        due,
        source,
        created: parse_time(field(&rest, "Created")?, timezone)?,
        link: field(&rest, "Link")
            .filter(|link| !link.is_empty())
            .map(str::to_string),
    })
}

/// The date of a time like `2026-12-11 18:45:48 PST [OVERDUE]`, as
/// printed.
fn parse_date(value: &str) -> Option<NaiveDate> {
    let date = value.split_whitespace().next()?;
    NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()
}

/// A time like `2026-12-11 18:45:48 PST`, read as a local time in
/// `timezone` whatever its label says.
fn parse_time(value: &str, timezone: Tz) -> Option<DateTime<Utc>> {
    let mut parts = value.split_whitespace();
    let local = format!("{} {}", parts.next()?, parts.next()?);
    let local = NaiveDateTime::parse_from_str(&local, "%Y-%m-%d %H:%M:%S").ok()?;
    // A time skipped when the clocks went forward is read as UTC.
    let time = timezone
        .from_local_datetime(&local)
        .earliest()
        .map_or_else(|| local.and_utc(), |time| time.to_utc());
    Some(time)
}

static CURSOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)cursor[^`"\n]*[`"]([^`"\s]+)[`"]"#).unwrap());

/// The cursor for the next page, quoted in backticks or double quotes after
/// the word "cursor" (the format hasn't been seen yet), on a line that isn't
/// part of a to-do.
fn cursor(text: &str) -> Option<String> {
    text.lines()
        .filter(|line| !line.starts_with(' ') && !BLOCK_START.is_match(line))
        .find_map(|line| CURSOR.captures(line).map(|c| c[1].to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real output, with a reminder and a Salesforce task added.
    const PAGE: &str = r###"{"result":"## To-dos\n\n4 to-dos, sorted by due date, earliest first.\nFilters applied: status=all, sort_by=date_due, sort_direction=asc.\n\n1. **<https://docs.google.com/document/d/1hkm|Firefox SDLC in the age of AI>**\n   ID: bWVzc2FnZTpEMDdR\n   Status: pending\n   Due: none set\n   Source: saved message in channel D07Q43DARLL (message ts 1795600764.183719)\n   Created: 2026-11-26 11:54:03 GMT\n   Link: https://mozilla.enterprise.slack.com/archives/D07Q43DARLL/p1795600764183719\n\n2. **This is a test reminder**\n   ID: cmVtaW5kZXI6\n   Status: snoozed\n   Due: 2026-12-10 09:00:00 GMT [OVERDUE]\n   Snoozed until: 2026-12-12 09:00:00 GMT\n   Source: manually created\n   Created: 2026-12-11 16:07:34 GMT\n\n3. **This is what I have..  For Ad Blocker: • Mock: <https://www.figma.com/design/Dfx?node-id=1&amp;t=v|figma.com/design/…>**\n   ID: bWVzc2FnZTpDMDRI\n   Status: completed\n   Due: none set\n   Completed: 2026-12-11 15:55:59 GMT\n   Source: saved message in channel C04H0GB4ETZ (message ts 1796939475.724679)\n   Created: 2026-12-11 07:28:06 GMT\n   Link: https://mozilla.slack.com/archives/C04H0GB4ETZ/p1796939475724679?thread_ts=1796927391.856219&cid=C04H0GB4ETZ\n\n4. **Call the customer**\n   ID: c2FsZXNmb3Jj\n   Status: pending\n   Due: none set\n   Source: Salesforce task\n   Created: 2026-12-01 10:00:00 GMT\n   Link: https://mozilla.slack.com/app_redirect?x=1\n\n"}"###;

    fn time(value: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(value).unwrap().to_utc()
    }

    fn date(value: &str) -> NaiveDate {
        value.parse().unwrap()
    }

    #[test]
    fn parses_to_dos() {
        let page = parse_page(PAGE, Tz::UTC);
        assert_eq!(page.cursor, None);
        assert_eq!(
            page.todos,
            [
                Todo {
                    id: "bWVzc2FnZTpEMDdR".into(),
                    title: "<https://docs.google.com/document/d/1hkm|Firefox SDLC in the age of AI>"
                        .into(),
                    completed: false,
                    due: None,
                    source: TodoSource::Message {
                        channel_id: "D07Q43DARLL".into(),
                        ts: "1795600764.183719".into(),
                    },
                    created: time("2026-11-26T11:54:03Z"),
                    link: Some(
                        "https://mozilla.enterprise.slack.com/archives/D07Q43DARLL/p1795600764183719"
                            .into()
                    ),
                },
                Todo {
                    id: "cmVtaW5kZXI6".into(),
                    title: "This is a test reminder".into(),
                    completed: false,
                    due: Some(date("2026-12-10")),
                    source: TodoSource::Other,
                    created: time("2026-12-11T16:07:34Z"),
                    link: None,
                },
                Todo {
                    id: "bWVzc2FnZTpDMDRI".into(),
                    title: "This is what I have..  For Ad Blocker: • Mock: <https://www.figma.com/design/Dfx?node-id=1&amp;t=v|figma.com/design/…>".into(),
                    completed: true,
                    due: None,
                    source: TodoSource::Message {
                        channel_id: "C04H0GB4ETZ".into(),
                        ts: "1796939475.724679".into(),
                    },
                    created: time("2026-12-11T07:28:06Z"),
                    link: Some("https://mozilla.slack.com/archives/C04H0GB4ETZ/p1796939475724679?thread_ts=1796927391.856219&cid=C04H0GB4ETZ".into()),
                },
                Todo {
                    id: "c2FsZXNmb3Jj".into(),
                    title: "Call the customer".into(),
                    completed: false,
                    due: None,
                    source: TodoSource::Salesforce,
                    created: time("2026-12-01T10:00:00Z"),
                    link: Some("https://mozilla.slack.com/app_redirect?x=1".into()),
                },
            ]
        );
    }

    #[test]
    fn parses_empty_pages() {
        let page = parse_page(
            r###"{"result":"## To-dos\n\nNo to-dos found.\n\nFilters applied: status=completed, sort_by=date_due, sort_direction=asc. Widening or removing these filters may return to-dos.\n"}"###,
            Tz::UTC,
        );
        assert_eq!(page, Page::default());
    }

    #[test]
    fn reads_cursors() {
        let page = |pagination: &str| {
            parse_page(
                &json_page(&format!(
                    "1. **A**\n   ID: a\n   Status: pending\n   Due: none set\n   Source: manually created\n   Created: 2026-12-11 16:07:34 GMT\n\n{pagination}"
                )),
                Tz::UTC,
            )
        };
        assert_eq!(
            page("More to-dos available. Use cursor `abc=` for the next page.")
                .cursor
                .as_deref(),
            Some("abc=")
        );
        assert_eq!(
            page("Pagination: more results. Use cursor: \"def==\"")
                .cursor
                .as_deref(),
            Some("def==")
        );
        assert_eq!(page("").todos.len(), 1);
    }

    fn json_page(text: &str) -> String {
        serde_json::json!({ "result": text }).to_string()
    }

    #[test]
    fn skips_to_dos_that_dont_parse() {
        let page = parse_page(
            &json_page(
                "1. **No id**\n   Status: pending\n\n2. **Fine**\n   ID: b\n   Status: pending\n   Due: soon\n",
            ),
            Tz::UTC,
        );
        assert_eq!(page.todos, []);
    }

    #[test]
    fn reads_local_times_whatever_their_label() {
        let page = parse_page(
            &json_page(
                "1. **A**\n   ID: a\n   Status: pending\n   Due: 2026-12-15 03:40:44 PST [OVERDUE]\n   Source: manually created\n   Created: 2026-12-14 17:30:00 PST\n\n2. **B**\n   ID: b\n   Status: pending\n   Due: 2026-12-16 23:59:00 CET\n   Source: manually created\n   Created: 2026-12-01 09:00:00 GMT\n",
            ),
            Tz::America__Los_Angeles,
        );
        let [a, b] = &page.todos[..] else {
            panic!("expected two to-dos, got {:?}", page.todos);
        };
        // Due dates are as printed.
        assert_eq!(a.due, Some(date("2026-12-15")));
        assert_eq!(b.due, Some(date("2026-12-16")));
        // Creation times are read in the server's time zone.
        assert_eq!(a.created, time("2026-12-15T01:30:00Z"));
        assert_eq!(b.created, time("2026-12-01T17:00:00Z"));
    }
}
