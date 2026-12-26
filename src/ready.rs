//! Getting the machine ready before somebody waits for it.
//!
//! The first check of a session waits for what the ones after it find done: the machine wakes,
//! takes the checkout over and installs its packages. The service does that beforehand when it
//! is asked to, for nothing. It is sent what a check is sent, so it is asked only for a
//! checkout whose checks go there already, and at most once after each of them:
//!
//! - when a client starts this server, which it does when a session starts;
//! - when Claude Code types a command after a break. The machine pauses when nothing was run on
//!   it for a quarter of an hour, and an agent that looks around will soon want a check.
//!
//! Whatever goes wrong with it, the check that comes next does the work itself.

use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use mcp_client::check_routing::{checkout_key, Store, EVIDENCE_MAX_AGE};
use mcp_client::command_hints;
use mcp_tools::domains::hosted_tools;

use crate::checkouts::{checkout_of, main_checkout};
use crate::engine::Engine;
use crate::format::age_text;
use crate::routing::memory::{self, Memory};
use crate::routing::{self, Switch};

/// `off` never gets it ready.
pub const ENV_SWITCH: &str = "MACHINESTREAM_PREPARE";

/// How long after a run the machine is taken to be awake, with five minutes to spare.
const AWAKE: Duration = Duration::from_secs(10 * 60);

/// How long a server has to live to be a session's. Clients start one for a moment as well, to
/// see whether it answers.
pub const A_SESSION: Duration = Duration::from_secs(2);

/// The variable that turns it off: its own, or one that keeps every check here.
fn switched_off() -> Option<&'static str> {
    let own = std::env::var(ENV_SWITCH).ok();
    if command_hints::switched_off(own.as_deref()) {
        return Some(ENV_SWITCH);
    }
    (Switch::in_env() == Some(Switch::Off)).then(|| {
        if std::env::var_os(routing::ENV_SWITCH).is_some() {
            routing::ENV_SWITCH
        } else {
            command_hints::ENV_SWITCH
        }
    })
}

/// Whether the machine is worth getting ready for the checkout of `folder`, by what is known on
/// this machine. `now` is in seconds since the epoch.
fn is_due(times: &Store, memory: &Memory, folder: &Path, now: u64) -> bool {
    let Some(top) = checkout_of(folder) else {
        return false;
    };
    let not_after = UNIX_EPOCH + Duration::from_secs(now);
    let ran = |checkout: &Path| {
        let at = times.last_hosted_run(&checkout_key(checkout), not_after)?;
        let at = at.duration_since(UNIX_EPOCH).ok()?.as_secs();
        (now - at <= EVIDENCE_MAX_AGE.as_secs() && memory.counts(at)).then_some(at)
    };
    let checkout = checkout_key(top);
    let done = memory.made_ready(&checkout);
    if memory.paused(&checkout).is_some() {
        return false;
    }
    match ran(top) {
        Some(at) => now - at > AWAKE.as_secs() && done.is_none_or(|done| done < at),
        // A new worktree has its files and packages to bring, whether the machine is awake or not.
        None => done.is_none() && main_checkout(top).is_some_and(|main| ran(&main).is_some()),
    }
}

/// Whether to get the machine ready for `folder` now. `may_go`, asked last, says whether a
/// check could go there at all. A yes is remembered, so that it is said once, and where that
/// cannot be written down it is not said.
pub fn take_turn(
    times: &Store,
    memory: &Memory,
    folder: &Path,
    may_go: impl FnOnce() -> bool,
) -> bool {
    // Where a link leads into another checkout, that one's files would be sent.
    let Ok(folder) = folder.canonicalize() else {
        return false;
    };
    if switched_off().is_some() || !is_due(times, memory, &folder, memory::now()) || !may_go() {
        return false;
    }
    Memory::change(|memory| memory.now_ready(&checkout_key(&folder)))
}

/// [`take_turn`], with what is known read now.
pub fn take_turn_in(folder: &Path, may_go: impl FnOnce() -> bool) -> bool {
    let times = mcp_client::check_routing::store_path()
        .map(|path| Store::read(&path))
        .unwrap_or_default();
    take_turn(&times, &Memory::read(), folder, may_go)
}

/// One line for `doctor`: whether this happens, and when it last did for `folder`.
pub fn state(folder: &Path) -> String {
    if let Some(name) = switched_off() {
        return format!("warm start: off ({name}=off)");
    }
    let last = checkout_of(folder)
        .and_then(|top| Memory::read().made_ready(&checkout_key(top)))
        .and_then(|at| chrono::DateTime::from_timestamp(i64::try_from(at).ok()?, 0));
    match last {
        Some(at) => format!(
            "warm start: on, the machine was asked to get ready for this checkout {}",
            age_text(&at.to_rfc3339(), chrono::Utc::now())
        ),
        None => "warm start: on, for checkouts whose checks run on MachineStream".to_string(),
    }
}

/// Get the machine ready for the engine's checkout. Whether it is.
pub async fn prepare(engine: &Engine) -> bool {
    let ready =
        hosted_tools::fire_and_forget_prepare(&engine.client, &engine.session, &engine.root).await;
    tracing::debug!(ready, "the machine was asked to get ready");
    ready
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::SystemTime;

    use mcp_client::check_routing::Outcome;

    use super::*;

    const MINUTE: u64 = 60;
    const DAY: u64 = 24 * 3600;

    /// A checkout, and a linked worktree of it beside it.
    fn checkouts() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let (main, linked) = (dir.path().join("main"), dir.path().join("linked"));
        crate::checkouts::pretend_one(&main);
        let common = main.join(".git");
        std::fs::create_dir_all(common.join("worktrees/linked")).unwrap();
        std::fs::create_dir_all(main.join("web")).unwrap();
        std::fs::create_dir_all(&linked).unwrap();
        let gitdir = common.join("worktrees/linked");
        std::fs::write(
            linked.join(".git"),
            format!("gitdir: {}\n", gitdir.display()),
        )
        .unwrap();
        std::fs::write(gitdir.join("commondir"), "../..\n").unwrap();
        (dir, main, linked)
    }

    /// What is known when `checkout` had a remote run `ago` seconds ago.
    fn ran(checkout: &Path, ago: u64) -> Store {
        let mut times = Store::default();
        let at = SystemTime::now() - Duration::from_secs(ago);
        let took = Outcome::RanHosted(Duration::from_secs(1));
        times.record(&checkout_key(checkout), "npm test", took, at);
        times
    }

    #[test]
    fn the_machine_is_made_ready_after_a_break_and_once() {
        let (_dir, main, _) = checkouts();
        let due = |times: &Store, memory: &Memory| {
            is_due(times, memory, &main.join("web"), memory::now())
        };
        let nothing = Memory::default();
        assert!(
            !due(&Store::default(), &nothing),
            "no check of it ever went there"
        );
        assert!(!due(&ran(&main, MINUTE), &nothing), "it is awake");
        assert!(due(&ran(&main, 20 * MINUTE), &nothing));
        assert!(due(&ran(&main, 6 * DAY), &nothing));
        assert!(
            !due(&ran(&main, 8 * DAY), &nothing),
            "its checks run here now"
        );
        let mut memory = Memory::default();
        memory.now_ready(&checkout_key(&main));
        assert!(
            !due(&ran(&main, 20 * MINUTE), &memory),
            "it was, since the last run"
        );
        let mut memory = Memory::default();
        memory.begin_anew();
        assert!(
            !due(&ran(&main, 20 * MINUTE), &memory),
            "that was before the person turned it off"
        );
        let mut memory = Memory::default();
        memory.pause(None, "no credits", Duration::from_secs(600));
        assert!(
            !due(&ran(&main, 20 * MINUTE), &memory),
            "nothing runs there now"
        );
    }

    #[test]
    fn a_new_worktree_is_made_ready_when_its_repositorys_checks_go_there() {
        let (dir, main, linked) = checkouts();
        let due = |times: &Store, memory: &Memory, folder: &Path| {
            is_due(times, memory, folder, memory::now())
        };
        let nothing = Memory::default();
        assert!(due(&ran(&main, MINUTE), &nothing, &linked));
        assert!(!due(&ran(&main, 8 * DAY), &nothing, &linked));
        assert!(!due(&Store::default(), &nothing, &linked));
        let mut memory = Memory::default();
        memory.now_ready(&checkout_key(&linked));
        assert!(!due(&ran(&main, MINUTE), &memory, &linked));
        // Not a folder that is no checkout, as far as this machine's temporary folder is none.
        let plain = dir.path().join("plain");
        std::fs::create_dir(&plain).unwrap();
        assert!(!due(&ran(&main, 20 * MINUTE), &nothing, &plain));
    }
}
