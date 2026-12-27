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
//! A page without to-dos says `No to-dos found.`, or `No to-dos on this
//! page.` when more pages follow: pages can be short or empty and still have
//! a next page, given after the blocks as
//! ``More to-dos are available. Pass `cursor="..."` to fetch the next page.``
//!
//! Times are local times in the user's Slack time zone, labelled with its
//! abbreviation (e.g. `PST`), which doesn't reliably say which zone it is.
//! The due date and time are taken as printed, and the creation time is read
//! in the server's time zone (`[server] timezone`), ignoring the label.

use std::sync::LazyLock;

use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use regex::Regex;
use serde_json::Value;

/// One of the user's to-dos.
#[derive(Debug, Clone, PartialEq)]
pub struct Todo {
    /// Opaque, given back to `slack_update_todo`.
    pub id: String,
    /// In Slack's mrkdwn.
    pub title: String,
    pub completed: bool,
    pub due: Option<NaiveDate>,
    /// The time of day it's due, in the user's Slack time zone.
    pub due_time: Option<NaiveTime>,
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
/// `timezone`. Fails if any of it isn't understood: an empty list for output
/// that only looked empty would make every item of the source disappear.
pub fn parse_page(output: &str, timezone: Tz) -> Result<Page, String> {
    let json: Value =
        serde_json::from_str(output).map_err(|_| "the to-do list isn't JSON".to_string())?;
    let text = json["result"]
        .as_str()
        .ok_or("the to-do list has no result text")?;
    let starts: Vec<usize> = BLOCK_START.find_iter(text).map(|m| m.end()).collect();
    let todos = starts
        .iter()
        .enumerate()
        .map(|(i, &start)| {
            let end = starts.get(i + 1).map_or(text.len(), |&next| {
                // Back to the start of the next block's number.
                text[..next].rfind('\n').unwrap_or(next)
            });
            parse_todo(&text[start..end], timezone)
                .map_err(|e| format!("to-do {} didn't parse: {e}", i + 1))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if todos.is_empty()
        && !text.contains("No to-dos found")
        && !text.contains("No to-dos on this page")
    {
        return Err("the to-do list has no to-dos and doesn't say there are none".into());
    }
    Ok(Page {
        todos,
        cursor: cursor(text)?,
    })
}

/// The value of the line starting `label: `.
fn field<'a>(block: &'a str, label: &str) -> Option<&'a str> {
    block
        .lines()
        .find_map(|line| line.trim_start().strip_prefix(label)?.strip_prefix(':'))
        .map(str::trim)
}

/// The value of the line starting `label: `, or an error saying it's
/// missing.
fn required<'a>(block: &'a str, label: &str) -> Result<&'a str, String> {
    field(block, label).ok_or_else(|| format!("no {label}"))
}

/// Parses a block, which starts just after the title's opening `**`.
fn parse_todo(block: &str, timezone: Tz) -> Result<Todo, String> {
    let (title, rest) = block.split_once("\n   ID:").ok_or("no ID")?;
    let title = title
        .trim_end()
        .strip_suffix("**")
        .ok_or("the title doesn't end in **")?;
    let rest = format!("ID:{rest}");
    let id = required(&rest, "ID")?;
    if id.is_empty() {
        return Err("an empty ID".into());
    }
    let completed = required(&rest, "Status")? == "completed";
    let (due, due_time) = match required(&rest, "Due")? {
        "none set" => (None, None),
        due => (
            Some(parse_date(due).ok_or("the Due isn't a date")?),
            parse_time_of_day(due),
        ),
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
    Ok(Todo {
        id: id.to_string(),
        title: title.trim().to_string(),
        completed,
        due,
        due_time,
        source,
        created: parse_time(required(&rest, "Created")?, timezone)
            .ok_or("the Created isn't a time")?,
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

/// The time of day of a time like `2026-12-11 18:45:48 PST [OVERDUE]`, as
/// printed.
fn parse_time_of_day(value: &str) -> Option<NaiveTime> {
    let time = value.split_whitespace().nth(1)?;
    NaiveTime::parse_from_str(time, "%H:%M:%S").ok()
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

/// The line giving the cursor for the next page.
static CURSOR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"^More to-dos are available\. Pass `cursor="([^"`\s]+)"` to fetch the next page\.$"#,
    )
    .unwrap()
});

/// The cursor for the next page, if a line outside the to-do blocks gives
/// one, or an error if one mentions a cursor or next page in a way that
/// isn't understood.
fn cursor(text: &str) -> Result<Option<String>, String> {
    let (before, after) = outside_blocks(text);
    let mut cursor = None;
    for line in before.lines().chain(after.lines()).map(str::trim) {
        let lower = line.to_lowercase();
        if !lower.contains("cursor") && !lower.contains("next page") {
            continue;
        }
        let Some(c) = CURSOR.captures(line) else {
            return Err("the to-do list mentions a next page but no cursor".into());
        };
        cursor.get_or_insert_with(|| c[1].to_string());
    }
    Ok(cursor)
}

/// The text before the first to-do block and after the last one's indented
/// lines, as a title can run over several lines.
fn outside_blocks(text: &str) -> (&str, &str) {
    let Some(first) = BLOCK_START.find(text) else {
        return (text, "");
    };
    let blocks = &text[first.start()..];
    let end = blocks.rfind("\n   ").map_or(0, |i| {
        blocks[i + 1..]
            .find('\n')
            .map_or(blocks.len(), |j| i + 1 + j)
    });
    (&text[..first.start()], &blocks[end..])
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
        let page = parse_page(PAGE, Tz::UTC).unwrap();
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
                    due_time: None,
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
                    due_time: NaiveTime::from_hms_opt(9, 0, 0),
                    source: TodoSource::Other,
                    created: time("2026-12-11T16:07:34Z"),
                    link: None,
                },
                Todo {
                    id: "bWVzc2FnZTpDMDRI".into(),
                    title: "This is what I have..  For Ad Blocker: • Mock: <https://www.figma.com/design/Dfx?node-id=1&amp;t=v|figma.com/design/…>".into(),
                    completed: true,
                    due: None,
                    due_time: None,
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
                    due_time: None,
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
            r###"{"result":"## To-dos\n\nNo to-dos found.\n\nFilters applied: status=pending, sort_by=date_due, sort_direction=asc. Widening or removing these filters may return to-dos.\n"}"###,
            Tz::UTC,
        );
        assert_eq!(page, Ok(Page::default()));

        // Pages can be empty with more to come.
        let page = parse_page(
            r###"{"result":"## To-dos\n\nNo to-dos on this page.\n\nFilters applied: status=all, sort_by=date_due, sort_direction=asc. Widening or removing these filters may return to-dos.\n\nMore to-dos are available. Pass `cursor=\"dG9kb3M6YWJjZGVm=\"` to fetch the next page.\n"}"###,
            Tz::UTC,
        );
        assert_eq!(
            page,
            Ok(Page {
                todos: Vec::new(),
                cursor: Some("dG9kb3M6YWJjZGVm=".into()),
            })
        );
    }

    fn with_pagination(pagination: &str) -> Result<Page, String> {
        parse_page(
            &json_page(&format!(
                "## To-dos\n\n1 to-dos, sorted by due date, earliest first.\n\n1. **A**\n   ID: a\n   Status: pending\n   Due: none set\n   Source: manually created\n   Created: 2026-12-11 16:07:34 GMT\n\n{pagination}"
            )),
            Tz::UTC,
        )
    }

    #[test]
    fn reads_cursors() {
        let page = with_pagination(
            "More to-dos are available. Pass `cursor=\"abc=\"` to fetch the next page.\n",
        )
        .unwrap();
        assert_eq!(page.cursor.as_deref(), Some("abc="));
        assert_eq!(page.todos.len(), 1);
        assert_eq!(with_pagination("").unwrap().cursor, None);
    }

    #[test]
    fn fails_on_cursors_it_cant_read() {
        for pagination in [
            "More to-dos available. Use cursor `abc=`.",
            "More to-dos are available. Pass `cursor=\"\"` to fetch the next page.",
            "Fetch the next page with the token xyz.",
        ] {
            assert!(with_pagination(pagination).is_err(), "{pagination}");
        }
    }

    #[test]
    fn ignores_cursors_in_titles() {
        let page = parse_page(
            &json_page(
                "1. **Fix the cursor\nso it blinks**\n   ID: a\n   Status: pending\n   Due: none set\n   Source: manually created\n   Created: 2026-12-11 16:07:34 GMT\n",
            ),
            Tz::UTC,
        )
        .unwrap();
        assert_eq!(page.todos[0].title, "Fix the cursor\nso it blinks");
        assert_eq!(page.cursor, None);
    }

    fn json_page(text: &str) -> String {
        serde_json::json!({ "result": text }).to_string()
    }

    #[test]
    fn fails_on_output_it_doesnt_understand() {
        for output in [
            "<html>Bad gateway</html>".to_string(),
            r#"{"error":"something broke"}"#.to_string(),
            r#"{"result":["not text"]}"#.to_string(),
            // Neither to-dos nor saying there are none.
            json_page("## To-dos\n\nSomething else.\n"),
        ] {
            assert!(parse_page(&output, Tz::UTC).is_err(), "{output}");
        }
    }

    #[test]
    fn fails_on_to_dos_that_dont_parse() {
        let page = parse_page(
            &json_page(
                "1. **Fine**\n   ID: a\n   Status: pending\n   Due: none set\n   Created: 2026-12-11 16:07:34 GMT\n\n2. **Bad**\n   ID: b\n   Status: pending\n   Due: soon\n   Created: 2026-12-11 16:07:34 GMT\n",
            ),
            Tz::UTC,
        );
        assert_eq!(
            page,
            Err("to-do 2 didn't parse: the Due isn't a date".into())
        );
    }

    #[test]
    fn reads_local_times_whatever_their_label() {
        let page = parse_page(
            &json_page(
                "1. **A**\n   ID: a\n   Status: pending\n   Due: 2026-12-15 03:40:44 PST [OVERDUE]\n   Source: manually created\n   Created: 2026-12-14 17:30:00 PST\n\n2. **B**\n   ID: b\n   Status: pending\n   Due: 2026-12-16 23:59:00 CET\n   Source: manually created\n   Created: 2026-12-01 09:00:00 GMT\n",
            ),
            Tz::America__Los_Angeles,
        )
        .unwrap();
        let [a, b] = &page.todos[..] else {
            panic!("expected two to-dos, got {:?}", page.todos);
        };
        // Due dates and times are as printed.
        assert_eq!(a.due, Some(date("2026-12-15")));
        assert_eq!(a.due_time, NaiveTime::from_hms_opt(3, 40, 44));
        assert_eq!(b.due, Some(date("2026-12-16")));
        assert_eq!(b.due_time, NaiveTime::from_hms_opt(23, 59, 0));
        // Creation times are read in the server's time zone.
        assert_eq!(a.created, time("2026-12-15T01:30:00Z"));
        assert_eq!(b.created, time("2026-12-01T17:00:00Z"));
    }
}
