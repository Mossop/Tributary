//! Accounts with external services that sources use, and access tokens for
//! them.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context as _, anyhow, bail};
use serde::Serialize;
use sqlx::SqlitePool;
use tokio::time::Instant;

use crate::events::{Event, Events};
use crate::google::{GoogleClient, GoogleError};

pub const GOOGLE: &str = "google";
pub const GITHUB: &str = "github";
pub const PHABRICATOR: &str = "phabricator";
pub const BUGZILLA: &str = "bugzilla";
/// Slack, through an MCP gateway (e.g. Runlayer).
pub const SLACK: &str = "slack";

/// How long a connect attempt can take before its state expires.
const STATE_LIFETIME: Duration = Duration::from_secs(10 * 60);
/// Access tokens are refreshed this long before they expire.
const EXPIRY_MARGIN: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Serialize, sqlx::FromRow)]
pub struct Account {
    pub id: String,
    pub provider: String,
    #[serde(skip)]
    pub subject: String,
    pub name: String,
    /// Granted OAuth scopes, space separated.
    #[serde(skip)]
    pub scopes: String,
    /// The API the account belongs to, if not the provider's public one.
    pub api_url: Option<String>,
    /// Slack: the workspace id in the to-dos page's URL
    /// (`app.slack.com/client/<id>/to-dos`), if the user gave it.
    pub workspace_id: Option<String>,
}

/// An account to add or update.
pub struct NewAccount<'a> {
    pub provider: &'a str,
    /// The provider's stable id for the account.
    pub subject: &'a str,
    pub name: &'a str,
    /// A refresh token (Google) or access token (GitHub).
    pub secret: &'a str,
    pub scopes: &'a str,
    pub api_url: Option<&'a str>,
    pub workspace_id: Option<&'a str>,
}

impl Account {
    pub fn has_scopes<'a>(&self, scopes: impl IntoIterator<Item = &'a str>) -> bool {
        let granted: Vec<&str> = self.scopes.split_whitespace().collect();
        scopes.into_iter().all(|scope| granted.contains(&scope))
    }
}

pub async fn list_accounts(pool: &SqlitePool) -> sqlx::Result<Vec<Account>> {
    sqlx::query_as(
        "SELECT id, provider, subject, name, scopes, api_url, workspace_id FROM accounts
         ORDER BY provider, name",
    )
    .fetch_all(pool)
    .await
}

pub async fn get_account(pool: &SqlitePool, id: &str) -> sqlx::Result<Option<Account>> {
    sqlx::query_as(
        "SELECT id, provider, subject, name, scopes, api_url, workspace_id FROM accounts WHERE id = ?1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
}

async fn secret(pool: &SqlitePool, id: &str) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT secret FROM accounts WHERE id = ?1")
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// Adds an account, or updates it if the provider's account was already
/// connected. Returns the account's id.
pub async fn save_account(pool: &SqlitePool, account: &NewAccount<'_>) -> sqlx::Result<String> {
    let id = uuid::Uuid::new_v4().simple().to_string();
    sqlx::query_scalar(
        "INSERT INTO accounts (id, provider, subject, name, secret, scopes, api_url, workspace_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (provider, subject) DO UPDATE SET
           name = excluded.name,
           secret = excluded.secret,
           scopes = excluded.scopes,
           api_url = excluded.api_url,
           workspace_id = excluded.workspace_id
         RETURNING id",
    )
    .bind(id)
    .bind(account.provider)
    .bind(account.subject)
    .bind(account.name)
    .bind(account.secret)
    .bind(account.scopes)
    .bind(account.api_url)
    .bind(account.workspace_id)
    .fetch_one(pool)
    .await
}

pub async fn delete_account(pool: &SqlitePool, id: &str) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM accounts WHERE id = ?1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

struct AccessToken {
    token: String,
    expires: Instant,
}

/// Connected accounts: hands out access tokens to sources and tracks connect
/// attempts in progress.
pub struct Accounts {
    pool: SqlitePool,
    google: Option<GoogleClient>,
    tokens: Mutex<HashMap<String, AccessToken>>,
    /// Connect attempts in progress: OAuth state to when it expires, the
    /// redirect URI it was started with and the path to return to.
    pending: Mutex<HashMap<String, (Instant, String, String)>>,
    /// Accounts whose access was revoked or expired, found when refreshing
    /// their access token. Not stored: after a restart sources fetch
    /// straight away and find out again.
    revoked: Mutex<HashSet<String>>,
    events: Events,
}

impl Accounts {
    pub fn new(pool: SqlitePool, google: Option<GoogleClient>, events: Events) -> Self {
        Self {
            pool,
            google,
            tokens: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            revoked: Mutex::new(HashSet::new()),
            events,
        }
    }

    /// Whether the account's access was revoked or expired, so it must be
    /// connected again.
    pub fn is_revoked(&self, account_id: &str) -> bool {
        self.revoked.lock().unwrap().contains(account_id)
    }

    /// Records that the account's access was revoked or expired.
    pub fn mark_revoked(&self, account_id: &str) {
        if self.revoked.lock().unwrap().insert(account_id.to_string()) {
            // Clients show which accounts need reconnecting.
            let _ = self.events.send(Event::SettingsChanged);
        }
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// The Google OAuth client, if Google is configured.
    pub fn google(&self) -> Option<&GoogleClient> {
        self.google.as_ref()
    }

    /// Starts a connect attempt that redirects back to `redirect_uri`, and
    /// then to `return_to` on the dashboard, returning its OAuth state.
    pub fn begin_connect(&self, redirect_uri: &str, return_to: &str) -> String {
        let state = uuid::Uuid::new_v4().simple().to_string();
        let now = Instant::now();
        let mut pending = self.pending.lock().unwrap();
        pending.retain(|_, (expires, _, _)| *expires > now);
        pending.insert(
            state.clone(),
            (
                now + STATE_LIFETIME,
                redirect_uri.to_string(),
                return_to.to_string(),
            ),
        );
        state
    }

    /// Ends a connect attempt, returning the redirect URI and the path to
    /// return to it started with. None if the state is unknown or expired.
    pub fn finish_connect(&self, state: &str) -> Option<(String, String)> {
        self.pending
            .lock()
            .unwrap()
            .remove(state)
            .filter(|(expires, _, _)| *expires > Instant::now())
            .map(|(_, redirect_uri, return_to)| (redirect_uri, return_to))
    }

    /// Forgets the cached access token and revocation for an account, e.g.
    /// after it was reconnected or removed.
    pub fn forget(&self, account_id: &str) {
        self.tokens.lock().unwrap().remove(account_id);
        self.revoked.lock().unwrap().remove(account_id);
    }

    /// A token account (e.g. GitHub) and its token. `provider_name` is used
    /// in errors, e.g. "GitHub".
    pub async fn token(
        &self,
        account_id: &str,
        provider: &str,
        provider_name: &str,
    ) -> anyhow::Result<(Account, String)> {
        let account = get_account(&self.pool, account_id)
            .await?
            .ok_or_else(|| anyhow!("the account was removed"))?;
        if account.provider != provider {
            bail!("`{}` isn't a {provider_name} account", account.name);
        }
        if self.is_revoked(account_id) {
            bail!(
                "{provider_name} account {} needs reconnecting in settings",
                account.name
            );
        }
        let token = secret(&self.pool, account_id)
            .await?
            .context("the account was removed")?;
        Ok((account, token))
    }

    /// A Google access token for the account, refreshed if needed.
    pub async fn access_token(&self, account_id: &str) -> anyhow::Result<String> {
        if let Some(token) = self.tokens.lock().unwrap().get(account_id)
            && token.expires > Instant::now()
        {
            return Ok(token.token.clone());
        }

        let account = get_account(&self.pool, account_id)
            .await?
            .ok_or_else(|| anyhow!("the account was removed"))?;
        if account.provider != GOOGLE {
            bail!("unknown account provider `{}`", account.provider);
        }
        let google = self
            .google
            .as_ref()
            .ok_or_else(|| anyhow!("Google isn't configured on the server"))?;
        let refresh_token = secret(&self.pool, account_id)
            .await?
            .context("the account was removed")?;
        let tokens = match google.refresh(&refresh_token).await {
            Ok(tokens) => tokens,
            Err(GoogleError::Revoked) => {
                self.mark_revoked(account_id);
                bail!(
                    "Google account {} needs reconnecting in settings",
                    account.name
                );
            }
            Err(error) => {
                return Err(anyhow!(error).context("couldn't refresh the Google access token"));
            }
        };

        let expires = Instant::now() + tokens.expires_in().saturating_sub(EXPIRY_MARGIN);
        self.tokens.lock().unwrap().insert(
            account_id.to_string(),
            AccessToken {
                token: tokens.access_token.clone(),
                expires,
            },
        );
        Ok(tokens.access_token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    fn google<'a>(subject: &'a str, name: &'a str, secret: &'a str) -> NewAccount<'a> {
        NewAccount {
            provider: GOOGLE,
            subject,
            name,
            secret,
            scopes: "openid",
            api_url: None,
            workspace_id: None,
        }
    }

    #[tokio::test]
    async fn saves_and_updates_accounts() {
        let pool = db::connect_in_memory().await.unwrap();
        let id = save_account(&pool, &google("sub1", "a@example.com", "r1"))
            .await
            .unwrap();
        let again = save_account(&pool, &google("sub1", "b@example.com", "r2"))
            .await
            .unwrap();
        assert_eq!(id, again);
        let accounts = list_accounts(&pool).await.unwrap();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].name, "b@example.com");
        assert_eq!(secret(&pool, &id).await.unwrap().as_deref(), Some("r2"));

        save_account(&pool, &google("sub2", "c@example.com", "r3"))
            .await
            .unwrap();
        assert_eq!(list_accounts(&pool).await.unwrap().len(), 2);

        delete_account(&pool, &id).await.unwrap();
        assert_eq!(get_account(&pool, &id).await.unwrap(), None);
    }

    #[test]
    fn checks_scopes() {
        let account = Account {
            id: "a".into(),
            provider: GOOGLE.into(),
            subject: "s".into(),
            name: "n".into(),
            scopes: "openid email https://www.googleapis.com/auth/tasks.readonly".into(),
            api_url: None,
            workspace_id: None,
        };
        assert!(account.has_scopes(["email", "https://www.googleapis.com/auth/tasks.readonly"]));
        assert!(!account.has_scopes(["https://www.googleapis.com/auth/gmail.readonly"]));
    }

    async fn accounts() -> Accounts {
        Accounts::new(
            db::connect_in_memory().await.unwrap(),
            None,
            crate::events::channel(),
        )
    }

    #[tokio::test]
    async fn connect_states_are_single_use() {
        let accounts = accounts().await;
        let state = accounts.begin_connect("http://dash.test/back", "/settings");
        assert_eq!(accounts.finish_connect("other"), None);
        assert_eq!(
            accounts.finish_connect(&state),
            Some(("http://dash.test/back".to_string(), "/settings".to_string()))
        );
        assert_eq!(accounts.finish_connect(&state), None);
    }

    #[tokio::test]
    async fn connect_states_expire() {
        let accounts = accounts().await;
        tokio::time::pause();
        let state = accounts.begin_connect("http://dash.test/back", "/settings");
        tokio::time::advance(STATE_LIFETIME + Duration::from_secs(1)).await;
        assert_eq!(accounts.finish_connect(&state), None);
    }
}
