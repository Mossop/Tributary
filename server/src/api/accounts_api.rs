//! Connecting and removing accounts.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Redirect;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::warn;

use super::{ApiError, ApiResult, AppState};
use crate::Workspace;
use crate::accounts::{self, BUGZILLA, GITHUB, GOOGLE, PHABRICATOR, SLACK};
use crate::events::Event;
use crate::google::IDENTITY_SCOPES;
use crate::mcp::McpError;
use crate::settings::{self, SourceRecord};
use crate::sources::bugzilla;
use crate::sources::github;
use crate::sources::phabricator::{self, conduit};
use crate::sources::slack;
use crate::sources::{
    CONNECT_TIMEOUT, FieldKind, REQUEST_TIMEOUT, check_api_url, same_origin_redirects,
};

/// How accounts with a provider are connected.
#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Connect {
    /// Through `/api/accounts/{provider}/connect`, which redirects to the
    /// provider.
    OAuth,
    /// By posting a token to `/api/accounts/{provider}`.
    Token,
}

#[derive(Serialize)]
pub struct ProviderInfo {
    id: &'static str,
    name: &'static str,
    /// A URL, or `symbol:<name>` for a Material Symbol.
    icon: &'static str,
    connect: Connect,
    /// Whether the server has the configuration needed to connect accounts.
    configured: bool,
    /// For token providers: how to get a suitable token.
    #[serde(skip_serializing_if = "Option::is_none")]
    token_hint: Option<&'static str>,
    /// For token providers: the default API URL, shown as a placeholder.
    #[serde(skip_serializing_if = "Option::is_none")]
    api_url_placeholder: Option<&'static str>,
    /// For providers whose accounts take a workspace id: what it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace_id_hint: Option<&'static str>,
}

pub async fn list_providers(State(ws): State<AppState>) -> Json<Vec<ProviderInfo>> {
    Json(vec![
        ProviderInfo {
            id: GITHUB,
            name: "GitHub",
            icon: "https://github.com/favicon.ico",
            connect: Connect::Token,
            configured: true,
            token_hint: Some(
                "A personal access token. For private repositories a classic token needs the repo scope; authorize it for any organisations that use SSO.",
            ),
            api_url_placeholder: Some(github::DEFAULT_API_URL),
            workspace_id_hint: None,
        },
        ProviderInfo {
            id: GOOGLE,
            name: "Google",
            icon: "https://www.gstatic.com/images/branding/googleg/1x/googleg_standard_color_48dp.png",
            connect: Connect::OAuth,
            configured: ws.accounts.google().is_some(),
            token_hint: None,
            api_url_placeholder: None,
            workspace_id_hint: None,
        },
        ProviderInfo {
            id: PHABRICATOR,
            name: "Phabricator",
            icon: phabricator::ICON,
            connect: Connect::Token,
            configured: true,
            token_hint: Some(
                "A Conduit API token, from Settings → Conduit API Tokens in Phabricator.",
            ),
            api_url_placeholder: Some(conduit::DEFAULT_API_URL),
            workspace_id_hint: None,
        },
        ProviderInfo {
            id: BUGZILLA,
            name: "Bugzilla",
            icon: bugzilla::ICON,
            connect: Connect::Token,
            configured: true,
            token_hint: Some("An API key, from Preferences → API Keys in Bugzilla."),
            api_url_placeholder: Some(bugzilla::client::DEFAULT_URL),
            workspace_id_hint: None,
        },
        ProviderInfo {
            id: SLACK,
            name: "Slack",
            icon: slack::ICON,
            connect: Connect::Token,
            configured: true,
            token_hint: Some(
                "A personal access token for an MCP gateway offering Slack's MCP tools, such as Runlayer. The API URL is the gateway's Slack MCP server URL.",
            ),
            api_url_placeholder: None,
            workspace_id_hint: Some(
                "Optional. The id in your to-dos page's URL, app.slack.com/client/<id>/to-dos. Needed to show reminders.",
            ),
        },
    ])
}

#[derive(Serialize)]
pub struct AccountInfo {
    #[serde(flatten)]
    account: accounts::Account,
    /// The account lacks scopes that source types need, so it should be
    /// connected again.
    missing_scopes: bool,
    /// Access was revoked or expired, so it must be connected again.
    revoked: bool,
}

pub async fn list_accounts(State(ws): State<AppState>) -> ApiResult<Json<Vec<AccountInfo>>> {
    let accounts = accounts::list_accounts(&ws.pool).await?;
    Ok(Json(
        accounts
            .into_iter()
            .map(|account| AccountInfo {
                missing_scopes: !account.has_scopes(ws.registry.scopes_for(&account.provider)),
                revoked: ws.accounts.is_revoked(&account.id),
                account,
            })
            .collect(),
    ))
}

/// The sources configured to use an account.
async fn sources_using(ws: &Workspace, account_id: &str) -> ApiResult<Vec<SourceRecord>> {
    let sources = settings::list_sources(&ws.pool).await?;
    Ok(sources
        .into_iter()
        .filter(|source| {
            ws.registry.get(&source.kind).is_some_and(|t| {
                t.fields.iter().any(|f| {
                    f.kind == FieldKind::Account
                        && source.config.get(f.key).and_then(Value::as_str) == Some(account_id)
                })
            })
        })
        .collect())
}

pub async fn delete_account(
    State(ws): State<AppState>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    if accounts::get_account(&ws.pool, &id).await?.is_none() {
        return Err(ApiError::NotFound(format!("unknown account `{id}`")));
    }
    let users = sources_using(&ws, &id).await?;
    if !users.is_empty() {
        let names: Vec<&str> = users.iter().map(|s| s.name.as_str()).collect();
        return Err(ApiError::Conflict(format!(
            "these sources use this account, so change or delete them first: {}",
            names.join(", ")
        )));
    }
    accounts::delete_account(&ws.pool, &id).await?;
    ws.accounts.forget(&id);
    let _ = ws.events.send(Event::SettingsChanged);
    Ok(StatusCode::NO_CONTENT)
}

/// Refreshes the sources using an account, which may have been failing
/// because it needed reconnecting.
async fn wake_users(ws: &Workspace, account_id: &str) {
    if let Ok(sources) = sources_using(ws, account_id).await {
        for source in sources {
            if let Some(running) = ws.running(&source.id) {
                running.handle.wake();
            }
        }
    }
}

#[derive(Deserialize)]
pub struct TokenAccountBody {
    token: String,
    /// Empty or absent means the provider's public instance.
    #[serde(default)]
    api_url: Option<String>,
    /// Slack: the workspace id in the to-dos page's URL. Empty or absent
    /// means none.
    #[serde(default)]
    workspace_id: Option<String>,
    /// The id of the account being reconnected, if any. The token must then
    /// be that account's.
    #[serde(default)]
    account: Option<String>,
}

impl TokenAccountBody {
    fn token(&self) -> ApiResult<&str> {
        let token = self.token.trim();
        if token.is_empty() {
            return Err(ApiError::BadRequest("Token is required".to_string()));
        }
        Ok(token)
    }

    /// The API URL given, if any, once it's checked to be one the token may
    /// be sent to.
    fn api_url(&self) -> ApiResult<Option<&str>> {
        let url = self
            .api_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty());
        if let Some(url) = url {
            check_api_url(url).map_err(ApiError::BadRequest)?;
        }
        Ok(url)
    }
}

/// The host (and port, if not the default) of the instance a token account
/// is on, from its subject (`<api url>#<user>`).
fn instance(subject: &str) -> String {
    let url = subject.split_once('#').map_or(subject, |(url, _)| url);
    Url::parse(url)
        .ok()
        .and_then(|url| {
            let host = url.host_str()?;
            Some(match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_string(),
            })
        })
        .unwrap_or_else(|| url.to_string())
}

/// Saves a token account, clears any revocation, refreshes its sources and
/// returns it. When reconnecting the account `reconnecting`, a token for
/// another account is refused and nothing is saved.
async fn save_token_account(
    ws: &Workspace,
    reconnecting: Option<&str>,
    account: accounts::NewAccount<'_>,
) -> ApiResult<(StatusCode, Json<AccountInfo>)> {
    // An account that's gone can only be added.
    let existing = match reconnecting {
        Some(id) => accounts::get_account(&ws.pool, id).await?,
        None => None,
    };
    if let Some(existing) = existing
        && (existing.provider != account.provider || existing.subject != account.subject)
    {
        let (new_instance, old_instance) = (instance(account.subject), instance(&existing.subject));
        let (new, old) = if new_instance == old_instance {
            (account.name.to_string(), existing.name.clone())
        } else {
            (
                format!("{} on {new_instance}", account.name),
                format!("{} on {old_instance}", existing.name),
            )
        };
        return Err(ApiError::BadRequest(format!(
            "This token belongs to {new}, but you were reconnecting {old}. Nothing was changed; \
             use a token for {old}, or add {new} as a new account."
        )));
    }
    let id = accounts::save_account(&ws.pool, &account).await?;
    ws.accounts.forget(&id);
    wake_users(ws, &id).await;
    let _ = ws.events.send(Event::SettingsChanged);

    let account = accounts::get_account(&ws.pool, &id)
        .await?
        .ok_or_else(|| ApiError::Internal("the account wasn't saved".to_string()))?;
    Ok((
        StatusCode::CREATED,
        Json(AccountInfo {
            missing_scopes: false,
            revoked: false,
            account,
        }),
    ))
}

/// Adds a GitHub account from an access token, or updates the token of an
/// account that was already added.
pub async fn add_github(
    State(ws): State<AppState>,
    Json(body): Json<TokenAccountBody>,
) -> ApiResult<(StatusCode, Json<AccountInfo>)> {
    let token = body.token()?;
    let api_url = github::api_url(body.api_url()?);
    let client = github::client().map_err(|e| ApiError::Internal(e.to_string()))?;
    let user = github::current_user(&client, &api_url, token)
        .await
        .map_err(|error| match error {
            github::TokenError::Rejected => ApiError::BadRequest(
                "GitHub didn't accept the token; check it hasn't expired".to_string(),
            ),
            error => ApiError::Upstream(format!("Couldn't check the token: {error}")),
        })?;

    save_token_account(
        &ws,
        body.account.as_deref(),
        accounts::NewAccount {
            provider: GITHUB,
            // GitHub user ids are only unique within a host.
            subject: &format!("{api_url}#{}", user.id),
            name: &user.login,
            secret: token,
            scopes: "",
            api_url: (api_url != github::DEFAULT_API_URL).then_some(api_url.as_str()),
            workspace_id: None,
        },
    )
    .await
}

/// Adds a Phabricator account from a Conduit API token, or updates the token
/// of an account that was already added.
pub async fn add_phabricator(
    State(ws): State<AppState>,
    Json(body): Json<TokenAccountBody>,
) -> ApiResult<(StatusCode, Json<AccountInfo>)> {
    let token = body.token()?;
    let api_url = conduit::api_url(body.api_url()?);
    let http = reqwest::Client::builder()
        .user_agent("tributary")
        .redirect(same_origin_redirects())
        .timeout(REQUEST_TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        .build()
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    let user = conduit::Conduit::new(http, &api_url, token)
        .whoami()
        .await
        .map_err(|error| match error {
            conduit::ConduitError::Rejected => {
                ApiError::BadRequest("Phabricator didn't accept the token".to_string())
            }
            error => ApiError::Upstream(format!("Couldn't check the token: {error}")),
        })?;

    save_token_account(
        &ws,
        body.account.as_deref(),
        accounts::NewAccount {
            provider: PHABRICATOR,
            subject: &format!("{api_url}#{}", user.phid),
            name: &user.user_name,
            secret: token,
            scopes: "",
            api_url: (api_url != conduit::DEFAULT_API_URL).then_some(api_url.as_str()),
            workspace_id: None,
        },
    )
    .await
}

/// Adds a Bugzilla account from an API key, or updates the key of an
/// account that was already added.
pub async fn add_bugzilla(
    State(ws): State<AppState>,
    Json(body): Json<TokenAccountBody>,
) -> ApiResult<(StatusCode, Json<AccountInfo>)> {
    let key = body.token()?;
    let base_url = bugzilla::client::base_url(body.api_url()?);
    let http = bugzilla::http().map_err(|e| ApiError::Internal(e.to_string()))?;
    let user = bugzilla::client::Bugzilla::new(http, &base_url, key)
        .whoami()
        .await
        .map_err(|error| match error {
            bugzilla::client::BugzillaError::Rejected => {
                ApiError::BadRequest("Bugzilla didn't accept the API key".to_string())
            }
            error => ApiError::Upstream(format!("Couldn't check the API key: {error}")),
        })?;

    save_token_account(
        &ws,
        body.account.as_deref(),
        accounts::NewAccount {
            provider: BUGZILLA,
            subject: &format!("{base_url}#{}", user.id),
            name: &user.name,
            secret: key,
            scopes: "",
            api_url: (base_url != bugzilla::client::DEFAULT_URL).then_some(base_url.as_str()),
            workspace_id: None,
        },
    )
    .await
}

/// Adds a Slack account from an MCP gateway's URL and personal access token,
/// or updates the token of an account that was already added.
pub async fn add_slack(
    State(ws): State<AppState>,
    Json(body): Json<TokenAccountBody>,
) -> ApiResult<(StatusCode, Json<AccountInfo>)> {
    let token = body.token()?;
    let Some(url) = body.api_url()? else {
        return Err(ApiError::BadRequest(
            "The MCP server URL is required".to_string(),
        ));
    };
    let user = slack::current_user(url, token)
        .await
        .map_err(|error| match error {
            McpError::Rejected(_) => {
                ApiError::BadRequest("The MCP server didn't accept the token".to_string())
            }
            error => ApiError::Upstream(format!("Couldn't check the token: {error}")),
        })?;

    save_token_account(
        &ws,
        body.account.as_deref(),
        accounts::NewAccount {
            provider: SLACK,
            subject: &format!("{url}#{user}"),
            name: &user,
            secret: token,
            scopes: "",
            api_url: Some(url),
            workspace_id: body
                .workspace_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty()),
        },
    )
    .await
}

/// Where the browser returns to after connecting an account when it didn't
/// say where.
const SETTINGS: &str = "/settings";

/// A path on the dashboard, for the browser to return to after connecting an
/// account: `return_to` if it's a local path, otherwise the settings page.
/// `//host` and `/\host` are other sites to browsers, and so is anything
/// that becomes one when parsed (e.g. `/.//host`), so the path is checked
/// as parsed.
fn return_path(return_to: Option<&str>) -> String {
    let base = Url::parse("http://localhost/").unwrap();
    return_to
        .filter(|path| path.starts_with('/'))
        .and_then(|path| base.join(path).ok())
        .filter(|url| url.origin() == base.origin())
        .map(|url| path_and_query(&url))
        .filter(|path| !path.starts_with("//") && !path.starts_with("/\\"))
        .unwrap_or_else(|| SETTINGS.to_string())
}

fn path_and_query(url: &Url) -> String {
    match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().to_string(),
    }
}

/// Back to `path` on the dashboard (from `return_path`), optionally
/// reporting an error, or the id of the account connected, in its query.
fn back_to(path: &str, error: Option<&str>, account: Option<&str>) -> Redirect {
    let mut url = Url::parse("http://localhost/").unwrap().join(path).unwrap();
    if let Some(error) = error {
        url.query_pairs_mut().append_pair("error", error);
    }
    if let Some(account) = account {
        url.query_pairs_mut().append_pair("account", account);
    }
    Redirect::to(&path_and_query(&url))
}

#[derive(Deserialize)]
pub struct ConnectQuery {
    /// Reconnect this account.
    account: Option<String>,
    /// The dashboard path to come back to, `/settings` if not given.
    return_to: Option<String>,
}

/// The origin the browser made the request to, e.g.
/// `https://dash.example`. Honours `X-Forwarded-Proto` and
/// `X-Forwarded-Host` from a reverse proxy; otherwise assumes plain `http`.
fn request_origin(headers: &HeaderMap) -> Option<String> {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            // Proxies may append, giving a list; the first is the client's.
            .and_then(|value| value.split(',').next())
            .map(str::trim)
            .filter(|value| !value.is_empty())
    };
    let host = header("x-forwarded-host").or_else(|| header("host"))?;
    let scheme = header("x-forwarded-proto").unwrap_or("http");
    Some(format!("{scheme}://{host}"))
}

/// Sends the browser to Google to grant access.
pub async fn connect_google(
    State(ws): State<AppState>,
    Query(query): Query<ConnectQuery>,
    headers: HeaderMap,
) -> ApiResult<Redirect> {
    let return_to = return_path(query.return_to.as_deref());
    let Some(google) = ws.accounts.google() else {
        return Ok(back_to(
            &return_to,
            Some("Google isn't configured on the server; see the [google] settings"),
            None,
        ));
    };
    let Some(redirect_uri) = google.redirect_uri(request_origin(&headers).as_deref()) else {
        return Ok(back_to(
            &return_to,
            Some("Couldn't tell the dashboard's URL; set public_url in [server]"),
            None,
        ));
    };
    let login_hint = match &query.account {
        Some(id) => accounts::get_account(&ws.pool, id).await?.map(|a| a.name),
        None => None,
    };
    let mut scopes: Vec<String> = IDENTITY_SCOPES.iter().map(|s| s.to_string()).collect();
    scopes.extend(ws.registry.scopes_for(GOOGLE).into_iter().map(String::from));
    let state = ws
        .accounts
        .begin_connect(&redirect_uri, &return_to, query.account.as_deref());
    let url = google.authorize_url(&redirect_uri, &state, &scopes, login_hint.as_deref());
    Ok(Redirect::to(url.as_str()))
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// Where Google sends the browser back to after the user grants access. It
/// then returns to the path the connect attempt was started with.
pub async fn google_callback(
    State(ws): State<AppState>,
    Query(query): Query<CallbackQuery>,
) -> Redirect {
    let pending = query
        .state
        .as_deref()
        .and_then(|state| ws.accounts.finish_connect(state));
    let return_to = pending
        .as_ref()
        .map_or(SETTINGS, |(_, return_to, _)| return_to.as_str())
        .to_string();
    let result = match pending {
        Some((redirect_uri, _, reconnecting)) => {
            finish_google_connect(&ws, &redirect_uri, reconnecting.as_deref(), query).await
        }
        None => Err("The Google sign in expired, please try again".to_string()),
    };
    match result {
        Ok(id) => back_to(&return_to, None, Some(&id)),
        Err(error) => {
            warn!(%error, "couldn't connect Google account");
            back_to(&return_to, Some(&error), None)
        }
    }
}

/// Saves the account Google granted access to, returning its id. When
/// reconnecting the account `reconnecting`, signing in as another account
/// saves nothing.
async fn finish_google_connect(
    ws: &Workspace,
    redirect_uri: &str,
    reconnecting: Option<&str>,
    query: CallbackQuery,
) -> Result<String, String> {
    if let Some(error) = query.error {
        return Err(if error == "access_denied" {
            "Access to the Google account wasn't granted".to_string()
        } else {
            format!("Google returned an error: {error}")
        });
    }
    let code = query.code.ok_or("Google didn't return a code")?;
    let google = ws
        .accounts
        .google()
        .ok_or("Google isn't configured on the server")?;

    let failed =
        |error: crate::google::GoogleError| format!("Couldn't connect the Google account: {error}");
    let tokens = google
        .exchange_code(redirect_uri, &code)
        .await
        .map_err(failed)?;
    let refresh_token = tokens
        .refresh_token
        .as_deref()
        .ok_or("Google didn't grant offline access, please try again")?;
    let user = google
        .user_info(&tokens.access_token)
        .await
        .map_err(failed)?;

    // An account that's gone can only be added.
    let existing = match reconnecting {
        Some(id) => accounts::get_account(&ws.pool, id)
            .await
            .map_err(|error| format!("Couldn't load the account: {error}"))?,
        None => None,
    };
    if let Some(existing) = existing
        && (existing.provider != GOOGLE || existing.subject != user.sub)
    {
        return Err(format!(
            "You signed in as {}, but were reconnecting {}. Nothing was changed; sign in as {}, \
             or add {} as a new account.",
            user.email, existing.name, existing.name, user.email
        ));
    }

    let id = accounts::save_account(
        &ws.pool,
        &accounts::NewAccount {
            provider: GOOGLE,
            subject: &user.sub,
            name: &user.email,
            secret: refresh_token,
            scopes: tokens.scope.as_deref().unwrap_or_default(),
            api_url: None,
            workspace_id: None,
        },
    )
    .await
    .map_err(|error| format!("Couldn't save the account: {error}"))?;
    ws.accounts.forget(&id);
    wake_users(ws, &id).await;
    let _ = ws.events.send(Event::SettingsChanged);
    Ok(id)
}
