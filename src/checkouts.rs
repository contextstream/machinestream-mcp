//! Checkouts on this machine: which one a folder is in, and which one a call of a tool is about.
//!
//! A server runs in the folder its session was started in, and the agent may have moved on since,
//! into a worktree where all its changes are. A check of the first folder would then pass for
//! files that nobody changed. So the folder comes from whoever knows best: the call itself
//! (`cwd`), then the client, which is asked with each call or says it beside it (Codex), then the
//! folder this server was started in. Agents of a session may work in worktrees of their own.
//! Nobody can tell their calls from those of the session, and a call is then asked to say.
//!
//! A call reaches the checkouts of the session's repository, and those inside its folder or one that
//! its client lists, and no others: whoever allows the tool in one project allows it there.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// The top folder of the checkout `folder` is in.
pub fn checkout_of(folder: &Path) -> Option<&Path> {
    folder
        .ancestors()
        .find(|folder| folder.join(".git").exists())
}

/// The git folder of the repository that has the checkout at `top`: the same one for all its
/// worktrees.
pub fn repository_of(top: &Path) -> Option<PathBuf> {
    let git = top.join(".git");
    // A linked worktree has a file there, which names a folder in the main one's.
    let folder = match std::fs::read_to_string(&git) {
        Ok(text) => top.join(text.strip_prefix("gitdir:")?.trim()),
        Err(_) => git,
    };
    let common = match std::fs::read_to_string(folder.join("commondir")) {
        Ok(text) => folder.join(text.trim()),
        Err(_) => folder,
    };
    common.canonicalize().ok()
}

/// The main checkout of the repository whose linked worktree `top` is.
pub fn main_checkout(top: &Path) -> Option<PathBuf> {
    if top.join(".git").is_dir() {
        return None;
    }
    let repository = repository_of(top)?;
    let main = repository
        .parent()
        .filter(|_| repository.ends_with(".git"))?;
    Some(main.to_path_buf())
}

/// The linked worktrees of a repository that are still there, each with the name git has for it.
fn worktrees_of(repository: &Path) -> impl Iterator<Item = (PathBuf, PathBuf)> {
    let entries = std::fs::read_dir(repository.join("worktrees"));
    entries.into_iter().flatten().flatten().filter_map(|entry| {
        let entry = entry.path();
        let git = std::fs::read_to_string(entry.join("gitdir")).ok()?;
        let top = Path::new(git.trim()).parent()?.canonicalize().ok()?;
        Some((entry, top))
    })
}

/// Whether the repository of the checkout at `top` has another checkout on this machine.
pub fn has_others(top: &Path) -> bool {
    let is_another =
        |(_, other): (PathBuf, PathBuf)| top.canonicalize().is_ok_and(|top| top != other);
    main_checkout(top).is_some()
        || repository_of(top).is_some_and(|repository| worktrees_of(&repository).any(is_another))
}

/// Who holds a worktree, by the lock that Claude Code puts on it: a session that moved into it,
/// or an agent of a session that got it as its own. And the process that is.
fn holder(lock: &str) -> Option<(Holder, u32)> {
    let lock = lock.trim();
    let holder = match lock.split_whitespace().take(2).collect::<Vec<_>>()[..] {
        ["claude", "session"] => Holder::Session,
        ["claude", "agent"] => Holder::Agent,
        _ => return None,
    };
    let process = lock.rsplit_once("(pid ")?.1;
    let end = process.find(|c: char| !c.is_ascii_digit())?;
    Some((holder, process[..end].parse().ok()?))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holder {
    Session,
    Agent,
}

/// Where Codex says that a call comes from. It says it to a server whose capabilities have
/// [`CODEX_SAYS_WHERE`], beside each call.
pub fn said_by_codex(meta: &serde_json::Map<String, Value>) -> Option<PathBuf> {
    let folder = meta.get(CODEX_SAYS_WHERE)?["sandboxCwd"].as_str()?;
    let path = match url::Url::parse(folder) {
        Ok(url) if url.scheme() == "file" => url.to_file_path().ok()?,
        _ => PathBuf::from(folder),
    };
    // It may be at work on another machine.
    (path.is_absolute() && path.is_dir()).then_some(path)
}

/// See [`said_by_codex`].
pub const CODEX_SAYS_WHERE: &str = "codex/sandbox-state-meta";

/// What there is to know a session by, when one of its calls comes in.
#[derive(Debug, Clone, Default)]
pub struct Known {
    /// The folder the server was started in. `None` where nobody said.
    pub started: Option<PathBuf>,
    /// Whether somebody named that folder for the server, and did not just start it there.
    pub is_named: bool,
    /// The folders its client says it has.
    pub said: Vec<PathBuf>,
    /// Whether the first of them is where the session is, and goes with it. Other clients list
    /// the folders that are open.
    pub is_followed: bool,
}

impl Known {
    /// Where the client says the session is, when that is not where it was started. `first` is
    /// the checkout it was started in.
    fn moved(&self, first: Option<&Path>) -> Option<PathBuf> {
        let said: Vec<&PathBuf> = self.said.iter().filter(|said| said.is_dir()).collect();
        let is_in_first = |folder: &Path| first.is_some() && top_of(folder).as_deref() == first;
        if self.is_followed {
            let now = *said.first()?;
            // Whoever named a folder meant that one. A worktree of its repository still is it.
            let repository = |top: Option<&Path>| top.and_then(repository_of);
            let is_of_it = || {
                let theirs = repository(top_of(now).as_deref());
                theirs.is_some() && theirs == repository(first)
            };
            if self.is_named && (is_in_first(now) || !is_of_it()) {
                return None;
            }
            let started = self.started.as_ref()?.canonicalize().ok();
            return (started != now.canonicalize().ok()).then(|| now.clone());
        }
        if self.is_named || said.iter().any(|folder| is_in_first(folder)) {
            return None;
        }
        let in_a_checkout = said.iter().find(|folder| top_of(folder).is_some());
        in_a_checkout
            .or(said.first())
            .map(|folder| (*folder).clone())
    }
}

/// Where a session is, before one of its calls says anything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Session {
    /// The folder it was started in. `None` where nobody said.
    started: Option<PathBuf>,
    /// The checkout that folder is in.
    first: Option<PathBuf>,
    /// The folder it is in now, when that is another one.
    now: Option<PathBuf>,
    /// The worktrees in which agents of it work.
    agents: Vec<PathBuf>,
    /// The folders its client lists: its own, and those somebody opened or added to it.
    listed: Vec<PathBuf>,
}

/// The folder a call is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Here {
    pub root: PathBuf,
    /// What is left of the call's `cwd` from there.
    pub cwd: Option<String>,
    /// Whether that is another checkout than the one the session was started in.
    pub is_elsewhere: bool,
}

impl Session {
    /// The session that is `known` so far. `is_client` says whether a process is its client.
    pub fn new(known: Known, is_client: impl Fn(u32) -> bool) -> Self {
        let first = known.started.as_deref().and_then(top_of);
        let mut session = Self {
            // Nobody has to have said where it started, for the client to say where it is.
            now: match &known.started {
                Some(_) => known.moved(first.as_deref()),
                None => known.said.iter().find(|said| said.is_dir()).cloned(),
            },
            started: known.started,
            first,
            agents: Vec::new(),
            listed: known.said,
        };
        let own = session.own().and_then(top_of);
        let Some(repository) = own.as_deref().and_then(repository_of) else {
            return session;
        };
        let mut sessions = Vec::new();
        for (entry, top) in worktrees_of(&repository) {
            let lock = std::fs::read_to_string(entry.join("locked")).unwrap_or_default();
            match holder(&lock).filter(|(_, process)| is_client(*process)) {
                Some((Holder::Session, _)) => sessions.push(top),
                Some((Holder::Agent, _)) => session.agents.push(top),
                None => {}
            }
        }
        // For a client that did not say where it is. Several sessions may live in one process,
        // and then nobody knows which one this is.
        if session.listed.is_empty() {
            match sessions.len() {
                0 | 1 => session.now = sessions.pop().filter(|now| Some(now) != own.as_ref()),
                _ => session.agents.extend(sessions),
            }
        }
        session.agents.sort();
        session
    }

    /// The folder it is in, as far as anybody said.
    fn own(&self) -> Option<&Path> {
        self.now.as_deref().or(self.started.as_deref())
    }

    /// The folder of a call that says nothing of one, for an answer that holds anywhere.
    pub fn here_as_far_as_known(&self) -> Option<Here> {
        self.own().map(|own| self.in_own(own, None))
    }

    /// The folder a call is about that says `cwd`.
    pub fn here(&self, cwd: Option<&str>) -> Result<Here, String> {
        let cwd = cwd.map(str::trim).filter(|cwd| !cwd.is_empty());
        if let Some((cwd, path)) = cwd.and_then(|cwd| Some((cwd, absolute(cwd)?))) {
            return self.named(cwd, &path);
        }
        let own = self.own().ok_or(
            "the client did not say which project it is about. Call it again with `cwd`: the absolute path of the folder you work in",
        )?;
        if !self.agents.is_empty() {
            return Err(format!(
                "agents of this session work in worktrees of their own, and the call does not say which checkout it is about. Call it again with `cwd`: the absolute path of the folder you work in (the session itself is in {})",
                own.display()
            ));
        }
        // It may lead into a checkout of its own, such as a worktree inside this one.
        let there = cwd.and_then(|cwd| own.join(cwd).canonicalize().ok());
        if let Some(there) = there.as_deref() {
            if let Some(top) = checkout_of(there) {
                if top_of(own).as_deref() != Some(top) && self.reaches(top) {
                    return Ok(self.at(top, there));
                }
            }
        }
        Ok(self.in_own(own, cwd.map(str::to_string)))
    }

    /// The folder at `path`, which a call names as `cwd`.
    fn named(&self, cwd: &str, path: &Path) -> Result<Here, String> {
        let path = path
            .canonicalize()
            .ok()
            .filter(|path| path.is_dir())
            .ok_or_else(|| format!("cwd names no folder on this machine: {cwd}"))?;
        let own = self.own();
        let Some(top) = checkout_of(&path) else {
            let is_inside = |own: &Path| own.canonicalize().is_ok_and(|own| path.starts_with(own));
            if own.is_none_or(is_inside) {
                return Ok(self.at(&path, &path));
            }
            return Err(format!("cwd is not inside a git checkout: {cwd}"));
        };
        if let Some(own) = own.filter(|own| top_of(own).as_deref() == Some(top)) {
            let from = own.canonicalize().unwrap_or_else(|_| own.to_path_buf());
            return Ok(self.in_own(own, way(&from, &path)));
        }
        if !self.reaches(top) {
            return Err(format!(
                "cwd is in another repository than this session: {cwd}. Run the command there yourself"
            ));
        }
        Ok(self.at(top, &path))
    }

    fn in_own(&self, own: &Path, cwd: Option<String>) -> Here {
        Here {
            root: own.to_path_buf(),
            cwd,
            is_elsewhere: self.is_elsewhere(top_of(own).as_deref()),
        }
    }

    /// `path` in another checkout, which has its top at `top`.
    fn at(&self, top: &Path, path: &Path) -> Here {
        Here {
            root: top.to_path_buf(),
            cwd: way(top, path),
            is_elsewhere: self.is_elsewhere(Some(top)),
        }
    }

    /// Whether the checkout at `top` is another one than the session was started in.
    fn is_elsewhere(&self, top: Option<&Path>) -> bool {
        self.started.is_some() && top.is_some() && top != self.first.as_deref()
    }

    /// Whether a call may be about the checkout at `top`.
    fn reaches(&self, top: &Path) -> bool {
        let own = [&self.started, &self.now].into_iter().flatten();
        let mut known = own.chain(&self.listed).peekable();
        if known.peek().is_none() {
            return true;
        }
        let repository = repository_of(top);
        known.any(|folder| {
            let is_inside = folder
                .canonicalize()
                .is_ok_and(|folder| top.starts_with(folder));
            let of_it = top_of(folder).and_then(|top| repository_of(&top));
            is_inside || (of_it.is_some() && of_it == repository)
        })
    }
}

/// The top folder of the checkout that a folder is in, where links lead.
fn top_of(folder: &Path) -> Option<PathBuf> {
    checkout_of(&folder.canonicalize().ok()?).map(Path::to_path_buf)
}

/// Whether a `cwd` says where it is by itself, and does not start in the working folder.
pub fn is_absolute(cwd: &str) -> bool {
    absolute(cwd.trim()).is_some()
}

/// The path a `cwd` stands for that does not start in the working folder.
fn absolute(cwd: &str) -> Option<PathBuf> {
    match cwd.strip_prefix('~') {
        Some("") => dirs::home_dir(),
        Some(rest) => Some(dirs::home_dir()?.join(rest.strip_prefix('/')?)),
        None => Some(PathBuf::from(cwd)).filter(|path| path.is_absolute()),
    }
}

/// The relative path that leads from one folder to another. `None` when they are the same.
fn way(from: &Path, to: &Path) -> Option<String> {
    let shared = from
        .components()
        .zip(to.components())
        .take_while(|(one, other)| one == other)
        .count();
    let up = from.components().skip(shared).map(|_| "..".to_string());
    let down = to.components().skip(shared);
    let down = down.map(|part| part.as_os_str().to_string_lossy().into_owned());
    let way: Vec<String> = up.chain(down).collect();
    (!way.is_empty()).then(|| way.join("/"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const CLIENT: u32 = 4242;

    /// A repository with a folder `api` in it, a worktree inside and one beside it.
    struct Desk {
        _dir: tempfile::TempDir,
        main: PathBuf,
        inside: PathBuf,
        beside: PathBuf,
    }

    fn git(folder: &Path, args: &[&str]) {
        let mut git = std::process::Command::new("git");
        let output = git
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t.example",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .current_dir(folder)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
    }

    fn repository(folder: &Path) {
        std::fs::create_dir_all(folder.join("api")).unwrap();
        std::fs::write(folder.join("api/a.txt"), "a\n").unwrap();
        git(folder, &["init", "-q"]);
        git(folder, &["add", "-A"]);
        git(folder, &["commit", "-q", "-m", "start"]);
    }

    impl Desk {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let top = dir.path().canonicalize().unwrap();
            let main = top.join("shop");
            repository(&main);
            let (inside, beside) = (main.join(".claude/worktrees/one"), top.join("two"));
            for (branch, path) in [("one", &inside), ("two", &beside)] {
                let path = path.to_str().unwrap();
                git(&main, &["worktree", "add", "-q", "-b", branch, path]);
            }
            Self {
                _dir: dir,
                main,
                inside,
                beside,
            }
        }

        fn lock(&self, worktree: &str, text: &str) {
            let entry = self.main.join(".git/worktrees").join(worktree);
            std::fs::write(entry.join("locked"), text).unwrap();
        }

        fn session(&self) -> Session {
            Session::new(started_in(&self.main), |process| process == CLIENT)
        }
    }

    fn started_in(folder: &Path) -> Known {
        Known {
            started: Some(folder.to_path_buf()),
            ..Known::default()
        }
    }

    fn found(here: Result<Here, String>) -> (PathBuf, Option<String>, bool) {
        let here = here.unwrap();
        (here.root, here.cwd, here.is_elsewhere)
    }

    fn some(text: &str) -> Option<String> {
        Some(text.to_string())
    }

    #[test]
    fn a_repository_is_the_same_one_in_all_its_worktrees() {
        let desk = Desk::new();
        let repository = desk.main.join(".git");
        for top in [&desk.main, &desk.inside, &desk.beside] {
            assert_eq!(repository_of(top).as_ref(), Some(&repository));
            assert!(has_others(top));
        }
        assert_eq!(main_checkout(&desk.main), None);
        assert_eq!(main_checkout(&desk.beside), Some(desk.main.clone()));
        // One that is gone is no other checkout any more.
        let alone = desk.main.with_file_name("alone");
        super::tests::repository(&alone);
        assert!(!has_others(&alone));
        let gone = desk.main.with_file_name("gone");
        git(
            &alone,
            &["worktree", "add", "-q", "-b", "g", gone.to_str().unwrap()],
        );
        assert!(has_others(&alone));
        std::fs::rename(&gone, desk.main.with_file_name("moved")).unwrap();
        assert!(!has_others(&alone));
    }

    #[test]
    fn a_call_is_about_the_folder_it_names() {
        let desk = Desk::new();
        let session = desk.session();
        let here = |cwd: &str| found(session.here(Some(cwd)));
        let main = &desk.main;
        assert_eq!(found(session.here(None)), (main.clone(), None, false));
        assert_eq!(here(" "), (main.clone(), None, false));
        assert_eq!(here("api"), (main.clone(), some("api"), false));
        // By its absolute path the same folder is the same.
        assert_eq!(here(main.to_str().unwrap()), (main.clone(), None, false));
        let api = main.join("api");
        assert_eq!(
            here(api.to_str().unwrap()),
            (main.clone(), some("api"), false)
        );
        for (folder, top) in [
            (desk.inside.clone(), &desk.inside),
            (desk.beside.clone(), &desk.beside),
        ] {
            assert_eq!(here(folder.to_str().unwrap()), (top.clone(), None, true));
            let api = folder.join("api");
            assert_eq!(
                here(api.to_str().unwrap()),
                (top.clone(), some("api"), true)
            );
        }
        // A relative path may lead there too.
        assert_eq!(
            here(".claude/worktrees/one/api"),
            (desk.inside.clone(), some("api"), true)
        );
        assert_eq!(here("../two"), (desk.beside.clone(), None, true));
    }

    #[test]
    fn a_session_in_a_folder_of_the_checkout_starts_paths_there() {
        let desk = Desk::new();
        let api = desk.main.join("api");
        let session = Session::new(started_in(&api), |_| false);
        let here = |cwd: &str| found(session.here(Some(cwd)));
        assert_eq!(
            here(desk.main.to_str().unwrap()),
            (api.clone(), some(".."), false)
        );
        assert_eq!(here(api.to_str().unwrap()), (api.clone(), None, false));
        assert_eq!(here(".."), (api.clone(), some(".."), false));
        let there = desk.beside.join("api");
        assert_eq!(
            here(there.to_str().unwrap()),
            (desk.beside.clone(), some("api"), true)
        );
    }

    #[test]
    fn a_call_does_not_reach_another_repository() {
        let desk = Desk::new();
        let other = desk.main.with_file_name("other");
        repository(&other);
        let session = desk.session();
        let refused = session.here(other.to_str()).unwrap_err();
        assert!(refused.contains("another repository"), "{refused}");
        // Relative, it stays what it was: a path that leads out.
        let here = session.here(Some("../other")).unwrap();
        assert_eq!((here.root, here.cwd), (desk.main.clone(), some("../other")));
        for (cwd, says) in [
            ("/no/such/folder", "names no folder"),
            (
                desk.main.join("api/a.txt").to_str().unwrap(),
                "names no folder",
            ),
            ("/", "not inside a git checkout"),
        ] {
            let refused = session.here(Some(cwd)).unwrap_err();
            assert!(refused.contains(says), "{cwd}: {refused}");
        }
        // One inside the session's folder belongs to it: a submodule, or a folder of projects.
        let nested = desk.main.join("vendor/lib");
        repository(&nested);
        for cwd in ["vendor/lib", nested.to_str().unwrap()] {
            assert_eq!(
                found(desk.session().here(Some(cwd))),
                (nested.clone(), None, true)
            );
        }
        let projects = desk.main.parent().unwrap().to_path_buf();
        let session = Session::new(started_in(&projects), |_| false);
        assert_eq!(
            found(session.here(Some("other/api"))),
            (other.clone(), some("api"), true)
        );
        assert_eq!(
            found(session.here(other.to_str())),
            (other.clone(), None, true)
        );
    }

    #[test]
    fn a_session_that_moved_into_a_worktree_is_followed() {
        let desk = Desk::new();
        desk.lock("one", "claude session one (pid 4242 start 122217682)");
        let session = desk.session();
        assert_eq!(found(session.here(None)), (desk.inside.clone(), None, true));
        assert_eq!(
            found(session.here(Some("api"))),
            (desk.inside.clone(), some("api"), true)
        );
        // The first checkout can still be named.
        assert_eq!(
            found(session.here(desk.main.to_str())),
            (desk.main.clone(), None, false)
        );
        // Another session's lock says nothing of this one, and neither does another's words.
        for lock in [
            "claude session one (pid 4243 start 122217682)",
            "in use on a disk that is not always there (pid 4242)",
            "claude session one",
            "claude session one (pid x)",
            "",
        ] {
            desk.lock("one", lock);
            let here = found(desk.session().here(None));
            assert_eq!(here, (desk.main.clone(), None, false), "{lock}");
        }
        // It was started there: that is where it is.
        desk.lock("two", "claude session two (pid 4242 start 1)");
        let api = desk.beside.join("api");
        let session = Session::new(started_in(&api), |process| process == CLIENT);
        assert_eq!(found(session.here(None)), (api, None, false));
    }

    #[test]
    fn a_call_of_a_session_with_agents_elsewhere_has_to_say() {
        let desk = Desk::new();
        desk.lock("one", "claude agent agent-a722 (pid 4242 start 7)");
        let session = desk.session();
        for cwd in [None, Some("api")] {
            let asked = session.here(cwd).unwrap_err();
            assert!(asked.contains("Call it again with `cwd`"), "{asked}");
            assert!(asked.contains(desk.main.to_str().unwrap()), "{asked}");
        }
        for (folder, elsewhere) in [(&desk.main, false), (&desk.inside, true)] {
            let here = found(session.here(folder.to_str()));
            assert_eq!(here, (folder.clone(), None, elsewhere));
        }
        // Two sessions in one process are no better.
        desk.lock("one", "claude session one (pid 4242 start 7)");
        desk.lock("two", "claude session two (pid 4242 start 7)");
        assert!(desk.session().here(None).is_err());
    }

    #[test]
    fn codex_says_beside_a_call_where_it_is() {
        let desk = Desk::new();
        let meta = |folder: &str| {
            let meta = json!({"codex/sandbox-state-meta": {"sandboxCwd": folder}});
            said_by_codex(meta.as_object().unwrap())
        };
        let url = |folder: &Path| url::Url::from_file_path(folder).unwrap().to_string();
        let api = desk.beside.join("api");
        assert_eq!(meta(&url(&api)), Some(api.clone()));
        assert_eq!(meta(api.to_str().unwrap()), Some(api.clone()));
        assert_eq!(meta("file:///no/such/folder"), None);
        assert_eq!(meta("api"), None);
        assert_eq!(said_by_codex(&serde_json::Map::new()), None);
    }

    /// What a session is known by whose client says `said`.
    fn said(started: Option<&PathBuf>, said: &[&PathBuf], is_followed: bool) -> Session {
        let known = Known {
            started: started.cloned(),
            is_named: false,
            said: said.iter().map(|folder| (*folder).clone()).collect(),
            is_followed,
        };
        Session::new(known, |process| process == CLIENT)
    }

    #[test]
    fn a_session_is_where_its_client_says_it_is() {
        let desk = Desk::new();
        let main = Some(&desk.main);
        let (api, there) = (desk.main.join("api"), desk.beside.join("api"));
        let here = |session: Session| found(session.here(None));
        assert_eq!(
            here(said(main, &[&there], true)),
            (there.clone(), None, true)
        );
        assert_eq!(
            here(said(main, &[&desk.main], true)),
            (desk.main.clone(), None, false)
        );
        // Within the same checkout too: paths in its calls start from there.
        let moved = said(main, &[&api], true);
        assert_eq!(here(moved.clone()), (api.clone(), None, false));
        assert_eq!(
            found(moved.here(Some(".."))),
            (api.clone(), some(".."), false)
        );
        // Another repository, when the session itself went there.
        let other = desk.main.with_file_name("other");
        repository(&other);
        assert_eq!(
            here(said(main, &[&other], true)),
            (other.clone(), None, true)
        );
        // A folder that was added to it belongs to it as well.
        let both = said(main, &[&desk.main, &other], true);
        let (root, ..) = found(both.here(other.to_str()));
        assert_eq!(root, other);
        // It says so, and a lock that is left says nothing against it.
        desk.lock("one", "claude session one (pid 4242 start 7)");
        assert_eq!(
            here(said(main, &[&desk.main], true)),
            (desk.main.clone(), None, false)
        );
        // An agent's call brings the folder of its session, so it still has to say.
        desk.lock("one", "claude agent agent-a722 (pid 4242 start 7)");
        assert!(said(main, &[&desk.main], true).here(None).is_err());
        // They are those of the repository it is in now.
        assert!(said(main, &[&other], true).here(None).is_ok());
        let its = other.join(".claude/worktrees/its");
        git(
            &other,
            &["worktree", "add", "-q", "-b", "its", its.to_str().unwrap()],
        );
        let lock = other.join(".git/worktrees/its/locked");
        std::fs::write(lock, "claude agent agent-b1 (pid 4242 start 7)").unwrap();
        assert!(said(main, &[&other], true).here(None).is_err());
        // Nobody said where it was started.
        desk.lock("one", "");
        let here = found(said(None, &[&there], true).here(Some("..")));
        assert_eq!(here, (there, some(".."), false));
    }

    #[test]
    fn of_open_folders_the_one_it_was_started_in_stays() {
        let desk = Desk::new();
        let other = desk.main.with_file_name("other");
        repository(&other);
        let api = desk.main.join("api");
        let here = |started: &PathBuf, open: &[&PathBuf]| {
            found(said(Some(started), open, false).here(None))
        };
        assert_eq!(
            here(&api, &[&other, &desk.main]),
            (api.clone(), None, false)
        );
        assert_eq!(
            here(&desk.main, &[&other, &api]),
            (desk.main.clone(), None, false)
        );
        // Started somewhere else, in a home folder that is under git for example.
        assert_eq!(here(&other, &[&api]), (api.clone(), None, true));
        let nowhere = PathBuf::from("/");
        assert_eq!(here(&nowhere, &[&nowhere, &api]), (api, None, true));
        let gone = desk.main.join("gone");
        assert_eq!(here(&desk.main, &[&gone]), (desk.main.clone(), None, false));
    }

    #[test]
    fn a_folder_that_somebody_named_stays_and_its_worktrees_are_it_too() {
        let desk = Desk::new();
        let other = desk.main.with_file_name("other");
        repository(&other);
        for (said, is_followed, root) in [
            (&other, true, &desk.main),
            (&other, false, &desk.main),
            (&desk.main.join("api"), true, &desk.main),
            (&desk.beside, true, &desk.beside),
            (&desk.beside, false, &desk.main),
        ] {
            let known = Known {
                started: Some(desk.main.clone()),
                is_named: true,
                said: vec![said.clone()],
                is_followed,
            };
            let (here, ..) = found(Session::new(known, |_| false).here(None));
            assert_eq!(here, *root, "{said:?}");
        }
    }

    #[test]
    fn a_server_that_was_started_nowhere_asks() {
        let desk = Desk::new();
        let session = Session::new(Known::default(), |_| true);
        assert_eq!(session.here_as_far_as_known(), None);
        for cwd in [None, Some("api")] {
            let asked = session.here(cwd).unwrap_err();
            assert!(asked.contains("Call it again with `cwd`"), "{asked}");
        }
        let api = desk.main.join("api");
        assert_eq!(
            found(session.here(api.to_str())),
            (desk.main.clone(), some("api"), false)
        );
        // Without git it gets the answer that every folder without git gets.
        let folder = PathBuf::from("/");
        assert_eq!(found(session.here(Some("/"))), (folder, None, false));
    }
}
