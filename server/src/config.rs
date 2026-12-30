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
    #[serde(default = "default_google_gmail_api_url")]
    pub gmail_api_url: String,
    #[serde(default = "default_google_drive_api_url")]
    pub drive_api_url: String,
    /// The Drive MCP server's endpoints are `v1` and `v1self` under this.
    #[serde(default = "default_google_drive_mcp_url")]
    pub drive_mcp_url: String,
    #[serde(default = "default_google_docs_api_url")]
    pub docs_api_url: String,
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

fn default_google_gmail_api_url() -> String {
    "https://gmail.googleapis.com/gmail/v1".to_string()
}

fn default_google_drive_api_url() -> String {
    "https://www.googleapis.com/drive/v3".to_string()
}

fn default_google_drive_mcp_url() -> String {
    "https://drivemcp.googleapis.com/mcp".to_string()
}

fn default_google_docs_api_url() -> String {
    "https://docs.googleapis.com/v1".to_string()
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

/// The config file read when none is given, if it exists.
const DEFAULT_PATH: &str = "tributary.toml";

/// The shortest `active`, `events_active` or `idle` interval allowed, so a
/// mistake can't make every source fetch in a tight loop.
const MIN_POLLING_INTERVAL: Duration = Duration::from_secs(10);

impl PollingConfig {
    fn check(&self) -> anyhow::Result<()> {
        let format = humantime_serde::re::humantime::format_duration;
        for (key, value) in [
            ("active", self.active),
            ("events_active", self.events_active),
            ("idle", self.idle),
        ] {
            anyhow::ensure!(
                value >= MIN_POLLING_INTERVAL,
                "polling.{key} is {}, but must be at least {}",
                format(value),
                format(MIN_POLLING_INTERVAL)
            );
        }
        Ok(())
    }
}

impl Config {
    /// Loads configuration from the TOML file at `path`, which must exist,
    /// or else from `tributary.toml` in the current directory if it exists,
    /// plus environment overrides. Polling intervals are checked here rather
    /// than in `from_toml`, as tests poll much more often.
    pub fn load(path: Option<&Path>) -> anyhow::Result<Self> {
        let path = match path {
            Some(path) => Some(path),
            None => Some(Path::new(DEFAULT_PATH)).filter(|path| path.is_file()),
        };
        let mut figment = Figment::new();
        if let Some(path) = path {
            // `Toml::file` would also look in the parent directories.
            figment = figment.merge(Toml::file_exact(path));
        }
        let config: Self = figment
            .merge(Env::prefixed("TRIBUTARY_").split("__"))
            .extract()
            .with_context(|| match path {
                Some(path) => format!("failed to load config from {}", path.display()),
                None => "failed to load config".to_string(),
            })?;
        config.polling.check()?;
        Ok(config)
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
    fn a_given_file_must_exist() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing.toml");
        let error = Config::load(Some(&path)).unwrap_err();
        assert!(error.to_string().contains(&*path.to_string_lossy()));
    }

    #[test]
    fn the_default_file_is_optional() {
        // Tests run in the crate's directory, which has no tributary.toml.
        assert!(!Path::new(DEFAULT_PATH).exists());
        Config::load(None).unwrap();
    }

    #[test]
    fn an_empty_file_is_accepted() {
        Config::load(Some(Path::new("/dev/null"))).unwrap();
    }

    #[test]
    fn a_relative_path_is_not_looked_for_in_parent_directories() {
        // Tests run in the crate's directory, whose parent has a mise.toml.
        assert!(!Path::new("mise.toml").exists());
        assert!(Path::new("../mise.toml").is_file());
        assert!(Config::load(Some(Path::new("mise.toml"))).is_err());
    }

    #[test]
    fn polling_intervals_have_a_minimum() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tributary.toml");
        for key in ["active", "events_active", "idle"] {
            std::fs::write(&path, format!("[polling]\n{key} = \"9s\"\n")).unwrap();
            let error = Config::load(Some(&path)).unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("polling.{key} is 9s, but must be at least 10s")
            );

            std::fs::write(&path, format!("[polling]\n{key} = \"10s\"\n")).unwrap();
            Config::load(Some(&path)).unwrap();
        }

        std::fs::write(&path, "[polling]\nactive_timeout = \"0s\"\n").unwrap();
        Config::load(Some(&path)).unwrap();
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
