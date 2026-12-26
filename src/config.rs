//! Settings: where the API is, which credential to use, and the switches read from the
//! environment. Nothing here talks to the network.

use std::path::PathBuf;

use sha2::{Digest, Sha256};

use crate::credentials;

/// The public API base. Overridable with [`ENV_API_URL`] or [`ENV_API_URL_ALT`].
pub const DEFAULT_API_URL: &str = "https://api.contextstream.io";

pub const ENV_API_KEY: &str = "MACHINESTREAM_API_KEY";
pub const ENV_API_KEY_ALT: &str = "CONTEXTSTREAM_API_KEY";
pub const ENV_API_URL: &str = "MACHINESTREAM_API_URL";
pub const ENV_API_URL_ALT: &str = "CONTEXTSTREAM_API_URL";
/// `1` lets the server run a turned-away command on this machine itself.
pub const ENV_LOCAL_FALLBACK: &str = "MACHINESTREAM_LOCAL_FALLBACK";
/// `debug` turns on structured debug logs on stderr.
pub const ENV_LOG: &str = "MACHINESTREAM_LOG";
/// A file that receives one JSON line per check, for per-use billing adapters.
pub const ENV_USAGE_LOG: &str = "MACHINESTREAM_USAGE_LOG";
/// Where saved runs and the catalog cache are kept (default: `~/.cache/machinestream`).
pub const ENV_CACHE_DIR: &str = "MACHINESTREAM_CACHE_DIR";
/// `off` keeps no states that passed.
pub const ENV_LAST_GREEN: &str = "MACHINESTREAM_LAST_GREEN";
/// `on` gives every tool result as JSON too, for programs.
pub const ENV_STRUCTURED: &str = "MACHINESTREAM_STRUCTURED";

/// What started this program, when that is a launcher: [`NPX`] or [`PLUGIN`].
pub const ENV_LAUNCHER: &str = "MACHINESTREAM_MCP_LAUNCHER";
/// The npm launcher. The program lies in a place that changes with every version.
pub const NPX: &str = "npx";
/// A plugin of an agent's client. The program lies in the data folder the plugin has there.
pub const PLUGIN: &str = "plugin";
/// The folder of the plugin that started this program.
pub const ENV_PLUGIN_ROOT: &str = "MACHINESTREAM_PLUGIN_ROOT";

/// This program's own path, as it is to be called.
pub fn own_program() -> std::io::Result<PathBuf> {
    std::env::current_exe().map(what_is_there_now)
}

/// Linux says ` (deleted)` behind the path of a program that was replaced while it runs, which is
/// what an upgrade does. The new one is there by the same name.
fn what_is_there_now(path: PathBuf) -> PathBuf {
    let before = path
        .to_str()
        .and_then(|path| path.strip_suffix(" (deleted)"));
    match before.map(PathBuf::from) {
        Some(before) if before.is_file() && !path.exists() => before,
        _ => path,
    }
}

/// A plugin can be removed at any time. Never register its copy with another
/// client or write its path to a hook, even when run directly from a terminal.
pub fn plugin_copy() -> bool {
    started_by(PLUGIN)
        || own_program().is_ok_and(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("machinestream-mcp-plugin-"))
        })
}

pub const PLUGIN_INSTALL: &str = "This copy belongs to a plugin. Ask your agent to set up MachineStream. To connect other clients or turn on automatic checks, use the standalone installer at https://machinestream.io/docs.";

/// The engine reads these two itself.
const ENGINE_DEVICE_PORTAL: &str = "CONTEXTSTREAM_DEVICE_PORTAL";

pub const WEBSITE: &str = "https://machinestream.io";
pub const DOCS_URL: &str = "https://machinestream.io/docs";
pub const PRICING_URL: &str = "https://machinestream.io/pricing";
pub const CONSOLE_URL: &str = "https://console.machinestream.io";

/// Where the credential in use came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySource {
    /// `MACHINESTREAM_API_KEY`.
    Env,
    /// `CONTEXTSTREAM_API_KEY`.
    EnvAlt,
    /// The saved login shared with the ContextStream MCP.
    Stored,
    /// The `Authorization: Bearer` header of an HTTP request.
    Request,
}

impl KeySource {
    pub fn describe(self) -> &'static str {
        match self {
            Self::Env => "MACHINESTREAM_API_KEY",
            Self::EnvAlt => "CONTEXTSTREAM_API_KEY",
            Self::Stored => "saved login",
            Self::Request => "request header",
        }
    }
}

/// The API address and credential a process (or one HTTP request) runs with.
#[derive(Clone)]
pub struct Settings {
    pub api_url: String,
    pub api_key: Option<String>,
    pub source: Option<KeySource>,
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("api_url", &self.api_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "[redacted]"))
            .field("source", &self.source)
            .finish()
    }
}

fn env_value(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Trim, drop trailing slashes and default to https.
pub fn normalize_api_url(url: &str) -> String {
    let mut url = url.trim().trim_end_matches('/').to_string();
    if !url.starts_with("http://") && !url.starts_with("https://") {
        url = format!("https://{url}");
    }
    url
}

impl Settings {
    /// Environment first, then the saved login.
    pub fn resolve() -> Self {
        let stored = credentials::read();
        let api_url = env_value(ENV_API_URL)
            .or_else(|| env_value(ENV_API_URL_ALT))
            .or_else(|| stored.as_ref().and_then(|saved| saved.api_url.clone()))
            .map(|url| normalize_api_url(&url))
            .unwrap_or_else(|| DEFAULT_API_URL.to_string());
        let (api_key, source) = if let Some(key) = env_value(ENV_API_KEY) {
            (Some(key), Some(KeySource::Env))
        } else if let Some(key) = env_value(ENV_API_KEY_ALT) {
            (Some(key), Some(KeySource::EnvAlt))
        } else if let Some(key) = stored.and_then(|saved| saved.api_key) {
            (Some(key), Some(KeySource::Stored))
        } else {
            (None, None)
        };
        Self {
            api_url,
            api_key,
            source,
        }
    }

    /// The same API address with the key of one HTTP request.
    pub fn with_request_key(&self, key: String) -> Self {
        Self {
            api_url: self.api_url.clone(),
            api_key: Some(key),
            source: Some(KeySource::Request),
        }
    }

    pub fn signed_in(&self) -> bool {
        self.api_key.is_some()
    }
}

/// Make the engine see what this process was configured with. Call once, before any thread
/// is started: the engine's device login reads the API address from the environment.
pub fn export_for_engine() {
    if let Some(url) = env_value(ENV_API_URL) {
        std::env::set_var(ENV_API_URL_ALT, normalize_api_url(&url));
    }
    if std::env::var_os(ENGINE_DEVICE_PORTAL).is_none() {
        // Sign-in approval opens on the MachineStream console.
        std::env::set_var(ENGINE_DEVICE_PORTAL, "machinestream");
    }
}

/// Whether the launcher called `name` started this program.
pub fn started_by(name: &str) -> bool {
    env_value(ENV_LAUNCHER).is_some_and(|launcher| launcher == name)
}

pub fn local_fallback_enabled() -> bool {
    env_value(ENV_LOCAL_FALLBACK).is_some_and(|value| {
        matches!(
            value.to_ascii_lowercase().as_str(),
            "1" | "true" | "on" | "yes"
        )
    })
}

/// Whether a tool's result is given as JSON too. Agents read the text, and several clients show
/// their model the JSON alone where there is one, so it is for programs that ask for it.
pub fn structured_results() -> bool {
    env_value(ENV_STRUCTURED).is_some_and(|value| {
        matches!(
            value.to_ascii_lowercase().as_str(),
            "1" | "true" | "on" | "yes"
        )
    })
}

/// Whether the files of passing checks are kept on this machine, to go back to.
pub fn last_green_enabled() -> bool {
    !env_value(ENV_LAST_GREEN).is_some_and(|value| {
        matches!(
            value.to_ascii_lowercase().as_str(),
            "off" | "0" | "false" | "no"
        )
    })
}

pub fn debug_logging() -> bool {
    env_value(ENV_LOG).is_some_and(|value| {
        matches!(
            value.to_ascii_lowercase().as_str(),
            "debug" | "trace" | "1" | "true"
        )
    })
}

pub fn usage_log_path() -> Option<PathBuf> {
    env_value(ENV_USAGE_LOG).map(PathBuf::from)
}

/// `~/.cache/machinestream` (or [`ENV_CACHE_DIR`]).
pub fn cache_dir() -> PathBuf {
    if let Some(dir) = env_value(ENV_CACHE_DIR) {
        return PathBuf::from(dir);
    }
    #[cfg(windows)]
    let base = dirs::cache_dir();
    #[cfg(not(windows))]
    let base = dirs::home_dir().map(|home| home.join(".cache"));
    base.unwrap_or_else(std::env::temp_dir)
        .join("machinestream")
}

/// A short, stable name for a credential that reveals nothing of it.
pub fn key_fingerprint(key: &str) -> String {
    hex::encode(Sha256::digest(key.as_bytes()))[..12].to_string()
}

/// Remove a credential from text that is about to be shown or logged.
pub fn redact(text: &str, secret: Option<&str>) -> String {
    match secret.filter(|secret| secret.len() >= 8) {
        Some(secret) if text.contains(secret) => text.replace(secret, "[redacted]"),
        _ => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_that_was_replaced_is_called_by_its_name() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        let gone = path("tool (deleted)");
        assert_eq!(
            what_is_there_now(gone.clone()),
            gone,
            "nothing took its place"
        );
        std::fs::write(path("tool"), "").unwrap();
        assert_eq!(what_is_there_now(gone.clone()), path("tool"));
        assert_eq!(what_is_there_now(path("tool")), path("tool"));
        std::fs::write(&gone, "").unwrap();
        assert_eq!(what_is_there_now(gone.clone()), gone, "that is its name");
    }

    #[test]
    fn api_urls_are_normalized() {
        assert_eq!(
            normalize_api_url(" https://api.example.test/ "),
            "https://api.example.test"
        );
        assert_eq!(
            normalize_api_url("api.example.test"),
            "https://api.example.test"
        );
        assert_eq!(
            normalize_api_url("http://127.0.0.1:8080//"),
            "http://127.0.0.1:8080"
        );
    }

    #[test]
    fn a_fingerprint_never_contains_the_key() {
        let key = "example-key-0123456789";
        let fingerprint = key_fingerprint(key);
        assert_eq!(fingerprint.len(), 12);
        assert!(!fingerprint.contains("example"));
        assert_eq!(fingerprint, key_fingerprint(key));
        assert_ne!(fingerprint, key_fingerprint("another-key-0123456789"));
    }

    #[test]
    fn redaction_removes_the_key_wherever_it_appears() {
        let key = "example-key-0123456789";
        let text = format!("request with {key} failed; retry with {key}");
        let shown = redact(&text, Some(key));
        assert!(!shown.contains(key));
        assert_eq!(shown.matches("[redacted]").count(), 2);
        assert_eq!(redact("nothing here", Some(key)), "nothing here");
        assert_eq!(redact("short ab", Some("ab")), "short ab");
    }

    #[test]
    fn settings_debug_output_hides_the_key() {
        let settings = Settings {
            api_url: DEFAULT_API_URL.to_string(),
            api_key: Some("example-key-0123456789".to_string()),
            source: Some(KeySource::Env),
        };
        let shown = format!("{settings:?}");
        assert!(!shown.contains("example-key"));
        assert!(shown.contains("[redacted]"));
    }
}
