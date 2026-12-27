//! Groups of items that share references, directly or through other items:
//! a bug, the patches naming it and a task linking to one of them. They're
//! mostly different views of the same thing, so they're shown together and
//! share a title.
//!
//! Items are only grouped within a context, so a group and its title belong
//! to one context, and an item listed in two contexts is in a group in each.
//! Only a group of several items has a title: the user's name for an item on
//! its own is the item's.
//!
//! Groups are stored, with their members by context and URL, and reassigned by
//! [`regroup`] whenever the stored items change, keeping existing groups
//! where they can.
//!
//! Dates, snoozes and the user's names for items belong to items, not groups,
//! so contexts share them. A group's dates are the earliest of its items' (see
//! [`crate::db::list_groups`]), and it's snoozed while all of its items are.
//! When it stops being, all of their snoozes end (see `come_back`).

use std::collections::{BTreeSet, HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{FromRow, SqliteConnection};
use tracing::info;

use crate::notifications::{self, Happened};
use crate::sources::ItemKind;
use crate::sources::references::Reference;

/// The user's state for a group: its title, and its items' snoozes combined.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct GroupState {
    pub snoozed_until: Option<DateTime<Utc>>,
    pub snoozed_forever: bool,
    /// Snoozed until a patch's author replies: the latest time an item's
    /// author was active when they were snoozed (see [`regroup`]). The
    /// dashboard is only told whether there is one.
    #[serde(rename = "snoozed_until_reply", serialize_with = "is_some")]
    pub snoozed_reply: Option<DateTime<Utc>>,
    /// The title the user gave the group, shown instead of its summary or its
    /// lead's. Only one of several items has one.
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
    /// A new group, made from the stored groups its members were in (if
    /// any).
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

/// Finds the groups back from a snooze, given for each whether it was snoozed
/// and its items' URLs, and which items are still `snoozed`: those that were
/// and have an item that isn't. The rest of their items are taken out of
/// `snoozed` as well, so a group stays back once what brought it back is
/// finished. That can bring back a group in another context with one of them,
/// so this goes on until there are no more. A group that wasn't snoozed is
/// left alone, as some of its items can be from being snoozed in another
/// context, grouped with others.
fn come_back<'a>(
    groups: &[(bool, Vec<&'a str>)],
    snoozed: &mut HashSet<&'a str>,
) -> BTreeSet<usize> {
    let mut back = BTreeSet::new();
    loop {
        let found = back.len();
        for (index, (was_snoozed, urls)) in groups.iter().enumerate() {
            if *was_snoozed
                && !back.contains(&index)
                && urls.iter().any(|url| !snoozed.contains(url))
            {
                back.insert(index);
                for url in urls {
                    snoozed.remove(url);
                }
            }
        }
        if back.len() == found {
            return back;
        }
    }
}

/// Deletes the snoozes of all but the `snoozed` items.
async fn keep_snoozes(conn: &mut SqliteConnection, snoozed: &HashSet<&str>) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM item_snoozes WHERE url NOT IN (SELECT value FROM json_each(?1))")
        .bind(serde_json::to_string(snoozed).expect("urls serialize"))
        .execute(conn)
        .await?;
    Ok(())
}

/// Ends the snoozes of the items with the URLs `ended`, and those of the rest
/// of the items in each stored group that this brings back (see
/// `come_back`). Returns those groups.
pub(crate) async fn unsnooze(
    conn: &mut SqliteConnection,
    ended: &[String],
) -> sqlx::Result<Vec<i64>> {
    let members: Vec<(i64, String)> =
        sqlx::query_as("SELECT group_id, url FROM group_members ORDER BY group_id, url")
            .fetch_all(&mut *conn)
            .await?;
    let stored: Vec<String> = sqlx::query_scalar("SELECT url FROM item_snoozes")
        .fetch_all(&mut *conn)
        .await?;
    let mut snoozed: HashSet<&str> = stored.iter().map(String::as_str).collect();
    let (ids, groups): (Vec<i64>, Vec<(bool, Vec<&str>)>) = members
        .chunk_by(|a, b| a.0 == b.0)
        .map(|members| {
            let urls: Vec<&str> = members.iter().map(|(_, url)| url.as_str()).collect();
            let was_snoozed = urls.iter().all(|url| snoozed.contains(url));
            (members[0].0, (was_snoozed, urls))
        })
        .unzip();
    for url in ended {
        snoozed.remove(url.as_str());
    }
    let back = come_back(&groups, &mut snoozed);
    keep_snoozes(conn, &snoozed).await?;
    Ok(back.into_iter().map(|index| ids[index]).collect())
}

/// Ends the snoozes until a time that have run out by `now`, logging the
/// groups this brings back to notify the user of. Returns whether it logged
/// any.
pub(crate) async fn end_timed_snoozes(
    conn: &mut SqliteConnection,
    now: DateTime<Utc>,
) -> sqlx::Result<bool> {
    let ended: Vec<String> = sqlx::query_scalar("SELECT url FROM item_snoozes WHERE until <= ?1")
        .bind(now.timestamp_millis())
        .fetch_all(&mut *conn)
        .await?;
    if ended.is_empty() {
        return Ok(false);
    }
    let mut logged = false;
    for group in unsnooze(conn, &ended).await? {
        info!(group, "snooze ran out");
        let notifying: Option<(String, String, String)> = sqlx::query_as(
            "SELECT m.context_id, i.source_id, i.item_id
             FROM group_members m
             JOIN source_contexts sc ON sc.context_id = m.context_id
             JOIN sources s ON s.id = sc.source_id
             JOIN items i ON i.source_id = s.id AND i.url = m.url
             WHERE m.group_id = ?1 AND s.notify
             ORDER BY i.source_id, i.item_id LIMIT 1",
        )
        .bind(group)
        .fetch_optional(&mut *conn)
        .await?;
        if let Some((context, source_id, item_id)) = &notifying {
            let happened = Happened::GroupBack {
                context,
                source_id,
                item_id,
            };
            notifications::log(conn, happened, now).await?;
            logged = true;
        }
    }
    Ok(logged)
}

/// Groups every stored item again, within each context (an item is in each of
/// its source's contexts), and stores the groups, keeping existing ones where they
/// can (see `assign`). Items are identified by URL, so the copies several
/// sources of a context yield are one item, while copies in two contexts
/// are two, in groups of their own. Groups left with no items are deleted, and
/// so are the titles of those left with one, and the user's dates, snoozes and
/// names for items that are no longer stored.
///
/// An item that has left one context for another (its source moved) counts as
/// having been in the group it left, as if that group had merged into its new
/// one.
///
/// A new group takes the title the user gave a stored group only if no group
/// of items keeps that one: a part split off from a group, or moved to
/// another context while the rest stays, doesn't take a copy of it, even if
/// the rest is one item, whose group then loses it.
///
/// A group made of items from a snoozed one is back from its snooze if it has
/// an item that isn't snoozed (see `come_back`), such as a new one, so the user
/// sees that something arrived.
///
/// A group whose items are all snoozed until a reply is too once one of their
/// authors was active later than when they were snoozed, or once none of its
/// items says when its author was, nor is grouped in another context with one
/// that does. Comparing with the time stored at snoozing rather than the
/// clock catches a reply made before the user snoozed that the last fetch
/// hadn't seen.
///
/// A group that comes back is logged to notify the user of if one of its items
/// is from a source that notifies, other than one kept quiet until its next
/// fetch, whose items aren't news. With `quiet`, for a store that isn't to
/// notify of anything, none are: what brought them back isn't news, even if
/// another of their items is from a source that's done being quiet. Snoozes
/// that have run out are ended first, as [`notifications::sweep`] would, since
/// those running out is news either way.
pub async fn regroup(
    conn: &mut SqliteConnection,
    quiet: bool,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    end_timed_snoozes(conn, now).await?;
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

    let rows: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT context_id, url, group_id FROM group_members ORDER BY context_id, url",
    )
    .fetch_all(&mut *conn)
    .await?;
    // Which context each stored group is in.
    let contexts: HashMap<i64, &str> = rows
        .iter()
        .map(|(context, _, id)| (*id, context.as_str()))
        .collect();
    let mut members: HashMap<(&str, &str), i64> = HashMap::new();
    // Members of items no longer in their context, by URL, which an item
    // newly in another context takes the group of. If it left several, the
    // first context by id wins.
    let mut left: HashMap<&str, i64> = HashMap::new();
    for (context, url, id) in &rows {
        if indexes.contains_key(&(context.as_str(), url.as_str())) {
            members.insert((context, url), *id);
        } else {
            left.entry(url).or_insert(*id);
        }
    }
    let member = |(context, url): (&str, &str)| {
        members
            .get(&(context, url))
            .or_else(|| left.get(url))
            .copied()
    };
    let titles: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, title FROM groups WHERE title IS NOT NULL")
            .fetch_all(&mut *conn)
            .await?;
    let titles: HashMap<i64, String> = titles.into_iter().collect();
    // Each snoozed item, with the time for one snoozed until a reply.
    let snoozes: Vec<(String, Option<i64>)> = sqlx::query_as("SELECT url, reply FROM item_snoozes")
        .fetch_all(&mut *conn)
        .await?;
    let replies: HashMap<&str, i64> = snoozes
        .iter()
        .filter_map(|(url, reply)| Some((url.as_str(), (*reply)?)))
        .collect();
    let mut snoozed: HashSet<&str> = snoozes.iter().map(|(url, _)| url.as_str()).collect();
    // The stored groups that aren't snoozed.
    let awake: HashSet<i64> = rows
        .iter()
        .filter(|(_, url, _)| !snoozed.contains(url.as_str()))
        .map(|(_, _, id)| *id)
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
            .filter_map(|&index| Some((items[index].1.to_string(), member(items[index])?)))
            .collect();
        for (group, assignment) in context_groups.iter().zip(assign(&urls, &previous)) {
            let assignment = match assignment {
                // Only a group in this context can be kept.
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

    let mut assigned: Vec<(&str, &str, i64)> = Vec::new();
    // Each group's id, context and items, in step with whether it was snoozed
    // and its items' URLs.
    let mut stored: Vec<(i64, &str, &Vec<usize>)> = Vec::new();
    let mut snoozable: Vec<(bool, Vec<&str>)> = Vec::new();
    for (context, group, assignment) in assignments {
        let id = match assignment {
            Assigned::Kept(id) => id,
            Assigned::New(from) => {
                // The title the user gave a group stays with the group of
                // items that keeps it, so a part split off from it doesn't
                // take a copy.
                let title = from
                    .iter()
                    .filter(|id| !kept.contains(id))
                    .find_map(|id| titles.get(id));
                sqlx::query_scalar("INSERT INTO groups (title) VALUES (?1) RETURNING id")
                    .bind(title)
                    .fetch_one(&mut *conn)
                    .await?
            }
        };
        assigned.extend(group.iter().map(|&index| (context, items[index].1, id)));
        let was_snoozed = group
            .iter()
            .filter_map(|&index| member(items[index]))
            .any(|id| !awake.contains(&id));
        stored.push((id, context, group));
        snoozable.push((
            was_snoozed,
            group.iter().map(|&index| items[index].1).collect(),
        ));
    }

    // Items in a group, in any context, that can say when an author replies.
    let mut can_say: HashSet<&str> = HashSet::new();
    for (_, _, group) in &stored {
        if group.iter().any(|&index| active[index].is_some()) {
            can_say.extend(group.iter().map(|&index| items[index].1));
        }
    }
    let mut replied: Vec<&str> = Vec::new();
    for ((id, _, group), (_, urls)) in stored.iter().zip(&snoozable) {
        let since: Option<Vec<i64>> = urls.iter().map(|url| replies.get(url).copied()).collect();
        let Some(since) = since.and_then(|since| since.into_iter().max()) else {
            continue;
        };
        let latest = group.iter().filter_map(|&index| active[index]).max();
        if latest.is_some_and(|latest| latest > since)
            || !urls.iter().any(|url| can_say.contains(url))
        {
            info!(
                group = id,
                item = urls[0],
                since,
                latest,
                "author's reply ends its snooze"
            );
            replied.extend(urls);
        }
    }
    for url in replied {
        snoozed.remove(url);
    }
    for index in come_back(&snoozable, &mut snoozed) {
        let (id, context, group) = stored[index];
        info!(
            group = id,
            context,
            item = items[group[0]].1,
            "group is back from its snooze"
        );
        if !quiet
            && let Some((source_id, item_id)) = group.iter().find_map(|&index| notifying[index])
        {
            let happened = Happened::GroupBack {
                context,
                source_id,
                item_id,
            };
            notifications::log(conn, happened, now).await?;
        }
    }
    keep_snoozes(conn, &snoozed).await?;

    sqlx::query("DELETE FROM group_members")
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "INSERT INTO group_members (context_id, url, group_id)
         SELECT value ->> 0, value ->> 1, value ->> 2 FROM json_each(?1)",
    )
    .bind(serde_json::to_string(&assigned).expect("members serialize"))
    .execute(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM groups WHERE id NOT IN (SELECT group_id FROM group_members)")
        .execute(&mut *conn)
        .await?;
    // Deleted rather than hidden, so an item joining the one left later
    // doesn't bring it back.
    sqlx::query(
        "UPDATE groups SET title = NULL
         WHERE title IS NOT NULL
           AND (SELECT COUNT(*) FROM group_members WHERE group_id = groups.id) = 1",
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "DELETE FROM item_dates
         WHERE url NOT IN (SELECT url FROM items)
            OR (due IS NULL AND NOT due_cleared AND scheduled IS NULL)",
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM item_snoozes WHERE url NOT IN (SELECT url FROM items)")
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM item_titles WHERE url NOT IN (SELECT url FROM items)")
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Groups `other`'s items with `group`'s by hand, linking every item of one
/// to every item of the other, then regroups. The merged group is new, and
/// keeps `group`'s title if it has one. Groups in different contexts can't be
/// joined (see [`context`]): nothing is linked.
pub async fn join(
    conn: &mut SqliteConnection,
    group: i64,
    other: i64,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    let (context, url, title): (String, String, Option<String>) = sqlx::query_as(
        "SELECT m.context_id, m.url, g.title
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
        "UPDATE groups SET title = COALESCE(?3, title)
         WHERE id = (SELECT group_id FROM group_members WHERE context_id = ?1 AND url = ?2)",
    )
    .bind(context)
    .bind(url)
    .bind(title)
    .execute(&mut *conn)
    .await?;
    Ok(())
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
    use super::*;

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
    fn groups_come_back_through_each_other() {
        // Whether each group was snoozed, and its items.
        let groups = [
            (true, vec!["c", "d"]),
            (true, vec!["b", "c"]),
            (true, vec!["a", "b"]),
            (true, vec!["e"]),
            // Never snoozed, though one of its items is.
            (false, vec!["e", "f"]),
        ];
        let mut snoozed = HashSet::from(["b", "c", "d", "e"]);
        let back = come_back(&groups, &mut snoozed);
        assert_eq!(Vec::from_iter(back), [0, 1, 2]);
        assert_eq!(snoozed, HashSet::from(["e"]));

        assert!(come_back(&groups[3..], &mut snoozed).is_empty());
        assert_eq!(snoozed, HashSet::from(["e"]));
    }
}
