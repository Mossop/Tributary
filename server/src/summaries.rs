//! Titles for groups of several items, written by an LLM from all of their
//! items, so a group shows what the work is rather than its lead's title.
//!
//! The model is served by an OpenAI-compatible chat completions API (Ollama,
//! llama.cpp's `llama-server`), configured in `[summaries]`. Each item is
//! described by its source's [`SourceItem::context`], saying why it needs
//! the user. A summary is stored with the URLs and contexts of the items it
//! was made from (`summary_of`) and made again whenever they change, e.g.
//! when an item joins the group or a revision is accepted. Summaries are
//! made one at a time in
//! the background, after any event (a fetch, a join), so they never hold up
//! storing items. A title the user gave the group is shown instead.

use std::time::{Duration, Instant};

use anyhow::Context as _;
use serde_json::{Value, json};
use sqlx::{FromRow, SqlitePool};
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tracing::{info, warn};

use crate::config::SummariesConfig;
use crate::events::{Event, Events};
#[cfg(doc)]
use crate::sources::SourceItem;

/// How long the model gets to answer. It's on a CPU, so be generous.
const TIMEOUT: Duration = Duration::from_secs(60);

/// At most this many of a group's items are described to the model.
const MAX_ITEMS: usize = 20;

/// Contexts and descriptions are cut to this many characters.
const MAX_DESCRIPTION: usize = 300;

/// Summaries are cut to this many characters.
const MAX_SUMMARY: usize = 120;

const INSTRUCTIONS: &str = include_str!("prompt.txt");

/// An item as the model is told about it.
#[derive(Debug, FromRow)]
struct Item {
    kind: String,
    title: String,
    description: Option<String>,
    context: Option<String>,
}

/// Starts making summaries in the background. It stops when every sender of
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
            if let Err(error) = summarizer.pass(&events).await {
                warn!(%error, "failed to summarize groups");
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

struct Summarizer {
    http: reqwest::Client,
    config: SummariesConfig,
    pool: SqlitePool,
}

impl Summarizer {
    /// Summarizes every group of several items whose items, or their
    /// contexts, changed since its summary was made, stopping at the first
    /// failure.
    async fn pass(&self, events: &tokio::sync::broadcast::WeakSender<Event>) -> anyhow::Result<()> {
        // Every copy of an item (several sources may list it) counts, as
        // each says why it's listed.
        let stale: Vec<(i64, String)> = sqlx::query_as(
            "SELECT g.id, m.items FROM groups g
             JOIN (
                 SELECT m.group_id,
                        json_group_array(json_array(m.url, i.context) ORDER BY m.url, i.context)
                            AS items,
                        COUNT(DISTINCT m.url) AS count
                 FROM group_members m JOIN items i ON i.url = m.url
                 GROUP BY m.group_id
             ) m ON m.group_id = g.id
             WHERE m.count > 1 AND g.summary_of IS NOT m.items
             ORDER BY g.id",
        )
        .fetch_all(&self.pool)
        .await?;
        for (group, key) in stale {
            let items: Vec<Item> = sqlx::query_as(
                "SELECT DISTINCT i.kind, i.title, i.description, i.context
                 FROM group_members m JOIN items i ON i.url = m.url
                 WHERE m.group_id = ?1 ORDER BY m.url, i.context",
            )
            .bind(group)
            .fetch_all(&self.pool)
            .await?;
            let started = Instant::now();
            let summary = self.summarize(&items).await?;
            info!(
                group,
                summary,
                ms = started.elapsed().as_millis() as u64,
                "summarized group"
            );
            // If the group's items changed meanwhile `summary_of` won't match
            // and the next pass makes it again.
            sqlx::query("UPDATE groups SET summary = ?2, summary_of = ?3 WHERE id = ?1")
                .bind(group)
                .bind(&summary)
                .bind(&key)
                .execute(&self.pool)
                .await?;
            if let Some(events) = events.upgrade() {
                let _ = events.send(Event::GroupStateChanged { group_id: group });
            }
        }
        Ok(())
    }

    /// Asks the model for a title for `items`.
    async fn summarize(&self, items: &[Item]) -> anyhow::Result<String> {
        let url = format!("{}/chat/completions", self.config.url.trim_end_matches('/'));
        let response: Value = self
            .http
            .post(&url)
            .json(&json!({
                "model": self.config.model,
                "messages": [
                    { "role": "system", "content": INSTRUCTIONS },
                    { "role": "user", "content": prompt(items) },
                ],
                "temperature": 0,
                "max_tokens": 32,
                "stream": false,
            }))
            .send()
            .await
            .with_context(|| format!("POST {url}"))?
            .error_for_status()?
            .json()
            .await?;
        let content = response["choices"][0]["message"]["content"]
            .as_str()
            .context("no message in the response")?;
        clean(content).context("the model gave an empty title")
    }
}

/// Describes the items to the model, one per line: by their context, or
/// without one by their kind, title and description.
fn prompt(items: &[Item]) -> String {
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

/// The title in a reply: its first line, without quotes or a final full
/// stop.
fn clean(reply: &str) -> Option<String> {
    let line = reply.lines().map(str::trim).find(|line| !line.is_empty())?;
    let line = line.trim_matches(|c| matches!(c, '"' | '\'' | '*' | '`'));
    let line = line.strip_suffix('.').unwrap_or(line).trim();
    let title: String = line.chars().take(MAX_SUMMARY).collect();
    (!title.is_empty()).then_some(title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_replies() {
        assert_eq!(clean("Fix the crash\n").as_deref(), Some("Fix the crash"));
        assert_eq!(
            clean("\n\"Review the patch.\"\nBecause...").as_deref(),
            Some("Review the patch")
        );
        assert_eq!(clean("**Land it**").as_deref(), Some("Land it"));
        assert_eq!(clean(" \n \"\" "), None);
        assert_eq!(clean(&"a".repeat(200)).unwrap().len(), MAX_SUMMARY);
    }

    #[test]
    fn describes_items() {
        let item =
            |kind: &str, title: &str, description: Option<&str>, context: Option<&str>| Item {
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
            prompt(&items),
            "Items:\n\
             - The user has to answer a needinfo request on bug 1.\n\
             - [issue] Crash on start — Needinfo from me\n\
             - [patch] Fix crash\n"
        );
    }
}
