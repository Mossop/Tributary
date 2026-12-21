# Calendar events for the demo's two stub calendars, `work` and `team`, for
# the agenda. Today's are placed around now (some over, one happening now,
# some to come), tomorrow's at fixed local times. "Planning review" is in
# both calendars (the same `ical_uid` and start), so it's listed once, and
# "Vendor call" is declined, so it isn't listed. "Scheduler deep dive",
# happening now, and work's "Planning review" have references (their
# attachments and links); the Drive file isn't looked up, so it's named
# "Google Drive file". Their `links_text` is the description the links were
# found in, for link labels: one link described, one with nothing said
# about it, and one behind "click here". "Scheduler deep dive"'s video call
# is on Zoom.
# The standups (today's and tomorrow's occurrences, one series), the 1:1,
# "All hands" and team's "Office hours" are recurring. "Office hours"
# (today's and tomorrow's occurrences, one series) is hidden by dev/demo.sh,
# so it's listed in Snoozed instead. Some are unanswered
# or tentative (including "Team offsite", all day), to try accepting and
# declining; the stub keeps answers until the server restarts.

# Seconds the local time zone is ahead of UTC.
def offset: (now | localtime | mktime) - (now | gmtime | mktime);
# Local midnight today, as epoch seconds.
def midnight: ((now + offset) / 86400 | floor) * 86400 - offset;
# `hours` from now, rounded down to a quarter of an hour.
def from_now(hours): ((now + hours * 3600) / 900 | floor) * 900 | todate;
# `hours` into tomorrow, local time.
def tomorrow(hours): midnight + 86400 + hours * 3600 | todate;
# The local date `days` from today.
def day(days): midnight + days * 86400 + 43200 | strflocaltime("%Y-%m-%d");
def link(id): "https://calendar.google.com/calendar/event?eid=\(id)";
# Events with these ids have video calls: "Scheduler deep dive" a Zoom
# meeting, the others Meet.
def call(id):
  if id == "deep-dive" then "https://example.zoom.us/j/12345678901?pwd=demo"
  elif [id] | inside(["standup", "planning", "interview", "tomorrow-standup", "design",
                      "all-hands"])
  then "https://meet.google.com/\(id)" else null end;
def timed(id; title; from; to; color; response):
  {id: id, title: title, url: link(id), color: color, ical_uid: "\(id)@google.com",
   conference_url: call(id), response: response, all_day: false, start: from, end: to};
def all_day(id; title; days; color):
  {id: id, title: title, url: link(id), color: color, ical_uid: "\(id)@google.com",
   response: "none", all_day: true, start: day(days), end: day(days + 1)};

{
  work: [
    timed("standup"; "Team standup"; from_now(-3); from_now(-2.75); "#7986cb"; "accepted")
      + {recurring: true, series_id: "standup"},
    timed("one-on-one"; "1:1 with Alice"; from_now(-1.5); from_now(-1); "#33b679"; "accepted")
      + {recurring: true, series_id: "one-on-one"},
    timed("deep-dive"; "Scheduler deep dive"; from_now(-0.5); from_now(0.5); "#039be5"; "accepted")
      + {references: [
          {source: "google_drive", id: "1DemoSchedulerDesignDocument0000"},
          {source: "bugzilla", id: "1900001"},
          {source: "github_pr", id: "example/tributary#42"},
          {source: "web", id: "https://docs.rs/tokio/latest/tokio/time/"},
          {source: "web", id: "https://miro.com/app/board/uXjVDemoScheduler=/"}
        ],
        links_text: "<p>Walking through how the scheduler polls sources.</p><p>Background reading on <a href=\"https://docs.rs/tokio/latest/tokio/time/\">Tokio's timers</a>, which the polling loop uses. For the whiteboard we'll sketch on, <a href=\"https://miro.com/app/board/uXjVDemoScheduler=/\">click here</a>.</p>"},
    timed("planning"; "Planning review"; from_now(1); from_now(2); "#7986cb"; "accepted")
      + {references: [
          {source: "google_drive", id: "1DemoQuarterlyPlanningSheet00000"},
          {source: "web", id: "https://example.com/roadmap"}
        ],
        links_text: "<p>We'll go over the numbers in the <a href=\"https://drive.google.com/open?id=1DemoQuarterlyPlanningSheet00000\">quarterly planning sheet</a> and agree next quarter's priorities.</p><p>https://example.com/roadmap</p>"},
    timed("interview"; "Interview: frontend engineer"; from_now(1.5); from_now(2.5); "#e67c73"; "unanswered"),
    timed("vendor"; "Vendor call"; from_now(3); from_now(3.5); "#f6bf26"; "declined"),
    timed("retro"; "Sprint retro"; from_now(4); from_now(5); "#8e24aa"; "tentative"),
    timed("tomorrow-standup"; "Team standup"; tomorrow(9.5); tomorrow(9.75); "#7986cb"; "accepted")
      + {ical_uid: "standup@google.com", recurring: true, series_id: "standup"},
    timed("design"; "Design review: agenda"; tomorrow(11); tomorrow(12); "#039be5"; "unanswered"),
    timed("lunch"; "Lunch with Bob"; tomorrow(12.5); tomorrow(13.5); null; "none"),
    all_day("release"; "Release day"; 0; "#f4511e"),
    all_day("offsite"; "Team offsite"; 1; "#33b679") + {response: "unanswered"}
  ],
  team: [
    # The same occurrence as work's, which the user is an attendee of.
    timed("planning"; "Planning review"; from_now(1); from_now(2); "#e67c73"; "none"),
    timed("all-hands"; "All hands"; tomorrow(16); tomorrow(17); "#f6bf26"; "accepted")
      + {recurring: true, series_id: "all-hands"},
    all_day("holiday"; "Alice on holiday"; 0; "#e67c73"),
    timed("office-hours"; "Office hours"; from_now(2.5); from_now(3); "#33b679"; "none")
      + {recurring: true, series_id: "office-hours"},
    timed("office-hours-tomorrow"; "Office hours"; tomorrow(14); tomorrow(14.5); "#33b679"; "none")
      + {ical_uid: "office-hours@google.com", recurring: true, series_id: "office-hours"}
  ]
}
