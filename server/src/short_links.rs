//! Resolves links to link shorteners (bit.ly, mzl.la, forms.gle etc.) in
//! items' references to where they lead, so they match other links there.
//!
//! After each fetch, the scheduler sends a HEAD request to each link not
//! resolved in the last week and follows its redirects until one leads
//! away from the shorteners. It stops there rather than at the final
//! address, since e.g. a private Doc's link redirects on to a sign in page.
//! Where each leads, or that it didn't redirect, is kept in `short_links`;
//! failures aren't, so they're tried again after the next fetch.

use std::collections::HashMap;
use std::time::Duration;

use anyhow::anyhow;
use chrono::{DateTime, TimeDelta, Utc};
use futures::{StreamExt as _, stream};
use reqwest::{Url, redirect};
use sqlx::SqlitePool;
use tracing::warn;

use crate::db;
use crate::sources::references::{self, SHORTENERS};
use crate::sources::{ITEM_REQUESTS, SourceItem};

/// How long where a link leads is used before it's resolved again.
const FRESH_FOR: TimeDelta = TimeDelta::weeks(1);
/// The most redirects followed between shorteners.
const MAX_REDIRECTS: usize = 10;
const TIMEOUT: Duration = Duration::from_secs(10);

pub struct ShortLinks {
    pool: SqlitePool,
    http: reqwest::Client,
    shorteners: Vec<String>,
    /// Held while resolving, so sources fetching at once (e.g. on start)
    /// don't each resolve the links they share.
    resolving: tokio::sync::Mutex<()>,
}

impl ShortLinks {
    pub fn new(pool: SqlitePool) -> Self {
        Self::with_shorteners(pool, SHORTENERS.iter().map(|s| s.to_string()).collect())
    }

    /// Resolving links to `shorteners` hosts (and their subdomains) instead
    /// of `SHORTENERS`, for tests.
    pub fn with_shorteners(pool: SqlitePool, shorteners: Vec<String>) -> Self {
        let http = reqwest::Client::builder()
            .redirect(redirect::Policy::none())
            .timeout(TIMEOUT)
            .user_agent("Tributary")
            .build()
            .expect("HTTP client builds");
        Self {
            pool,
            http,
            shorteners,
            resolving: tokio::sync::Mutex::new(()),
        }
    }

    /// Replaces `items`' references to links to shorteners with references
    /// to where they lead (see [`references::Reference::resolve`]).
    /// Failures are logged, and those links are tried again after the next
    /// fetch.
    pub async fn resolve(&self, items: &mut [SourceItem], now: DateTime<Utc>) {
        let mut urls: Vec<&str> = items
            .iter()
            .flat_map(|item| &item.references)
            .filter_map(|reference| reference.short_link(&self.shorteners))
            .collect();
        if urls.is_empty() {
            return;
        }
        urls.sort_unstable();
        urls.dedup();
        let targets = match self.targets(urls, now).await {
            Ok(targets) => targets,
            Err(error) => {
                warn!(%error, "couldn't resolve short links");
                HashMap::new()
            }
        };
        for item in items {
            let mut resolved = Vec::new();
            for reference in std::mem::take(&mut item.references) {
                let reference = match reference.short_link(&self.shorteners) {
                    Some(url) => {
                        let target = targets.get(url).cloned().flatten();
                        reference.resolve(target.as_deref())
                    }
                    None => Some(reference),
                };
                if let Some(reference) = reference {
                    references::push(&mut resolved, reference);
                }
            }
            item.references = resolved;
        }
    }

    /// Where `urls` lead, resolving those that weren't in the last week.
    async fn targets(
        &self,
        mut urls: Vec<&str>,
        now: DateTime<Utc>,
    ) -> anyhow::Result<HashMap<String, Option<String>>> {
        let all = urls.clone();
        let _resolving = self.resolving.lock().await;
        let fresh = db::short_links_checked_since(&self.pool, &urls, now - FRESH_FOR).await?;
        urls.retain(|url| !fresh.contains(*url));

        // Owned URLs: borrowed ones fail to compile in the spawned task.
        let urls: Vec<String> = urls.into_iter().map(str::to_string).collect();
        let mut lookups = stream::iter(urls)
            .map(|url| async move {
                let target = self.target(&url).await;
                (url, target)
            })
            .buffered(ITEM_REQUESTS);
        while let Some((url, target)) = lookups.next().await {
            match target {
                Ok(target) => db::save_short_link(&self.pool, &url, target.as_deref(), now).await?,
                Err(error) => warn!(
                    url,
                    error = format!("{error:#}"),
                    "couldn't resolve short link"
                ),
            }
        }
        Ok(db::short_link_targets(&self.pool, &all).await?)
    }

    /// The first address `url`'s redirects lead to that isn't a shortener's,
    /// or None if one didn't redirect.
    async fn target(&self, url: &str) -> anyhow::Result<Option<String>> {
        let mut url = Url::parse(url)?;
        for _ in 0..MAX_REDIRECTS {
            let response = self.http.head(url.clone()).send().await?;
            if !response.status().is_redirection() {
                return Ok(None);
            }
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .ok_or_else(|| anyhow!("{} redirected nowhere", response.status()))?
                .to_str()?;
            url = url.join(location)?;
            let host = match (url.host_str(), url.port()) {
                (Some(host), Some(port)) => format!("{host}:{port}"),
                (Some(host), None) => host.to_string(),
                (None, _) => return Err(anyhow!("redirected to {url}")),
            };
            if !references::is_shortened(&host, &self.shorteners) {
                return Ok(Some(url.into()));
            }
        }
        Err(anyhow!("more than {MAX_REDIRECTS} redirects"))
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::sources::ItemKind;
    use crate::sources::references::{Reference, bugzilla, web};

    fn item(references: Vec<Reference>) -> SourceItem {
        SourceItem {
            editable_description: None,
            id: "1".to_string(),
            kind: ItemKind::Task,
            title: "Item".into(),
            url: "https://example.com/item".to_string(),
            icon: None,
            modified: Utc.timestamp_opt(0, 0).unwrap(),
            created: None,
            description: None,
            due: None,
            actions: Vec::new(),
            scheduled: None,
            due_from: None,
            references,
            link: None,
            context: None,
        }
    }

    fn redirect(to: &str) -> ResponseTemplate {
        ResponseTemplate::new(301).insert_header("location", to)
    }

    async fn setup() -> (MockServer, ShortLinks) {
        let server = MockServer::start().await;
        let pool = db::connect_in_memory().await.unwrap();
        let links = ShortLinks::with_shorteners(pool, vec!["127.0.0.1".to_string()]);
        (server, links)
    }

    #[tokio::test]
    async fn resolves_through_shorteners() {
        let (server, links) = setup().await;
        Mock::given(method("HEAD"))
            .and(path("/bug"))
            .respond_with(redirect("/next"))
            .expect(1)
            .mount(&server)
            .await;
        // Another shortener's, followed on.
        Mock::given(method("HEAD"))
            .and(path("/next"))
            .respond_with(redirect("https://bugzilla.mozilla.org/show_bug.cgi?id=5"))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("HEAD"))
            .and(path("/page"))
            .respond_with(redirect("https://example.com/page#top"))
            .mount(&server)
            .await;
        Mock::given(method("HEAD"))
            .and(path("/gone"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("HEAD"))
            .and(path("/broken"))
            .respond_with(ResponseTemplate::new(301))
            .mount(&server)
            .await;
        let uri = server.uri();
        let short = |path: &str| web(&format!("{uri}{path}")).unwrap();
        let candidate = |path: &str| Reference {
            source: "short_link".to_string(),
            ..short(path)
        };
        let now = Utc.timestamp_opt(1_000_000, 0).unwrap();

        let mut items = [
            item(vec![
                web("https://example.com/item").unwrap(),
                short("/bug"),
                bugzilla(5),
                short("/page"),
                short("/gone"),
                short("/broken"),
            ]),
            item(vec![
                candidate("/bug"),
                candidate("/page"),
                candidate("/gone"),
            ]),
        ];
        links.resolve(&mut items, now).await;
        assert_eq!(
            items[0].references,
            [
                web("https://example.com/item").unwrap(),
                bugzilla(5),
                web("https://example.com/page").unwrap(),
                short("/gone"),
                short("/broken"),
            ]
        );
        // Only kept if they lead to known places.
        assert_eq!(items[1].references, [bugzilla(5)]);

        // Remembered, so resolving again doesn't ask (`expect(1)`).
        let mut items = [item(vec![short("/bug")])];
        links.resolve(&mut items, now).await;
        assert_eq!(items[0].references, [bugzilla(5)]);
    }
}
