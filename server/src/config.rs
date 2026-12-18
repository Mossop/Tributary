//! Server configuration.
//!
//! Read from a TOML file and overridable by `TRIBUTARY_` prefixed environment
//! variables (nested keys separated by `__`, e.g. `TRIBUTARY_SERVER__LISTEN`).
//! Contexts and sources are not configured here; they live in the database
//! and are managed through the settings UI.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context as _;
use chrono_tz::Tz;
use figment::Figment;
use figment::providers::{Env, Format, Toml};
use serde::Deserialize;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub polling: PollingConfig,
    /// Needed to connect Google accounts.
    #[serde(default)]
    pub google: Option<GoogleConfig>,
    /// An LLM writing titles for groups of several items. Off when unset.
    #[serde(default)]
    pub summaries: Option<SummariesConfig>,
}

/// An OpenAI-compatible chat completions server (Ollama, llama.cpp's
/// `llama-server`) and the model it should use to summarize groups.
#[derive(Debug, Clone, Deserialize)]
pub struct SummariesConfig {
    /// The API's base URL, e.g. `http://localhost:11434/v1`.
    pub url: String,
    pub model: String,
}

/// A Google OAuth client, shared by every Google account and source.
#[derive(Debug, Clone, Deserialize)]
pub struct GoogleConfig {
    pub client_id: String,
    pub client_secret: String,
    // Google's endpoints. Only overridden by tests.
    #[serde(default = "default_google_auth_url")]
    pub auth_url: String,
    #[serde(default = "default_google_token_url")]
    pub token_url: String,
    #[serde(default = "default_google_userinfo_url")]
    pub userinfo_url: String,
    #[serde(default = "default_google_tasks_api_url")]
    pub tasks_api_url: String,
    /// The Tasks MCP server, the only way to change tasks' deadlines.
    #[serde(default = "default_google_tasks_mcp_url")]
    pub tasks_mcp_url: String,
    #[serde(default = "default_google_gmail_api_url")]
    pub gmail_api_url: String,
    #[serde(default = "default_google_drive_api_url")]
    pub drive_api_url: String,
    #[serde(default = "default_google_calendar_api_url")]
    pub calendar_api_url: String,
}

fn default_google_auth_url() -> String {
    "https://accounts.google.com/o/oauth2/v2/auth".to_string()
}

fn default_google_token_url() -> String {
    "https://oauth2.googleapis.com/token".to_string()
}

fn default_google_userinfo_url() -> String {
    "https://openidconnect.googleapis.com/v1/userinfo".to_string()
}

fn default_google_tasks_api_url() -> String {
    "https://tasks.googleapis.com/tasks/v1".to_string()
}

fn default_google_tasks_mcp_url() -> String {
    "https://tasksmcp.googleapis.com/mcp/v1".to_string()
}

fn default_google_gmail_api_url() -> String {
    "https://gmail.googleapis.com/gmail/v1".to_string()
}

fn default_google_drive_api_url() -> String {
    "https://www.googleapis.com/drive/v3".to_string()
}

fn default_google_calendar_api_url() -> String {
    "https://www.googleapis.com/calendar/v3".to_string()
}

/// How often sources are polled. Applies to every source, except that
/// sources of events-only types use `events_active` while the dashboard is
/// in use.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct PollingConfig {
    /// Polling interval while the dashboard is in use.
    #[serde(with = "humantime_serde")]
    pub active: Duration,
    /// Polling interval while the dashboard is in use for sources whose type
    /// is events-only (`SourceType::events_only`, e.g. Google Calendar), so
    /// calendar changes show quickly. They use `idle` while it's idle.
    #[serde(with = "humantime_serde")]
    pub events_active: Duration,
    /// Polling interval while the dashboard is idle.
    #[serde(with = "humantime_serde")]
    pub idle: Duration,
    /// How long after the last client activity the dashboard is considered idle.
    #[serde(with = "humantime_serde")]
    pub active_timeout: Duration,
    /// How long a poll's fetch, with its links' and Drive files' lookups,
    /// may take before it counts as failed. Several times a source's HTTP
    /// request timeout, as a fetch makes many requests. Not a configuration
    /// key: only tests shorten it.
    #[serde(skip)]
    pub fetch_timeout: Duration,
}

impl Default for PollingConfig {
    fn default() -> Self {
        Self {
            active: Duration::from_secs(5 * 60),
            events_active: Duration::from_secs(30),
            idle: Duration::from_secs(30 * 60),
            active_timeout: Duration::from_secs(5 * 60),
            fetch_timeout: Duration::from_secs(5 * 60),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// Address to listen on. Loopback by default, as there's no login.
    pub listen: SocketAddr,
    /// Path to the SQLite database file.
    pub database: PathBuf,
    /// Directory containing the built frontend.
    pub static_dir: PathBuf,
    /// The URL the dashboard is reached at, used for OAuth redirects. When
    /// unset it's worked out from the request that starts connecting.
    pub public_url: Option<String>,
    /// The IANA time zone (e.g. `Europe/London`) whose days dates are in:
    /// the day an item's default due date counts from, and the local times
    /// some sources print. UTC when unset.
    pub timezone: Tz,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            listen: ([127, 0, 0, 1], 8080).into(),
            database: PathBuf::from("data/tributary.sqlite"),
            static_dir: PathBuf::from("frontend/dist"),
            public_url: None,
            timezone: Tz::UTC,
        }
    }
}

impl Config {
    /// Loads configuration from a TOML file, if it exists, plus environment
    /// overrides.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        Figment::new()
            .merge(Toml::file(path))
            .merge(Env::prefixed("TRIBUTARY_").split("__"))
            .extract()
            .with_context(|| format!("failed to load config from {}", path.display()))
    }

    /// Parses configuration from a TOML string (no environment overrides).
    pub fn from_toml(toml: &str) -> anyhow::Result<Self> {
        Ok(Figment::new().merge(Toml::string(toml)).extract()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_server_config() {
        let config = Config::from_toml(
            r#"
            [server]
            listen = "127.0.0.1:9000"
            timezone = "Europe/London"
            "#,
        )
        .unwrap();
        assert_eq!(config.server.listen, "127.0.0.1:9000".parse().unwrap());
        assert_eq!(config.server.timezone, Tz::Europe__London);
        assert_eq!(
            config.server.database,
            PathBuf::from("data/tributary.sqlite")
        );
    }

    #[test]
    fn parses_polling_config() {
        let config = Config::from_toml(
            r#"
            [polling]
            active = "1m"
            events_active = "10s"
            active_timeout = "2m"
            "#,
        )
        .unwrap();
        assert_eq!(config.polling.active, Duration::from_secs(60));
        assert_eq!(config.polling.events_active, Duration::from_secs(10));
        assert_eq!(config.polling.idle, Duration::from_secs(30 * 60));
        assert_eq!(config.polling.active_timeout, Duration::from_secs(120));
        assert_eq!(config.polling.fetch_timeout, Duration::from_secs(5 * 60));
    }

    #[test]
    fn parses_google_config() {
        let config = Config::from_toml(
            r#"
            [google]
            client_id = "id"
            client_secret = "secret"
            "#,
        )
        .unwrap();
        let google = config.google.unwrap();
        assert_eq!(google.client_id, "id");
        assert_eq!(google.token_url, "https://oauth2.googleapis.com/token");
    }

    #[test]
    fn parses_summaries_config() {
        let config = Config::from_toml(
            r#"
            [summaries]
            url = "http://localhost:11434/v1"
            model = "llama3.2:3b"
            "#,
        )
        .unwrap();
        let summaries = config.summaries.unwrap();
        assert_eq!(summaries.url, "http://localhost:11434/v1");
        assert_eq!(summaries.model, "llama3.2:3b");
    }

    #[test]
    fn defaults_when_empty() {
        let config = Config::from_toml("").unwrap();
        assert_eq!(config.server.listen, "127.0.0.1:8080".parse().unwrap());
        assert_eq!(config.server.public_url, None);
        assert_eq!(config.server.timezone, Tz::UTC);
        assert!(config.google.is_none());
        assert!(config.summaries.is_none());
        assert_eq!(config.polling.active, Duration::from_secs(5 * 60));
        assert_eq!(config.polling.events_active, Duration::from_secs(30));
        assert_eq!(config.polling.idle, Duration::from_secs(30 * 60));
        assert_eq!(config.polling.active_timeout, Duration::from_secs(5 * 60));
    }
}
