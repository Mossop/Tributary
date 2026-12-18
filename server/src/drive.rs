//! Looks up the Google Drive files items and events refer to, for their
//! names and icons.
//!
//! References to files are only ids (see [`crate::sources::references`]), so
//! after each fetch the scheduler looks up the files that weren't looked up
//! in the last hour, trying the source's own Google account first and then
//! every other one. What's found, or that no account can see a file, is kept
//! in `drive_files` and used when items and events are listed.

use std::sync::Arc;

use anyhow::{Context as _, anyhow};
use chrono::{DateTime, TimeDelta, Utc};
use futures::{StreamExt as _, stream};
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::Value;
use tracing::warn;

use crate::accounts::{self, Account, Accounts, GOOGLE};
use crate::db::{self, DriveFile};
use crate::sources::ITEM_REQUESTS;
use crate::sources::references::Reference;

/// Reading the names and icons of any file the account can see.
pub const SCOPE: &str = "https://www.googleapis.com/auth/drive.metadata.readonly";
/// How long what's known about a file is used before it's looked up again.
const FRESH_FOR: TimeDelta = TimeDelta::hours(1);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct File {
    name: String,
    web_view_link: Option<String>,
    icon_link: Option<String>,
}

pub struct Drive {
    accounts: Arc<Accounts>,
    http: reqwest::Client,
    api_url: String,
    /// Held while looking up, so sources fetching at once (e.g. on start)
    /// don't each look up the files they share.
    looking_up: tokio::sync::Mutex<()>,
}

impl Drive {
    /// None if Google isn't configured.
    pub fn new(accounts: Arc<Accounts>) -> Option<Self> {
        let google = accounts.google()?;
        Some(Self {
            http: google.http().clone(),
            api_url: google
                .config
                .drive_api_url
                .trim_end_matches('/')
                .to_string(),
            accounts,
            looking_up: tokio::sync::Mutex::new(()),
        })
    }

    /// Looks up the files `references` (a source's items' and events') refer
    /// to that weren't in the last hour, trying the Google account
    /// `preferred` first. Failures are logged, and those files are tried
    /// again after the next fetch.
    pub async fn look_up(
        &self,
        references: Vec<&Reference>,
        preferred: Option<&str>,
        now: DateTime<Utc>,
    ) {
        if let Err(error) = self.try_look_up(references, preferred, now).await {
            warn!(%error, "couldn't look up Drive files");
        }
    }

    async fn try_look_up(
        &self,
        references: Vec<&Reference>,
        preferred: Option<&str>,
        now: DateTime<Utc>,
    ) -> anyhow::Result<()> {
        let pool = self.accounts.pool();
        let mut ids: Vec<&str> = references
            .into_iter()
            .filter_map(Reference::drive_file)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            return Ok(());
        }
        let _looking_up = self.looking_up.lock().await;
        let fresh = db::drive_files_checked_since(pool, &ids, now - FRESH_FOR).await?;
        ids.retain(|id| !fresh.contains(*id));
        if ids.is_empty() {
            return Ok(());
        }

        let mut accounts: Vec<Account> = accounts::list_accounts(pool)
            .await?
            .into_iter()
            .filter(|a| {
                a.provider == GOOGLE && a.has_scopes([SCOPE]) && !self.accounts.is_revoked(&a.id)
            })
            .collect();
        // A stable sort, so the rest stay in order.
        accounts.sort_by_key(|a| Some(a.id.as_str()) != preferred);
        // Without an account that can look, nothing is known either way.
        if accounts.is_empty() {
            return Ok(());
        }

        let accounts = &accounts;
        // Owned ids: borrowed ones fail to compile in the spawned task.
        let ids: Vec<String> = ids.into_iter().map(str::to_string).collect();
        let mut lookups = stream::iter(ids)
            .map(|id| async move {
                let found = self.file(accounts, &id).await;
                (id, found)
            })
            .buffered(ITEM_REQUESTS);
        while let Some((id, found)) = lookups.next().await {
            let id = id.as_str();
            let file = match found {
                Ok(file) => file.map(|file| DriveFile {
                    name: file.name,
                    url: file.web_view_link,
                    icon: file.icon_link,
                }),
                Err(error) => {
                    warn!(
                        file = id,
                        error = format!("{error:#}"),
                        "couldn't look up Drive file"
                    );
                    continue;
                }
            };
            db::save_drive_file(pool, id, file.as_ref(), now).await?;
        }
        Ok(())
    }

    /// The file `id` from the first of `accounts` that can see it, or None
    /// if none can. An error if any account failed and none could see it.
    async fn file(&self, accounts: &[Account], id: &str) -> anyhow::Result<Option<File>> {
        let mut failure = None;
        for account in accounts {
            match self.file_for(account, id).await {
                Ok(Some(file)) => return Ok(Some(file)),
                Ok(None) => {}
                Err(error) => failure = Some(error),
            }
        }
        match failure {
            Some(error) => Err(error),
            None => Ok(None),
        }
    }

    /// The file `id` if `account` can see it.
    async fn file_for(&self, account: &Account, id: &str) -> anyhow::Result<Option<File>> {
        let response = self
            .accounts
            .send_google(&account.id, || {
                self.http
                    .get(format!("{}/files/{id}", self.api_url))
                    .query(&[
                        ("fields", "name,webViewLink,iconLink"),
                        ("supportsAllDrives", "true"),
                    ])
            })
            .await?;
        let status = response.status();
        // Drive says files the account can't see don't exist.
        if status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            let body: Value = response.json().await.unwrap_or_default();
            let message = body["error"]["message"].as_str().unwrap_or_default();
            return Err(anyhow!("Google Drive returned {status}: {message}"));
        }
        response
            .json()
            .await
            .map(Some)
            .context("unexpected response from Google Drive")
    }
}
