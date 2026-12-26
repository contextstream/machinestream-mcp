//! Checkouts on this machine: which one a folder is in, and which one a call of a tool is about.
//!
//! A server runs in the folder its session was started in. The agent may have moved on since,
//! into a worktree where all its changes are, or be one of several that each have a worktree of
//! their own. A check of the first folder would then pass for files that nobody changed. Only
//! whoever calls knows where it works, so a call says it (`cwd`). For one that does not, there is
//! what the client says, when that leaves no doubt. In doubt nothing runs.
//!
//! A call reaches the repositories and folders of its session, and no others: whoever allows the
//! tool in one project allows it there.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

/// `path` as it leads there without links. Windows writes such a path in a form that few programs
/// take, so there it gets its usual one.
fn canonical(path: &Path) -> Option<PathBuf> {
    let real = path.canonicalize().ok()?;
    let usual = real.to_str().and_then(|real| real.strip_prefix(r"\\?\"));
    let usual = usual.filter(|usual| !usual.starts_with("UNC"));
    Some(usual.map(PathBuf::from).unwrap_or(real))
}

/// The top folder of the checkout `folder` is in.
pub fn checkout_of(folder: &Path) -> Option<&Path> {
    folder.ancestors().find(|folder| is_a_top(folder))
}

/// Whether git takes `folder` for the top of a checkout. An empty folder by that name makes none.
/// A file that leads nowhere does: git goes no further up from there either.
fn is_a_top(folder: &Path) -> bool {
    let git = folder.join(".git");
    match std::fs::metadata(&git) {
        Ok(found) if found.is_dir() => std::fs::symlink_metadata(git.join("HEAD")).is_ok(),
        found => found.is_ok(),
    }
}

/// The top folder of the checkout `folder` is in, as it leads there without links.
pub fn top_of(folder: &Path) -> Option<PathBuf> {
    checkout_of(&canonical(folder)?).map(Path::to_path_buf)
}

/// Make `folder` one that git takes for the top of a checkout, as far as anybody here looks.
#[cfg(test)]
pub fn pretend_one(folder: &Path) {
    let git = folder.join(".git");
    std::fs::create_dir_all(&git).unwrap();
    std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
}

/// The git folder of the checkout at `top`. A linked worktree has one of its own, inside that of
/// its repository.
fn git_folder(top: &Path) -> Option<PathBuf> {
    let git = top.join(".git");
    match std::fs::read_to_string(&git) {
        Ok(text) => Some(top.join(text.strip_prefix("gitdir:")?.trim())),
        Err(_) => Some(git),
    }
}

/// The git folder of the repository that the linked worktree with the git folder `own` is of.
fn shared_by(own: &Path) -> Option<PathBuf> {
    let shared = std::fs::read_to_string(own.join("commondir")).ok()?;
    Some(own.join(shared.trim()))
}

/// The git folder of the repository that has the checkout at `top`: the same one for all its
/// worktrees.
pub fn repository_of(top: &Path) -> Option<PathBuf> {
    let own = git_folder(top)?;
    canonical(&shared_by(&own).unwrap_or(own))
}

/// When the checkout at `top` was made. It tells one from another that was removed, and had the same
/// place and the same name.
pub fn made_at(top: &Path) -> Option<SystemTime> {
    let own = git_folder(top)?;
    // Git writes this file once, when it makes a linked worktree.
    let written = std::fs::metadata(own.join("commondir")).and_then(|file| file.modified());
    let made = || std::fs::metadata(&own).and_then(|folder| folder.created());
    written.or_else(|_| made()).ok()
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

/// Whether the repository of the checkout at `top` has another checkout on this machine.
fn has_others(top: &Path) -> bool {
    let Some(repository) = repository_of(top) else {
        return false;
    };
    // The first checkout stands in no list, and only a bare repository has none.
    let says_bare = |file: &str| {
        let text = std::fs::read_to_string(repository.join(file)).unwrap_or_default();
        text.lines()
            .any(|line| line.replace(' ', "").trim() == "bare=true")
    };
    let is_linked = git_folder(top).and_then(|own| shared_by(&own)).is_some();
    if is_linked && !says_bare("config") && !says_bare("config.worktree") {
        return true;
    }
    let listed = std::fs::read_dir(repository.join("worktrees"));
    let mut others = listed.into_iter().flatten().flatten().filter_map(|entry| {
        // Newer versions of git may write the path as it leads from there.
        let git = std::fs::read_to_string(entry.path().join("gitdir")).ok()?;
        canonical(&entry.path().join(git.trim()))
    });
    others.any(|git| git.parent() != Some(top))
}

/// Where Codex says that a call comes from. It says it to a server whose capabilities have
/// [`CODEX_SAYS_WHERE`], beside each call.
pub fn said_by_codex(meta: &serde_json::Map<String, Value>) -> Option<PathBuf> {
    let folder = meta.get(CODEX_SAYS_WHERE)?["sandboxCwd"].as_str()?;
    let path = match url::Url::parse(folder) {
        Ok(url) if url.scheme() == "file" => url.to_file_path().ok()?,
        _ => PathBuf::from(folder),
    };
    path.is_absolute().then_some(path)
}

/// See [`said_by_codex`].
pub const CODEX_SAYS_WHERE: &str = "codex/sandbox-state-meta";

/// What a client says of where its session is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Said {
    /// It has folders to list, and was not asked for them yet.
    NotYet,
    /// It was asked, and did not answer in time.
    NoAnswer,
    /// The folder that this very call comes from.
    From(PathBuf),
    /// The folders it has.
    Has(Vec<PathBuf>),
    #[default]
    Nothing,
}

/// What there is to know a session by, when one of its calls comes in.
#[derive(Debug, Clone, Default)]
pub struct Known {
    /// The folder the server was started in. `None` where nobody said.
    pub started: Option<PathBuf>,
    /// The repository that folder was in then. By now it may be gone.
    pub repository: Option<PathBuf>,
    /// Whether somebody named that folder for the server, and did not just start it there.
    pub is_named: bool,
    pub said: Said,
    /// Its first folder is where the session is at the moment. Other clients list the folders that
    /// are open.
    pub is_claude_code: bool,
    /// The folders its client said with earlier calls.
    pub before: Vec<PathBuf>,
    /// The only folders that calls may reach, for a server that several accounts share.
    pub within: Option<Vec<PathBuf>>,
}

/// The folder a call is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Here {
    pub root: PathBuf,
    /// What is left of the call's `cwd` from there.
    pub cwd: Option<String>,
}

impl Here {
    /// The same folder, for a tool that looks at the folder itself.
    pub fn itself(self) -> Self {
        let folder = self.cwd.as_ref().map(|cwd| self.root.join(cwd));
        Self {
            root: folder
                .and_then(|folder| canonical(&folder))
                .unwrap_or(self.root),
            cwd: None,
        }
    }
}

/// Why a call has no folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unplaced {
    /// The client has to be asked for its folders first.
    Ask,
    /// What to tell whoever called.
    No(String),
}

impl From<String> for Unplaced {
    fn from(why: String) -> Self {
        Self::No(why)
    }
}

/// The end of an answer to a call that does not say where it comes from.
const SAY_WHERE: &str = "Call it again with `cwd`: the absolute path of the folder you work in";

fn unclear(why: &str) -> Unplaced {
    Unplaced::No(format!("{why}. {SAY_WHERE}"))
}

/// Where `folder` is, when it is one on this machine.
fn there(folder: &Path) -> Option<PathBuf> {
    let real = canonical(folder)?;
    (folder.is_absolute() && real.is_dir()).then_some(real)
}

/// Where the client says the session is now.
fn now_in(folder: &Path) -> Result<PathBuf, Unplaced> {
    there(folder).ok_or_else(|| {
        let folder = folder.display();
        unclear(&format!(
            "the client works in {folder}, and there is no such folder on this machine"
        ))
    })
}

/// The whole path of `folder`, and where its links lead when it is there.
pub fn whole(folder: PathBuf) -> PathBuf {
    let real = canonical(&folder).or_else(|| std::path::absolute(&folder).ok());
    real.unwrap_or(folder)
}

impl Known {
    /// A session whose server starts in `folder`, now.
    pub fn new(folder: Option<PathBuf>) -> Self {
        let started = folder.map(whole);
        let top = started.as_deref().and_then(top_of);
        Self {
            repository: top.as_deref().and_then(repository_of),
            started,
            ..Self::default()
        }
    }

    /// The folder a call is about that says `cwd`. `is_there`: it has to be there now, and not only
    /// in the commit that the call is about.
    pub fn here(&self, cwd: Option<&str>, is_there: bool) -> Result<Here, Unplaced> {
        let cwd = cwd.map(str::trim).filter(|cwd| !cwd.is_empty());
        let path = match cwd.map(|cwd| (cwd, absolute(cwd))) {
            Some((_, Some(path))) => path,
            // It starts where the call comes from.
            Some((cwd, None)) => self.own_beyond_doubt()?.join(cwd),
            None => self.own_beyond_doubt()?,
        };
        let real = real(&path).unwrap_or(path);
        let (name, top) = (real.display(), checkout_of(&real));
        let started = || {
            let started = self.started.as_deref().and_then(there);
            let started = started.filter(|_| self.within.is_none());
            started.map_or_else(String::new, |started| {
                format!(" (this server was started in {})", started.display())
            })
        };
        // Nobody on the network is told what else is on this machine.
        if self.within.is_some() && !self.reaches(&real, top)? {
            let why = format!("{name} is outside the folders this server allows");
            return Err(Unplaced::No(why));
        }
        let missing = || Unplaced::No(format!("there is no folder {name}{}", started()));
        if is_there && !real.is_dir() {
            return Err(missing());
        }
        if !self.reaches(&real, top)? {
            return Err(match top {
                _ if !real.is_dir() => missing(),
                Some(_) => Unplaced::No(format!(
                    "{name} is in another repository than this session, and a call stays in the session's. Do without this tool there"
                )),
                None => Unplaced::No(format!(
                    "{name} is in no checkout, and outside the folders of this session"
                )),
            });
        }
        if let Some(top) = top.filter(|top| repository_of(top).is_none()) {
            let top = top.display();
            return Err(Unplaced::No(format!(
                "{top} is no checkout any more: its .git leads nowhere"
            )));
        }
        // A session that started in a folder of the checkout stays there.
        let own = self.started.as_deref().and_then(there);
        let own = own.filter(|own| top.is_some() && checkout_of(own) == top);
        let root = own.unwrap_or_else(|| top.unwrap_or(&real).to_path_buf());
        Ok(Here {
            cwd: way(&root, &real),
            root,
        })
    }

    /// The folder the session itself is in, for an answer that is not about the files there.
    pub fn of_the_session(&self) -> Result<Here, Unplaced> {
        self.own().map(|root| Here { root, cwd: None })
    }

    /// The folder of a call that does not say it, when there is no doubt.
    ///
    /// Nobody can tell the calls of an agent that has a folder of its own from those of its session.
    /// Claude Code has such agents, and tells each of them where it works, so the call can say it.
    /// Elsewhere there is doubt where the repository has more than one checkout.
    fn own_beyond_doubt(&self) -> Result<PathBuf, Unplaced> {
        // Codex says it of the very call.
        if matches!(self.said, Said::From(_)) {
            return self.own();
        }
        // What a server on the network has is not where the agent works, but it may be beside it.
        if self.is_claude_code && self.within.is_none() {
            let why = "the call does not say which folder it is about, and an agent may have one of its own";
            return Err(unclear(why));
        }
        let own = self.own()?;
        let is_meant = self.is_named && !self.is_claude_code;
        if is_meant || !checkout_of(&own).is_some_and(has_others) {
            return Ok(own);
        }
        let why = "this repository has more than one checkout on this machine, and the call does not say which one it is about";
        let hint = format!(
            "which need not be the one the session is in ({})",
            own.display()
        );
        Err(Unplaced::No(format!("{why}. {SAY_WHERE}, {hint}")))
    }

    /// The folder the session is in, as far as anybody said.
    fn own(&self) -> Result<PathBuf, Unplaced> {
        if self.is_named {
            return self.own_of_the_named();
        }
        match &self.said {
            Said::NotYet => Err(Unplaced::Ask),
            Said::NoAnswer => Err(unclear("the client did not say where it works")),
            Said::From(folder) => now_in(folder),
            Said::Has(folders) => match &folders[..] {
                [] => self.start(),
                [now, ..] if self.is_claude_code => now_in(now),
                _ => self.one_of(folders),
            },
            Said::Nothing => self.start(),
        }
    }

    /// The folder the server was started in.
    fn start(&self) -> Result<PathBuf, Unplaced> {
        let Some(started) = &self.started else {
            let why = "the client did not say which project it is about";
            return Err(unclear(why));
        };
        let gone = || format!("{}, where this server started, is gone", started.display());
        there(started).ok_or_else(|| unclear(&gone()))
    }

    /// Whoever named a folder meant that one. A worktree of its repository still is it.
    fn own_of_the_named(&self) -> Result<PathBuf, Unplaced> {
        let named = self.start()?;
        let now = match &self.said {
            Said::NotYet if self.is_claude_code => return Err(Unplaced::Ask),
            Said::From(now) => there(now),
            Said::Has(folders) if self.is_claude_code => folders.first().and_then(|now| there(now)),
            _ => None,
        };
        let is_it_too = |now: &PathBuf| {
            let top = checkout_of(now);
            top != checkout_of(&named) && top.is_some_and(|top| self.is_of_its_repository(top))
        };
        Ok(now.filter(is_it_too).unwrap_or(named))
    }

    /// The folder that is open in the client, when that is one, or several of one checkout.
    fn one_of(&self, folders: &[PathBuf]) -> Result<PathBuf, Unplaced> {
        let is_the_same = |one: &PathBuf, other: &PathBuf| {
            let top = checkout_of(one);
            one == other || top.is_some() && top == checkout_of(other)
        };
        let open: Vec<PathBuf> = folders.iter().filter_map(|folder| there(folder)).collect();
        let first = match &open[..] {
            [] => return Err(unclear("no folder of the client is on this machine")),
            [first, ..] => first,
        };
        if open.len() < folders.len() || !open.iter().all(|one| is_the_same(first, one)) {
            let why = "the client has several folders open, and the call does not say which one it is about";
            return Err(unclear(why));
        }
        let started = self.started.as_deref().and_then(there);
        let started = started.filter(|started| is_the_same(first, started));
        Ok(started.unwrap_or_else(|| first.clone()))
    }

    fn is_of_its_repository(&self, top: &Path) -> bool {
        self.repository.is_some() && repository_of(top) == self.repository
    }

    /// Whether a call may be about the folder `real`, in the checkout at `top`.
    fn reaches(&self, real: &Path, top: Option<&Path>) -> Result<bool, Unplaced> {
        if let Some(allowed) = &self.within {
            let mut allowed = allowed.iter().filter_map(|folder| there(folder));
            return Ok(allowed.any(|folder| real.starts_with(folder)));
        }
        if top.is_some_and(|top| self.is_of_its_repository(top)) {
            return Ok(true);
        }
        let repository = top.and_then(repository_of);
        // In that folder, or in a checkout of its repository, of a submodule of that, or of one
        // that is kept in there.
        let is_in = |folder: &Path| {
            let Some(folder) = there(folder) else {
                return false;
            };
            let own = checkout_of(&folder).and_then(repository_of);
            let is_of_it = |repository: &PathBuf| {
                let is_kept_by = |own: &PathBuf| repository.starts_with(own);
                repository.starts_with(&folder) || own.as_ref().is_some_and(is_kept_by)
            };
            real.starts_with(&folder) || repository.as_ref().is_some_and(is_of_it)
        };
        let started = self.started.as_deref();
        if self.is_named {
            return Ok(started.is_some_and(is_in));
        }
        // Claude Code starts its servers where a session starts. Others may do it anywhere.
        let first = started.filter(|_| self.is_claude_code);
        if first.is_some_and(is_in) || self.before.iter().any(|folder| is_in(folder)) {
            return Ok(true);
        }
        match &self.said {
            Said::NotYet => Err(Unplaced::Ask),
            Said::From(folder) => Ok(is_in(folder)),
            Said::Has(folders) if !folders.is_empty() => Ok(folders.iter().any(|one| is_in(one))),
            // Where nobody said anything of a folder, the call alone does.
            _ if started.is_none() => Ok(true),
            Said::NoAnswer => Err(Unplaced::No(format!(
                "the client did not say which folders it has, and this server only knows the one it was started in ({}). If {} is in one of the client's, try once more",
                started.unwrap_or(real).display(),
                real.display()
            ))),
            _ => Ok(started.is_some_and(is_in)),
        }
    }
}

/// Where `path` leads, links and all. What is not there keeps its name.
fn real(path: &Path) -> Option<PathBuf> {
    canonical(path).or_else(|| Some(real(path.parent()?)?.join(path.file_name()?)))
}

/// The path a `cwd` stands for that does not start in the working folder.
fn absolute(cwd: &str) -> Option<PathBuf> {
    match cwd.strip_prefix('~') {
        Some("") => dirs::home_dir(),
        Some(rest) => Some(dirs::home_dir()?.join(rest.strip_prefix('/')?)),
        None => Some(PathBuf::from(cwd)).filter(|path| path.is_absolute()),
    }
}

/// The file or folder `path` as it is named from `top`, when that is an absolute path below it.
pub fn below(top: &Path, path: &str) -> Option<String> {
    let path = absolute(path.trim())?;
    // The name itself may be that of a link.
    let path = real(path.parent()?)?.join(path.file_name()?);
    way(&canonical(top)?, &path).filter(|way| way != ".." && !way.starts_with("../"))
}

/// Whether a `cwd` says where it is by itself, and does not start in the working folder.
pub fn is_absolute(cwd: &str) -> bool {
    absolute(cwd.trim()).is_some()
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

    /// A repository with a folder `api` in it, and nothing beside it yet.
    struct Desk {
        _dir: tempfile::TempDir,
        top: PathBuf,
        main: PathBuf,
    }

    fn git(folder: &Path, args: &[&str]) {
        let mut git = std::process::Command::new("git");
        for set in [
            "user.name=t",
            "user.email=t@t.example",
            "init.defaultBranch=main",
            "protocol.file.allow=always",
        ] {
            git.args(["-c", set]);
        }
        let output = git.args(args).current_dir(folder).output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
    }

    fn repository(folder: &Path) -> PathBuf {
        std::fs::create_dir_all(folder.join("api")).unwrap();
        std::fs::write(folder.join("api/a.txt"), "a\n").unwrap();
        git(folder, &["init", "-q"]);
        git(folder, &["add", "-A"]);
        git(folder, &["commit", "-q", "-m", "start"]);
        folder.to_path_buf()
    }

    /// Another checkout of the repository at `main`.
    fn worktree(main: &Path, path: &Path) -> PathBuf {
        let branch = path.file_name().unwrap().to_str().unwrap();
        let path_text = path.to_str().unwrap();
        git(main, &["worktree", "add", "-q", "-b", branch, path_text]);
        path.to_path_buf()
    }

    impl Desk {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let top = canonical(dir.path()).unwrap();
            let main = repository(&top.join("shop"));
            Self {
                _dir: dir,
                top,
                main,
            }
        }

        fn session(&self) -> Known {
            Known::new(Some(self.main.clone()))
        }
    }

    fn found(here: Result<Here, Unplaced>) -> (PathBuf, Option<String>) {
        let here = here.unwrap();
        (here.root, here.cwd)
    }

    fn some(text: &str) -> Option<String> {
        Some(text.to_string())
    }

    fn refused<T: std::fmt::Debug>(here: Result<T, Unplaced>) -> String {
        match here {
            Err(Unplaced::No(why)) => why,
            other => panic!("{other:?}"),
        }
    }

    fn asks(here: &Result<Here, Unplaced>) -> bool {
        matches!(here, Err(Unplaced::Ask))
    }

    #[test]
    fn a_repository_is_the_same_one_in_all_its_checkouts() {
        let desk = Desk::new();
        assert!(!has_others(&desk.main));
        let beside = worktree(&desk.main, &desk.top.join("two"));
        for top in [&desk.main, &beside] {
            assert_eq!(repository_of(top), Some(desk.main.join(".git")));
            assert!(has_others(top));
        }
        assert_eq!(main_checkout(&desk.main), None);
        assert_eq!(main_checkout(&beside), Some(desk.main.clone()));
        // Newer versions of git may write both paths as they lead from there.
        let entry = desk.main.join(".git/worktrees/two");
        std::fs::write(entry.join("gitdir"), "../../../../two/.git\n").unwrap();
        std::fs::write(beside.join(".git"), "gitdir: ../shop/.git/worktrees/two\n").unwrap();
        for top in [&desk.main, &beside] {
            assert_eq!(repository_of(top), Some(desk.main.join(".git")));
            assert!(has_others(top));
        }
        // One that is gone is no other checkout any more.
        std::fs::rename(&beside, desk.top.join("moved")).unwrap();
        assert!(!has_others(&desk.main));
    }

    #[test]
    fn a_repository_may_be_kept_anywhere() {
        let desk = Desk::new();
        let (sub, library) = ("vendor/lib", repository(&desk.top.join("lib")));
        let from = library.to_str().unwrap();
        git(&desk.main, &["submodule", "add", "-q", from, sub]);
        let sub = desk.main.join(sub);
        assert!(!has_others(&sub));
        let linked = worktree(&sub, &desk.top.join("lib-two"));
        assert!(has_others(&sub) && has_others(&linked));
        assert_eq!(repository_of(&sub), repository_of(&linked));

        let apart = desk.top.join("apart");
        std::fs::create_dir(&apart).unwrap();
        let kept = desk.top.join("kept.git");
        let kept_text = kept.to_str().unwrap();
        git(&apart, &["init", "-q", "--separate-git-dir", kept_text]);
        git(&apart, &["commit", "-q", "--allow-empty", "-m", "start"]);
        assert!(!has_others(&apart));
        let linked = worktree(&apart, &desk.top.join("apart-two"));
        assert!(has_others(&apart) && has_others(&linked));

        // A bare one has no checkout of its own.
        let bare = desk.top.join("bare.git");
        git(&desk.top, &["clone", "-q", "--bare", from, "bare.git"]);
        let one = worktree(&bare, &desk.top.join("one"));
        assert!(!has_others(&one));
        let two = worktree(&bare, &desk.top.join("two"));
        assert!(has_others(&one) && has_others(&two));
    }

    #[test]
    fn a_call_is_about_the_folder_it_names() {
        let desk = Desk::new();
        let main = &desk.main;
        let session = desk.session();
        let here = |cwd: &str| found(session.here(Some(cwd), true));
        assert_eq!(found(session.here(None, true)), (main.clone(), None));
        assert_eq!(here(" "), (main.clone(), None));
        assert_eq!(here("api"), (main.clone(), some("api")));
        // By its absolute path the same folder is the same.
        assert_eq!(here(main.to_str().unwrap()), (main.clone(), None));
        let api = main.join("api");
        assert_eq!(here(api.to_str().unwrap()), (main.clone(), some("api")));
        let inside = worktree(main, &main.join(".claude/worktrees/one"));
        let beside = worktree(main, &desk.top.join("two"));
        for top in [inside, beside] {
            assert_eq!(here(top.to_str().unwrap()), (top.clone(), None));
            let api = top.join("api");
            assert_eq!(here(api.to_str().unwrap()), (top, some("api")));
        }
        // A session that started in a folder of the checkout stays there.
        let session = Known::new(Some(api.clone()));
        let here = |cwd: &str| found(session.here(Some(cwd), true));
        assert_eq!(here(main.to_str().unwrap()), (api.clone(), some("..")));
        assert_eq!(here(api.to_str().unwrap()), (api, None));
    }

    /// An agent with a worktree of its own calls as the session does.
    #[test]
    fn in_doubt_a_call_has_to_say_its_folder() {
        let desk = Desk::new();
        let beside = worktree(&desk.main, &desk.top.join("two"));
        let ways =
            |known: Known| [None, Some("api"), Some("../two")].map(|cwd| known.here(cwd, true));
        for said in [Said::Nothing, Said::Has(vec![desk.main.clone()])] {
            let mut known = desk.session();
            known.said = said;
            for here in ways(known) {
                let why = refused(here);
                assert!(why.contains("more than one checkout"), "{why}");
                assert!(why.contains("Call it again with `cwd`"), "{why}");
            }
        }
        // In Claude Code it may even be a clone that nobody here knows of.
        let alone = repository(&desk.top.join("alone"));
        for said in [Said::NotYet, Said::Has(vec![alone.clone()])] {
            let mut known = Known::new(Some(alone.clone()));
            (known.said, known.is_claude_code) = (said, true);
            for here in ways(known) {
                let why = refused(here);
                assert!(why.contains("an agent may have one of its own"), "{why}");
                assert!(why.contains("Call it again with `cwd`"), "{why}");
            }
        }
        // Codex says it of the very call.
        let mut known = desk.session();
        known.said = Said::From(beside.join("api"));
        let here = |cwd: Option<&str>| found(known.here(cwd, true));
        assert_eq!(here(None), (beside.clone(), some("api")));
        assert_eq!(here(Some("..")), (beside.clone(), None));
        // Whoever named a folder meant that one, but Claude Code still has agents.
        let mut known = desk.session();
        known.is_named = true;
        assert_eq!(found(known.here(Some("api"), true)).0, desk.main);
        known.is_claude_code = true;
        known.said = Said::Has(vec![desk.main.clone()]);
        assert!(refused(known.here(None, true)).contains("Call it again with `cwd`"));
        // What is not about the files is said all the same.
        assert_eq!(known.of_the_session().unwrap().root, desk.main);
        // A server on the network is set up for a folder, which may be beside the agent's.
        known.within = Some(vec![desk.main.clone()]);
        known.said = Said::Nothing;
        assert!(refused(known.here(None, true)).contains("more than one checkout"));
        let mut known = Known::new(Some(alone.clone()));
        (known.is_named, known.is_claude_code) = (true, true);
        known.within = Some(vec![alone.clone()]);
        assert_eq!(found(known.here(None, true)).0, alone);
    }

    /// git goes on upward from it, so its files are those of the checkout around it.
    #[test]
    fn an_empty_git_folder_makes_no_checkout() {
        let desk = Desk::new();
        let api = desk.main.join("api");
        std::fs::create_dir(api.join(".git")).unwrap();
        assert_eq!(checkout_of(&api), Some(desk.main.as_path()));
        let here = found(desk.session().here(api.to_str(), true));
        assert_eq!(here, (desk.main, some("api")));
    }

    #[test]
    fn nothing_falls_back_to_another_folder() {
        let desk = Desk::new();
        let session = desk.session();
        let file = desk.main.join("api/a.txt");
        for cwd in [
            "../twoo",
            "nosuch",
            "/no/such/folder",
            file.to_str().unwrap(),
        ] {
            let why = refused(session.here(Some(cwd), true));
            assert!(why.contains("there is no folder /"), "{cwd}: {why}");
            assert!(why.contains(desk.main.to_str().unwrap()), "{cwd}: {why}");
        }
        assert!(refused(session.here(Some(".."), true)).contains("this session"));
        // A commit may have a folder that is not there now, in the same checkout.
        let old = desk.main.join("old/api");
        for cwd in ["old/api", old.to_str().unwrap()] {
            let here = found(session.here(Some(cwd), false));
            assert_eq!(here, (desk.main.clone(), some("old/api")));
        }
        // Where that one has a folder, there may be a file now.
        let here = found(session.here(file.to_str(), false));
        assert_eq!(here, (desk.main.clone(), some("api/a.txt")));
        // A slip is one there too, also below another checkout.
        let other = repository(&desk.top.join("other")).join("ap");
        for cwd in ["../old", "/no/such/folder", other.to_str().unwrap()] {
            let why = refused(session.here(Some(cwd), false));
            assert!(why.contains("there is no folder /"), "{why}");
        }
        // A worktree whose repository is gone is none of the checkout it lies in.
        let stale = desk.main.join("stale");
        std::fs::create_dir(&stale).unwrap();
        std::fs::write(stale.join(".git"), "gitdir: /no/such/folder\n").unwrap();
        for cwd in ["stale", stale.to_str().unwrap()] {
            let why = refused(session.here(Some(cwd), true));
            assert!(why.contains("its .git leads nowhere"), "{why}");
        }
        // Where the client says the session is, there has to be something.
        let gone = desk.top.join("gone");
        for (said, is_claude_code) in [
            (Said::From(gone.clone()), false),
            (Said::Has(vec![gone.clone(), desk.main.clone()]), true),
            (Said::Has(vec![gone]), false),
            (Said::Has(vec!["vscode-remote://ssh/x".into()]), false),
            (Said::NoAnswer, true),
            (Said::NoAnswer, false),
        ] {
            let mut known = desk.session();
            (known.said, known.is_claude_code) = (said, is_claude_code);
            for cwd in [None, Some("api")] {
                let why = refused(known.here(cwd, true));
                assert!(why.contains("Call it again with `cwd`"), "{why}");
            }
            let api = desk.main.join("api");
            let named = found(known.here(api.to_str(), true));
            assert_eq!(named, (desk.main.clone(), some("api")));
        }
    }

    #[test]
    fn a_folder_is_where_its_links_lead() {
        let desk = Desk::new();
        let other = repository(&desk.top.join("other"));
        let link = desk.main.join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(other.join("api"), &link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(other.join("api"), &link).unwrap();
        let mut known = desk.session();
        assert!(refused(known.here(link.to_str(), true)).contains("another repository"));
        known.said = Said::From(link);
        assert_eq!(found(known.here(None, true)), (other, some("api")));
    }

    #[test]
    fn a_call_does_not_reach_another_repository() {
        let desk = Desk::new();
        let other = repository(&desk.top.join("other"));
        let session = desk.session();
        for cwd in [other.to_str().unwrap(), "../other", "../other/api"] {
            let why = refused(session.here(Some(cwd), true));
            assert!(why.contains("another repository"), "{cwd}: {why}");
        }
        // One inside the session's checkout belongs to it, a submodule for example.
        let nested = repository(&desk.main.join("vendor/lib"));
        for cwd in ["vendor/lib", nested.to_str().unwrap()] {
            let here = found(session.here(Some(cwd), true));
            assert_eq!(here, (nested.clone(), None));
        }
        // So does another checkout of that one.
        let linked = worktree(&nested, &desk.top.join("linked"));
        assert_eq!(found(session.here(linked.to_str(), true)).0, linked);
        // One that lies beside the session's folder, in a checkout around both, is another project:
        // in a home folder under git they all are. A submodule is a part of it.
        let session = Known::new(Some(desk.main.join("api")));
        let why = refused(session.here(Some("../vendor/lib/api"), true));
        assert!(why.contains("another repository"), "{why}");
        let from = other.to_str().unwrap();
        git(&desk.main, &["submodule", "add", "-q", from, "vendor/sub"]);
        let sub = desk.main.join("vendor/sub");
        let here = found(session.here(Some("../vendor/sub/api"), true));
        assert_eq!(here, (sub, some("api")));
        // A folder of projects holds them all, unless the client says which one is open.
        let mut session = Known::new(Some(desk.top.clone()));
        let here = found(session.here(Some("other/api"), true));
        assert_eq!(here, (other.clone(), some("api")));
        session.said = Said::Has(vec![desk.main.clone()]);
        assert!(refused(session.here(other.to_str(), true)).contains("another repository"));
        assert_eq!(found(session.here(desk.main.to_str(), true)).0, desk.main);
    }

    #[test]
    fn a_session_reaches_the_folders_its_client_says_or_said() {
        let desk = Desk::new();
        let other = repository(&desk.top.join("other"));
        let there = |known: &Known| found(known.here(other.to_str(), true)).0;
        let mut known = desk.session();
        // It is asked when that decides, and not before.
        known.said = Said::NotYet;
        assert!(asks(&known.here(other.to_str(), true)));
        assert!(asks(&known.here(None, true)) && asks(&known.here(Some("api"), true)));
        let api = desk.main.join("api");
        assert_eq!(found(known.here(api.to_str(), true)).0, desk.main);
        // The session went there, or somebody added it.
        known.is_claude_code = true;
        let now = |known: &Known| known.of_the_session().unwrap().root;
        known.said = Said::Has(vec![other.clone()]);
        assert_eq!((there(&known), now(&known)), (other.clone(), other.clone()));
        known.said = Said::Has(vec![desk.main.clone(), other.clone()]);
        assert_eq!(
            (there(&known), now(&known)),
            (other.clone(), desk.main.clone())
        );
        // An agent may still be at work where the session was.
        known.said = Said::Has(vec![desk.main.clone()]);
        assert!(refused(known.here(other.to_str(), true)).contains("another repository"));
        known.before = vec![other.join("api")];
        assert_eq!(there(&known), other);
        // Without an answer nobody knows.
        known.before.clear();
        known.said = Said::NoAnswer;
        let why = refused(known.here(other.to_str(), true));
        assert!(why.contains("did not say which folders it has"), "{why}");
        // Claude Code starts its servers where the session starts, and an agent may still be there.
        let mut known = Known::new(Some(desk.top.clone()));
        known.said = Said::Has(vec![desk.main.clone()]);
        assert!(refused(known.here(other.to_str(), true)).contains("another repository"));
        known.is_claude_code = true;
        assert_eq!(there(&known), other);
    }

    #[test]
    fn of_open_folders_it_is_the_only_one() {
        let desk = Desk::new();
        let other = repository(&desk.top.join("other"));
        let api = desk.main.join("api");
        let here = |started: &PathBuf, open: &[&PathBuf]| {
            let mut known = Known::new(Some(started.clone()));
            known.said = Said::Has(open.iter().map(|one| (*one).clone()).collect());
            known.here(None, true)
        };
        let own = |top: &PathBuf, cwd: Option<&str>| (top.clone(), cwd.map(str::to_string));
        assert_eq!(found(here(&api, &[&desk.main, &api])), own(&api, None));
        assert_eq!(found(here(&desk.main, &[&api])), own(&desk.main, None));
        // Started somewhere else, in a home folder for example.
        assert_eq!(
            found(here(&desk.top, &[&api])),
            own(&desk.main, Some("api"))
        );
        // Of two projects the one it was started in is no better guess, nor is the only one that is
        // on this machine.
        let gone = desk.top.join("gone");
        for open in [&other, &gone, &desk.top] {
            for open in [[open, &desk.main], [&desk.main, open]] {
                let why = refused(here(&desk.main, &open));
                assert!(why.contains("several folders open"), "{why}");
            }
        }
        // None is open.
        assert_eq!(found(here(&desk.main, &[])), own(&desk.main, None));
    }

    #[test]
    fn a_folder_that_somebody_named_stays_and_its_worktrees_are_it_too() {
        let desk = Desk::new();
        let other = repository(&desk.top.join("other"));
        let linked = worktree(&other, &desk.top.join("two"));
        let gone = desk.top.join("gone");
        let mut known = Known::new(Some(other.clone()));
        known.is_named = true;
        let mut root = |said: Said, is_claude_code: bool| {
            (known.said, known.is_claude_code) = (said, is_claude_code);
            known.of_the_session().unwrap().root
        };
        assert_eq!(root(Said::From(linked.clone()), false), linked);
        assert_eq!(root(Said::Has(vec![linked.clone()]), true), linked);
        for (said, is_claude_code) in [
            (Said::Has(vec![linked]), false),
            (Said::Has(vec![desk.main.clone()]), true),
            (Said::From(desk.main.clone()), false),
            // In a container the client's own paths lead nowhere.
            (Said::Has(vec![gone.clone()]), true),
            (Said::From(gone), false),
            (Said::NotYet, false),
            (Said::NoAnswer, true),
        ] {
            assert_eq!(root(said, is_claude_code), other);
        }
        known.said = Said::Has(vec![desk.main.clone()]);
        let why = refused(known.here(desk.main.to_str(), true));
        assert!(why.contains("another repository"), "{why}");
    }

    #[test]
    fn the_folder_it_was_started_in_may_go() {
        let desk = Desk::new();
        let beside = worktree(&desk.main, &desk.top.join("two"));
        let session = Known::new(Some(beside.clone()));
        std::fs::rename(&beside, desk.top.join("moved")).unwrap();
        assert!(refused(session.here(None, true)).contains("is gone. Call it again with `cwd`"));
        assert_eq!(found(session.here(desk.main.to_str(), true)).0, desk.main);
    }

    #[test]
    fn a_server_that_was_started_nowhere_goes_by_the_call() {
        let desk = Desk::new();
        let session = Known::new(None);
        assert!(refused(session.of_the_session()).contains("Call it again with `cwd`"));
        for cwd in [None, Some("api")] {
            let why = refused(session.here(cwd, true));
            assert!(why.contains("Call it again with `cwd`"), "{why}");
        }
        let api = desk.main.join("api");
        let here = found(session.here(api.to_str(), true));
        assert_eq!(here, (desk.main.clone(), some("api")));
        // Without git it gets the answer that every folder without git gets.
        let nowhere = PathBuf::from(if cfg!(windows) { "C:\\" } else { "/" });
        let here = found(session.here(nowhere.to_str(), true));
        assert_eq!(here, (nowhere, None));
    }

    #[test]
    fn over_http_a_call_stays_in_the_folders_it_may_have() {
        let desk = Desk::new();
        let other = repository(&desk.top.join("other"));
        let mut known = desk.session();
        known.is_named = true;
        known.within = Some(vec![desk.main.clone()]);
        assert_eq!(
            found(known.here(Some("api"), true)),
            (desk.main.clone(), some("api"))
        );
        for cwd in [other.to_str().unwrap(), "../other", "/no/such/folder"] {
            let why = refused(known.here(Some(cwd), true));
            assert!(
                why.contains("outside the folders this server allows"),
                "{why}"
            );
        }
        let why = refused(known.here(Some("nosuch"), true));
        assert!(why.ends_with("shop/nosuch"), "{why}");
        known.within = Some(vec![desk.main.clone(), other.clone()]);
        assert_eq!(found(known.here(Some("../other"), true)), (other, None));
    }

    #[test]
    fn a_worktree_is_told_from_the_one_that_was_there_before() {
        let desk = Desk::new();
        let path = desk.top.join("two");
        let first = made_at(&worktree(&desk.main, &path));
        assert!(first.is_some());
        assert_eq!(made_at(&path), first);
        let gone = path.to_str().unwrap();
        git(&desk.main, &["worktree", "remove", gone]);
        git(&desk.main, &["branch", "-q", "-D", "two"]);
        assert_ne!(made_at(&worktree(&desk.main, &path)), first);
        // Not every disk says it of a folder.
        if std::fs::metadata(&desk.main).unwrap().created().is_ok() {
            let first = made_at(&desk.main).unwrap();
            std::fs::rename(&desk.main, desk.top.join("gone")).unwrap();
            assert!(made_at(&repository(&desk.main)).unwrap() > first);
        }
    }

    #[test]
    fn a_file_may_be_named_by_its_whole_path() {
        let desk = Desk::new();
        let named = |path: &Path| below(&desk.main, path.to_str().unwrap());
        assert_eq!(named(&desk.main.join("api/a.txt")), some("api/a.txt"));
        assert_eq!(named(&desk.main.join("api/gone.txt")), some("api/gone.txt"));
        assert_eq!(named(&desk.main.join("..a")), some("..a"));
        assert_eq!(named(&desk.top.join("a.txt")), None);
        assert_eq!(
            below(&desk.main, "api/a.txt"),
            None,
            "that is no whole path"
        );
    }

    #[test]
    fn codex_says_beside_a_call_where_it_is() {
        let meta = |folder: &str| {
            let meta = json!({"codex/sandbox-state-meta": {"sandboxCwd": folder}});
            said_by_codex(meta.as_object().unwrap())
        };
        let folder = std::env::temp_dir().join("my shop");
        let url = url::Url::from_file_path(&folder).unwrap();
        assert_eq!(meta(url.as_str()), Some(folder.clone()));
        assert_eq!(meta(folder.to_str().unwrap()), Some(folder));
        assert_eq!(meta("api"), None);
        assert_eq!(said_by_codex(&serde_json::Map::new()), None);
    }
}
