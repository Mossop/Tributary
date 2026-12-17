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
//! message) in `generated`, so a request is only made once. Anything that
//! changes what the model is told, including the instructions, makes a new
//! request. Entries unused for [`KEEP`] are deleted.
//!
//! Each group item is described by its source's [`SourceItem::context`],
//! saying why it needs the user. Text is written one request at a time in
//! the background, after any event (a fetch, a join), so it never holds up
//! storing items: each pass asks for every item's and group's text, which
//! is quick for those already written, and stores what changed. A title the
//! user gave a group is shown instead of its summary.
//!
//! Links in an item's or event's [`SourceItem::links_text`] to places that
//! can't otherwise be named (other web links, and Drive files no account can
//! see) get labels saying what they are, from what the text says about
//! them, in `link_labels`, which fetches don't replace.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use sqlx::{FromRow, SqlitePool};
use tokio::sync::broadcast::WeakSender;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tracing::{info, warn};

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

/// Links' labels are cut to this many characters.
const MAX_LABEL: usize = 60;

/// Text longer than this many characters is cut to this many around the
/// link the model labels.
const MAX_LINKS_TEXT: usize = 4000;

const GROUP_INSTRUCTIONS: &str = include_str!("prompts/group_titles.txt");
const TITLE_INSTRUCTIONS: &str = include_str!("prompts/title.txt");
const DESCRIPTION_INSTRUCTIONS: &str = include_str!("prompts/description.txt");
const LINK_LABEL_INSTRUCTIONS: &str = include_str!("prompts/link_label.txt");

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
    };
    tokio::spawn(async move {
        loop {
            if let Err(error) = pass(&summarizer, &events, Utc::now()).await {
                warn!(%error, "failed to summarize");
            }
            match rx.recv().await {
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            }
            // One pass covers everything that happened meanwhile.
            while let Ok(_) | Err(TryRecvError::Lagged(_)) = rx.try_recv() {}
        }
    });
}

/// Brings every summarizable item's title and description, then every
/// group's summary, up to date, stopping at the first failure, then forgets
/// what the model wrote that wasn't asked for within [`KEEP`].
async fn pass(
    summarizer: &Summarizer,
    events: &WeakSender<Event>,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    summarize_items(summarizer, events, now).await?;
    summarize_groups(summarizer, events, now).await?;
    label_links(summarizer, events, now).await?;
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
        if item.title_summarizable
            && let Some(title) = summarizer.item_title(&item.text, now).await?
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
            && let Some(description) = summarizer.item_description(&item.text, now).await?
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
        if updated && let Some(events) = events.upgrade() {
            let _ = events.send(Event::SourceUpdated {
                source_id: item.source_id,
            });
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
         JOIN items i ON i.url = m.url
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
             FROM group_members m JOIN items i ON i.url = m.url
             WHERE m.group_id = ?1 ORDER BY m.url, i.context",
        )
        .bind(group)
        .fetch_all(pool)
        .await?;
        let Some(summary) = summarizer.group_title(&items, now).await? else {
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
        if let Some(events) = events.upgrade() {
            let _ = events.send(Event::GroupStateChanged { group_id: group });
        }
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
    /// The title shown, which for items may be the model's: their original
    /// may be the whole text, repeating `links_text`.
    title: String,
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
        "SELECT 'event' AS owner, source_id, event_id AS owner_id, title, links_text, refs,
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
                title, links_text, refs, '{}' AS attachments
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
        if references::only_links(&owner.links_text) {
            continue;
        }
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
        for (position, link, reference) in written {
            let reference = match reference.short_link(&SHORTENERS) {
                Some(url) => {
                    let target = targets.get(url).cloned().flatten();
                    match reference.clone().resolve(target.as_deref()) {
                        Some(reference) => reference,
                        None => continue,
                    }
                }
                None => reference,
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
            let label = summarizer
                .link_label(&owner.title, &owner.links_text, &link, position, now)
                .await?;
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
        if updated && let Some(events) = events.upgrade() {
            let _ = events.send(Event::SourceUpdated {
                source_id: owner.source_id,
            });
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

/// Writes text with the model, or gives what it wrote before for the same
/// request.
struct Summarizer {
    http: reqwest::Client,
    config: SummariesConfig,
    pool: SqlitePool,
}

impl Summarizer {
    /// A title for a group of `items`.
    async fn group_title(
        &self,
        items: &[GroupItem],
        now: DateTime<Utc>,
    ) -> anyhow::Result<Option<String>> {
        self.generate(
            GROUP_INSTRUCTIONS,
            &group_prompt(items),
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
    ) -> anyhow::Result<Option<String>> {
        self.generate(TITLE_INSTRUCTIONS, &item_prompt(item), 32, MAX_SUMMARY, now)
            .await
    }

    /// A description for an item, from its original description.
    async fn item_description(
        &self,
        item: &ItemText,
        now: DateTime<Utc>,
    ) -> anyhow::Result<Option<String>> {
        self.generate(
            DESCRIPTION_INSTRUCTIONS,
            &item_prompt(item),
            80,
            MAX_ITEM_DESCRIPTION,
            now,
        )
        .await
    }

    /// A label for `link`, as it's written at byte `position` of `text`,
    /// the text of an item or event called `title`. `None` if the model says the text doesn't
    /// say what it is, by replying `none`, or gives nothing.
    async fn link_label(
        &self,
        title: &str,
        text: &str,
        link: &str,
        position: usize,
        now: DateTime<Utc>,
    ) -> anyhow::Result<Option<String>> {
        self.generate(
            LINK_LABEL_INSTRUCTIONS,
            &link_prompt(title, text, link, position),
            16,
            MAX_LABEL,
            now,
        )
        .await
        .map(|label| label.filter(|label| !label.eq_ignore_ascii_case("none")))
    }

    /// What the model writes for `user` with the instructions `system`,
    /// cut to `max_length` characters: what it wrote before for the same
    /// request, or else its reply now. `None` if it gave nothing usable.
    async fn generate(
        &self,
        system: &str,
        user: &str,
        max_tokens: u32,
        max_length: usize,
        now: DateTime<Utc>,
    ) -> anyhow::Result<Option<String>> {
        let request = json!({
            "model": self.config.model,
            "messages": [
                { "role": "system", "content": system },
                { "role": "user", "content": user },
            ],
            "temperature": 0,
            "max_tokens": max_tokens,
            "stream": false,
        });
        let hash = hash(&request);
        let now = now.timestamp_millis();
        let known: Option<(Option<String>,)> =
            sqlx::query_as("UPDATE generated SET used = ?2 WHERE hash = ?1 RETURNING text")
                .bind(&hash)
                .bind(now)
                .fetch_optional(&self.pool)
                .await?;
        if let Some((text,)) = known {
            return Ok(text);
        }
        let started = Instant::now();
        let reply = self.complete(&request).await?;
        let text = clean(&reply, max_length);
        info!(
            text,
            ms = started.elapsed().as_millis() as u64,
            "generated text"
        );
        sqlx::query("INSERT OR REPLACE INTO generated (hash, text, used) VALUES (?1, ?2, ?3)")
            .bind(&hash)
            .bind(&text)
            .bind(now)
            .execute(&self.pool)
            .await?;
        Ok(text)
    }

    /// The model's reply to a chat completions `request`.
    async fn complete(&self, request: &Value) -> anyhow::Result<String> {
        let url = format!("{}/chat/completions", self.config.url.trim_end_matches('/'));
        let response: Value = self
            .http
            .post(&url)
            .json(request)
            .send()
            .await
            .with_context(|| format!("POST {url}"))?
            .error_for_status()?
            .json()
            .await?;
        let content = response["choices"][0]["message"]["content"]
            .as_str()
            .context("no message in the response")?;
        Ok(content.to_string())
    }
}

/// A request's SHA-256 hash, in hex.
fn hash(request: &Value) -> String {
    Sha256::digest(request.to_string().as_bytes())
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

/// Asks the model about `link`, written at byte `position` of `text`, the
/// text of an item or event called `title`: the whole text if it's short
/// enough, else [`MAX_LINKS_TEXT`] characters around the link. The link comes last, so the model's server can
/// reuse what it made of the rest for the text's other links.
fn link_prompt(title: &str, text: &str, link: &str, position: usize) -> String {
    let length = text.chars().count();
    let text: String = if length <= MAX_LINKS_TEXT {
        text.to_string()
    } else {
        let middle = text[..position].chars().count() + link.chars().count() / 2;
        let start = middle
            .saturating_sub(MAX_LINKS_TEXT / 2)
            .min(length - MAX_LINKS_TEXT);
        text.chars().skip(start).take(MAX_LINKS_TEXT).collect()
    };
    format!("Title: {title}\nText:\n{text}\n\nLink: {link}\n")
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
        let summarizer = Summarizer {
            http: reqwest::Client::new(),
            config: SummariesConfig {
                url: llm.uri(),
                model: "test-model".to_string(),
            },
            pool: crate::db::connect_in_memory().await.unwrap(),
        };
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
