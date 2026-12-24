//! What is different between two states, and what may be done about each file of it.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use serde::Serialize;

use super::git::{Blob, Repo};
use super::shelf::Files;
use super::swap::{self, Stamp};

/// What happened to a path since a state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum What {
    Modified,
    Added,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    pub path: String,
    pub change: What,
}

/// A path that is left as it is, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Left {
    pub path: String,
    pub reason: String,
}

/// A path two states do not agree on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    pub path: String,
    pub then: Option<Blob>,
    pub now: Option<Blob>,
}

impl Difference {
    /// What happened to it since then.
    pub fn change(&self) -> Change {
        Change {
            path: self.path.clone(),
            change: match (&self.then, &self.now) {
                (None, _) => What::Added,
                (_, None) => What::Deleted,
                _ => What::Modified,
            },
        }
    }
}

/// The folders a path is in, outermost first.
fn folders_of(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/').map(|(end, _)| &path[..end])
}

/// One side of a comparison.
struct Side<'a> {
    base: &'a str,
    entries: HashMap<&'a str, Blob>,
    deletes: HashSet<&'a str>,
    /// The folders the entries are in.
    folders: HashSet<&'a str>,
}

impl<'a> Side<'a> {
    fn of(files: &'a Files) -> Self {
        Self {
            base: &files.base,
            entries: files
                .entries
                .iter()
                .map(|(mode, oid, path)| {
                    let blob = Blob {
                        mode: mode.clone(),
                        oid: oid.clone(),
                    };
                    (path.as_str(), blob)
                })
                .collect(),
            deletes: files.deletes.iter().map(String::as_str).collect(),
            folders: files
                .entries
                .iter()
                .flat_map(|(_, _, path)| folders_of(path))
                .collect(),
        }
    }

    /// Whether `path` is as the commit has it. A file whose name is a folder's now, or that is
    /// in a folder whose name is a file's now, is not, although no snapshot says so.
    fn follows_base(&self, path: &str) -> bool {
        !self.entries.contains_key(path)
            && !self.deletes.contains(path)
            && !self.folders.contains(path)
            && !folders_of(path).any(|folder| self.entries.contains_key(folder))
    }

    /// The commit's files at those of `paths` this side did not change.
    async fn base_files(
        &self,
        repo: &Repo,
        paths: &BTreeSet<String>,
    ) -> Result<HashMap<String, Blob>, String> {
        let asked: Vec<String> = paths
            .iter()
            .filter(|path| self.follows_base(path))
            .cloned()
            .collect();
        repo.files_at(self.base, &asked).await
    }
}

/// Every path that differs between two states, in order. A submodule is one path, and differs
/// when its commit does.
pub async fn differences(
    repo: &Repo,
    then: &Files,
    now: &Files,
) -> Result<Vec<Difference>, String> {
    let (then, now) = (Side::of(then), Side::of(now));
    let mut paths: BTreeSet<String> = [&then, &now]
        .into_iter()
        .flat_map(|side| {
            side.entries
                .keys()
                .chain(&side.deletes)
                .chain(&side.folders)
        })
        .map(|path| path.to_string())
        .collect();
    if then.base != now.base {
        paths.extend(
            repo.names_between(then.base, now.base)
                .await
                .map_err(|error| {
                    format!("the commit that state stood on cannot be read ({error})")
                })?,
        );
    }
    let (then_base, now_base) =
        tokio::try_join!(then.base_files(repo, &paths), now.base_files(repo, &paths))?;
    let held = |side: &Side<'_>, base: &HashMap<String, Blob>, path: &str| {
        side.entries.get(path).or_else(|| base.get(path)).cloned()
    };
    Ok(paths
        .into_iter()
        .map(|path| Difference {
            then: held(&then, &then_base, &path),
            now: held(&now, &now_base, &path),
            path,
        })
        .filter(|difference| difference.then != difference.now)
        .collect())
}

/// What a restore is to do.
#[derive(Debug, Default)]
pub struct Plan {
    pub write: Vec<(String, Blob)>,
    pub remove: Vec<String>,
    pub left: Vec<Left>,
    /// The files that are there, as they were when their content was looked at.
    pub known: HashMap<String, Stamp>,
}

/// Decide what to do with each difference. A file is only replaced or removed when what is on
/// disk is what the copy of the present files holds; anything else is left as it is, and so is
/// a path in `not_kept` (with the reason).
pub async fn plan(repo: &Repo, found: Vec<Difference>, not_kept: &HashMap<String, String>) -> Plan {
    let mut plan = Plan::default();
    let present: Vec<String> = found
        .iter()
        .filter(|item| item.now.is_some())
        .map(|item| item.path.clone())
        .collect();
    // Before the contents are read: a file written to after this is noticed.
    plan.known = present
        .iter()
        .filter_map(|path| Some((path.clone(), Stamp::of(&repo.root.join(path))?)))
        .collect();
    let on_disk = repo.ids_on_disk(&present).await;
    let mut write = Vec::new();
    for Difference { path, then, now } in found {
        let mut leave = |reason: String| {
            plan.left.push(Left {
                path: path.clone(),
                reason,
            })
        };
        if [&then, &now].into_iter().flatten().any(Blob::is_submodule) {
            leave("it is a submodule".into());
            continue;
        }
        if let Some(reason) = not_kept.get(&path) {
            leave(format!("no copy of it is kept: {reason}"));
            continue;
        }
        let there = match std::fs::symlink_metadata(repo.root.join(&path)) {
            Ok(_) => true,
            Err(error) if swap::gone(&error) => false,
            Err(error) => {
                leave(format!("it cannot be read ({error})"));
                continue;
            }
        };
        match (now, then) {
            (Some(_), _) if !there => leave(
                "git says that it is there, and it is not (a sparse checkout, or git was told not to look at it)"
                    .into(),
            ),
            (Some(now), _) if on_disk.get(&path) != Some(&now.oid) => leave(
                "its content is not what git reports for it (a local change git was told to ignore, or an edit made just now)"
                    .into(),
            ),
            (_, Some(then)) => write.push((path, then)),
            (Some(_), None) => plan.remove.push(path),
            (None, None) => {}
        }
    }
    // A file that comes back needs its place: whatever else is there must be going.
    let going: HashSet<&str> = plan.remove.iter().map(String::as_str).collect();
    for (path, blob) in write {
        match in_the_way(&repo.root, &path, &on_disk, &going) {
            None => plan.write.push((path, blob)),
            Some(reason) => plan.left.push(Left { path, reason }),
        }
    }
    plan.left.sort_by(|a, b| a.path.cmp(&b.path));
    plan
}

/// Files looked at in a folder that is in the way.
const LOOKED_AT: usize = 10_000;

/// Why `path` cannot be written without losing something no copy is kept of.
fn in_the_way(
    root: &Path,
    path: &str,
    on_disk: &HashMap<String, String>,
    going: &HashSet<&str>,
) -> Option<String> {
    // One of its folders may be a file or a link now.
    for above in folders_of(path) {
        match std::fs::symlink_metadata(root.join(above)) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) if going.contains(above) => return None,
            Ok(_) => {
                return Some(format!(
                    "{above} is in its place, and no copy of that is kept"
                ))
            }
            Err(_) => return None,
        }
    }
    let meta = std::fs::symlink_metadata(root.join(path)).ok()?;
    if meta.is_dir() {
        // Every file below it must be going too.
        let mut folders = vec![path.to_string()];
        let mut looked_at = 0;
        while let Some(folder) = folders.pop() {
            let listed = std::fs::read_dir(root.join(&folder));
            let Ok(listed) = listed else {
                return Some(format!("{folder} is in its place and cannot be read"));
            };
            for entry in listed.flatten() {
                looked_at += 1;
                let below = format!("{folder}/{}", entry.file_name().to_string_lossy());
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    folders.push(below);
                } else if !going.contains(below.as_str()) || looked_at > LOOKED_AT {
                    return Some(format!(
                        "a folder is in its place, with files no copy is kept of (such as {below})"
                    ));
                }
            }
        }
        return None;
    }
    // On a file system that ignores case, the file there may be one that is going.
    let known =
        on_disk.contains_key(path) || going.iter().any(|other| other.eq_ignore_ascii_case(path));
    (!known).then(|| "a file git ignores is in its place, and no copy of it is kept".to_string())
}
