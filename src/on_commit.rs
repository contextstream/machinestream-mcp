//! What a check of a commit runs on: the commit's files, whatever the checkout holds.
//!
//! Two things may go along with them. Files that somebody names, such as a new test that no
//! commit has yet. And what a type check reads and git ignores, such as the types that a
//! framework generates: without them it would only tell that they are missing. They are those of
//! the checkout, so one that is about a file the commit does not have stays out.

use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;

use mcp_client::checkout_snapshot::{CheckoutSnapshot, Entry};
use regex::Regex;

use crate::check::resolve_cwd;
use crate::green::{Blob, Commit, Repo};
use crate::routing::line;
use crate::status::one_line;

/// Files named one by one, before only their count is told.
const NAMED: usize = 3;

/// The files of a check that are not those of the checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct At {
    pub commit: Commit,
    /// Files and folders of the checkout that go onto the commit as they are now, from the
    /// repository's top.
    pub with: Vec<String>,
}

impl At {
    pub fn of(commit: Commit) -> Self {
        let with = Vec::new();
        Self { commit, with }
    }

    /// The commit called `name` in the repository of `root`, with the files `with`, for a command
    /// that runs in the folder `cwd` below it.
    pub async fn named(
        root: &Path,
        cwd: Option<&str>,
        name: &str,
        with: &[String],
    ) -> Result<Self, String> {
        let commit = crate::green::commit_of(root, name).await?;
        let with = from_the_top(root, cwd, with)?;
        Ok(Self { commit, with })
    }

    /// The commit, and what goes along with it.
    pub fn text(&self) -> String {
        match self.with.is_empty() {
            true => self.commit.text(),
            false => format!("{} with {}", self.commit.text(), listed(&self.with)),
        }
    }
}

/// `paths` from the top of the repository. They are named from the folder that the command runs
/// in, `cwd` below `root`. One that is not there may be named from `root`, or from the top.
pub fn from_the_top(
    root: &Path,
    cwd: Option<&str>,
    paths: &[String],
) -> Result<Vec<String>, String> {
    let top = crate::own_programs::checkout_of(root).unwrap_or(root);
    let here = folder_of(root);
    let folders = [resolve_cwd(&here, cwd)?, here, String::new()];
    let whole = |path: &String| {
        let places = folders.iter();
        let places = places.filter_map(|folder| resolve_cwd(folder, Some(path)).ok());
        let places: Vec<String> = places.filter(|path| !path.is_empty()).collect();
        let there = places.iter().find(|path| top.join(path).exists());
        let shown = one_line(path, 200);
        there
            .or(places.first())
            .cloned()
            .ok_or(format!("{shown} is no file of this repository"))
    };
    let mut whole: Vec<String> = paths.iter().map(whole).collect::<Result<_, _>>()?;
    whole.sort();
    whole.dedup();
    Ok(whole)
}

/// The folder `root` from the top of its repository.
pub fn folder_of(root: &Path) -> String {
    let top = crate::own_programs::checkout_of(root).unwrap_or(root);
    let folder = root.strip_prefix(top).unwrap_or(Path::new(""));
    folder.to_string_lossy().replace('\\', "/")
}

/// Some paths, in words.
pub fn listed(paths: &[String]) -> String {
    let named: Vec<String> = paths.iter().take(NAMED).map(|p| one_line(p, 200)).collect();
    match paths.len().saturating_sub(NAMED) {
        0 => named.join(", "),
        more => format!("{} and {more} more", named.join(", ")),
    }
}

/// The name under which the service keeps the files of commits, for a repository in the folder
/// `name`. It keeps those of one state for each name, with their packages and builds. So the
/// checkout's stay as they are, and its next check does not wait for them.
pub fn kept_as(name: &str) -> String {
    /// The service cuts a name after 40 characters.
    const LONGEST: usize = 32;
    let start: String = name.chars().take(LONGEST).collect();
    format!("{start}-commits")
}

/// Make of `snapshot`, which is of the checkout, one of the files that `at` says.
pub async fn place(snapshot: &mut CheckoutSnapshot, at: &At) -> Result<(), String> {
    let repo = Repo::open(&snapshot.root).await?;
    let mut going = taken_along(snapshot, &repo, &at.with).await?;
    let paths: Vec<String> = going.iter().map(|(path, _)| path.clone()).collect();
    let tree = &at.commit.tree;
    let there = repo.files_at(tree, &paths).await?;
    // A folder stands where a file goes, or a file where its folder does.
    let above: Vec<String> = paths.iter().flat_map(|path| above(path)).collect();
    let in_the_way = repo.files_at(tree, &above).await?.into_keys().next();
    let mut something = repo.there(tree, &paths).await?;
    something.retain(|path| !there.contains_key(path));
    if let Some(path) = in_the_way.or(something.into_iter().next()) {
        return Err(format!(
            "commit {} has something else at {}",
            at.commit.short(),
            one_line(&path, 200)
        ));
    }
    going.retain(|(path, blob)| there.get(path) != Some(blob));
    let target = repo.tree_with(tree, &going).await?;
    snapshot.base_tree = tree.clone();
    snapshot.target_tree = target;
    snapshot.deletes.clear();
    snapshot.withheld.clear();
    snapshot.overlay = going
        .into_iter()
        .map(|(path, Blob { mode, oid })| Entry { mode, oid, path })
        .collect();
    Ok(())
}

/// The files of the checkout that `with` names, as they are now. A second way to the same files
/// as [`place`], for whoever wants to know their ids before anything is sent.
pub async fn here(repo: &Repo, with: &[String]) -> Result<Vec<(String, Blob)>, String> {
    let head = repo.commit("HEAD").await?;
    let committed = repo.files_below(&head.tree, with).await?;
    let mut modes: Vec<(String, String)> = committed
        .into_iter()
        .map(|(path, blob)| (path, blob.mode))
        .collect();
    let new = repo.new_files().await;
    let is_named = |file: &String| with.iter().any(|path| is_below(file, path));
    modes.extend(
        new.into_iter()
            .filter(is_named)
            .map(|file| (file, String::new())),
    );
    let paths: Vec<String> = modes.iter().map(|(path, _)| path.clone()).collect();
    let mut ids = repo.ids_on_disk(&paths).await;
    let file = |(path, before): (String, String)| {
        let oid = ids.remove(&path)?;
        let mode = mode_of(&repo.root.join(&path)).unwrap_or(before);
        Some((path, Blob { mode, oid }))
    };
    Ok(modes.into_iter().filter_map(file).collect())
}

#[cfg(unix)]
fn mode_of(path: &Path) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    let meta = std::fs::symlink_metadata(path).ok()?;
    let mode = match meta.permissions().mode() & 0o111 {
        _ if meta.file_type().is_symlink() => "120000",
        0 => "100644",
        _ => "100755",
    };
    Some(mode.to_string())
}

#[cfg(not(unix))]
fn mode_of(_path: &Path) -> Option<String> {
    Some("100644".to_string())
}

/// The tree of `commit` with `files` on it.
pub async fn tree_of(
    repo: &Repo,
    commit: &Commit,
    files: &[(String, Blob)],
) -> Result<String, String> {
    let paths: Vec<String> = files.iter().map(|(path, _)| path.clone()).collect();
    let there = repo.files_at(&commit.tree, &paths).await?;
    let mut other = files.to_vec();
    other.retain(|(path, blob)| there.get(path) != Some(blob));
    repo.tree_with(&commit.tree, &other).await
}

/// The folders a path is in, from the top.
fn above(path: &str) -> impl Iterator<Item = String> + '_ {
    path.match_indices('/')
        .map(|(at, _)| path[..at].to_string())
}

/// The files of the checkout that `with` names, as `snapshot` found them.
async fn taken_along(
    snapshot: &CheckoutSnapshot,
    repo: &Repo,
    with: &[String],
) -> Result<Vec<(String, Blob)>, String> {
    let mut files = repo.files_below(&snapshot.base_tree, with).await?;
    let changed: HashSet<&str> = snapshot.overlay.iter().map(|e| e.path.as_str()).collect();
    let deleted: HashSet<&str> = snapshot.deletes.iter().map(String::as_str).collect();
    let withheld = |path: &str| snapshot.withheld.iter().find(|item| item.path == path);
    files.retain(|(path, _)| {
        let path = path.as_str();
        !changed.contains(path) && !deleted.contains(path) && withheld(path).is_none()
    });
    for entry in &snapshot.overlay {
        if with.iter().any(|path| is_below(&entry.path, path)) {
            let blob = Blob {
                mode: entry.mode.clone(),
                oid: entry.oid.clone(),
            };
            files.push((entry.path.clone(), blob));
        }
    }
    for path in with {
        if files.iter().any(|(file, _)| is_below(file, path)) {
            continue;
        }
        let shown = one_line(path, 200);
        return Err(match withheld(path) {
            Some(item) => format!("{shown} stays on this machine ({})", item.reason),
            None if snapshot.root.join(path).exists() => {
                format!("git ignores {shown}, so it does not go along")
            }
            None => format!("there is no {shown} in the checkout"),
        });
    }
    Ok(files)
}

/// Whether `file` is `path`, or in it.
pub fn is_below(file: &str, path: &str) -> bool {
    let rest = file.strip_prefix(path);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Of the files that went into `snapshot` because a type check reads them and git ignores them,
/// those that are about a file the commit does not have go out again. `own` files were there
/// before them.
pub async fn keep_what_fits(
    snapshot: &mut CheckoutSnapshot,
    commit: &Commit,
    own: usize,
) -> Result<(), String> {
    let mut extra = snapshot.overlay.split_off(own);
    // The files of the checkout that each of them is about.
    let root = snapshot.root.clone();
    let about = |entry: &Entry| -> Vec<Vec<String>> {
        let text = std::fs::read_to_string(root.join(&entry.path)).unwrap_or_default();
        let is_here = |files: &Vec<String>| files.iter().any(|file| root.join(file).is_file());
        let mut about = imported(&text, &entry.path);
        about.retain(is_here);
        about
    };
    let about: Vec<Vec<Vec<String>>> = extra.iter().map(about).collect();
    let all: Vec<String> = about.iter().flatten().flatten().cloned().collect();
    let repo = Repo::open(&root).await?;
    let mut there: HashSet<String> = repo
        .files_at(&commit.tree, &all)
        .await?
        .into_keys()
        .collect();
    there.extend(snapshot.overlay.iter().map(|entry| entry.path.clone()));
    let mut fits = vec![true; extra.len()];
    loop {
        // One that goes out may take another one with it.
        let kept = extra.iter().zip(&fits).filter(|(_, fits)| **fits);
        let kept: HashSet<&str> = kept.map(|(entry, _)| entry.path.as_str()).collect();
        let is_there = |file: &String| there.contains(file) || kept.contains(file.as_str());
        let has_all = |about: &Vec<Vec<String>>| about.iter().all(|one| one.iter().any(is_there));
        let still: Vec<bool> = (0..extra.len())
            .map(|at| fits[at] && has_all(&about[at]))
            .collect();
        if still == fits {
            break;
        }
        fits = still;
    }
    let mut fits = fits.into_iter();
    extra.retain(|_| fits.next().unwrap_or(true));
    snapshot.overlay.append(&mut extra);
    let files: Vec<(String, Blob)> = snapshot
        .overlay
        .iter()
        .map(|entry| {
            let (mode, oid) = (entry.mode.clone(), entry.oid.clone());
            (entry.path.clone(), Blob { mode, oid })
        })
        .collect();
    snapshot.target_tree = repo.tree_with(&commit.tree, &files).await?;
    Ok(())
}

/// What a TypeScript file imports by a path of its own: for each import the files it may mean,
/// from the repository's top.
fn imported(text: &str, file: &str) -> Vec<Vec<String>> {
    static IMPORT: LazyLock<Regex> = LazyLock::new(|| {
        let by_name = r#"\b(?:from|import|require)\s*\(?\s*["'](\.{1,2}/[^"'\n]+)["']"#;
        let by_path = r#"<reference\s+path\s*=\s*["']([^"'\n]+)["']"#;
        Regex::new(&format!("{by_name}|{by_path}")).expect("a valid pattern")
    });
    let folder = file.rsplit_once('/').map_or("", |(folder, _)| folder);
    let mut found: Vec<Vec<String>> = IMPORT
        .captures_iter(text)
        .filter_map(|import| import.get(1).or(import.get(2)))
        .filter_map(|path| resolve_cwd(folder, Some(path.as_str())).ok())
        .map(|path| files_meant(&path))
        .collect();
    found.sort();
    found.dedup();
    found
}

/// The files that an import of `path` may mean, as the compiler looks for them.
fn files_meant(path: &str) -> Vec<String> {
    const BY_ENDING: &[(&str, &[&str])] = &[
        (".js", &[".ts", ".tsx", ".d.ts", ".js", ".jsx"]),
        (".jsx", &[".tsx", ".d.ts", ".jsx"]),
        (".mjs", &[".mts", ".d.mts", ".mjs"]),
        (".cjs", &[".cts", ".d.cts", ".cjs"]),
    ];
    const WITHOUT: &[&str] = &[
        "",
        ".ts",
        ".tsx",
        ".d.ts",
        ".js",
        ".jsx",
        ".mts",
        ".cts",
        "/index.ts",
        "/index.tsx",
        "/index.d.ts",
        "/index.js",
    ];
    for (ending, kinds) in BY_ENDING {
        if let Some(name) = path.strip_suffix(ending) {
            return kinds.iter().map(|kind| format!("{name}{kind}")).collect();
        }
    }
    WITHOUT.iter().map(|kind| format!("{path}{kind}")).collect()
}

/// What the words of `command`, run in the folder `cwd`, may name in the repository, from its
/// top. Whether anything is there is another question.
pub fn named_in(command: &str, cwd: &str) -> Vec<String> {
    let mut folder = cwd.to_string();
    let mut named = Vec::new();
    for words in line::commands(command) {
        if let ["cd", to] = words[..] {
            folder = resolve_cwd(&folder, Some(unquoted(to))).unwrap_or(folder);
            named.extend((!folder.is_empty()).then(|| folder.clone()));
            continue;
        }
        for (at, word) in words.iter().enumerate() {
            let word = unquoted(word);
            let value = match word.split_once('=') {
                Some((name, value)) if name.starts_with('-') => value,
                _ if word.starts_with('-') || line::is_assignment(word) => continue,
                _ => word,
            };
            // The program itself is one only when it is named by its path.
            if (at == 0 && !value.contains('/')) || value.contains(['*', '?', '[', '{', '$', '`']) {
                continue;
            }
            let path = resolve_cwd(&folder, Some(without_place(value)));
            named.extend(path.ok().filter(|path| !path.is_empty() && *path != folder));
        }
    }
    named.sort();
    named.dedup();
    named
}

/// Those of the checkout's `new` files that are tests and that `command` names, though not by
/// their path: `cargo test --test total`, `npx vitest run total`, `python -m unittest
/// tests.test_total`. No commit has them, so a search would look for a test that is nowhere.
pub fn new_tests_named(command: &str, new: &[String]) -> Vec<String> {
    /// Words that name no test in particular.
    const ANY: &[&str] = &[
        "all",
        "check",
        "e2e",
        "index",
        "integration",
        "lib",
        "main",
        "mod",
        "run",
        "spec",
        "src",
        "test",
        "tests",
        "unit",
    ];
    let is_part = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
    let mut words: HashSet<String> = HashSet::new();
    for command in line::commands(command) {
        for word in command.iter().skip(1).map(|word| unquoted(word)) {
            let parts = word.split(|c| !is_part(c)).map(str::to_lowercase);
            words.extend(parts.filter(|part| part.len() > 2 && !ANY.contains(&part.as_str())));
        }
    }
    let is_named = |file: &&String| {
        let file = file.to_lowercase();
        let name = file.rsplit('/').next().unwrap_or(&file);
        let stem = name.split('.').next().unwrap_or(name);
        let bare = ["test_", "test-"]
            .iter()
            .find_map(|start| stem.strip_prefix(start));
        let bare = bare.or_else(|| {
            let ends = ["_test", "-test", "_spec", "-spec"];
            ends.iter().find_map(|end| stem.strip_suffix(end))
        });
        let is_a_test = file.contains("test") || file.contains("spec");
        is_a_test && (words.contains(stem) || bare.is_some_and(|name| words.contains(name)))
    };
    new.iter().filter(is_named).cloned().collect()
}

fn unquoted(word: &str) -> &str {
    let quote = |quote: char| word.strip_prefix(quote)?.strip_suffix(quote);
    quote('"').or_else(|| quote('\'')).unwrap_or(word)
}

/// A file without the place in it that a test runner takes, `tests/test_tax.py::test_total` or
/// `src/tax.test.ts:12`, and a folder without the `/...` for all that is in it.
fn without_place(word: &str) -> &str {
    let word = word.strip_suffix("/...").unwrap_or(word);
    let mut file = word.split("::").next().unwrap_or(word);
    while let Some((before, last)) = file.rsplit_once(':') {
        if last.is_empty() || !last.bytes().all(|byte| byte.is_ascii_digit()) {
            break;
        }
        file = before;
    }
    file
}

/// Of the paths a command names, those that are files or folders of the checkout as git sees it:
/// they are there, and git does not ignore them.
pub async fn of_the_checkout(repo: &Repo, named: Vec<String>) -> Vec<String> {
    let mut here = named;
    here.retain(|path| repo.root.join(path).exists());
    let ignored = repo.ignored(&here).await;
    here.retain(|path| !ignored.contains(path));
    here
}

/// What a command that runs in `folder` needs and `at` does not have: the folder, or a file of
/// the checkout that the command names.
pub async fn lacks(repo: &Repo, at: &At, folder: &str, command: &str) -> Option<String> {
    let mut needed = of_the_checkout(repo, named_in(command, folder)).await;
    if !folder.is_empty() {
        needed.insert(0, folder.to_string());
    }
    let there = repo.there(&at.commit.tree, &needed).await.ok()?;
    let goes_along = |path: &str| {
        // One file in it does not make the folder that a command runs in.
        let is_made = |one: &String| path != folder && is_below(one, path);
        at.with
            .iter()
            .any(|one| is_below(path, one) || is_made(one))
    };
    needed
        .into_iter()
        .find(|path| !there.contains(path) && !goes_along(path))
}

#[cfg(test)]
#[path = "on_commit_tests.rs"]
mod tests;
