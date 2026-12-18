//! Text written by an LLM: titles for groups of several items, so a group
//! shows what the work is rather than its lead's title, and item titles and
//! descriptions where sources can't show useful ones themselves
//! ([`SummarizableString`]), e.g. an email's description from its latest
//! message.
//!
//! The model is served by an OpenAI-compatible chat completions API (Ollama,
//! llama.cpp's `llama-server`), configured in `[summaries]`. [`Summarizer`]
//! builds each request from what the model should be told, and stores what
//! the model wrote by a hash of the whole request (model, instructions and
//! message, with the [`RULES`] for using replies) in `generated`, so a
//! request is only made once. Anything that changes what the model is told,
//! including the instructions, makes a new request. A reply cut off by its
//! `max_tokens` is stored as no text. Entries used in a pass are marked
//! once it ends, and those unused for [`KEEP`] are deleted.
//!
//! Each group item is described by its source's [`SourceItem::context`],
//! saying why it needs the user. Text is written one request at a time in
//! the background, after any event (a fetch, a join) other than those the
//! last pass sent itself, so it never holds up storing items: each pass
//! asks for every item's and group's text, which is quick for those already
//! written, and stores what changed. A request that fails is skipped, to be
//! tried again next pass; only failing to reach the model's server (when
//! every request would fail) or the database stops a pass. A title the user
//! gave a group is shown instead of its summary.
//!
//! Without `[summaries]` nothing is written, so nothing the model wrote is
//! shown either ([`forget`]).
//!
//! Links in an item's or event's [`SourceItem::links_text`] to places that
//! can't otherwise be named (other web links, and Drive files no account can
//! see) get labels saying what they are, from what the text says about
//! them, in `link_labels`, which fetches don't replace. The model is only
//! shown a short snippet of plain text around each link ([`link_snippet`]),
//! as a small model can't find a link in long HTML.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use chrono::{DateTime, Utc};
use futures::FutureExt as _;
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use sqlx::{FromRow, SqlitePool};
use tokio::sync::broadcast::WeakSender;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tracing::{debug, error, info, warn};

use crate::config::SummariesConfig;
use crate::db;
use crate::events::{Event, Events};
use crate::sources::EventAttachment;
use crate::sources::references::{self, Reference, SHORTENERS};
#[cfg(doc)]
use crate::sources::{SourceItem, SummarizableString};

/// How long the model gets to answer. It's on a CPU, so be generous.
const TIMEOUT: Duration = Duration::from_secs(60);

/// How long what the model wrote is kept after it was last asked for.
const KEEP: chrono::TimeDelta = chrono::TimeDelta::hours(24);

/// At most this many of a group's items are described to the model.
const MAX_ITEMS: usize = 20;

/// Contexts and descriptions are cut to this many characters.
const MAX_DESCRIPTION: usize = 300;

/// Group summaries and item titles are cut to this many characters.
const MAX_SUMMARY: usize = 120;

/// Item descriptions the model writes are cut to this many characters.
const MAX_ITEM_DESCRIPTION: usize = 250;

/// The version of the rules for what's made of the model's replies:
/// [`clean`], [`says_none`] and ignoring replies cut off by `max_tokens`.
/// It's hashed with each request (see [`hash`]): bump it when they change,
/// so everything is written again.
const RULES: u32 = 1;

/// Links' labels are cut to this many characters.
const MAX_LABEL: usize = 60;

/// The text before a link in its snippet is cut to this many characters.
const MAX_BEFORE: usize = 200;

/// The text after a link in its snippet is cut to this many characters.
const MAX_AFTER: usize = 100;

const GROUP_INSTRUCTIONS: &str = include_str!("prompts/group_titles.txt");
const TITLE_INSTRUCTIONS: &str = include_str!("prompts/title.txt");
const DESCRIPTION_INSTRUCTIONS: &str = include_str!("prompts/description.txt");
const LINK_LABEL_INSTRUCTIONS: &str = include_str!("prompts/link_label.txt");
/// Snippets and what the model should reply for them, shown to it before
/// the snippet it's asked about.
const LINK_LABEL_EXAMPLES: [(&str, &str); 8] = [
    ("Agenda: [THIS LINK]", "Agenda"),
    (
        "Please read the design proposal [THIS LINK] before we meet, and add comments.",
        "Design proposal",
    ),
    ("See you all there!\n[THIS LINK]", "none"),
    (
        "To sign up for the workshop, click here [THIS LINK].",
        "Workshop signup",
    ),
    ("Also [THIS LINK]", "none"),
    (
        "Open bugs (last 30 days, P1 only): [THIS LINK]",
        "Open P1 bugs",
    ),
    ("[THIS LINK]", "none"),
    (
        "and the recording is at [THIS LINK] for anyone who missed it",
        "Recording",
    ),
];

/// The link a snippet is about.
const THIS_LINK: &str = "[THIS LINK]";
/// Any other link in a snippet's text.
const ANOTHER_LINK: &str = "[another link]";

/// A group's item as the model is told about it.
#[derive(Debug, FromRow)]
struct GroupItem {
    kind: String,
    title: String,
    description: Option<String>,
    context: Option<String>,
}

/// An item as the model is told about it when writing its title or
/// description.
#[derive(Debug, FromRow)]
struct ItemText {
    source_type: Option<String>,
    kind: String,
    /// The original title.
    title: String,
    /// The original description.
    description: Option<String>,
}

/// An item with a title or description the model writes.
#[derive(Debug, FromRow)]
struct SummarizableItem {
    source_id: String,
    item_id: String,
    #[sqlx(flatten)]
    text: ItemText,
    shown_title: String,
    title_summarizable: bool,
    shown_description: Option<String>,
    description_summarizable: bool,
}

/// Starts writing text in the background. It stops when every sender of
/// `events` has been dropped.
pub fn spawn(config: SummariesConfig, pool: SqlitePool, events: &Events) {
    let mut rx = events.subscribe();
    // A weak sender, so this task doesn't keep the channel open.
    let events = events.downgrade();
    let summarizer = Summarizer {
        http: reqwest::Client::builder()
            .timeout(TIMEOUT)
            .build()
            .expect("client builds"),
        config,
        pool,
        used: Mutex::default(),
        sent: AtomicUsize::new(0),
    };
    tokio::spawn(async move {
        loop {
            // A panic mustn't stop summaries until the server restarts.
            match AssertUnwindSafe(pass(&summarizer, &events, Utc::now()))
                .catch_unwind()
                .await
            {
                Ok(Ok(())) => {}
                Ok(Err(error)) => warn!(%error, "failed to summarize"),
                Err(panic) => {
                    let detail = panic
                        .downcast_ref::<&str>()
                        .copied()
                        .or_else(|| panic.downcast_ref::<String>().map(String::as_str));
                    error!(panic = detail, "summarizing panicked");
                }
            }
            // The events the pass sent itself don't call for another, so
            // wait for one more than those. Which ones they are doesn't
            // matter, as they're all waiting by now; if some were missed,
            // it can't be told, so a pass runs.
            let mut own = summarizer.sent.swap(0, Ordering::Relaxed);
            loop {
                match rx.recv().await {
                    Ok(_) if own > 0 => own -= 1,
                    Ok(_) | Err(RecvError::Lagged(_)) => break,
                    Err(RecvError::Closed) => return,
                }
            }
            // One pass covers everything that happened meanwhile.
            while let Ok(_) | Err(TryRecvError::Lagged(_)) = rx.try_recv() {}
        }
    });
}

/// Brings every summarizable item's title and description, then every
/// group's summary, then links' labels up to date, then forgets what the
/// model wrote that wasn't asked for within [`KEEP`]. A request that fails
/// is skipped, to be tried again next pass; the pass stops if the model
/// server can't be reached or the database fails.
async fn pass(
    summarizer: &Summarizer,
    events: &WeakSender<Event>,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    let written = async {
        summarize_items(summarizer, events, now).await?;
        summarize_groups(summarizer, events, now).await?;
        label_links(summarizer, events, now).await
    }
    .await;
    // What was asked for is still wanted, even if the pass stopped; only a
    // whole pass knows what isn't.
    summarizer.touch().await?;
    written?;
    sqlx::query("DELETE FROM generated WHERE used < ?1")
        .bind((now - KEEP).timestamp_millis())
        .execute(&summarizer.pool)
        .await?;
    Ok(())
}

/// Updates items' titles and descriptions that the model writes.
async fn summarize_items(
    summarizer: &Summarizer,
    events: &WeakSender<Event>,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    let pool = &summarizer.pool;
    let items: Vec<SummarizableItem> = sqlx::query_as(
        "SELECT i.source_id, i.item_id, s.type AS source_type, i.kind,
                COALESCE(i.title_original, i.title) AS title,
                COALESCE(i.description_original, i.description) AS description,
                i.title AS shown_title, i.title_summarizable,
                i.description AS shown_description, i.description_summarizable
         FROM items i LEFT JOIN sources s ON s.id = i.source_id
         WHERE i.title_summarizable OR i.description_summarizable
         ORDER BY i.source_id, i.item_id",
    )
    .fetch_all(pool)
    .await?;
    for item in items {
        let mut updated = false;
        let id = format!("{}/{}", item.source_id, item.item_id);
        if item.title_summarizable
            && let Some(Some(title)) =
                written(summarizer.item_title(&item.text, now).await, "title", &id)?
            && title != item.shown_title
        {
            // Only if the item wasn't changed meanwhile; the next pass
            // would see to it if it was.
            updated |= sqlx::query(
                "UPDATE items SET title = ?3
                 WHERE source_id = ?1 AND item_id = ?2 AND title_original = ?4",
            )
            .bind(&item.source_id)
            .bind(&item.item_id)
            .bind(&title)
            .bind(&item.text.title)
            .execute(pool)
            .await?
            .rows_affected()
                > 0;
        }
        if item.description_summarizable
            && let Some(Some(description)) = written(
                summarizer.item_description(&item.text, now).await,
                "description",
                &id,
            )?
            && Some(&description) != item.shown_description.as_ref()
        {
            updated |= sqlx::query(
                "UPDATE items SET description = ?3
                 WHERE source_id = ?1 AND item_id = ?2 AND description_original = ?4",
            )
            .bind(&item.source_id)
            .bind(&item.item_id)
            .bind(&description)
            .bind(&item.text.description)
            .execute(pool)
            .await?
            .rows_affected()
                > 0;
        }
        if updated {
            summarizer.notify(
                events,
                Event::SourceUpdated {
                    source_id: item.source_id,
                },
            );
        }
    }
    Ok(())
}

/// Updates the summaries of groups of several items.
async fn summarize_groups(
    summarizer: &Summarizer,
    events: &WeakSender<Event>,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    let pool = &summarizer.pool;
    let groups: Vec<(i64, Option<String>)> = sqlx::query_as(
        "SELECT g.id, g.summary FROM groups g
         JOIN group_members m ON m.group_id = g.id
         JOIN sources s ON s.context_id = m.context_id
         JOIN items i ON i.source_id = s.id AND i.url = m.url
         GROUP BY g.id
         HAVING COUNT(DISTINCT m.url) > 1
         ORDER BY g.id",
    )
    .fetch_all(pool)
    .await?;
    for (group, shown) in groups {
        // Every copy of an item (several sources may list it) counts, as
        // each says why it's listed.
        let items: Vec<GroupItem> = sqlx::query_as(
            "SELECT DISTINCT i.kind, i.title, i.description, i.context
             FROM group_members m
             JOIN sources s ON s.context_id = m.context_id
             JOIN items i ON i.source_id = s.id AND i.url = m.url
             WHERE m.group_id = ?1 ORDER BY m.url, i.context",
        )
        .bind(group)
        .fetch_all(pool)
        .await?;
        let summary = summarizer.group_title(&items, now).await;
        let Some(Some(summary)) = written(summary, "group summary", &group.to_string())? else {
            continue;
        };
        if Some(&summary) == shown.as_ref() {
            continue;
        }
        sqlx::query("UPDATE groups SET summary = ?2 WHERE id = ?1")
            .bind(group)
            .bind(&summary)
            .execute(pool)
            .await?;
        summarizer.notify(events, Event::GroupStateChanged { group_id: group });
    }
    Ok(())
}

/// An item or event whose links may be labelled.
#[derive(Debug, FromRow)]
struct LinkOwner {
    /// `item` or `event`.
    owner: String,
    source_id: String,
    owner_id: String,
    links_text: String,
    refs: String,
    /// The event's attachments as JSON, `{}` for items.
    attachments: String,
}

/// A label's owner (`item` or `event`), its source and id, and the link.
type LabelKey = (String, String, String, Reference);

/// Labels the links of events (by start; not those the user declined, nor
/// timed ones that are over), then items, that are to places that can't
/// otherwise be named, then forgets labels of links or owners that are gone
/// or left out.
async fn label_links(
    summarizer: &Summarizer,
    events: &WeakSender<Event>,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    let pool = &summarizer.pool;
    let mut owners: Vec<LinkOwner> = sqlx::query_as(
        "SELECT 'event' AS owner, source_id, event_id AS owner_id, links_text, refs,
                attachments
         FROM agenda_events
         WHERE links_text IS NOT NULL AND response != 'declined'
           AND (end_time IS NULL OR end_time >= ?1)
         ORDER BY COALESCE(start_time, CAST(strftime('%s', start_date) AS INTEGER) * 1000),
                  source_id, event_id",
    )
    .bind(now.timestamp_millis())
    .fetch_all(pool)
    .await?;
    let items: Vec<LinkOwner> = sqlx::query_as(
        "SELECT 'item' AS owner, source_id, item_id AS owner_id,
                links_text, refs, '{}' AS attachments
         FROM items WHERE links_text IS NOT NULL
         ORDER BY source_id, item_id",
    )
    .fetch_all(pool)
    .await?;
    owners.extend(items);

    // Every stored label, by owner and reference.
    let rows: Vec<(String, String, String, String, String, String)> = sqlx::query_as(
        "SELECT owner, source_id, owner_id, ref_source, ref_id, label FROM link_labels",
    )
    .fetch_all(pool)
    .await?;
    let mut stored_labels: HashMap<LabelKey, String> = rows
        .into_iter()
        .map(|(owner, source_id, owner_id, source, id, label)| {
            (
                (owner, source_id, owner_id, Reference { source, id }),
                label,
            )
        })
        .collect();
    // The labels still wanted.
    let mut kept: HashSet<LabelKey> = HashSet::new();
    for owner in owners {
        let stored_refs: Vec<Reference> = serde_json::from_str(&owner.refs).unwrap_or_default();
        let attachments: BTreeMap<String, EventAttachment> =
            serde_json::from_str(&owner.attachments).unwrap_or_default();
        let written = references::written_links(&owner.links_text);
        // Stored references to short links' targets replace the links (see
        // `crate::short_links`), so they're followed the same way.
        let short: Vec<&str> = written
            .iter()
            .filter_map(|(_, _, reference)| reference.short_link(&SHORTENERS))
            .collect();
        let targets = if short.is_empty() {
            Default::default()
        } else {
            db::short_link_targets(pool, &short).await?
        };
        let files = db::referenced_drive_files(pool, &stored_refs).await?;

        let mut asked: Vec<Reference> = Vec::new();
        let mut updated = false;
        for (position, _, reference) in &written {
            let reference = match reference.short_link(&SHORTENERS) {
                Some(url) => {
                    let target = targets.get(url).cloned().flatten();
                    match reference.clone().resolve(target.as_deref()) {
                        Some(reference) => reference,
                        None => continue,
                    }
                }
                None => reference.clone(),
            };
            let nameable = match reference.drive_file() {
                Some(id) => !files.contains_key(id) && !attachments.contains_key(id),
                None => reference.source == "web",
            };
            if !nameable || asked.contains(&reference) || !stored_refs.contains(&reference) {
                continue;
            }
            asked.push(reference.clone());
            let key = (
                owner.owner.clone(),
                owner.source_id.clone(),
                owner.owner_id.clone(),
                reference.clone(),
            );
            let stored = stored_labels.get(&key);
            // Text that says nothing about the link isn't asked about.
            let label = match link_snippet(&owner.links_text, &written, *position) {
                Some(snippet) => {
                    let label = summarizer.link_label(&snippet, now).await;
                    let id = format!("{}/{}/{}", owner.owner, owner.source_id, owner.owner_id);
                    match self::written(label, "link label", &id)? {
                        Some(label) => label,
                        // A stored label stays until a request succeeds.
                        None => {
                            kept.insert(key);
                            continue;
                        }
                    }
                }
                None => None,
            };
            match label {
                Some(label) => {
                    if Some(&label) != stored {
                        sqlx::query(
                            "INSERT OR REPLACE INTO link_labels
                                 (owner, source_id, owner_id, ref_source, ref_id, label)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        )
                        .bind(&owner.owner)
                        .bind(&owner.source_id)
                        .bind(&owner.owner_id)
                        .bind(&reference.source)
                        .bind(&reference.id)
                        .bind(&label)
                        .execute(pool)
                        .await?;
                        updated = true;
                    }
                    kept.insert(key);
                }
                None if stored.is_some() => {
                    sqlx::query(
                        "DELETE FROM link_labels
                         WHERE owner = ?1 AND source_id = ?2 AND owner_id = ?3
                           AND ref_source = ?4 AND ref_id = ?5",
                    )
                    .bind(&owner.owner)
                    .bind(&owner.source_id)
                    .bind(&owner.owner_id)
                    .bind(&reference.source)
                    .bind(&reference.id)
                    .execute(pool)
                    .await?;
                    stored_labels.remove(&key);
                    updated = true;
                }
                None => {}
            }
        }
        if updated {
            summarizer.notify(
                events,
                Event::SourceUpdated {
                    source_id: owner.source_id,
                },
            );
        }
    }

    // Labels added this pass are all kept, so only those stored before can
    // be left over.
    for key in stored_labels.into_keys() {
        if kept.contains(&key) {
            continue;
        }
        let (owner, source_id, owner_id, reference) = key;
        sqlx::query(
            "DELETE FROM link_labels
             WHERE owner = ?1 AND source_id = ?2 AND owner_id = ?3
               AND ref_source = ?4 AND ref_id = ?5",
        )
        .bind(owner)
        .bind(source_id)
        .bind(owner_id)
        .bind(reference.source)
        .bind(reference.id)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// Forgets everything the model wrote, for a server without `[summaries]`:
/// groups' summaries, links' labels and what's cached go, and items' text
/// stops being kept for the model, so their next fetch shows their sources'
/// text (see [`db::replace_items`]).
pub async fn forget(pool: &SqlitePool) -> sqlx::Result<()> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::query("UPDATE groups SET summary = NULL WHERE summary IS NOT NULL")
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM link_labels")
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM generated")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE items SET title_summarizable = 0, description_summarizable = 0
         WHERE title_summarizable OR description_summarizable",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// Why the model didn't write text.
#[derive(Debug)]
enum Failure {
    /// The pass can't go on: the model server can't be reached, so every
    /// request would fail the same way, or the database failed.
    Pass(anyhow::Error),
    /// This request failed; the next pass tries it again.
    Request(anyhow::Error),
}

impl From<sqlx::Error> for Failure {
    fn from(error: sqlx::Error) -> Self {
        Self::Pass(error.into())
    }
}

/// What the model wrote, as a request for `what` of `id` gave it, or `None`
/// if the request failed (which is logged). An error if the pass can't go
/// on.
fn written(
    result: Result<Option<String>, Failure>,
    what: &str,
    id: &str,
) -> anyhow::Result<Option<Option<String>>> {
    match result {
        Ok(text) => Ok(Some(text)),
        Err(Failure::Request(error)) => {
            warn!(what, id, error = %format_args!("{error:#}"), "failed to write text");
            Ok(None)
        }
        Err(Failure::Pass(error)) => Err(error),
    }
}

/// Whether a link's label says the text doesn't say what the link is: its
/// first word is "none", as in "None (no description)".
fn says_none(label: &str) -> bool {
    let mut chars = label.chars();
    let first: String = chars.by_ref().take(4).collect();
    first.eq_ignore_ascii_case("none") && !chars.next().is_some_and(char::is_alphanumeric)
}

/// Writes text with the model, or gives what it wrote before for the same
/// request.
struct Summarizer {
    http: reqwest::Client,
    config: SummariesConfig,
    pool: SqlitePool,
    /// The hashes of what was used from `generated` since it was last
    /// recorded there, with when (epoch milliseconds).
    used: Mutex<HashMap<String, i64>>,
    /// How many events were sent since it was last reset.
    sent: AtomicUsize,
}

impl Summarizer {
    /// Sends `event`, counting it.
    fn notify(&self, events: &WeakSender<Event>, event: Event) {
        if let Some(events) = events.upgrade()
            && events.send(event).is_ok()
        {
            self.sent.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Records in `generated` that what was used since the last time is
    /// still wanted, in one statement.
    async fn touch(&self) -> sqlx::Result<()> {
        let used = std::mem::take(&mut *self.used.lock().unwrap());
        if used.is_empty() {
            return Ok(());
        }
        sqlx::query(
            "UPDATE generated SET used = MAX(generated.used, j.value)
             FROM json_each(?1) AS j WHERE generated.hash = j.key",
        )
        .bind(serde_json::to_string(&used).expect("hashes serialize"))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A title for a group of `items`.
    async fn group_title(
        &self,
        items: &[GroupItem],
        now: DateTime<Utc>,
    ) -> Result<Option<String>, Failure> {
        self.generate(
            GROUP_INSTRUCTIONS,
            &[("user", &group_prompt(items))],
            32,
            MAX_SUMMARY,
            now,
        )
        .await
    }

    /// A title for an item, from its original title.
    async fn item_title(
        &self,
        item: &ItemText,
        now: DateTime<Utc>,
    ) -> Result<Option<String>, Failure> {
        self.generate(
            TITLE_INSTRUCTIONS,
            &[("user", &item_prompt(item))],
            32,
            MAX_SUMMARY,
            now,
        )
        .await
    }

    /// A description for an item, from its original description.
    async fn item_description(
        &self,
        item: &ItemText,
        now: DateTime<Utc>,
    ) -> Result<Option<String>, Failure> {
        self.generate(
            DESCRIPTION_INSTRUCTIONS,
            &[("user", &item_prompt(item))],
            80,
            MAX_ITEM_DESCRIPTION,
            now,
        )
        .await
    }

    /// A label for the link in `snippet` (see [`link_snippet`]), after
    /// [`LINK_LABEL_EXAMPLES`]. `None` if the model says the text doesn't
    /// say what it is, by replying `none` (see [`says_none`]), or gives
    /// nothing.
    async fn link_label(
        &self,
        snippet: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<String>, Failure> {
        let mut messages = Vec::new();
        for (example, reply) in LINK_LABEL_EXAMPLES {
            messages.push(("user", example));
            messages.push(("assistant", reply));
        }
        messages.push(("user", snippet));
        self.generate(LINK_LABEL_INSTRUCTIONS, &messages, 16, MAX_LABEL, now)
            .await
            .map(|label| label.filter(|label| !says_none(label)))
    }

    /// What the model writes after `messages` (each a role and its
    /// content) with the instructions `system`, cut to `max_length`
    /// characters: what it wrote before for the same request, or else its
    /// reply now. `None` if it gave nothing usable, or its reply was cut
    /// off by `max_tokens`.
    async fn generate(
        &self,
        system: &str,
        messages: &[(&str, &str)],
        max_tokens: u32,
        max_length: usize,
        now: DateTime<Utc>,
    ) -> Result<Option<String>, Failure> {
        let mut all = vec![json!({ "role": "system", "content": system })];
        for (role, content) in messages {
            all.push(json!({ "role": role, "content": content }));
        }
        let request = json!({
            "model": self.config.model,
            "messages": all,
            "temperature": 0,
            "max_tokens": max_tokens,
            "stream": false,
        });
        let hash = hash(&request, max_length);
        let now = now.timestamp_millis();
        let known: Option<(Option<String>,)> =
            sqlx::query_as("SELECT text FROM generated WHERE hash = ?1")
                .bind(&hash)
                .fetch_optional(&self.pool)
                .await?;
        if let Some((text,)) = known {
            // Recorded once for the whole pass (see `touch`).
            let mut used = self.used.lock().unwrap();
            let when = used.entry(hash).or_insert(now);
            *when = (*when).max(now);
            return Ok(text);
        }
        let started = Instant::now();
        let reply = self.complete(&request).await?;
        let text = reply.as_deref().and_then(|reply| clean(reply, max_length));
        // What the model wrote is from the user's messages, so it's only
        // logged at debug.
        info!(
            length = text.as_ref().map(|text| text.chars().count()),
            cut_off = reply.is_none(),
            ms = started.elapsed().as_millis() as u64,
            "generated text"
        );
        debug!(text, "generated text");
        sqlx::query("INSERT OR REPLACE INTO generated (hash, text, used) VALUES (?1, ?2, ?3)")
            .bind(&hash)
            .bind(&text)
            .bind(now)
            .execute(&self.pool)
            .await?;
        Ok(text)
    }

    /// The model's reply to a chat completions `request`, or `None` if it
    /// was cut off by `max_tokens`, which it would be again.
    async fn complete(&self, request: &Value) -> Result<Option<String>, Failure> {
        let url = format!("{}/chat/completions", self.config.url.trim_end_matches('/'));
        let response = self
            .http
            .post(&url)
            .json(request)
            .send()
            .await
            .map_err(|error| {
                let connect = error.is_connect();
                let error = anyhow::Error::new(error).context(format!("POST {url}"));
                if connect {
                    Failure::Pass(error)
                } else {
                    Failure::Request(error)
                }
            })?;
        let response: Value = async { anyhow::Ok(response.error_for_status()?.json().await?) }
            .await
            .map_err(Failure::Request)?;
        let choice = &response["choices"][0];
        if choice["finish_reason"] == "length" {
            return Ok(None);
        }
        let content = choice["message"]["content"]
            .as_str()
            .context("no message in the response")
            .map_err(Failure::Request)?;
        Ok(Some(content.to_string()))
    }
}

/// The SHA-256 hash, in hex, of a request with what shapes what's made of
/// its reply: the [`RULES`] and the length it's cut to.
fn hash(request: &Value, max_length: usize) -> String {
    Sha256::digest(format!("{RULES}\n{max_length}\n{request}").as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Describes an item to the model, by its source type, kind and original
/// title and description.
fn item_prompt(item: &ItemText) -> String {
    let mut prompt = String::new();
    if let Some(source_type) = &item.source_type {
        prompt.push_str(&format!("Source: {source_type}\n"));
    }
    prompt.push_str(&format!("Kind: {}\n", item.kind));
    prompt.push_str(&format!("Title: {}\n", item.title));
    if let Some(description) = &item.description {
        prompt.push_str(&format!("Description: {description}\n"));
    }
    prompt
}

/// The parts of a link's text that [`plain_text`] changes: HTML links (with
/// their text), Slack's links (`<url|label>` or `<url>`) and mentions
/// (`<@id|name>`, `<#id|name>`), tags that end a line, any other tag, and
/// bare links (as `references` finds them).
static LINKS_TEXT_PART: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?is)(?P<anchor><a\s[^>]*\bhref\b[^>]*>(?P<inner>.*?)</a\s*>)",
        r"|(?P<slack><https?://[^\s<>|]*(?:\|(?P<label>[^<>]*))?>)",
        r"|(?P<mention><(?P<sigil>[@#])(?P<id>[^<>|]*)(?:\|(?P<name>[^<>]*))?>)",
        r"|(?P<break><br\b[^>]*>|</(?:p|div|li|ul|ol|tr|table|h[1-6])\s*>)",
        r"|<[^>]*>",
        r#"|\b(?P<url>https?://[^\s<>"'|]+)"#,
    ))
    .unwrap()
});
static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<[^>]*>").unwrap());
static ONLY_URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^https?://\S*$").unwrap());
static ENTITY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"&(#[0-9]+|#[xX][0-9a-fA-F]+|[a-zA-Z]+);").unwrap());
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\S\n]+").unwrap());
static NEWLINES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*\n\s*").unwrap());
static SENTENCE_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[.!?]\s").unwrap());

/// What the model is asked about the link at byte `position` of `text`,
/// whose links are `links` (as `references::written_links` gives them): a
/// little plain text around it, with the link as [`THIS_LINK`]. Before it,
/// the last sentence of its line since the previous link (or the line above
/// when that's an introduction ending in `:`), and after it, only if that
/// has fewer than three words, the rest of the sentence up to the next link.
/// `None` if that says nothing about it.
fn link_snippet(
    text: &str,
    links: &[(usize, String, Reference)],
    position: usize,
) -> Option<String> {
    let plain = plain_text(text, links, position);
    let (before, after) = plain.split_once(THIS_LINK)?;
    let before = before.rsplit_once(ANOTHER_LINK).map_or(before, |(_, b)| b);
    let after = after.split_once(ANOTHER_LINK).map_or(after, |(a, _)| a);

    let mut lines = before.rsplit('\n');
    let line = lines.next().unwrap_or_default();
    let sentence = match SENTENCE_END.find_iter(line).last() {
        Some(end) => &line[end.end()..],
        None => line,
    };
    let sentence = sentence.trim_start_matches(|c: char| c == ' ' || ".,;:!?)".contains(c));
    let skip = sentence.chars().count().saturating_sub(MAX_BEFORE);
    let mut before: String = sentence.chars().skip(skip).collect();
    if !has_word(&before)
        && let Some(above) = lines.next()
        && above.trim_end().ends_with(':')
    {
        before = format!("{} ", above.trim());
    }

    let after = if before.split_whitespace().count() < 3 {
        let end = after.find('\n').unwrap_or(after.len());
        let end = SENTENCE_END
            .find(&after[..end])
            .map_or(end, |found| found.start() + 1);
        let after: String = after[..end].chars().take(MAX_AFTER).collect();
        after.trim_end().to_string()
    } else {
        String::new()
    };
    (has_word(&before) || has_word(&after)).then(|| format!("{before}{THIS_LINK}{after}"))
}

/// Whether `text` has any word characters.
fn has_word(text: &str) -> bool {
    text.chars().any(|c| c.is_alphanumeric() || c == '_')
}

/// `text` (HTML, Slack's mrkdwn or plain text) as plain text, with the link
/// at byte `position` as [`THIS_LINK`] and every other link as
/// [`ANOTHER_LINK`]. An HTML or Slack link's text comes before its marker,
/// unless it's only its URL.
fn plain_text(text: &str, links: &[(usize, String, Reference)], position: usize) -> String {
    let mark = |range: Range<usize>| {
        if range.contains(&position) {
            THIS_LINK
        } else {
            ANOTHER_LINK
        }
    };
    let mut plain = String::new();
    let mut last = 0;
    for c in LINKS_TEXT_PART.captures_iter(text) {
        let part = c.get(0).unwrap();
        plain.push_str(&decode_entities(&text[last..part.start()]));
        last = part.end();
        if let Some(inner) = c.name("inner") {
            let inner = decode_entities(&TAG.replace_all(inner.as_str(), ""));
            let inner = inner.trim();
            if !inner.is_empty() && !ONLY_URL.is_match(inner) {
                plain.push_str(inner);
                plain.push(' ');
            }
            plain.push_str(mark(part.range()));
        } else if c.name("slack").is_some() {
            if let Some(label) = c.name("label").filter(|l| !l.is_empty()) {
                plain.push_str(&decode_entities(label.as_str()));
                plain.push(' ');
            }
            plain.push_str(mark(part.range()));
        } else if c.name("mention").is_some() {
            let name = c.name("name").filter(|n| !n.is_empty());
            plain.push_str(&c["sigil"]);
            plain.push_str(&decode_entities(name.map_or(&c["id"], |n| n.as_str())));
        } else if c.name("break").is_some() {
            plain.push('\n');
        } else if let Some(url) = c.name("url") {
            // Without the punctuation after it, as it's written.
            // (A known link's match can go past where a web link stops.)
            let end = links
                .iter()
                .find(|(start, ..)| *start == url.start())
                .map_or(url.end(), |(start, link, _)| start + link.len())
                .min(url.end());
            plain.push_str(mark(url.start()..end));
            plain.push_str(&decode_entities(&text[end..url.end()]));
        }
    }
    plain.push_str(&decode_entities(&text[last..]));
    let plain = SPACES.replace_all(&plain, " ");
    NEWLINES.replace_all(&plain, "\n").trim().to_string()
}

/// `text` with HTML's character references decoded.
fn decode_entities(text: &str) -> String {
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

/// Describes a group's items to the model, one per line: by their context,
/// or without one by their kind, title and description.
fn group_prompt(items: &[GroupItem]) -> String {
    let line = |text: &str| -> String {
        let text: String = text.trim().chars().take(MAX_DESCRIPTION).collect();
        text.replace('\n', " ")
    };
    let mut prompt = String::from("Items:\n");
    for item in items.iter().take(MAX_ITEMS) {
        let context = item.context.as_deref().filter(|c| !c.trim().is_empty());
        match context {
            Some(context) => prompt.push_str(&format!("- {}", line(context))),
            None => {
                prompt.push_str(&format!("- [{}] {}", item.kind, item.title));
                let description = item.description.as_deref();
                if let Some(description) = description.filter(|d| !d.trim().is_empty()) {
                    prompt.push_str(&format!(" — {}", line(description)));
                }
            }
        }
        prompt.push('\n');
    }
    prompt
}

/// The text in a reply: its first line, without quotes or a final full
/// stop, cut to `max_length` characters.
fn clean(reply: &str, max_length: usize) -> Option<String> {
    let line = reply.lines().map(str::trim).find(|line| !line.is_empty())?;
    let line = line.trim_matches(|c| matches!(c, '"' | '\'' | '*' | '`'));
    let line = line.strip_suffix('.').unwrap_or(line).trim();
    let text: String = line.chars().take(max_length).collect();
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_replies() {
        assert_eq!(
            clean("Fix the crash\n", MAX_SUMMARY).as_deref(),
            Some("Fix the crash")
        );
        assert_eq!(
            clean("\n\"Review the patch.\"\nBecause...", MAX_SUMMARY).as_deref(),
            Some("Review the patch")
        );
        assert_eq!(
            clean("**Land it**", MAX_SUMMARY).as_deref(),
            Some("Land it")
        );
        assert_eq!(clean(" \n \"\" ", MAX_SUMMARY), None);
        assert_eq!(
            clean(&"a".repeat(200), MAX_SUMMARY).unwrap().len(),
            MAX_SUMMARY
        );
    }

    #[test]
    fn labels_saying_none() {
        for label in [
            "none",
            "None",
            "NONE",
            "None - the text doesn't say",
            "none (no description)",
            "None: unclear",
        ] {
            assert!(says_none(label), "{label}");
        }
        for label in ["Nonexistent page", "None2", "Agenda", "Not none", "Non"] {
            assert!(!says_none(label), "{label}");
        }
    }

    #[test]
    fn hashes_with_the_rules_and_length() {
        let request = json!({ "model": "m", "messages": [] });
        assert_eq!(hash(&request, MAX_LABEL), hash(&request, MAX_LABEL));
        assert_ne!(hash(&request, MAX_LABEL), hash(&request, MAX_SUMMARY));
        assert_ne!(
            hash(&request, MAX_LABEL),
            hash(&json!({ "model": "n", "messages": [] }), MAX_LABEL)
        );
        // Not the request alone, as before the rules were versioned.
        let unversioned: String = Sha256::digest(request.to_string().as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_ne!(hash(&request, MAX_LABEL), unversioned);
    }

    fn summarizer(url: String, pool: SqlitePool) -> Summarizer {
        Summarizer {
            http: reqwest::Client::new(),
            config: SummariesConfig {
                url,
                model: "test-model".to_string(),
            },
            pool,
            used: Mutex::default(),
            sent: AtomicUsize::new(0),
        }
    }

    #[tokio::test]
    async fn only_failing_to_connect_stops_a_pass() {
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let pool = crate::db::connect_in_memory().await.unwrap();
        let item = ItemText {
            source_type: None,
            kind: "task".to_string(),
            title: "Title".to_string(),
            description: None,
        };
        // Nothing listens on the port.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let closed = summarizer(format!("http://127.0.0.1:{port}"), pool.clone());
        let result = closed.item_title(&item, Utc::now()).await;
        assert!(matches!(result, Err(Failure::Pass(_))), "{result:?}");

        let llm = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .up_to_n_times(1)
            .mount(&llm)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "choices": [] })))
            .mount(&llm)
            .await;
        let failing = summarizer(llm.uri(), pool.clone());
        let result = failing.item_title(&item, Utc::now()).await;
        assert!(matches!(result, Err(Failure::Request(_))), "{result:?}");
        // A response without a message.
        let result = failing.item_title(&item, Utc::now()).await;
        assert!(matches!(result, Err(Failure::Request(_))), "{result:?}");
        // Nothing was stored for them.
        let stored: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM generated")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(stored, 0);
    }

    #[tokio::test]
    async fn keeps_what_the_model_wrote_for_a_day() {
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let llm = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{ "message": { "content": "A title" } }],
            })))
            .mount(&llm)
            .await;
        let summarizer = summarizer(llm.uri(), crate::db::connect_in_memory().await.unwrap());
        let item = |title: &str| ItemText {
            source_type: Some("slack".to_string()),
            kind: "task".to_string(),
            title: title.to_string(),
            description: None,
        };
        let asked = || async { llm.received_requests().await.unwrap().len() };
        let start = Utc::now();
        let title = |title: &'static str, hours| {
            let summarizer = &summarizer;
            async move {
                summarizer
                    .item_title(&item(title), start + chrono::TimeDelta::hours(hours))
                    .await
                    .unwrap()
            }
        };
        let forget = |hours| {
            let summarizer = &summarizer;
            async move {
                let (events, _) = tokio::sync::broadcast::channel::<Event>(1);
                pass(
                    summarizer,
                    &events.downgrade(),
                    start + chrono::TimeDelta::hours(hours),
                )
                .await
                .unwrap();
            }
        };

        assert_eq!(
            title("Hi\nPlease review", 0).await.as_deref(),
            Some("A title")
        );
        assert_eq!(asked().await, 1);
        // The same request isn't made again.
        assert_eq!(
            title("Hi\nPlease review", 1).await.as_deref(),
            Some("A title")
        );
        assert_eq!(asked().await, 1);
        // A different one is.
        title("Hi\nPlease merge", 1).await;
        assert_eq!(asked().await, 2);
        // A day after it was last asked for it's forgotten, and made again.
        forget(24).await;
        title("Hi\nPlease review", 24).await;
        assert_eq!(asked().await, 2);
        forget(49).await;
        title("Hi\nPlease review", 49).await;
        assert_eq!(asked().await, 3);
    }

    /// The snippet for each link in `text`, as `label_links` asks.
    fn snippets(text: &str) -> Vec<Option<String>> {
        let links = references::written_links(text);
        links
            .iter()
            .map(|(position, ..)| link_snippet(text, &links, *position))
            .collect()
    }

    fn some(snippets: &[&str]) -> Vec<Option<String>> {
        snippets.iter().map(|s| Some(s.to_string())).collect()
    }

    #[test]
    fn snippets_calendar_html() {
        let triage = concat!(
            r#"<p><span>New sec-high (2 weeks): </span><a href="https://mzl.la/4BkZzp8">https://mzl.la/4BkZzp8</a><span> </span></p>"#,
            r#"<p><span>New bugs (2 weeks, dupe triaged): </span><a href="https://bugzilla.mozilla.org/buglist.cgi?quicksearch=group%3Asecurity%20group%3Afirefox%20creation_ts%3E2w%20whiteboard%3Adeduped%20OR%20creation_ts%3C1d&list_id=18119286" target="_blank"><span><u>https://bugzilla.mozilla.org/buglist.cgi?quicksearch=group%3Asecurity%20group%3Afirefox%20creation_ts%3E2w%20whiteboard%3Adeduped%20OR%20creation_ts%3C1d&amp;list_id=18119286</u></span></a></p>"#,
            r#"<span><span><p><br><span><br>New bugs (2 weeks): </span><a href="https://bugzilla.mozilla.org/buglist.cgi?quicksearch=group%3Asecurity%20group%3Afirefox%20creation_ts%3E2w" target="_blank"><span><u>https://bugzilla.mozilla.org/buglist.cgi?quicksearch=group%3Asecurity%20group%3Afirefox%20creation_ts%3E2w</u></span></a><span> </span></p>"#,
            r#"<br><span>Updated bugs (2 weeks): </span><a href="https://bugzilla.mozilla.org/buglist.cgi?quicksearch=group%3Asecurity%20group%3Afirefox%20delta_ts%3E2w" target="_blank"><span><u>https://bugzilla.mozilla.org/buglist.cgi?quicksearch=group%3Asecurity%20group%3Afirefox%20delta_ts%3E2w</u></span></a></span></span>"#,
        );
        // Each link is written twice, as the href and its text; the first
        // of each is asked about.
        let all = snippets(triage);
        let asked: Vec<Option<String>> = all.into_iter().step_by(2).collect();
        assert_eq!(
            asked,
            some(&[
                "New sec-high (2 weeks): [THIS LINK]",
                "New bugs (2 weeks, dupe triaged): [THIS LINK]",
                "New bugs (2 weeks): [THIS LINK]",
                "Updated bugs (2 weeks): [THIS LINK]",
            ])
        );

        let deep = "<p>Walking through how the scheduler polls sources.</p><p>Background reading on \
             <a href=\"https://docs.rs/tokio/latest/tokio/time/\">Tokio's timers</a>, which the polling loop uses. \
             For the whiteboard we'll sketch on, <a href=\"https://miro.com/app/board/uXjVDemoScheduler=/\">click here</a>.</p>";
        assert_eq!(
            snippets(deep),
            some(&[
                "Background reading on Tokio's timers [THIS LINK]",
                "For the whiteboard we'll sketch on, click here [THIS LINK]",
            ])
        );

        let planning = "<p>We'll go over the numbers in the \
             <a href=\"https://drive.google.com/open?id=1DemoQuarterlyPlanningSheet00000\">quarterly planning sheet</a> \
             and agree next quarter's priorities.</p><p>https://example.com/roadmap</p>";
        assert_eq!(
            snippets(planning),
            [
                Some(
                    "We'll go over the numbers in the quarterly planning sheet [THIS LINK]"
                        .to_string()
                ),
                None,
            ]
        );

        let list = "<ul><li>Travel policy - <a href=\"https://example.com/t\">link</a></li>\
             <li><a href=\"https://example.com/h\">Hotel booking</a></li></ul>";
        assert_eq!(
            snippets(list),
            some(&[
                "Travel policy - link [THIS LINK]",
                "Hotel booking [THIS LINK]"
            ])
        );
    }

    #[test]
    fn snippets_plain_text_and_mrkdwn() {
        let task = "The ellipsis rules are documented at https://developer.mozilla.org/en-US/docs/Web/CSS/text-overflow \
             and the work is tracked on our team's sprint board, https://github.com/orgs/example/projects/7/views/2. \
             Also https://this-host.example.org/x";
        assert_eq!(
            snippets(task),
            some(&[
                "The ellipsis rules are documented at [THIS LINK]",
                "and the work is tracked on our team's sprint board, [THIS LINK]",
                "Also [THIS LINK]",
            ])
        );

        let slack = "Could you fill in <https://forms.example.com/f/abc123|this form> before Friday? \
             Details in <https://wiki.example.com/Offsite>";
        assert_eq!(
            snippets(slack),
            some(&[
                "Could you fill in this form [THIS LINK]",
                "Details in [THIS LINK]"
            ])
        );

        // The line above, when the link's own line says nothing.
        assert_eq!(
            snippets("Agenda:\nhttps://example.com/a\nBoard:\nhttps://example.com/b")[1],
            Some("Board: [THIS LINK]".to_string())
        );
        // What follows, when what's before is short.
        assert_eq!(
            snippets("https://example.com/a is the agenda. Bring snacks."),
            some(&["[THIS LINK] is the agenda."])
        );
        // Nothing to ask about.
        assert_eq!(
            snippets("Join Zoom Meeting\nhttps://example.com/j/123\nMeeting ID: 123"),
            [None]
        );
        assert_eq!(
            snippets("https://example.com/a, (https://example.com/b)"),
            [None, None]
        );
        // A short link is asked about as it's written.
        assert_eq!(
            snippets("Sign up here: https://bit.ly/abc123."),
            some(&["Sign up here: [THIS LINK]"])
        );
    }

    #[test]
    fn snippets_known_links_past_web_links() {
        // The Bugzilla link's match goes past the `'` that ends a web link.
        let text =
            "https://bugzilla.mozilla.org/show_bug.cgi?a='b'&id=123 see https://example.com/x";
        assert_eq!(
            snippets(text),
            some(&["[THIS LINK]'b'&id=123 see", "'b'&id=123 see [THIS LINK]"])
        );
    }

    #[test]
    fn describes_items() {
        let item =
            |kind: &str, title: &str, description: Option<&str>, context: Option<&str>| GroupItem {
                kind: kind.to_string(),
                title: title.to_string(),
                description: description.map(str::to_string),
                context: context.map(str::to_string),
            };
        let items = vec![
            item(
                "issue",
                "Crash on start",
                Some("Bug 1"),
                Some("The user has to answer a needinfo request\non bug 1."),
            ),
            item("issue", "Crash on start", Some("Needinfo\nfrom me"), None),
            item("patch", "Fix crash", None, None),
        ];
        assert_eq!(
            group_prompt(&items),
            "Items:\n\
             - The user has to answer a needinfo request on bug 1.\n\
             - [issue] Crash on start — Needinfo from me\n\
             - [patch] Fix crash\n"
        );
    }
}
