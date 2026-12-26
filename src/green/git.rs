//! The git commands Last Green needs.
//!
//! They read the checkout the way the engine does. What they write goes to a scratch index,
//! to Last Green's own object store and to a staging folder, never to the repository's index,
//! refs, objects or stash.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use mcp_client::checkout_snapshot::EMPTY_TREE;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

use crate::checkouts;

/// Paths handed to one git command at most, and their characters together.
const PATHS_PER_CALL: usize = 200;
const CHARS_PER_CALL: usize = 16_000;
/// Over this many paths, a tree is listed whole instead of asked path by path.
const LIST_WHOLE_OVER: usize = 2000;
/// Commits looked at to say whether one is in the history of another.
const HISTORY: &str = "--max-count=5000";
/// How long one git command may take. Only a filter that hangs takes this long.
const LIMIT: Duration = Duration::from_secs(120);

/// A file in a tree: its mode and the id of its content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blob {
    pub mode: String,
    pub oid: String,
}

impl Blob {
    pub fn is_submodule(&self) -> bool {
        self.mode == "160000"
    }
}

/// Which commits lie between two of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// All that led from the one to the other.
    All,
    /// Those of the branch itself, and not what was merged into it.
    FirstParents,
}

/// Where the checkout stands.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    /// `None` when no branch is checked out.
    #[serde(default)]
    pub branch: Option<String>,
    /// `None` before the first commit.
    #[serde(default)]
    pub commit: Option<String>,
    /// When the checkout was made (RFC 3339). Older versions did not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub made: Option<String>,
}

impl Head {
    pub async fn read(root: &Path) -> Self {
        let line = |out: Result<Vec<u8>, String>| {
            out.ok()
                .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_string())
                .filter(|text| !text.is_empty())
        };
        let (branch, commit) = tokio::join!(
            run(root, &[], None, &["symbolic-ref", "-q", "--short", "HEAD"]),
            run(
                root,
                &[],
                None,
                &["rev-parse", "-q", "--verify", "HEAD^{commit}"]
            ),
        );
        Self {
            branch: line(branch),
            commit: line(commit),
            made: checkouts::top_of(root)
                .and_then(|top| checkouts::made_at(&top))
                .map(|made| super::index::stamp(made.into())),
        }
    }
}

/// A commit: its id, the tree of its files, the commits it was made on, and the first line of
/// its message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    pub tree: String,
    pub parents: Vec<String>,
    pub subject: String,
}

impl Commit {
    /// The start of its id. GitHub makes a link of as many characters.
    pub fn short(&self) -> &str {
        self.id.get(..10).unwrap_or(&self.id)
    }

    /// Its id and what it is called. That is somebody's text, and none writes to a terminal.
    pub fn text(&self) -> String {
        let subject = crate::status::one_line(&self.subject, 100);
        format!("{} ({})", self.short(), super::say::path_text(&subject))
    }
}

/// What people know a commit by.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct About {
    pub author: String,
    /// RFC 3339: when it was written.
    pub at: String,
    /// The files that are different from the commit before it, the first ones.
    pub files: Vec<String>,
    pub files_count: usize,
}

/// The checkout's repository, for reading.
#[derive(Debug, Clone)]
pub struct Repo {
    pub root: PathBuf,
    objects: PathBuf,
}

/// Whether git ignores `folder` in the checkout it lies in.
pub async fn ignores(folder: &Path) -> bool {
    // This command takes no paths by the letter, and a dot is one either way.
    let env = [("GIT_LITERAL_PATHSPECS", OsString::from("0"))];
    let asked = run(folder, &env, None, &["check-ignore", "-q", "."]);
    asked.await.is_ok()
}

/// Run git in `dir`. The repository's hooks, file monitor and split index stay out of it.
async fn run(
    dir: &Path,
    env: &[(&str, OsString)],
    stdin: Option<Vec<u8>>,
    args: &[&str],
) -> Result<Vec<u8>, String> {
    let mut command = tokio::process::Command::from(mcp_types::git::command());
    command
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.splitIndex=false",
        ])
        .args(args)
        .current_dir(dir)
        // The environment a hook or a wrapper left must not point git elsewhere.
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env_remove("GIT_COMMON_DIR")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_LITERAL_PATHSPECS", "1")
        .envs(env.iter().map(|(name, value)| (*name, value)))
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let name = args.first().copied().unwrap_or("");
    let mut child = command
        .spawn()
        .map_err(|error| format!("git {name}: {error}"))?;
    if let (Some(data), Some(mut pipe)) = (stdin, child.stdin.take()) {
        // Written beside the reading, so a long list cannot fill both pipes.
        tokio::spawn(async move {
            let _ = pipe.write_all(&data).await;
            let _ = pipe.shutdown().await;
        });
    }
    let output = tokio::time::timeout(LIMIT, child.wait_with_output())
        .await
        .map_err(|_| format!("git {name} took more than {} s", LIMIT.as_secs()))?
        .map_err(|error| format!("git {name}: {error}"))?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let said = String::from_utf8_lossy(&output.stderr);
    let line = said
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("failed");
    Err(format!(
        "git {name}: {}",
        crate::status::one_line(line, 200)
    ))
}

/// Folders as one value of `GIT_ALTERNATE_OBJECT_DIRECTORIES`, each quoted when it holds the
/// list's own separator.
fn object_folders(folders: &[&Path]) -> OsString {
    let separator = if cfg!(windows) { ';' } else { ':' };
    folders
        .iter()
        .map(|folder| {
            let text = folder.to_string_lossy();
            if text.contains(separator) || text.starts_with('"') {
                format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
            } else {
                text.into_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(&separator.to_string())
        .into()
}

/// The strings of a NUL-separated list.
fn nul_separated(bytes: &[u8]) -> impl Iterator<Item = String> + '_ {
    bytes
        .split(|byte| *byte == 0)
        .filter(|item| !item.is_empty())
        .map(|item| String::from_utf8_lossy(item).into_owned())
}

/// A file of a row of `git ls-tree`, `<mode> <type> <oid>\t<path>`. A folder is none.
fn tree_row(row: &str) -> Option<(String, Blob)> {
    let (head, path) = row.split_once('\t')?;
    let mut words = head.split(' ');
    let (mode, kind, oid) = (words.next()?, words.next()?, words.next()?);
    (kind != "tree").then(|| {
        let blob = Blob {
            mode: mode.to_string(),
            oid: oid.to_string(),
        };
        (path.to_string(), blob)
    })
}

/// Rows for `git update-index -z --index-info`.
fn index_rows(files: &[(String, Blob)]) -> Vec<u8> {
    let mut rows = Vec::new();
    for (path, blob) in files {
        rows.extend_from_slice(format!("{} {}\t{path}", blob.mode, blob.oid).as_bytes());
        rows.push(0);
    }
    rows
}

impl Repo {
    pub async fn open(root: &Path) -> Result<Self, String> {
        let out = run(
            root,
            &[],
            None,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "objects",
            ],
        )
        .await?;
        Ok(Self {
            root: root.to_path_buf(),
            objects: PathBuf::from(String::from_utf8_lossy(&out).trim()),
        })
    }

    /// The commit that `name` stands for: an id or the start of one, a branch, a tag, `HEAD~1`.
    pub async fn commit(&self, name: &str) -> Result<Commit, String> {
        let shown = crate::status::one_line(name, 64);
        let unknown = || match name {
            "HEAD" => "there is no commit yet".to_string(),
            _ => format!("no commit is called {shown}"),
        };
        // What starts like an option is no name.
        if name.starts_with('-') {
            return Err(unknown());
        }
        let asked = format!("{name}^{{commit}}");
        let id = run(
            &self.root,
            &[],
            None,
            &["rev-parse", "-q", "--verify", &asked],
        )
        .await
        .map_err(|_| unknown())?;
        let id = String::from_utf8_lossy(&id).trim().to_string();
        // As everybody else has it, whatever this repository puts in its place.
        let itself = ["--no-replace-objects", "cat-file", "commit", &id];
        let text = run(&self.root, &[], None, &itself).await?;
        let text = String::from_utf8_lossy(&text);
        let (head, message) = text.split_once("\n\n").unwrap_or((&text, ""));
        let tree = head
            .lines()
            .find_map(|line| line.strip_prefix("tree "))
            .ok_or_else(unknown)?
            .to_string();
        let subject = message.lines().find(|line| !line.trim().is_empty());
        let parents = head.lines().filter_map(|line| line.strip_prefix("parent "));
        Ok(Commit {
            id,
            tree,
            parents: parents.map(str::to_string).collect(),
            subject: subject.unwrap_or("no message").trim().to_string(),
        })
    }

    /// A question about the history, answered as everybody else has it. Its lines.
    async fn listed(&self, asked: &[&str]) -> Result<Vec<String>, String> {
        let args: Vec<&str> = ["--no-replace-objects"]
            .iter()
            .chain(asked)
            .copied()
            .collect();
        let out = run(&self.root, &[], None, &args).await?;
        let lines = String::from_utf8_lossy(&out);
        Ok(lines.lines().map(str::to_string).collect())
    }

    /// The newest commits in the history of `commit` and of none of the `good` ones, that one
    /// first, each with the tree of its files.
    pub async fn trees_in(
        &self,
        commit: &str,
        good: &[String],
        most: usize,
    ) -> Result<Vec<(String, String)>, String> {
        let most = format!("--max-count={most}");
        let mut asked = vec!["rev-list", "--format=%T", &most, commit, "--not"];
        asked.extend(good.iter().map(String::as_str));
        let lines = self.listed(&asked).await?;
        let pairs = lines.chunks(2).filter_map(|pair| match pair {
            [commit, tree] => Some((commit.strip_prefix("commit ")?.to_string(), tree.clone())),
            _ => None,
        });
        Ok(pairs.collect())
    }

    /// The commits up to `bad` that are in the history of none of the `good` ones: first the one
    /// that cuts them best in two, last `bad` itself.
    pub async fn halves(
        &self,
        bad: &str,
        good: &[String],
        way: Way,
    ) -> Result<Vec<String>, String> {
        let mut asked = vec!["rev-list", "--bisect-all"];
        asked.extend((way == Way::FirstParents).then_some("--first-parent"));
        asked.extend([bad, "--not"]);
        asked.extend(good.iter().map(String::as_str));
        let lines = self.listed(&asked).await?;
        // "<id> (dist=3)"
        let id = |line: &String| line.split_whitespace().next().map(str::to_string);
        Ok(lines.iter().filter_map(id).collect())
    }

    /// The commits that led to `commit`, that one first: of each its first parent. Without those
    /// in the history of `oldest`.
    pub async fn first_parents(
        &self,
        commit: &str,
        oldest: Option<&Commit>,
    ) -> Result<Vec<String>, String> {
        let mut asked = vec!["rev-list", "--first-parent", commit, "--not"];
        asked.extend(oldest.map(|oldest| oldest.id.as_str()));
        self.listed(&asked).await
    }

    /// Whether this clone holds only the newest part of the history.
    pub async fn is_shallow(&self) -> bool {
        let said = self.listed(&["rev-parse", "--is-shallow-repository"]).await;
        said.is_ok_and(|lines| lines.first().is_some_and(|line| line == "true"))
    }

    /// Whether some file of `tree` has `text` in it.
    pub async fn has_text(&self, tree: &str, text: &str) -> bool {
        let asked = ["grep", "-I", "-q", "-F", "-e", text, tree, "--"];
        run(&self.root, &[], None, &asked).await.is_ok()
    }

    /// The files of the checkout that are not as the last commit has them, without those that it
    /// lacks and those that were deleted.
    pub async fn changed_files(&self) -> Vec<String> {
        let args = [
            "diff",
            "--name-only",
            "--no-relative",
            "--no-renames",
            "--no-ext-diff",
            "--diff-filter=AMT",
            "-z",
            "HEAD",
            "--",
        ];
        let out = run(&self.root, &[], None, &args).await;
        nul_separated(&out.unwrap_or_default()).collect()
    }

    /// The files of the checkout that git does not know yet and does not ignore.
    pub async fn new_files(&self) -> Vec<String> {
        let args = [
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--full-name",
        ];
        let out = run(&self.root, &[], None, &args).await;
        nul_separated(&out.unwrap_or_default()).collect()
    }

    /// Those of `paths` at which `tree` has something, a file or a folder.
    pub async fn there(&self, tree: &str, paths: &[String]) -> Result<HashSet<String>, String> {
        // A name that git cannot read from a line is none that is found.
        let named: Vec<&String> = paths.iter().filter(|path| !path.contains('\n')).collect();
        if named.is_empty() {
            return Ok(HashSet::new());
        }
        let lines: String = named
            .iter()
            .map(|path| format!("{tree}:{path}\n"))
            .collect();
        let args = ["cat-file", "--batch-check=%(objecttype)"];
        let out = run(&self.root, &[], Some(lines.into_bytes()), &args).await?;
        let said = String::from_utf8_lossy(&out).into_owned();
        let kinds = said.lines().map(|line| matches!(line, "blob" | "tree"));
        let found = named
            .into_iter()
            .zip(kinds)
            .filter(|(_, is_there)| *is_there);
        Ok(found.map(|(path, _)| path.clone()).collect())
    }

    /// The files of `tree` at `paths` and, where one of them is a folder, all that are in it.
    pub async fn files_below(
        &self,
        tree: &str,
        paths: &[String],
    ) -> Result<Vec<(String, Blob)>, String> {
        if paths.is_empty() || tree == EMPTY_TREE {
            return Ok(Vec::new());
        }
        let mut args = vec!["ls-tree", "-r", "-z", "--full-tree", tree, "--"];
        args.extend(paths.iter().map(String::as_str));
        let out = run(&self.root, &[], None, &args).await?;
        Ok(nul_separated(&out)
            .filter_map(|row| tree_row(&row))
            .collect())
    }

    /// The id of the tree that `base` is with `files` put into it. The repository gets nothing of
    /// it, and none of the contents need to be there.
    pub async fn tree_with(&self, base: &str, files: &[(String, Blob)]) -> Result<String, String> {
        if files.is_empty() {
            return Ok(base.to_string());
        }
        let scratch = tempfile::tempdir().map_err(|error| error.to_string())?;
        let env = [
            ("GIT_INDEX_FILE", scratch.path().join("index").into()),
            ("GIT_OBJECT_DIRECTORY", scratch.path().into()),
            (
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                object_folders(&[&self.objects]),
            ),
        ];
        run(&self.root, &env, None, &["read-tree", base]).await?;
        let put = ["update-index", "-z", "--index-info"];
        run(&self.root, &env, Some(index_rows(files)), &put).await?;
        let out = run(&self.root, &env, None, &["write-tree", "--missing-ok"]).await?;
        Ok(String::from_utf8_lossy(&out).trim().to_string())
    }

    /// The commit from which `one` and `other` went their own ways.
    pub async fn where_they_part(&self, one: &str, other: &str) -> Option<String> {
        let lines = self.listed(&["merge-base", one, other]).await.ok()?;
        lines.into_iter().next()
    }

    /// Whether `one` is `other`, or in its history.
    pub async fn leads_to(&self, one: &str, other: &str) -> bool {
        let asked = ["merge-base", "--is-ancestor", one, other];
        self.listed(&asked).await.is_ok()
    }

    /// Who made a commit, when, and which files it changed.
    pub async fn about(&self, commit: &Commit) -> Result<About, String> {
        const NAMED: usize = 20;
        let text = self.listed(&["cat-file", "commit", &commit.id]).await?;
        // "author Name <mail> 1766600000 +0100"
        let author = text.iter().find_map(|line| line.strip_prefix("author "));
        let (author, when) = author.unwrap_or("").split_once(" <").unwrap_or_default();
        let seconds = when.split_whitespace().rev().nth(1);
        let seconds = seconds.and_then(|seconds| seconds.parse::<i64>().ok());
        let at = seconds.and_then(|seconds| chrono::DateTime::from_timestamp(seconds, 0));
        let mut files = match commit.parents.first() {
            None => self.names_between(EMPTY_TREE, &commit.tree).await?,
            // A clone without its whole history may not have it. Then nobody can say.
            Some(parent) => match self.commit(parent).await {
                Ok(before) => self.names_between(&before.tree, &commit.tree).await?,
                Err(_) => Vec::new(),
            },
        };
        let files_count = files.len();
        files.truncate(NAMED);
        Ok(About {
            author: author.trim().to_string(),
            at: at.map(super::index::stamp).unwrap_or_default(),
            files,
            files_count,
        })
    }

    /// What a commit changed, as a patch: against its first parent, or nothing at all.
    pub async fn changes_of(&self, commit: &Commit) -> Result<String, String> {
        let before = commit.parents.first().map_or(EMPTY_TREE, String::as_str);
        let asked = [
            "diff-tree",
            "-p",
            "-M",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            before,
            &commit.id,
        ];
        Ok(self.listed(&asked).await?.join("\n"))
    }

    /// The commits in the history of the one checked out, that one included.
    pub async fn history(&self) -> HashSet<String> {
        run(&self.root, &[], None, &["rev-list", HISTORY, "HEAD"])
            .await
            .map(|out| {
                String::from_utf8_lossy(&out)
                    .lines()
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// How many commits were made on top of `commit`; `None` when it is not in the history.
    pub async fn commits_since(&self, commit: &str) -> Option<u64> {
        run(
            &self.root,
            &[],
            None,
            &["merge-base", "--is-ancestor", commit, "HEAD"],
        )
        .await
        .ok()?;
        let range = format!("{commit}..HEAD");
        let out = run(&self.root, &[], None, &["rev-list", "--count", &range])
            .await
            .ok()?;
        String::from_utf8_lossy(&out).trim().parse().ok()
    }

    /// The paths two trees do not agree on.
    pub async fn names_between(&self, one: &str, other: &str) -> Result<Vec<String>, String> {
        let out = run(
            &self.root,
            &[],
            None,
            &[
                "diff-tree",
                "-r",
                "-z",
                "--name-only",
                "--no-renames",
                one,
                other,
            ],
        )
        .await?;
        Ok(nul_separated(&out).collect())
    }

    /// What `tree` holds at each of `paths`. A path that is no file in it is left out.
    pub async fn files_at(
        &self,
        tree: &str,
        paths: &[String],
    ) -> Result<HashMap<String, Blob>, String> {
        if paths.is_empty() || tree == EMPTY_TREE {
            return Ok(HashMap::new());
        }
        let wanted: HashSet<&str> = paths.iter().map(String::as_str).collect();
        let mut found = HashMap::new();
        let mut calls: Vec<Vec<&str>> = Vec::new();
        // Asked for by its path, a folder is one row, and not all that is in it.
        let mut depth = &[][..];
        if paths.len() > LIST_WHOLE_OVER {
            depth = &["-r"][..];
            calls.push(Vec::new());
        } else {
            let mut characters = 0;
            for path in paths {
                let full = calls.last().is_none_or(|call| {
                    call.len() >= PATHS_PER_CALL || characters + path.len() > CHARS_PER_CALL
                });
                if full {
                    calls.push(Vec::new());
                    characters = 0;
                }
                characters += path.len();
                if let Some(call) = calls.last_mut() {
                    call.push(path);
                }
            }
        }
        for call in calls {
            let mut args = vec!["ls-tree", "-z", "--full-tree"];
            args.extend(depth);
            args.extend([tree, "--"]);
            args.extend(call);
            let out = run(&self.root, &[], None, &args).await?;
            let rows = nul_separated(&out).filter_map(|row| tree_row(&row));
            found.extend(rows.filter(|(path, _)| wanted.contains(path.as_str())));
        }
        Ok(found)
    }

    /// The id git gives each of `paths` as it is on disk now. A path that is no file and no
    /// link, or that cannot be read, is left out.
    pub async fn ids_on_disk(&self, paths: &[String]) -> HashMap<String, String> {
        let mut ids = HashMap::new();
        let mut listed: Vec<&String> = Vec::new();
        let mut alone: Vec<&String> = Vec::new();
        for path in paths {
            let full = self.root.join(path);
            let Ok(meta) = std::fs::symlink_metadata(&full) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                // A link's content is where it points, as git keeps it.
                let Ok(target) = std::fs::read_link(&full) else {
                    continue;
                };
                let text = target.to_string_lossy().into_owned().into_bytes();
                if let Ok(out) = run(
                    &self.root,
                    &[],
                    Some(text),
                    &["hash-object", "--no-filters", "--stdin"],
                )
                .await
                {
                    ids.insert(path.clone(), String::from_utf8_lossy(&out).trim().into());
                }
            } else if meta.is_file() {
                // A name git cannot read from a line is asked for by itself.
                if path.contains('\n') || path.starts_with('"') {
                    alone.push(path);
                } else {
                    listed.push(path);
                }
            }
        }
        if !listed.is_empty() {
            let mut list = String::new();
            for path in &listed {
                list.push_str(path);
                list.push('\n');
            }
            let out = run(
                &self.root,
                &[],
                Some(list.into_bytes()),
                &["hash-object", "--stdin-paths"],
            )
            .await
            .unwrap_or_default();
            let out = String::from_utf8_lossy(&out).into_owned();
            let found: Vec<&str> = out.split_whitespace().collect();
            if found.len() == listed.len() {
                for (path, id) in listed.iter().zip(found) {
                    ids.insert((*path).clone(), id.to_string());
                }
            } else {
                // One of them went away or cannot be read: ask one by one.
                alone.append(&mut listed);
            }
        }
        for path in alone {
            if let Ok(out) = run(&self.root, &[], None, &["hash-object", "--", path]).await {
                ids.insert(path.clone(), String::from_utf8_lossy(&out).trim().into());
            }
        }
        ids
    }

    /// Which of `paths` git ignores as the checkout is now. A tracked file is not ignored.
    pub async fn ignored(&self, paths: &[String]) -> HashSet<String> {
        if paths.is_empty() {
            return HashSet::new();
        }
        // This command does not take literal names, so none may look like anything else.
        let env = [("GIT_LITERAL_PATHSPECS", "0".into())];
        let list: String = paths.iter().map(|path| format!("./{path}\0")).collect();
        let args = ["check-ignore", "-z", "--stdin"];
        // It fails when none is ignored.
        let out = run(&self.root, &env, Some(list.into_bytes()), &args).await;
        nul_separated(&out.unwrap_or_default())
            .filter_map(|path| path.strip_prefix("./").map(str::to_string))
            .collect()
    }

    /// Put the objects of `pack` into the folder `store`, whatever the repository has already.
    pub async fn unpack(&self, pack: Vec<u8>, store: &Path) -> Result<(), String> {
        if pack.is_empty() {
            return Ok(());
        }
        run(
            &self.root,
            &[("GIT_OBJECT_DIRECTORY", store.into())],
            Some(pack),
            &["unpack-objects", "-q"],
        )
        .await?;
        Ok(())
    }

    /// Write `files` below the folder `into`, as a checkout of them would (line endings,
    /// filters, links and modes included). `scratch` is an empty folder for the index.
    pub async fn write_below(
        &self,
        files: &[(String, Blob)],
        store: &Path,
        scratch: &Path,
        into: &Path,
    ) -> Result<(), String> {
        if files.is_empty() {
            return Ok(());
        }
        let env = [
            ("GIT_INDEX_FILE", scratch.join("index").into()),
            ("GIT_OBJECT_DIRECTORY", store.into()),
            (
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                object_folders(&[&self.objects]),
            ),
        ];
        run(
            &self.root,
            &env,
            Some(index_rows(files)),
            &["update-index", "-z", "--index-info"],
        )
        .await?;
        let prefix = format!("--prefix={}/", into.to_string_lossy());
        run(
            &self.root,
            &env,
            None,
            &["checkout-index", "--all", "--force", &prefix],
        )
        .await?;
        Ok(())
    }

    /// What changed from `before` to `after`, as a patch. `stores` hold the contents the
    /// repository does not; `scratch` is an empty folder.
    pub async fn patch(
        &self,
        before: &[(String, Blob)],
        after: &[(String, Blob)],
        stores: &[&Path],
        scratch: &Path,
        colour: bool,
    ) -> Result<String, String> {
        let objects = scratch.join("objects");
        std::fs::create_dir_all(&objects).map_err(|error| error.to_string())?;
        let mut folders = stores.to_vec();
        folders.push(&self.objects);
        let shared = [
            ("GIT_OBJECT_DIRECTORY", OsString::from(&objects)),
            ("GIT_ALTERNATE_OBJECT_DIRECTORIES", object_folders(&folders)),
        ];
        let mut trees = Vec::new();
        for (name, files) in [("before", before), ("after", after)] {
            let mut env = shared.to_vec();
            env.push(("GIT_INDEX_FILE", scratch.join(name).into()));
            run(
                &self.root,
                &env,
                Some(index_rows(files)),
                &["update-index", "-z", "--index-info"],
            )
            .await?;
            let out = run(&self.root, &env, None, &["write-tree", "--missing-ok"]).await?;
            trees.push(String::from_utf8_lossy(&out).trim().to_string());
        }
        let out = run(
            &self.root,
            &shared,
            None,
            &[
                "diff-tree",
                "-r",
                "-p",
                "-M",
                "--no-ext-diff",
                "--no-textconv",
                if colour {
                    "--color=always"
                } else {
                    "--color=never"
                },
                &trees[0],
                &trees[1],
            ],
        )
        .await?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_object_folder_with_the_separator_in_its_name_is_quoted() {
        let separator = if cfg!(windows) { ";" } else { ":" };
        let plain = Path::new("/srv/project/objects");
        let odd = format!("/srv/a{separator}b/objects");
        assert_eq!(object_folders(&[plain]), OsString::from(plain));
        assert_eq!(
            object_folders(&[plain, Path::new(&odd)]),
            OsString::from(format!("/srv/project/objects{separator}\"{odd}\""))
        );
    }

    #[tokio::test]
    async fn ignored_files_are_told_from_others_whatever_their_names() {
        let dir = tempfile::tempdir().unwrap();
        run(dir.path(), &[], None, &["init", "-q"]).await.unwrap();
        std::fs::write(dir.path().join(".gitignore"), "*.local\nbuild/\n").unwrap();
        let repo = Repo::open(dir.path()).await.unwrap();
        let ask = |paths: &[&str]| {
            paths
                .iter()
                .map(|path| path.to_string())
                .collect::<Vec<_>>()
        };
        let ignored = ["a b.local", ":(glob)x.local", "build/deep/x", "-n.local"];
        let shown = ["a.txt", ":!y.txt", "b/build.txt"];
        let mut all = ask(&ignored);
        all.extend(ask(&shown));
        let found = repo.ignored(&all).await;
        assert_eq!(found, ask(&ignored).into_iter().collect());
        assert!(repo.ignored(&ask(&shown)).await.is_empty());
        assert!(repo.ignored(&[]).await.is_empty());
    }

    #[test]
    fn index_rows_keep_every_kind_of_name() {
        let blob = Blob {
            mode: "100644".into(),
            oid: "a".repeat(40),
        };
        let rows = index_rows(&[("a b\nc.txt".into(), blob)]);
        assert_eq!(
            rows,
            format!("100644 {}\ta b\nc.txt\0", "a".repeat(40)).into_bytes()
        );
    }
}
