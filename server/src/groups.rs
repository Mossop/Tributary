//! Groups of items that share references, directly or through other items:
//! a bug, the patches naming it and a task linking to one of them. They're
//! mostly different views of the same thing, so they're shown together and
//! the user's state (snooze, due and scheduled overrides) is kept for the
//! group.
//!
//! Groups are stored, with their members by URL, and reassigned by
//! [`regroup`] whenever the stored items change, keeping existing groups
//! where they can.
//!
//! A group's due date is the earliest of the one the user gave it (its
//! override, unless that's [`NO_DATE`]) and its members' that aren't marked
//! overridden; likewise its scheduled date. Setting an override marks every
//! member then in the group (see [`crate::db::set_due_override`]), so only
//! members joining later, or whose dates change, count alongside it. Marks
//! stay with members as they move between groups, and only exist while their
//! group has that override.

use std::collections::{BTreeSet, HashMap};

use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use sqlx::{FromRow, SqliteConnection};
use tracing::info;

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

impl GroupState {
    pub fn is_snoozed(&self, now: DateTime<Utc>) -> bool {
        self.snoozed_forever || self.snoozed_until.is_some_and(|until| until > now)
    }

    /// The state of a group made by merging groups with `states`: the
    /// earliest due and scheduled overrides (no date only if none gave one),
    /// and the earliest end of a snooze, so it's only snoozed if all of them
    /// were. It keeps the first title.
    fn merge(states: &[&GroupState], now: DateTime<Utc>) -> GroupState {
        let snoozed = !states.is_empty() && states.iter().all(|s| s.is_snoozed(now));
        let snoozed_until = if snoozed {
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
            snoozed_forever: snoozed && snoozed_until.is_none(),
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

#[derive(FromRow)]
struct StateRow {
    id: i64,
    snoozed_until: Option<i64>,
    snoozed_forever: bool,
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
            due_override: row.due_override,
            scheduled_override: row.scheduled_override,
            title: row.title,
        }
    }
}

/// Groups every stored item again (items are identified by URL, so the
/// copies several sources yield are one item) and stores the groups, keeping
/// existing ones where they can (see `assign`). Groups left with no items
/// are deleted along with their state.
pub async fn regroup(conn: &mut SqliteConnection, now: DateTime<Utc>) -> sqlx::Result<()> {
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT url, refs FROM items ORDER BY url")
        .fetch_all(&mut *conn)
        .await?;
    // Every copy's references count.
    let mut urls: Vec<&str> = Vec::new();
    let mut keys: Vec<Vec<String>> = Vec::new();
    for (url, refs) in &rows {
        if urls.last() != Some(&url.as_str()) {
            urls.push(url);
            keys.push(Vec::new());
        }
        let references: Vec<Reference> = serde_json::from_str(refs).unwrap_or_default();
        keys.last_mut()
            .expect("pushed above")
            .extend(references.iter().map(|r| format!("{}:{}", r.source, r.id)));
    }

    // Items grouped by hand are connected as if they shared a reference.
    sqlx::query(
        "DELETE FROM manual_links
         WHERE a NOT IN (SELECT url FROM items) OR b NOT IN (SELECT url FROM items)",
    )
    .execute(&mut *conn)
    .await?;
    let links: Vec<(String, String)> = sqlx::query_as("SELECT a, b FROM manual_links")
        .fetch_all(&mut *conn)
        .await?;
    let indexes: HashMap<&str, usize> = urls.iter().enumerate().map(|(i, url)| (*url, i)).collect();
    for (a, b) in &links {
        let key = format!("manual:{a} {b}");
        for url in [a, b] {
            if let Some(&index) = indexes.get(url.as_str()) {
                keys[index].push(key.clone());
            }
        }
    }

    let groups: Vec<Vec<&str>> = connect(&keys)
        .into_iter()
        .map(|group| group.into_iter().map(|index| urls[index]).collect())
        .collect();

    // Members' marks go with them to their new groups.
    let rows: Vec<(String, i64, bool, bool)> = sqlx::query_as(
        "SELECT url, group_id, due_overridden, scheduled_overridden FROM group_members",
    )
    .fetch_all(&mut *conn)
    .await?;
    let members: HashMap<String, i64> = rows
        .iter()
        .map(|(url, id, _, _)| (url.clone(), *id))
        .collect();
    let marks: HashMap<String, (bool, bool)> = rows
        .into_iter()
        .map(|(url, _, due, scheduled)| (url, (due, scheduled)))
        .collect();
    let states: HashMap<i64, GroupState> = sqlx::query_as::<_, StateRow>(
        "SELECT id, snoozed_until, snoozed_forever, due_override, scheduled_override, title
         FROM groups",
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|row| (row.id, row.into()))
    .collect();

    let mut assigned: Vec<(&str, i64, bool, bool)> = Vec::new();
    for (urls, assignment) in groups.iter().zip(assign(&groups, &members)) {
        let id = match assignment {
            Assigned::Kept(id) => id,
            Assigned::New(previous) => {
                let from = previous;
                let previous: Vec<&GroupState> =
                    from.iter().filter_map(|id| states.get(id)).collect();
                let state = GroupState::merge(&previous, now);
                if state.due_override.is_some() || state.scheduled_override.is_some() {
                    info!(from = ?from, item = urls[0], due_override = ?state.due_override,
                        scheduled_override = ?state.scheduled_override,
                        "new group takes dates from the groups its items were in");
                }
                let ms = |time: Option<DateTime<Utc>>| time.map(|t| t.timestamp_millis());
                sqlx::query_scalar(
                    "INSERT INTO groups
                         (snoozed_until, snoozed_forever, due_override, scheduled_override,
                          title)
                     VALUES (?1, ?2, ?3, ?4, ?5) RETURNING id",
                )
                .bind(ms(state.snoozed_until))
                .bind(state.snoozed_forever)
                .bind(state.due_override)
                .bind(state.scheduled_override)
                .bind(state.title)
                .fetch_one(&mut *conn)
                .await?
            }
        };
        assigned.extend(urls.iter().map(|url| {
            let (due, scheduled) = marks.get(*url).copied().unwrap_or_default();
            (*url, id, due, scheduled)
        }));
    }

    sqlx::query("DELETE FROM group_members")
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "INSERT INTO group_members (url, group_id, due_overridden, scheduled_overridden)
         SELECT value ->> 0, value ->> 1, value ->> 2, value ->> 3 FROM json_each(?1)",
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
/// `group`'s title if it has one.
pub async fn join(
    conn: &mut SqliteConnection,
    group: i64,
    other: i64,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    let (url, scheduled, title): (String, Option<NaiveDate>, Option<String>) = sqlx::query_as(
        "SELECT m.url, g.scheduled_override, g.title
         FROM group_members m JOIN groups g ON g.id = m.group_id
         WHERE m.group_id = ?1 LIMIT 1",
    )
    .bind(group)
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT OR IGNORE INTO manual_links (a, b)
         SELECT MIN(x.url, y.url), MAX(x.url, y.url)
         FROM group_members x, group_members y
         WHERE x.group_id = ?1 AND y.group_id = ?2",
    )
    .bind(group)
    .bind(other)
    .execute(&mut *conn)
    .await?;
    regroup(conn, now).await?;
    sqlx::query(
        "UPDATE groups SET scheduled_override = ?2, title = COALESCE(?3, title)
         WHERE id = (SELECT group_id FROM group_members WHERE url = ?1)",
    )
    .bind(url)
    .bind(scheduled)
    .bind(title)
    .execute(&mut *conn)
    .await?;
    clear_unused_marks(conn).await
}

/// Removes the links grouping an item by hand, then regroups. It stays in
/// its group if it shares references with the rest.
pub async fn ungroup(
    conn: &mut SqliteConnection,
    url: &str,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM manual_links WHERE a = ?1 OR b = ?1")
        .bind(url)
        .execute(&mut *conn)
        .await?;
    regroup(conn, now).await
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
