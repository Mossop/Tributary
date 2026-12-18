//! Accounts with external services that sources use, and access tokens for
//! them.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context as _, anyhow, bail};
use chrono::{DateTime, Utc};
use reqwest::StatusCode;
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

/// A connect attempt in progress: when it expires, the redirect URI it was
/// started with, the path to return to and the account being reconnected,
/// if any.
type PendingConnect = (Instant, String, String, Option<String>);

struct AccessToken {
    token: String,
    /// Wall-clock time, as a monotonic clock stops while the machine sleeps
    /// and the token would seem good long after it expired.
    expires: DateTime<Utc>,
}

/// Connected accounts: hands out access tokens to sources and tracks connect
/// attempts in progress.
pub struct Accounts {
    pool: SqlitePool,
    google: Option<GoogleClient>,
    tokens: Mutex<HashMap<String, AccessToken>>,
    /// Connect attempts in progress, by OAuth state.
    pending: Mutex<HashMap<String, PendingConnect>>,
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
    /// `account` is the account being reconnected, if any.
    pub fn begin_connect(
        &self,
        redirect_uri: &str,
        return_to: &str,
        account: Option<&str>,
    ) -> String {
        let state = uuid::Uuid::new_v4().simple().to_string();
        let now = Instant::now();
        let mut pending = self.pending.lock().unwrap();
        pending.retain(|_, (expires, _, _, _)| *expires > now);
        pending.insert(
            state.clone(),
            (
                now + STATE_LIFETIME,
                redirect_uri.to_string(),
                return_to.to_string(),
                account.map(String::from),
            ),
        );
        state
    }

    /// Ends a connect attempt, returning the redirect URI, the path to
    /// return to and the account being reconnected it started with. None if
    /// the state is unknown or expired.
    pub fn finish_connect(&self, state: &str) -> Option<(String, String, Option<String>)> {
        self.pending
            .lock()
            .unwrap()
            .remove(state)
            .filter(|(expires, _, _, _)| *expires > Instant::now())
            .map(|(_, redirect_uri, return_to, account)| (redirect_uri, return_to, account))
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

    /// Forgets the account's cached access token if it's still `token`,
    /// keeping any revocation. Another request may have replaced it already.
    fn forget_access_token(&self, account_id: &str, token: &str) {
        let mut tokens = self.tokens.lock().unwrap();
        if tokens.get(account_id).is_some_and(|t| t.token == token) {
            tokens.remove(account_id);
        }
    }

    /// The error for a Google account that must be connected again.
    async fn google_needs_reconnecting(&self, account_id: &str) -> anyhow::Error {
        match get_account(&self.pool, account_id).await {
            Ok(Some(account)) => anyhow!(
                "Google account {} needs reconnecting in settings",
                account.name
            ),
            Ok(None) => anyhow!("the account was removed"),
            Err(error) => error.into(),
        }
    }

    /// A Google access token for the account, refreshed if needed.
    pub async fn access_token(&self, account_id: &str) -> anyhow::Result<String> {
        // Refreshing would only fail again.
        if self.is_revoked(account_id) {
            return Err(self.google_needs_reconnecting(account_id).await);
        }
        if let Some(token) = self.tokens.lock().unwrap().get(account_id)
            && token.expires > Utc::now()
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

        let expires = Utc::now() + tokens.expires_in().saturating_sub(EXPIRY_MARGIN);
        self.tokens.lock().unwrap().insert(
            account_id.to_string(),
            AccessToken {
                token: tokens.access_token.clone(),
                expires,
            },
        );
        Ok(tokens.access_token)
    }

    /// Calls a Google API with the account's access token. `call` returns
    /// None when Google answered 401. Then the token may have expired early
    /// or been revoked, so it's called once more with a new one, and if that
    /// is refused too the account is marked revoked.
    pub async fn call_google<T, F, Fut>(&self, account_id: &str, call: F) -> anyhow::Result<T>
    where
        F: Fn(String) -> Fut,
        Fut: Future<Output = anyhow::Result<Option<T>>>,
    {
        let token = self.access_token(account_id).await?;
        if let Some(result) = call(token.clone()).await? {
            return Ok(result);
        }
        self.forget_access_token(account_id, &token);
        let token = self.access_token(account_id).await?;
        if let Some(result) = call(token).await? {
            return Ok(result);
        }
        self.mark_revoked(account_id);
        Err(self.google_needs_reconnecting(account_id).await)
    }

    /// Sends the request `request` builds to a Google API with the account's
    /// access token, as [`Self::call_google`] does. Other unsuccessful
    /// responses are returned as they are.
    pub async fn send_google(
        &self,
        account_id: &str,
        request: impl Fn() -> reqwest::RequestBuilder,
    ) -> anyhow::Result<reqwest::Response> {
        self.call_google(account_id, |token| {
            let request = request().bearer_auth(token);
            async move {
                let response = request.send().await?;
                Ok((response.status() != StatusCode::UNAUTHORIZED).then_some(response))
            }
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::config::GoogleConfig;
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
        let state = accounts.begin_connect("http://dash.test/back", "/settings", None);
        assert_eq!(accounts.finish_connect("other"), None);
        assert_eq!(
            accounts.finish_connect(&state),
            Some((
                "http://dash.test/back".to_string(),
                "/settings".to_string(),
                None
            ))
        );
        assert_eq!(accounts.finish_connect(&state), None);
    }

    #[tokio::test]
    async fn connect_states_carry_the_account_being_reconnected() {
        let accounts = accounts().await;
        let state = accounts.begin_connect("http://dash.test/back", "/settings", Some("acc"));
        assert_eq!(
            accounts.finish_connect(&state),
            Some((
                "http://dash.test/back".to_string(),
                "/settings".to_string(),
                Some("acc".to_string())
            ))
        );
    }

    #[tokio::test]
    async fn connect_states_expire() {
        let accounts = accounts().await;
        tokio::time::pause();
        let state = accounts.begin_connect("http://dash.test/back", "/settings", None);
        tokio::time::advance(STATE_LIFETIME + Duration::from_secs(1)).await;
        assert_eq!(accounts.finish_connect(&state), None);
    }

    /// Accounts with Google's token endpoint on `server` and one Google
    /// account, whose refresh token is `refresh-me`.
    async fn google_accounts(server: &MockServer) -> (Accounts, String) {
        let config: GoogleConfig = serde_json::from_value(serde_json::json!({
            "client_id": "id",
            "client_secret": "secret",
            "token_url": format!("{}/token", server.uri()),
        }))
        .unwrap();
        let pool = db::connect_in_memory().await.unwrap();
        let id = save_account(&pool, &google("sub", "me@example.com", "refresh-me"))
            .await
            .unwrap();
        let accounts = Accounts::new(
            pool,
            Some(GoogleClient::new(config, None)),
            crate::events::channel(),
        );
        (accounts, id)
    }

    /// Mocks refreshing to the access token `token`, `times` times.
    async fn mock_refresh(server: &MockServer, token: &str, times: u64) {
        Mock::given(method("POST"))
            .and(path("/token"))
            .and(body_string_contains("refresh_token=refresh-me"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token": token,
                "expires_in": 3600,
            })))
            .expect(times)
            .mount(server)
            .await;
    }

    fn cache(accounts: &Accounts, id: &str, token: &str, expires: DateTime<Utc>) {
        accounts.tokens.lock().unwrap().insert(
            id.to_string(),
            AccessToken {
                token: token.to_string(),
                expires,
            },
        );
    }

    #[tokio::test]
    async fn refreshes_access_tokens_past_their_expiry() {
        let server = MockServer::start().await;
        let (accounts, id) = google_accounts(&server).await;
        mock_refresh(&server, "new", 1).await;

        cache(
            &accounts,
            &id,
            "cached",
            Utc::now() + TimeDelta::minutes(30),
        );
        assert_eq!(accounts.access_token(&id).await.unwrap(), "cached");

        // By the wall clock, which goes on while the machine sleeps.
        cache(&accounts, &id, "cached", Utc::now() - TimeDelta::seconds(1));
        assert_eq!(accounts.access_token(&id).await.unwrap(), "new");
        assert_eq!(accounts.access_token(&id).await.unwrap(), "new");
    }

    #[tokio::test]
    async fn revoked_accounts_are_not_refreshed_until_reconnected() {
        let server = MockServer::start().await;
        let (accounts, id) = google_accounts(&server).await;
        // Only once reconnected.
        mock_refresh(&server, "new", 1).await;

        accounts.mark_revoked(&id);
        let error = accounts.access_token(&id).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "Google account me@example.com needs reconnecting in settings"
        );

        accounts.forget(&id);
        assert_eq!(accounts.access_token(&id).await.unwrap(), "new");
    }

    #[tokio::test]
    async fn forgetting_an_access_token_keeps_the_revocation() {
        let server = MockServer::start().await;
        let (accounts, id) = google_accounts(&server).await;
        cache(
            &accounts,
            &id,
            "cached",
            Utc::now() + TimeDelta::minutes(30),
        );
        accounts.mark_revoked(&id);

        // Not a token that was already replaced.
        accounts.forget_access_token(&id, "older");
        assert!(accounts.tokens.lock().unwrap().contains_key(&id));

        accounts.forget_access_token(&id, "cached");
        assert!(!accounts.tokens.lock().unwrap().contains_key(&id));
        assert!(accounts.is_revoked(&id));
    }
}
