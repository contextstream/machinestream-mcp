//! Whether a newer version is out.
//!
//! The installers fetch the newest release, so this asks which one that is: one request to the
//! project's release page, with nothing in it but this program's name and version. It is made
//! when somebody looks at the status, at most once a day, and what comes of it is a sentence.
//! Nothing is downloaded or changed.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config;

/// `off` never asks.
pub const ENV_SWITCH: &str = "MACHINESTREAM_UPDATE_CHECK";
/// Another page to ask, for tests.
const ENV_PAGE: &str = "MACHINESTREAM_RELEASE_PAGE";

/// It answers with the address of the newest release.
const PAGE: &str = "https://github.com/contextstream/machinestream-mcp/releases/latest";
const THIS: &str = env!("CARGO_PKG_VERSION");

/// Nobody who looks at the status waits longer than this for it.
const WAIT: Duration = Duration::from_millis(1500);
const ASK_AGAIN: Duration = Duration::from_secs(24 * 3600);
const ASK_AGAIN_AFTER_NO_ANSWER: Duration = Duration::from_secs(3600);

#[derive(Debug, Default, Serialize, Deserialize)]
struct Answer {
    /// Seconds since the epoch until which nobody asks.
    good_until: u64,
    /// The newest release, when one was named.
    version: Option<String>,
}

/// The newest version, when that is a newer one than this.
pub async fn newer() -> Option<String> {
    if mcp_client::command_hints::switched_off(std::env::var(ENV_SWITCH).ok().as_deref()) {
        return None;
    }
    let path = config::cache_dir().join("newest-release.json");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let kept: Answer = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    // A time further off than any that is written here comes from a clock that was wrong.
    let fresh = kept.good_until > now && kept.good_until <= now + ASK_AGAIN.as_secs();
    let newest = if fresh {
        kept.version
    } else {
        let named = ask().await;
        let wait = if named.is_some() {
            ASK_AGAIN
        } else {
            ASK_AGAIN_AFTER_NO_ANSWER
        };
        let answer = Answer {
            good_until: now + wait.as_secs(),
            version: named.or(kept.version),
        };
        let _ = std::fs::create_dir_all(config::cache_dir())
            .and_then(|()| std::fs::write(&path, serde_json::to_vec(&answer).unwrap_or_default()));
        answer.version
    };
    newest.filter(|version| parts(version) > parts(THIS))
}

/// The version of the newest release, from where its page leads.
async fn ask() -> Option<String> {
    let page = std::env::var(ENV_PAGE).unwrap_or_else(|_| PAGE.to_string());
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(format!("machinestream-mcp/{THIS}"))
        .timeout(WAIT)
        .build()
        .ok()?;
    let answer = client.head(page).send().await.ok()?;
    let place = answer.headers().get("location")?.to_str().ok()?;
    let (_, tag) = place.rsplit_once("/releases/tag/v")?;
    parts(tag).map(|_| tag.to_string())
}

/// The three numbers of a version. `None` for anything else, a release candidate for example.
fn parts(version: &str) -> Option<[u32; 3]> {
    let numbers: Vec<u32> = version
        .split('.')
        .map(|part| part.parse().ok())
        .collect::<Option<_>>()?;
    numbers.try_into().ok()
}

/// What to tell somebody when `version` is out.
pub fn sentence(version: &str) -> String {
    let how = if config::started_by(config::PLUGIN) {
        match crate::routing::claude::started_us() {
            true => "Update the plugin with: claude plugin update machinestream@machinestream",
            false => "Update the MachineStream plugin where you installed it",
        }
    } else if config::started_by(config::NPX) {
        "Get it from https://github.com/contextstream/machinestream-mcp/releases/latest"
    } else if cfg!(windows) {
        "Upgrade with: irm https://machinestream.io/install.ps1 | iex"
    } else {
        "Upgrade with: curl -fsSL https://machinestream.io/install.sh | sh"
    };
    format!("A newer version is out: {version} (this is {THIS}). {how}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared_by_their_numbers() {
        assert!(parts("0.10.0") > parts("0.9.9"));
        assert!(parts("1.0.0") > parts("0.99.99"));
        assert_eq!(parts("1.2.3"), Some([1, 2, 3]));
        for text in ["1.2", "1.2.3.4", "1.2.3-rc.1", "", "a.b.c", "-1.0.0"] {
            assert_eq!(parts(text), None, "{text}");
        }
        assert!(parts(THIS).is_some());
    }

    #[test]
    fn the_sentence_says_how() {
        let said = sentence("9.8.7");
        assert!(said.starts_with(&format!("A newer version is out: 9.8.7 (this is {THIS}). ")));
        assert!(said.contains("machinestream.io/install.") || said.contains("/releases/latest"));
    }
}
