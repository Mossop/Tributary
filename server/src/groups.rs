//! Groups of items that share references, directly or through other items:
//! a bug, the patches naming it and a task linking to one of them. They're
//! mostly different views of the same thing, so they're shown together and
//! the user's state (snooze, due and scheduled overrides) is kept for the
//! group.
//!
//! Items are only grouped within a context, so a group and its state belong
//! to one context, and an item listed in two contexts is in a group in each.
//!
//! Groups are stored, with their members by context and URL, and reassigned by
//! [`regroup`] whenever the stored items change, keeping existing groups
//! where they can.
//!
//! A group's due date is the earliest of the one the user gave it (its
//! override, unless that's [`NO_DATE`]) and its members' that aren't marked
//! overridden; likewise its scheduled date. Setting an override marks every
//! member then in the group (see [`crate::db::set_due_override`]), so only
//! members joining later, or whose dates change, count alongside it. A due
//! date changing to the source's default isn't a change for this: a default
//! counted from a time that moves moves on its own, and is only a fallback.
//! Marks stay with members as they move between groups, and only exist while
//! their group has that override.

use std::collections::{BTreeSet, HashMap, HashSet};

use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use sqlx::{FromRow, SqliteConnection};
use tracing::info;

use crate::notifications::{self, Happened};
use crate::sources::ItemKind;
use crate::sources::references::Reference;

/// The due or scheduled override of a group the user said has no due or
/// scheduled date, even if its items have one.
/// Stored as 1970-01-01.
pub const NO_DATE: NaiveDate = NaiveDate::from_ymd_opt(1970, 1, 1).expect("a valid date");

/// The user's state for a group.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct GroupState {
    pub snoozed_until: Option<DateTime<Utc>>,
    pub snoozed_forever: bool,
    /// Snoozed until a patch's author replies: the latest time an item's
    /// author was active when it was snoozed (see [`regroup`]). The
    /// dashboard is only told whether there is one.
    #[serde(rename = "snoozed_until_reply", serialize_with = "is_some")]
    pub snoozed_reply: Option<DateTime<Utc>>,
    /// The due date the user gave the group, or [`NO_DATE`] for none.
    /// Not sent to the dashboard, which is sent the group's due date.
    #[serde(skip_serializing)]
    pub due_override: Option<NaiveDate>,
    /// The date the user scheduled the group for, or [`NO_DATE`] for none.
    /// Not sent to the dashboard, which is sent the group's scheduled date.
    #[serde(skip_serializing)]
    pub scheduled_override: Option<NaiveDate>,
    /// The title the user gave the group, shown instead of its lead's.
    pub title: Option<String>,
}

fn is_some<S: serde::Serializer>(
    time: &Option<DateTime<Utc>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_bool(time.is_some())
}

impl GroupState {
    pub fn is_snoozed(&self, now: DateTime<Utc>) -> bool {
        self.snoozed_forever
            || self.snoozed_reply.is_some()
            || self.snoozed_until.is_some_and(|until| until > now)
    }

    /// Clears any snooze.
    fn wake(&mut self) {
        self.snoozed_until = None;
        self.snoozed_forever = false;
        self.snoozed_reply = None;
    }

    /// The state of a group made by merging groups with `states`: the
    /// earliest due and scheduled overrides (no date only if none gave one),
    /// and the earliest end of a snooze, so it's only snoozed if all of them
    /// were. A snooze until a reply ends after forever, and the merged group
    /// is only snoozed until a reply if all of them were, from the latest
    /// time. It keeps the first title, though [`regroup`] only gives a new
    /// group the title of stored groups that no group of items kept.
    fn merge(states: &[&GroupState], now: DateTime<Utc>) -> GroupState {
        let snoozed = !states.is_empty() && states.iter().all(|s| s.is_snoozed(now));
        let snoozed_reply = if snoozed && states.iter().all(|s| s.snoozed_reply.is_some()) {
            // The latest, which none of the parts' items is later than, so
            // merging doesn't wake it.
            states.iter().filter_map(|s| s.snoozed_reply).max()
        } else {
            None
        };
        let snoozed_until = if snoozed && snoozed_reply.is_none() {
            states.iter().filter_map(|s| s.snoozed_until).min()
        } else {
            None
        };
        let earliest = |field: fn(&GroupState) -> Option<NaiveDate>| {
            let overrides = || states.iter().filter_map(|s| field(s));
            overrides()
                .filter(|&date| date != NO_DATE)
                .min()
                .or_else(|| overrides().next())
        };
        GroupState {
            snoozed_until,
            snoozed_forever: snoozed && snoozed_until.is_none() && snoozed_reply.is_none(),
            snoozed_reply,
            due_override: earliest(|s| s.due_override),
            scheduled_override: earliest(|s| s.scheduled_override),
            title: states.iter().find_map(|s| s.title.clone()),
        }
    }
}

/// Which kind of item leads a group, lowest first: tasks, then issues, then
/// patches, then reviews.
pub fn lead_rank(kind: ItemKind) -> usize {
    match kind {
        ItemKind::Task => 0,
        ItemKind::Issue => 1,
        ItemKind::Patch => 2,
        ItemKind::Review => 3,
    }
}

/// Groups items, given each one's reference keys, so items sharing a key,
/// directly or through other items, end up together. Returns the items'
/// indices, in groups ordered by their first item.
fn connect(keys: &[Vec<String>]) -> Vec<Vec<usize>> {
    let mut parent: Vec<usize> = (0..keys.len()).collect();
    fn find(parent: &mut [usize], mut index: usize) -> usize {
        while parent[index] != index {
            parent[index] = parent[parent[index]];
            index = parent[index];
        }
        index
    }
    let mut owner: HashMap<&str, usize> = HashMap::new();
    for (index, keys) in keys.iter().enumerate() {
        for key in keys {
            if let Some(&other) = owner.get(key.as_str()) {
                // The lower index is the root, so a group's root is its
                // first item.
                let (a, b) = (find(&mut parent, index), find(&mut parent, other));
                parent[a.max(b)] = a.min(b);
            } else {
                owner.insert(key, index);
            }
        }
    }
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut by_root: HashMap<usize, usize> = HashMap::new();
    for index in 0..keys.len() {
        let root = find(&mut parent, index);
        let group = *by_root.entry(root).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[group].push(index);
    }
    groups
}

/// What a group of items is assigned.
#[derive(Debug, PartialEq)]
enum Assigned {
    /// The stored group all its members that were in one were in.
    Kept(i64),
    /// A new group, with the merged state of the stored groups its members
    /// were in (if any).
    New(Vec<i64>),
}

/// Assigns groups of items (by URL) to stored groups, given which stored
/// group each URL was in.
///
/// A group of items whose members were all in the same stored group keeps
/// it. If that stored group split, the group of items with the most of
/// them (the first, on ties) keeps it and the others get new groups. Merges
/// of stored groups get new groups.
fn assign(groups: &[Vec<&str>], members: &HashMap<String, i64>) -> Vec<Assigned> {
    let previous: Vec<BTreeSet<i64>> = groups
        .iter()
        .map(|urls| {
            urls.iter()
                .filter_map(|url| members.get(*url))
                .copied()
                .collect()
        })
        .collect();
    // For each stored group, the group of items that keeps it.
    let mut keeper: HashMap<i64, usize> = HashMap::new();
    for (index, previous) in previous.iter().enumerate() {
        if let [id] = Vec::from_iter(previous)[..] {
            let kept = keeper.entry(*id).or_insert(index);
            if groups[index].len() > groups[*kept].len() {
                *kept = index;
            }
        }
    }
    previous
        .into_iter()
        .enumerate()
        .map(|(index, previous)| match Vec::from_iter(previous)[..] {
            [id] if keeper[&id] == index => Assigned::Kept(id),
            ref ids => Assigned::New(ids.to_vec()),
        })
        .collect()
}

/// What [`regroup`] needs of an item in a context.
#[derive(FromRow)]
struct ItemRow {
    context_id: String,
    url: String,
    refs: String,
    author_active: Option<i64>,
    source_id: String,
    item_id: String,
    notifies: bool,
}

#[derive(FromRow)]
struct StateRow {
    id: i64,
    snoozed_until: Option<i64>,
    snoozed_forever: bool,
    snoozed_reply: Option<i64>,
    due_override: Option<NaiveDate>,
    scheduled_override: Option<NaiveDate>,
    title: Option<String>,
}

impl From<StateRow> for GroupState {
    fn from(row: StateRow) -> Self {
        let time = |ms: i64| DateTime::from_timestamp_millis(ms).unwrap_or_default();
        GroupState {
            snoozed_until: row.snoozed_until.map(time),
            snoozed_forever: row.snoozed_forever,
            snoozed_reply: row.snoozed_reply.map(time),
            due_override: row.due_override,
            scheduled_override: row.scheduled_override,
            title: row.title,
        }
    }
}

/// Groups every stored item again, within each context (an item is in each of
/// its source's contexts), and stores the groups, keeping existing ones where they
/// can (see `assign`). Items are identified by URL, so the copies several
/// sources of a context yield are one item, while copies in two contexts
/// are two, in groups of their own. Groups left with no items are deleted
/// along with their state.
///
/// An item that has left one context for another (its source moved) takes
/// along the state of the group it was in, as if that group had merged into
/// its new one.
///
/// A new group takes the title the user gave a stored group only if no group
/// of items keeps that one: a part split off from a group, or moved to
/// another context while the rest stays, doesn't take a copy of it.
///
/// A group of items that a new item (one not in its context before, nor
/// moving from another) joins, alongside items that were there, isn't
/// snoozed, so the user sees that something arrived.
///
/// A group snoozed until a reply wakes once one of its items' authors was
/// active later than when it was snoozed, or once none of its items says
/// when its author was. Comparing with the time stored at snoozing rather
/// than the clock catches a reply made before the user snoozed that the
/// last fetch hadn't seen.
///
/// A group that wakes is logged to notify the user of if one of its items is
/// from a source that notifies, other than one kept quiet until its next
/// fetch, whose items aren't news. So is a new group made from one whose
/// snooze ran out before [`notifications::sweep`] saw it, as the new one has
/// no snooze to tell it by. (A group that's kept still has its own.) With
/// `quiet`, for a store that isn't to notify of anything, none are: what
/// woke them isn't news, even if another of their items is from a source
/// that's done being quiet.
pub async fn regroup(
    conn: &mut SqliteConnection,
    quiet: bool,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    let rows: Vec<ItemRow> = sqlx::query_as(
        "SELECT sc.context_id, i.url, i.refs, i.author_active, i.source_id, i.item_id,
                s.notify AND NOT s.notify_quiet AS notifies
         FROM items i
         JOIN sources s ON s.id = i.source_id
         JOIN source_contexts sc ON sc.source_id = i.source_id
         ORDER BY sc.context_id, i.url, i.source_id, i.item_id",
    )
    .fetch_all(&mut *conn)
    .await?;
    // Each item by context and URL. Every copy's references count, as keys
    // naming the context so items in different contexts never share one.
    let mut items: Vec<(&str, &str)> = Vec::new();
    let mut keys: Vec<Vec<String>> = Vec::new();
    // The latest any copy of each item says its author was active.
    let mut active: Vec<Option<i64>> = Vec::new();
    // A copy of each item (its source and id) from a source that notifies.
    let mut notifying: Vec<Option<(&str, &str)>> = Vec::new();
    for row in &rows {
        let context = row.context_id.as_str();
        if items.last() != Some(&(context, row.url.as_str())) {
            items.push((context, &row.url));
            keys.push(Vec::new());
            active.push(None);
            notifying.push(None);
        }
        let last = active.last_mut().expect("pushed above");
        *last = (*last).max(row.author_active);
        if row.notifies {
            *notifying.last_mut().expect("pushed above") = Some((&row.source_id, &row.item_id));
        }
        let references: Vec<Reference> = serde_json::from_str(&row.refs).unwrap_or_default();
        keys.last_mut()
            .expect("pushed above")
            .extend(references.iter().map(|r| format!("{context}\n{}", r.key())));
    }

    // Items grouped by hand are connected as if they shared a reference.
    sqlx::query(
        "DELETE FROM manual_links
         WHERE NOT EXISTS (
                   SELECT 1 FROM items i JOIN source_contexts sc ON sc.source_id = i.source_id
                   WHERE sc.context_id = manual_links.context_id AND i.url = manual_links.a)
            OR NOT EXISTS (
                   SELECT 1 FROM items i JOIN source_contexts sc ON sc.source_id = i.source_id
                   WHERE sc.context_id = manual_links.context_id AND i.url = manual_links.b)",
    )
    .execute(&mut *conn)
    .await?;
    let links: Vec<(String, String, String)> =
        sqlx::query_as("SELECT context_id, a, b FROM manual_links")
            .fetch_all(&mut *conn)
            .await?;
    let indexes: HashMap<(&str, &str), usize> = items
        .iter()
        .enumerate()
        .map(|(i, item)| (*item, i))
        .collect();
    for (context, a, b) in &links {
        let key = format!("{context}\nmanual:{a} {b}");
        for url in [a, b] {
            if let Some(&index) = indexes.get(&(context.as_str(), url.as_str())) {
                keys[index].push(key.clone());
            }
        }
    }

    // Items are sorted by context, so each context's groups are together.
    let groups: Vec<Vec<usize>> = connect(&keys);

    // Members' marks go with them to their new groups.
    let rows: Vec<(String, String, i64, bool, bool)> = sqlx::query_as(
        "SELECT context_id, url, group_id, due_overridden, scheduled_overridden
         FROM group_members
         ORDER BY context_id, url",
    )
    .fetch_all(&mut *conn)
    .await?;
    // Which context each stored group is in.
    let contexts: HashMap<i64, &str> = rows
        .iter()
        .map(|(context, _, id, _, _)| (*id, context.as_str()))
        .collect();
    let mut members: HashMap<(&str, &str), (i64, bool, bool)> = HashMap::new();
    // Members of items no longer in their context, by URL, which an item
    // newly in another context takes the group and marks of. If it left
    // several, the first context by id wins.
    let mut left: HashMap<&str, (i64, bool, bool)> = HashMap::new();
    for (context, url, id, due, scheduled) in &rows {
        let member = (*id, *due, *scheduled);
        if indexes.contains_key(&(context.as_str(), url.as_str())) {
            members.insert((context, url), member);
        } else {
            left.entry(url).or_insert(member);
        }
    }
    let member = |(context, url): (&str, &str)| {
        members
            .get(&(context, url))
            .or_else(|| left.get(url))
            .copied()
    };
    let states: HashMap<i64, GroupState> = sqlx::query_as::<_, StateRow>(
        "SELECT id, snoozed_until, snoozed_forever, snoozed_reply, due_override,
                scheduled_override, title
         FROM groups",
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|row| (row.id, row.into()))
    .collect();

    // Each group of items with what it's assigned, by context.
    let mut assignments: Vec<(&str, &Vec<usize>, Assigned)> = Vec::new();
    for context_groups in groups.chunk_by(|a, b| items[a[0]].0 == items[b[0]].0) {
        let context = items[context_groups[0][0]].0;
        let urls: Vec<Vec<&str>> = context_groups
            .iter()
            .map(|group| group.iter().map(|&index| items[index].1).collect())
            .collect();
        let previous: HashMap<String, i64> = context_groups
            .iter()
            .flatten()
            .filter_map(|&index| Some((items[index].1.to_string(), member(items[index])?.0)))
            .collect();
        for (group, assignment) in context_groups.iter().zip(assign(&urls, &previous)) {
            let assignment = match assignment {
                // Only a group in this context can be kept: another's state
                // is copied.
                Assigned::Kept(id) if contexts.get(&id) != Some(&context) => {
                    Assigned::New(vec![id])
                }
                assignment => assignment,
            };
            assignments.push((context, group, assignment));
        }
    }
    let kept: HashSet<i64> = assignments
        .iter()
        .filter_map(|(_, _, assignment)| match assignment {
            Assigned::Kept(id) => Some(*id),
            Assigned::New(_) => None,
        })
        .collect();

    let mut assigned: Vec<(&str, &str, i64, bool, bool)> = Vec::new();
    for (context, group, assignment) in assignments {
        // A new item joining items that were already there wakes their group.
        let new_item = group
            .iter()
            .map(|&index| items[index])
            .find(|&item| member(item).is_none())
            .map(|(_, url)| url)
            .filter(|_| group.iter().any(|&index| member(items[index]).is_some()));
        let latest_active = group
            .iter()
            .filter_map(|&index| active[index])
            .max()
            .and_then(DateTime::from_timestamp_millis);
        // The author replied since, or no item can say when they do.
        let replied = |state: &GroupState| {
            state
                .snoozed_reply
                .is_some_and(|at| latest_active.is_none_or(|latest| latest > at))
        };
        let (id, back) = match assignment {
            Assigned::Kept(id) => {
                let state = states.get(&id);
                let woken = if let Some(item) = new_item
                    && state.is_some_and(|state| state.is_snoozed(now))
                {
                    info!(group = id, item, "new item wakes its snoozed group");
                    true
                } else if state.is_some_and(replied) {
                    info!(group = id, latest = ?latest_active, "author's reply wakes its group");
                    true
                } else {
                    false
                };
                if woken {
                    sqlx::query(
                        "UPDATE groups
                         SET snoozed_until = NULL, snoozed_forever = 0, snoozed_reply = NULL
                         WHERE id = ?1",
                    )
                    .bind(id)
                    .execute(&mut *conn)
                    .await?;
                }
                (id, woken)
            }
            Assigned::New(from) => {
                let previous: Vec<&GroupState> =
                    from.iter().filter_map(|id| states.get(id)).collect();
                let mut state = GroupState::merge(&previous, now);
                // The title the user gave a group stays with the group of
                // items that keeps it, so a part split off from it doesn't
                // take a copy.
                state.title = from
                    .iter()
                    .filter(|id| !kept.contains(id))
                    .find_map(|id| states.get(id)?.title.clone());
                let ran_out = !state.is_snoozed(now)
                    && previous
                        .iter()
                        .any(|state| state.snoozed_until.is_some_and(|until| until <= now));
                let woken = new_item.is_some() && state.is_snoozed(now);
                let replied = !woken && replied(&state);
                if woken {
                    state.wake();
                } else if replied {
                    info!(from = ?from, item = items[group[0]].1, latest = ?latest_active,
                        "author's reply wakes the group made from snoozed groups");
                    state.wake();
                }
                let item = items[group[0]].1;
                if state.due_override.is_some() || state.scheduled_override.is_some() {
                    info!(from = ?from, item, due_override = ?state.due_override,
                        scheduled_override = ?state.scheduled_override,
                        "new group takes dates from the groups its items were in");
                }
                let ms = |time: Option<DateTime<Utc>>| time.map(|t| t.timestamp_millis());
                let id: i64 = sqlx::query_scalar(
                    "INSERT INTO groups
                         (snoozed_until, snoozed_forever, snoozed_reply, due_override,
                          scheduled_override, title)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6) RETURNING id",
                )
                .bind(ms(state.snoozed_until))
                .bind(state.snoozed_forever)
                .bind(ms(state.snoozed_reply))
                .bind(state.due_override)
                .bind(state.scheduled_override)
                .bind(state.title)
                .fetch_one(&mut *conn)
                .await?;
                if let Some(item) = new_item.filter(|_| woken) {
                    info!(group = id, from = ?from, item,
                        "new item wakes the snoozed groups its group was made from");
                }
                (id, woken || replied || ran_out)
            }
        };
        if back
            && !quiet
            && let Some((source_id, item_id)) = group.iter().find_map(|&index| notifying[index])
        {
            let happened = Happened::GroupBack {
                context,
                source_id,
                item_id,
            };
            notifications::log(conn, happened, now).await?;
        }
        assigned.extend(group.iter().map(|&index| {
            let (_, due, scheduled) = member(items[index]).unwrap_or_default();
            (context, items[index].1, id, due, scheduled)
        }));
    }

    sqlx::query("DELETE FROM group_members")
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "INSERT INTO group_members
             (context_id, url, group_id, due_overridden, scheduled_overridden)
         SELECT value ->> 0, value ->> 1, value ->> 2, value ->> 3, value ->> 4
         FROM json_each(?1)",
    )
    .bind(serde_json::to_string(&assigned).expect("members serialize"))
    .execute(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM groups WHERE id NOT IN (SELECT group_id FROM group_members)")
        .execute(&mut *conn)
        .await?;
    clear_unused_marks(conn).await
}

/// Clears the marks of members of groups without an override for that date,
/// which they only have while there is one.
async fn clear_unused_marks(conn: &mut SqliteConnection) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE group_members SET due_overridden = 0
         WHERE due_overridden
           AND group_id IN (SELECT id FROM groups WHERE due_override IS NULL)",
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE group_members SET scheduled_overridden = 0
         WHERE scheduled_overridden
           AND group_id IN (SELECT id FROM groups WHERE scheduled_override IS NULL)",
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Groups `other`'s items with `group`'s by hand, linking every item of one
/// to every item of the other, then regroups. The merged group is new, with
/// their state combined, except that it's scheduled as `group` was: an item
/// dragged onto another joins it where it is, today or not. It keeps
/// `group`'s title if it has one. Groups in different contexts can't be
/// joined (see [`context`]): nothing is linked.
pub async fn join(
    conn: &mut SqliteConnection,
    group: i64,
    other: i64,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    let (context, url, scheduled, title): (String, String, Option<NaiveDate>, Option<String>) =
        sqlx::query_as(
            "SELECT m.context_id, m.url, g.scheduled_override, g.title
             FROM group_members m JOIN groups g ON g.id = m.group_id
             WHERE m.group_id = ?1 LIMIT 1",
        )
        .bind(group)
        .fetch_one(&mut *conn)
        .await?;
    sqlx::query(
        "INSERT OR IGNORE INTO manual_links (context_id, a, b)
         SELECT x.context_id, MIN(x.url, y.url), MAX(x.url, y.url)
         FROM group_members x, group_members y
         WHERE x.group_id = ?1 AND y.group_id = ?2 AND x.context_id = y.context_id",
    )
    .bind(group)
    .bind(other)
    .execute(&mut *conn)
    .await?;
    regroup(conn, false, now).await?;
    sqlx::query(
        "UPDATE groups SET scheduled_override = ?3, title = COALESCE(?4, title)
         WHERE id = (SELECT group_id FROM group_members WHERE context_id = ?1 AND url = ?2)",
    )
    .bind(context)
    .bind(url)
    .bind(scheduled)
    .bind(title)
    .execute(&mut *conn)
    .await?;
    clear_unused_marks(conn).await
}

/// The context a group is in, or None if there is no such group or it has
/// no members.
pub async fn context(conn: &mut SqliteConnection, group: i64) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT context_id FROM group_members WHERE group_id = ?1 LIMIT 1")
        .bind(group)
        .fetch_optional(conn)
        .await
}

/// Removes the links grouping an item (by URL, in `context`) by hand, then
/// regroups. It stays in its group if it shares references with the rest.
pub async fn ungroup(
    conn: &mut SqliteConnection,
    context: &str,
    url: &str,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM manual_links WHERE context_id = ?1 AND (a = ?2 OR b = ?2)")
        .bind(context)
        .bind(url)
        .execute(&mut *conn)
        .await?;
    regroup(conn, false, now).await
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    fn time(day: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, day, 0, 0, 0).unwrap()
    }

    fn date(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 1, day).unwrap()
    }

    fn keys(items: &[&[&str]]) -> Vec<Vec<String>> {
        items
            .iter()
            .map(|keys| keys.iter().map(|k| k.to_string()).collect())
            .collect()
    }

    #[test]
    fn connects_items_sharing_references() {
        // 0 and 2 share a bug, 3 links to 2's patch, 1 is on its own.
        let groups = connect(&keys(&[
            &["task:a", "bug:1"],
            &["task:b"],
            &["patch:1", "bug:1"],
            &["task:c", "patch:1"],
        ]));
        assert_eq!(groups, [vec![0, 2, 3], vec![1]]);
    }

    #[test]
    fn connects_groups_through_a_later_item() {
        let groups = connect(&keys(&[&["a"], &["b"], &["c", "b", "a"]]));
        assert_eq!(groups, [vec![0, 1, 2]]);
    }

    fn members(pairs: &[(&str, i64)]) -> HashMap<String, i64> {
        pairs
            .iter()
            .map(|(url, id)| (url.to_string(), *id))
            .collect()
    }

    #[test]
    fn assigns_new_and_kept_groups() {
        let assigned = assign(
            &[vec!["a", "new"], vec!["b"], vec!["c"]],
            &members(&[("a", 1), ("b", 2)]),
        );
        assert_eq!(
            assigned,
            [Assigned::Kept(1), Assigned::Kept(2), Assigned::New(vec![])]
        );
    }

    #[test]
    fn merges_get_new_groups() {
        let assigned = assign(&[vec!["a", "b"]], &members(&[("a", 1), ("b", 2)]));
        assert_eq!(assigned, [Assigned::New(vec![1, 2])]);
    }

    #[test]
    fn the_larger_part_of_a_split_keeps_the_group() {
        let assigned = assign(
            &[vec!["a"], vec!["b", "c"]],
            &members(&[("a", 1), ("b", 1), ("c", 1)]),
        );
        assert_eq!(assigned, [Assigned::New(vec![1]), Assigned::Kept(1)]);
    }

    #[test]
    fn a_merge_alongside_a_split() {
        // Items from 1 and 2 merge; the rest of 2 keeps it.
        let assigned = assign(
            &[vec!["a", "b"], vec!["c"]],
            &members(&[("a", 1), ("b", 2), ("c", 2)]),
        );
        assert_eq!(assigned, [Assigned::New(vec![1, 2]), Assigned::Kept(2)]);
    }

    #[test]
    fn merges_state() {
        let now = time(10);
        let state =
            |until: Option<u32>, forever, due: Option<u32>, scheduled: Option<u32>| GroupState {
                snoozed_until: until.map(time),
                snoozed_forever: forever,
                snoozed_reply: None,
                due_override: due.map(date),
                scheduled_override: scheduled.map(date),
                title: None,
            };
        let merged = GroupState::merge(
            &[
                &state(Some(20), false, Some(15), None),
                &state(Some(12), false, None, Some(11)),
                &state(None, true, Some(13), Some(14)),
            ],
            now,
        );
        assert_eq!(merged, state(Some(12), false, Some(13), Some(11)));

        // Not snoozed (or no longer) is the earliest end of a snooze.
        for other in [
            state(None, false, None, None),
            state(Some(5), false, None, None),
        ] {
            assert_eq!(
                GroupState::merge(&[&state(None, true, None, None), &other], now),
                GroupState::default()
            );
        }
        assert_eq!(
            GroupState::merge(
                &[
                    &state(None, true, None, None),
                    &state(None, true, None, None)
                ],
                now
            ),
            state(None, true, None, None)
        );
        assert_eq!(GroupState::merge(&[], now), GroupState::default());

        // Snoozed until a reply only if all were, from the latest time.
        let reply = |at: u32| GroupState {
            snoozed_reply: Some(time(at)),
            ..GroupState::default()
        };
        assert_eq!(GroupState::merge(&[&reply(3), &reply(2)], now), reply(3));
        // Otherwise it counts as forever.
        assert_eq!(
            GroupState::merge(&[&reply(3), &state(Some(12), false, None, None)], now),
            state(Some(12), false, None, None)
        );
        assert_eq!(
            GroupState::merge(&[&reply(3), &state(None, true, None, None)], now),
            state(None, true, None, None)
        );
        for other in [
            state(None, false, None, None),
            state(Some(5), false, None, None),
        ] {
            assert_eq!(
                GroupState::merge(&[&reply(3), &other], now),
                GroupState::default()
            );
        }

        // No due date only wins over no override.
        let due = |due_override| GroupState {
            due_override,
            ..GroupState::default()
        };
        assert_eq!(
            GroupState::merge(&[&due(Some(NO_DATE)), &due(Some(date(15)))], now),
            due(Some(date(15)))
        );
        assert_eq!(
            GroupState::merge(&[&due(None), &due(Some(NO_DATE))], now),
            due(Some(NO_DATE))
        );
        // Likewise no scheduled date.
        let scheduled = |scheduled_override| GroupState {
            scheduled_override,
            ..GroupState::default()
        };
        assert_eq!(
            GroupState::merge(
                &[&scheduled(Some(NO_DATE)), &scheduled(Some(date(15)))],
                now
            ),
            scheduled(Some(date(15)))
        );
        assert_eq!(
            GroupState::merge(&[&scheduled(None), &scheduled(Some(NO_DATE))], now),
            scheduled(Some(NO_DATE))
        );

        // The first title is kept.
        let titled = |title: Option<&str>| GroupState {
            title: title.map(str::to_string),
            ..GroupState::default()
        };
        assert_eq!(
            GroupState::merge(
                &[&titled(None), &titled(Some("a")), &titled(Some("b"))],
                now
            ),
            titled(Some("a"))
        );
    }
}
