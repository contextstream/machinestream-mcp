//! What this machine remembers about where its checks ran, beyond how long they took (the
//! engine keeps those times, for the ContextStream MCP too).
//!
//! One small file in the cache folder. It holds command lines and checkout paths, and never
//! leaves the machine. Losing it costs a check that is tried once more.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

const VERSION: u32 = 1;
const MOST_CHECKOUTS: usize = 64;
const MOST_COMMANDS: usize = 64;

/// How long nothing is handed over after the service could not be used.
pub const PAUSE: Duration = Duration::from_secs(10 * 60);
/// How long it lasts when the service has too much to do just now.
pub const MOMENT: Duration = Duration::from_secs(60);
/// How long what is settled for an account or a command is taken for settled.
pub const A_DAY: Duration = Duration::from_secs(24 * 3600);
/// How long a command stays here after it was run here on purpose.
pub const ON_PURPOSE: Duration = A_DAY;
/// How long it matters where a project was built last.
const BUILD_MATTERS: Duration = Duration::from_secs(7 * 24 * 3600);

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memory {
    #[serde(default)]
    version: u32,
    /// For every checkout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pause: Option<Pause>,
    /// What happened before this is no reason to do anything by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nothing_before: Option<u64>,
    #[serde(default)]
    checkouts: BTreeMap<String, Checkout>,
}

/// A time in which nothing is handed over, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pause {
    /// Seconds since the epoch.
    pub until: u64,
    pub why: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Checkout {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pause: Option<Pause>,
    /// When it was last built there, by which command, and whether it was built here since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    built_there: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    build: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    built_here_since: bool,
    /// Commands that stay here for a while.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    here: BTreeMap<String, Pause>,
    /// When the machine there was last asked to get ready for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ready: Option<u64>,
    /// When anything of it was last written, to forget the oldest first.
    #[serde(default)]
    touched: u64,
}

/// The side of the wire something happened on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Here,
    There,
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn path() -> PathBuf {
    crate::config::cache_dir().join("routing.json")
}

impl Memory {
    pub fn read() -> Self {
        Self::read_from(&path())
    }

    fn read_from(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .filter(|memory| memory.version == VERSION)
            .unwrap_or_default()
    }

    /// Change what is remembered. What cannot be written is forgotten, and the answer is no.
    pub fn change(change: impl FnOnce(&mut Self)) -> bool {
        let path = path();
        let before = Self::read_from(&path);
        let mut memory = before.clone();
        change(&mut memory);
        if memory == before {
            return true;
        }
        memory.tidy(now());
        memory.write_to(&path).is_ok()
    }

    fn write_to(&self, path: &Path) -> std::io::Result<()> {
        let folder = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
        std::fs::create_dir_all(folder)?;
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        file.write_all(&serde_json::to_vec(self)?)?;
        file.persist(path).map_err(|error| error.error)?;
        Ok(())
    }

    fn tidy(&mut self, now: u64) {
        self.version = VERSION;
        let over = |pause: &Option<Pause>| pause.as_ref().is_some_and(|pause| pause.until <= now);
        if over(&self.pause) {
            self.pause = None;
        }
        for checkout in self.checkouts.values_mut() {
            if over(&checkout.pause) {
                checkout.pause = None;
            }
            checkout.here.retain(|_, stay| stay.until > now);
            while checkout.here.len() > MOST_COMMANDS {
                let first = checkout.here.iter().min_by_key(|(_, stay)| stay.until);
                let Some(first) = first.map(|(command, _)| command.clone()) else {
                    break;
                };
                checkout.here.remove(&first);
            }
        }
        while self.checkouts.len() > MOST_CHECKOUTS {
            let oldest = self.checkouts.iter().min_by_key(|(_, one)| one.touched);
            let Some(oldest) = oldest.map(|(name, _)| name.clone()) else {
                break;
            };
            self.checkouts.remove(&oldest);
        }
    }

    fn checkout(&mut self, name: &str) -> &mut Checkout {
        let checkout = self.checkouts.entry(name.to_string()).or_default();
        checkout.touched = now();
        checkout
    }

    /// Hand nothing over for `time`: from this checkout, or from any.
    pub fn pause(&mut self, checkout: Option<&str>, why: &str, time: Duration) {
        let pause = Some(Pause {
            until: now() + time.as_secs(),
            why: why.to_string(),
        });
        match checkout {
            Some(name) => self.checkout(name).pause = pause,
            None => self.pause = pause,
        }
    }

    /// The service was used, or set up again: go on at once.
    pub fn go_on(&mut self, checkout: Option<&str>) {
        self.pause = None;
        if let Some(checkout) = checkout.and_then(|name| self.checkouts.get_mut(name)) {
            checkout.pause = None;
        }
    }

    pub fn paused(&self, checkout: &str) -> Option<&Pause> {
        let now = now();
        let there = self
            .checkouts
            .get(checkout)
            .and_then(|one| one.pause.as_ref());
        [self.pause.as_ref(), there]
            .into_iter()
            .flatten()
            .find(|pause| pause.until > now)
    }

    /// The person turned off what is done by itself: nothing before now is a reason to go on
    /// with it.
    pub fn begin_anew(&mut self) {
        self.nothing_before = Some(now());
    }

    /// Whether something that happened at `at` counts still.
    pub fn counts(&self, at: u64) -> bool {
        self.nothing_before.is_none_or(|start| at > start)
    }

    /// The machine there is asked to get ready for this checkout now.
    pub fn now_ready(&mut self, checkout: &str) {
        self.checkout(checkout).ready = Some(now());
    }

    /// When it was asked last.
    pub fn made_ready(&self, checkout: &str) -> Option<u64> {
        self.checkouts.get(checkout)?.ready
    }

    pub fn built(&mut self, checkout: &str, side: Side, command: &str) {
        let checkout = self.checkout(checkout);
        checkout.built_here_since = side == Side::Here;
        if side == Side::There {
            checkout.built_there = Some(now());
            checkout.build = Some(command.to_string());
        }
    }

    /// The command that built this checkout there, when that build is the newest.
    pub fn build_there(&self, checkout: &str) -> Option<&str> {
        self.newest_build(checkout)
            .filter(|side| *side == Side::There)?;
        self.checkouts.get(checkout)?.build.as_deref()
    }

    /// The side whose build is the newer one, once the service has built this checkout: the
    /// other's is out of date, and a check there would run on old files. `None` while it has
    /// not: there is nothing old to run on.
    pub fn newest_build(&self, checkout: &str) -> Option<Side> {
        let checkout = self.checkouts.get(checkout)?;
        let since = now().saturating_sub(BUILD_MATTERS.as_secs());
        checkout.built_there.filter(|at| *at >= since)?;
        Some(if checkout.built_here_since {
            Side::Here
        } else {
            Side::There
        })
    }

    /// `command` stays here for `time`, because `why`.
    pub fn keep_here(&mut self, checkout: &str, command: &str, time: Duration, why: &str) {
        let stay = Pause {
            until: now() + time.as_secs(),
            why: why.to_string(),
        };
        self.checkout(checkout)
            .here
            .insert(command.to_string(), stay);
    }

    /// Whether a command other than `command` stays here for this very reason.
    pub fn said_of_another(&self, checkout: &str, command: &str, why: &str) -> bool {
        self.all_kept_here(checkout)
            .iter()
            .any(|(other, stay)| *other != command && stay.why == why)
    }

    /// `command` is wanted there again.
    pub fn send_again(&mut self, checkout: &str, command: &str) {
        if let Some(checkout) = self.checkouts.get_mut(checkout) {
            checkout.here.remove(command);
        }
    }

    pub fn kept_here(&self, checkout: &str, command: &str) -> Option<&Pause> {
        self.checkouts
            .get(checkout)?
            .here
            .get(command)
            .filter(|stay| stay.until > now())
    }

    pub fn all_kept_here(&self, checkout: &str) -> Vec<(&String, &Pause)> {
        self.checkouts
            .get(checkout)
            .into_iter()
            .flat_map(|one| &one.here)
            .filter(|(_, stay)| stay.until > now())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pause_holds_for_one_checkout_or_for_all_and_ends() {
        let mut memory = Memory::default();
        assert_eq!(memory.paused("/a"), None);
        memory.pause(Some("/a"), "too many files", PAUSE);
        assert_eq!(memory.paused("/a").unwrap().why, "too many files");
        assert_eq!(memory.paused("/b"), None);
        memory.pause(None, "not reachable", PAUSE);
        assert_eq!(memory.paused("/b").unwrap().why, "not reachable");
        memory.go_on(Some("/a"));
        assert_eq!(memory.paused("/a"), None);
        assert_eq!(memory.paused("/b"), None);
        // One that is over is none, and is thrown out with the next change.
        memory.pause = Some(Pause {
            until: now() - 1,
            why: "long ago".into(),
        });
        assert_eq!(memory.paused("/a"), None);
        memory.tidy(now());
        assert_eq!(memory.pause, None);
    }

    #[test]
    fn the_newest_build_says_which_side_has_the_right_files() {
        let mut memory = Memory::default();
        assert_eq!(memory.newest_build("/a"), None);
        memory.built("/a", Side::Here, "npm run build");
        assert_eq!(
            memory.newest_build("/a"),
            None,
            "the service never built it"
        );
        memory.built("/a", Side::There, "npm run build");
        assert_eq!(memory.newest_build("/a"), Some(Side::There));
        assert_eq!(memory.build_there("/a"), Some("npm run build"));
        memory.built("/a", Side::Here, "npm run build");
        assert_eq!(memory.newest_build("/a"), Some(Side::Here));
        assert_eq!(memory.build_there("/a"), None);
        assert_eq!(memory.newest_build("/b"), None);
        let checkout = memory.checkouts.get_mut("/a").unwrap();
        checkout.built_there = Some(now() - 8 * 24 * 3600);
        assert_eq!(memory.newest_build("/a"), None, "too long ago to matter");
    }

    #[test]
    fn a_command_kept_here_on_purpose_stays_until_it_is_sent_again() {
        let mut memory = Memory::default();
        memory.keep_here("/a", "npm test", ON_PURPOSE, "it was asked for");
        assert_eq!(
            memory.kept_here("/a", "npm test").unwrap().why,
            "it was asked for"
        );
        assert_eq!(memory.all_kept_here("/a").len(), 1);
        assert_eq!(memory.kept_here("/a", "npm run lint"), None);
        assert_eq!(memory.kept_here("/b", "npm test"), None);
        memory.send_again("/a", "npm test");
        assert_eq!(memory.kept_here("/a", "npm test"), None);
        memory.keep_here("/a", "npm test", Duration::ZERO, "it is over");
        assert_eq!(memory.kept_here("/a", "npm test"), None);
        assert!(memory.all_kept_here("/a").is_empty());
    }

    #[test]
    fn it_is_written_whole_read_back_and_kept_small() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deep").join("routing.json");
        let mut memory = Memory::default();
        for number in 0..100 {
            memory.keep_here(&format!("/{number}"), "npm test", PAUSE, "why");
            memory
                .checkouts
                .get_mut(&format!("/{number}"))
                .unwrap()
                .touched = number;
            memory.keep_here("/99", &format!("npm test -- {number}"), PAUSE, "why");
        }
        memory.checkouts.get_mut("/99").unwrap().touched = 1000;
        memory.tidy(now());
        assert_eq!(memory.checkouts.len(), MOST_CHECKOUTS);
        assert!(memory.checkouts.contains_key("/99") && !memory.checkouts.contains_key("/3"));
        assert_eq!(memory.checkouts["/99"].here.len(), MOST_COMMANDS);
        memory.write_to(&path).unwrap();
        assert_eq!(Memory::read_from(&path), memory);
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(Memory::read_from(&path), Memory::default());
    }
}
