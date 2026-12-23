# Jobs for the demo's "Try" stub source, for the jobs drawer: try
# pushes, Phabricator reviews and landings, one merging to mozilla-central
# and one merged.
# Times are relative to now, so they read the same whenever it's run. The
# push in progress tests D4242 and bug 263547, and the review in progress
# is of D5300, which demo items also refer to, so their groups are hidden
# from the lists while they run. The failed review is of D5310, which is
# listed. The landing merging to mozilla-central is of D5280 for bug
# 1989001, which a demo item refers to, so its group is hidden until the
# job is hidden. The merged one is of D5270 for bug 1943210, which no demo
# item refers to; unlike a real one, which goes after a day, it stays until
# hidden, as do all finished jobs here. So the push that finished 30 hours
# ago is still listed.

def at(hours): (now | floor) + hours * 3600 | todate;
def bug(id): {source: "bugzilla", id: "\(id)"};
def phab(id): {source: "phab", id: "D\(id)"};
def review(id): "https://phabricator.services.mozilla.com/D\(id)";
def lando(id): "https://lando.moz.tools/D\(id)/";
def push(revision): "https://treeherder.mozilla.org/jobs?repo=firefox-dev&revision=\(revision)";

[
  {
    id: "running",
    name: "Bug 263547 - Don't restore pinned tabs into a closing window r=bob",
    url: push("3f2a9c1d8e7b6a5f4c3d2e1f0a9b8c7d6e5f4a3b"),
    icon: "symbol:experiment",
    status: "in_progress",
    started: at(-20 / 60),
    references: [phab(4242), bug(263547)]
  },
  {
    id: "failed",
    name: "Bug 1987654 - Debounce session store writes while restoring windows",
    url: push("a1b2c3d4e5f60718293a4b5c6d7e8f9012345678"),
    icon: "symbol:experiment",
    status: "failed",
    started: at(-2),
    finished: at(-1),
    references: [phab(5150), bug(1987654)]
  },
  {
    id: "complete",
    name: "Bug 1976543 - Remove the unused tab warming preference",
    url: push("0f1e2d3c4b5a69788796a5b4c3d2e1f0abcdef12"),
    icon: "symbol:experiment",
    status: "complete",
    started: at(-4),
    finished: at(-3),
    references: [bug(1976543)]
  },
  {
    id: "cancelled",
    name: "Bug 1965432 - Log why a source's fetch was skipped",
    url: push("9e8d7c6b5a4f3e2d1c0b9a8f7e6d5c4b3a291807"),
    icon: "symbol:experiment",
    status: "cancelled",
    started: at(-5.5),
    finished: at(-5),
    references: []
  },
  {
    id: "old",
    name: "Bug 1954321 - Update the pinned tab icon for dark themes",
    url: push("1234567890abcdef1234567890abcdef12345678"),
    icon: "symbol:experiment",
    status: "complete",
    started: at(-31),
    finished: at(-30),
    references: [bug(1954321)]
  },
  {
    id: "review-D5300",
    name: "Review: Keep the tab strip's scroll position across restarts",
    url: review(5300),
    icon: "symbol:visibility",
    status: "in_progress",
    started: at(-6),
    references: [phab(5300), bug(1990001)]
  },
  {
    id: "review-D5310",
    name: "Review: Show a source's last error in its settings entry",
    url: review(5310),
    icon: "symbol:visibility",
    status: "failed",
    started: at(-30),
    finished: at(-7),
    references: [phab(5310), bug(1990002)]
  },
  {
    id: "merge-52817",
    name: "Merging: Restore closed windows' tab groups",
    url: lando(5280),
    icon: "symbol:flight_land",
    status: "in_progress",
    started: at(-3),
    references: [phab(5280), bug(1989001)]
  },
  {
    id: "merge-52809",
    name: "Merging: Keep muted tabs muted after a restart",
    url: lando(5270),
    icon: "symbol:flight_land",
    status: "complete",
    started: at(-14),
    finished: at(-2),
    references: [phab(5270), bug(1943210)]
  }
]
