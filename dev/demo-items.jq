# Items for the demo's stub source, showing off the item row's features.
# Times are relative to now, so they read the same whenever it's run.
# Items like those real sources list have a `context` written as those
# sources write it, for the group summaries; the rest show the fallback.

def at(hours): (now | floor) + hours * 3600 | todate;
# The local date `hours` from now, for due dates.
def date_at(hours): (now | floor) + hours * 3600 | strflocaltime("%Y-%m-%d");
# A date to schedule an item for, `days` from today.
def on(days): date_at(days * 24);
def bug(id): {source: "bugzilla", id: "\(id)"};
def phab(id): {source: "phab", id: "D\(id)"};
# A stack of revisions, by the lowest of their PHIDs.
def phab_stack(phid): {source: "phab_stack", id: phid};
def github_issue(repo; number): {source: "github_issue", id: "\(repo)#\(number)"};
def github_pr(repo; number): {source: "github_pr", id: "\(repo)#\(number)"};
def web(url): {source: "web", id: url};
def drive(id): {source: "google_drive", id: id};
def slack(channel; ts): {source: "slack", id: "\(channel)/\(ts)"};
def slack_channel(id): {source: "slack_channel", id: id};
def gmail(id): {source: "gmail", id: id};
# A comment on a Drive file or a suggested edit to it.
def drive_thread(file; id): {source: "google_drive_thread", id: "\(file)/\(id)"};

[
  {
    id: "overdue-pr",
    kind: "review",
    title: "Fix the race between the scheduler and source restarts",
    url: "https://github.com/owner/repo/pull/12",
    icon: "symbol:merge",
    modified: at(-30),
    description: "owner/repo #12 · PR by alice",
    context: "The user is reviewing pull request owner/repo#12 \"Fix the race between the scheduler and source restarts\" by alice.",
    due: date_at(-50),
    # When alice last commented or pushed, so it can be snoozed until she
    # replies.
    author_active: at(-40),
    references: [github_pr("owner/repo"; 12), github_issue("owner/repo"; 3)]
  },
  {
    id: "issue",
    kind: "issue",
    title: "Scheduler sometimes polls a stopped source",
    url: "https://github.com/owner/repo/issues/3",
    icon: "symbol:error",
    modified: at(-72),
    description: "owner/repo #3 · Issue",
    context: "The user is involved in GitHub issue owner/repo#3 \"Scheduler sometimes polls a stopped source\", assigned to alice.",
    references: [github_issue("owner/repo"; 3)]
  },
  {
    id: "bug",
    kind: "issue",
    title: "Crash when opening a new window with a pinned tab",
    url: "https://bugzilla.mozilla.org/show_bug.cgi?id=263547",
    icon: "symbol:bug_report",
    modified: at(-5),
    description: "Bug 263547 · Firefox :: Tabbed Browser · NEW",
    context: "The user is assigned to work on bug 263547 \"Crash when opening a new window with a pinned tab\" (Firefox :: Tabbed Browser, NEW).",
    due: date_at(24 * 5),
    references: [bug(263547)]
  },
  {
    id: "merging-bug",
    kind: "issue",
    title: "Closed windows' tab groups aren't restored",
    url: "https://bugzilla.mozilla.org/show_bug.cgi?id=1989001",
    icon: "symbol:bug_report",
    modified: at(-4),
    description: "Bug 1989001 · Firefox :: Session Restore · ASSIGNED",
    context: "The user is assigned to work on bug 1989001 \"Closed windows' tab groups aren't restored\" (Firefox :: Session Restore, ASSIGNED).",
    references: [bug(1989001)]
  },
  {
    id: "revision",
    kind: "patch",
    title: "Don't restore pinned tabs into a closing window r=bob",
    url: "https://phabricator.services.mozilla.com/D4242",
    icon: "symbol:rate_review",
    modified: at(-2),
    description: "D4242 · by carol",
    context: "The user's revision D4242 \"Don't restore pinned tabs into a closing window\" has been accepted and is ready for them to land.",
    due: date_at(20),
    actions: [
      {
        id: "lando",
        label: "Open in Lando",
        icon: "symbol:flight_takeoff",
        url: "https://lando.moz.tools/D4242/"
      }
    ],
    references: [phab(4242), bug(263547)]
  },
  {
    id: "revision-in-review",
    kind: "patch",
    title: "Keep the tab strip's scroll position across restarts",
    url: "https://phabricator.services.mozilla.com/D5300",
    modified: at(-6),
    description: "D5300 · Needs Review",
    context: "The user's revision D5300 \"Keep the tab strip's scroll position across restarts\" is waiting for review.",
    references: [phab(5300), bug(1990001)]
  },
  {
    id: "revision-sent-back",
    kind: "patch",
    title: "Show a source's last error in its settings entry",
    url: "https://phabricator.services.mozilla.com/D5310",
    modified: at(-7),
    description: "D5310 · Needs Revision",
    context: "The user's revision D5310 \"Show a source's last error in its settings entry\" needs more work from them (status: Needs Revision).",
    references: [phab(5310), bug(1990002)]
  },
  # Two patches for different bugs, grouped as they're in one stack.
  {
    id: "stack-bottom",
    kind: "patch",
    title: "Move the tab hover preview into its own module",
    url: "https://phabricator.services.mozilla.com/D5320",
    modified: at(-9),
    description: "D5320 · Changes Planned",
    context: "The user's revision D5320 \"Move the tab hover preview into its own module\" needs more work from them (status: Changes Planned).",
    references: [phab(5320), bug(1990003), phab_stack("PHID-DREV-demo5320")]
  },
  {
    id: "stack-top",
    kind: "patch",
    title: "Show the tab's container in its hover preview",
    url: "https://phabricator.services.mozilla.com/D5321",
    modified: at(-8),
    description: "D5321 · Draft",
    context: "The user's revision D5321 \"Show the tab's container in its hover preview\" needs more work from them (status: Draft).",
    references: [phab(5321), bug(1990004), phab_stack("PHID-DREV-demo5320")]
  },
  {
    id: "task-links",
    kind: "task",
    title: "Follow up on the review comments",
    url: "https://tasks.google.com/task/task-links",
    modified: at(-26),
    description: "Notes: see https://phabricator.services.mozilla.com/D4242 and the doc at https://example.com/a/rather/long/path/to/a/document.",
    context: "The user has a task \"Follow up on the review comments\" in their list \"Work\": see https://phabricator.services.mozilla.com/D4242 and the doc at https://example.com/a/rather/long/path/to/a/document.",
    references: [phab(4242)]
  },
  {
    id: "slack-message",
    kind: "task",
    title: "@dave could you look over the rollout plan before Thursday?",
    url: "https://app.slack.com/messages/C0123ABCD/p1796000000123456",
    icon: "https://slack.com/favicon.ico",
    modified: at(-3),
    description: "#release-management · from erin",
    context: "The user saved a Slack message from erin in #release-management: \"@dave could you look over the rollout plan before Thursday?\"",
    references: [
      slack("C0123ABCD"; "1796000000.123456"),
      drive("1AbCdEfGhIjKlMnOpQrStUvWxYz"),
      web("https://wiki.mozilla.org/Release_Management/Release_Process")
    ],
    links_text: "@dave could you look over the rollout plan before Thursday? https://drive.google.com/open?id=1AbCdEfGhIjKlMnOpQrStUvWxYz It follows the usual release process (https://wiki.mozilla.org/Release_Management/Release_Process)."
  },
  {
    id: "email",
    kind: "task",
    title: "Re: Rollout plan for the new sync backend",
    url: "https://mail.google.com/mail/u/0/#all/18c2f3a4b5d6e7f8",
    icon: "https://www.gstatic.com/images/branding/product/1x/gmail_2020q4_48dp.png",
    modified: at(-6),
    description: "From frank · 3 messages · Grouped with the Slack message, as both link to the plan",
    context: "The user has to deal with an email thread \"Re: Rollout plan for the new sync backend\" from frank: Updated the plan with the staged rollout percentages, can you sign off on the syncstorage-rs change?",
    references: [
      gmail("18c2f3a4b5d6e7f8"),
      drive("1AbCdEfGhIjKlMnOpQrStUvWxYz"),
      github_pr("mozilla-services/syncstorage-rs"; 1234)
    ]
  },
  # Two comments grouped as they're on one file.
  {
    id: "1QwErTyUiOpAsDfGhJkLzXcVb/AAABcomment1",
    kind: "task",
    title: "Check the crash rate targets for Q2",
    url: "https://docs.google.com/document/d/1QwErTyUiOpAsDfGhJkLzXcVb/edit?disco=AAABcomment1",
    icon: "https://www.gstatic.com/images/branding/product/1x/drive_2020q4_48dp.png",
    modified: at(-11),
    description: "Stability roadmap 2027 · from grace",
    context: "The user was assigned a comment by grace in \"Stability roadmap 2027\": \"are these still the targets we agreed on?\"",
    references: [
      drive_thread("1QwErTyUiOpAsDfGhJkLzXcVb"; "AAABcomment1"),
      drive("1QwErTyUiOpAsDfGhJkLzXcVb")
    ],
    links_text: "@dave@example.com are these still the targets we agreed on?"
  },
  {
    id: "1QwErTyUiOpAsDfGhJkLzXcVb/AAABcomment2",
    kind: "task",
    title: "Add an owner for the shutdown hang work",
    url: "https://docs.google.com/document/d/1QwErTyUiOpAsDfGhJkLzXcVb/edit?disco=AAABcomment2",
    icon: "https://www.gstatic.com/images/branding/product/1x/drive_2020q4_48dp.png",
    modified: at(-13),
    description: "Stability roadmap 2027 · from heidi",
    context: "The user was assigned a comment by heidi in \"Stability roadmap 2027\": \"who's going to own this? The bug has nobody on it.\"",
    references: [
      drive_thread("1QwErTyUiOpAsDfGhJkLzXcVb"; "AAABcomment2"),
      drive("1QwErTyUiOpAsDfGhJkLzXcVb"),
      bug(1990005)
    ],
    links_text: "@dave@example.com who's going to own this? The bug has nobody on it. https://bugzilla.mozilla.org/show_bug.cgi?id=1990005"
  },
  {
    id: "1MnBvCxZlKjHgFdSaPoIuYtRe/suggest.demo1",
    kind: "review",
    title: "Replace: “every six weeks” with “every four weeks”",
    url: "https://docs.google.com/document/d/1MnBvCxZlKjHgFdSaPoIuYtRe/edit?disco=suggest.demo1",
    icon: "https://www.gstatic.com/images/branding/product/1x/drive_2020q4_48dp.png",
    modified: at(-15),
    description: "Release process notes · from erin",
    context: "The user has to review an edit erin suggested to \"Release process notes\": \"Replace: “every six weeks” with “every four weeks”\"",
    references: [
      drive_thread("1MnBvCxZlKjHgFdSaPoIuYtRe"; "suggest.demo1"),
      drive("1MnBvCxZlKjHgFdSaPoIuYtRe")
    ]
  },
  {
    id: "long-references",
    kind: "task",
    title: "References with long names are cut off",
    url: "https://tasks.google.com/task/long-references",
    modified: at(-7),
    description: "Hover over one to see its whole name",
    references: [
      github_issue("a-rather-long-organisation-name/an-even-longer-repository-name"; 98765),
      web("https://a-very-long-subdomain-name.of-an-internal-service.example.com/some/page"),
      bug(1)
    ]
  },
  {
    id: "many-references",
    kind: "task",
    title: "Many references open as a Links menu, which fits longer names",
    url: "https://tasks.google.com/task/many-references",
    modified: at(-9),
    references: [
      bug(1800000),
      phab(123456),
      github_pr("owner/repo"; 42),
      web("https://developer.mozilla.org/en-US/docs/Web/CSS/text-overflow"),
      web("https://this-host-name-is-far-too-long-to-show-in-full.of-an-internal-service.example.org/x"),
      web("https://github.com/orgs/example/projects/7/views/2"),
      slack_channel("C0456EFGH"),
      drive("1ZyXwVuTsRqPoNmLkJiHgFeDcBa"),
      github_issue("a-rather-long-organisation-name/an-even-longer-repository-name-that-goes-on-and-on-and-on"; 4)
    ],
    links_text: "The ellipsis rules are documented at https://developer.mozilla.org/en-US/docs/Web/CSS/text-overflow and the work is tracked on our team's sprint board, https://github.com/orgs/example/projects/7/views/2. Also https://this-host-name-is-far-too-long-to-show-in-full.of-an-internal-service.example.org/x"
  },
  {
    id: "task-bare",
    kind: "task",
    title: "Book travel",
    url: "https://tasks.google.com/task/task-bare",
    modified: at(-200),
    context: "The user has a task \"Book travel\"."
  },
  {
    id: "task-unnamed-reference",
    kind: "task",
    title: "Has a reference without a name or URL, which isn't shown",
    url: "https://tasks.google.com/task/task-unnamed-reference",
    modified: at(-8),
    due: date_at(24 * 30),
    references: [{source: "unknown", id: "x"}]
  },
  {
    id: "long",
    kind: "task",
    title: "An item with a very long title that keeps going well past the width of the row so that it has to be truncated with an ellipsis",
    url: "https://tasks.google.com/task/long",
    modified: at(-1),
    description: "And a long description too, which should wrap onto further lines rather than being cut off, so there's some text here to show how that looks next to the buttons.",
    due: date_at(3),
    references: [bug(1), bug(22), bug(333), bug(4444), bug(55555), bug(666666), phab(7), phab(88), github_issue("owner/repo"; 99)]
  },
  {
    id: "today",
    kind: "task",
    title: "Scheduled for today",
    url: "https://tasks.google.com/task/today",
    modified: at(-4),
    description: "Shown in the Today card",
    scheduled: on(0),
    due: date_at(24 * 3)
  },
  {
    id: "today-2",
    kind: "issue",
    title: "Also scheduled for today",
    url: "https://bugzilla.mozilla.org/show_bug.cgi?id=1900000",
    icon: "symbol:bug_report",
    modified: at(-48),
    references: [bug(1900000)]
  },
  {
    id: "tomorrow",
    kind: "task",
    title: "Scheduled for tomorrow",
    url: "https://tasks.google.com/task/tomorrow",
    modified: at(-10),
    scheduled: on(1)
  },
  {
    id: "scheduled-later",
    kind: "task",
    title: "Overdue, but scheduled for later",
    url: "https://tasks.google.com/task/scheduled-later",
    modified: at(-20),
    description: "Not in the Today card until the day it's scheduled for",
    scheduled: on(4),
    due: date_at(-30)
  },
  {
    id: "due-by-hand",
    kind: "task",
    title: "Due date set by hand",
    url: "https://tasks.google.com/task/due-by-hand",
    modified: at(-12),
    description: "Its source doesn't give it one"
  },
  {
    id: "snoozed",
    kind: "task",
    title: "Snoozed until next week",
    url: "https://tasks.google.com/task/snoozed",
    modified: at(-30),
    description: "Shown in the snoozed view"
  },
  {
    id: "snoozed-dated",
    kind: "task",
    title: "Snoozed forever with dates",
    url: "https://tasks.google.com/task/snoozed-dated",
    modified: at(-40),
    description: "Its dates show in the snoozed view, but can't be changed there",
    due: date_at(24 * 10),
    scheduled: on(8)
  }
]
