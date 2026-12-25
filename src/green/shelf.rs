//! The states of one checkout on disk: `index.json`, `states/<tree>.json` with the files of
//! each state, and `objects` with their contents, as git keeps them.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use mcp_client::checkout_snapshot::CheckoutSnapshot;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::git::Repo;
use super::index::{Index, KEEP_DAYS};
use super::swap;
use crate::credentials::set_private;

/// Bytes of kept content for a checkout.
pub const KEEP_BYTES: u64 = 200 << 20;
/// The states of a checkout that is gone are deleted after this many days.
pub const FORGET_DAYS: u64 = 7;

const INDEX_VERSION: u32 = 1;
const DAY: u64 = 24 * 3600;

/// The files of a state: the commit's tree they stood on and what was on top of it. The two
/// are in one file, so they cannot be mixed up with another state's.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Files {
    pub base: String,
    /// Mode, content id and path.
    pub entries: Vec<(String, String, String)>,
    pub deletes: Vec<String>,
    /// Paths no copy was kept of, and why.
    pub withheld: Vec<(String, String)>,
}

impl Files {
    pub fn of(snapshot: &CheckoutSnapshot) -> Self {
        Self {
            base: snapshot.base_tree.clone(),
            entries: snapshot
                .overlay
                .iter()
                .map(|entry| (entry.mode.clone(), entry.oid.clone(), entry.path.clone()))
                .collect(),
            deletes: snapshot.deletes.clone(),
            withheld: snapshot
                .withheld
                .iter()
                .map(|item| (item.path.clone(), item.reason.clone()))
                .collect(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Shelf {
    pub dir: PathBuf,
    root: PathBuf,
}

/// The folder in `dir` for the checkout at `root`: its name, and a digest of where it is.
pub fn shelf_for(dir: &Path, root: &Path) -> Shelf {
    let name: String = root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() => c,
            '-' | '_' => c,
            _ => '-',
        })
        .take(40)
        .collect();
    let digest = hex::encode(Sha256::digest(root.to_string_lossy().as_bytes()));
    Shelf {
        dir: dir.join(format!("{name}-{}", &digest[..12])),
        root: root.to_path_buf(),
    }
}

impl Shelf {
    pub fn index_path(&self) -> PathBuf {
        self.dir.join("index.json")
    }

    fn files_path(&self, tree: &str) -> PathBuf {
        self.dir.join("states").join(format!("{tree}.json"))
    }

    pub fn objects(&self) -> PathBuf {
        self.dir.join("objects")
    }

    fn object_path(&self, id: &str) -> PathBuf {
        let (head, rest) = id.split_at_checked(2).unwrap_or(("", id));
        self.objects().join(head).join(rest)
    }

    /// Whether anything was ever kept or asked here.
    pub fn exists(&self) -> bool {
        self.index_path().is_file()
    }

    /// Make the folders, readable by the owner only, and open the file that is locked.
    fn open(&self) -> std::io::Result<std::fs::File> {
        let new = !self.dir.is_dir();
        std::fs::create_dir_all(self.dir.join("states"))?;
        std::fs::create_dir_all(self.objects())?;
        if let Some(all) = self.dir.parent().filter(|_| new) {
            // Whoever keeps the cache inside a checkout does not get it into each state.
            std::fs::write(all.join(".gitignore"), "*\n")?;
        }
        #[cfg(unix)]
        if new {
            use std::os::unix::fs::PermissionsExt;
            for dir in [Some(self.dir.as_path()), self.dir.parent()]
                .into_iter()
                .flatten()
            {
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
            }
        }
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.dir.join("lock"))
    }

    /// Hold the checkout's states: no other process changes them, or restores the files, for
    /// as long as the returned file lives.
    pub async fn hold(&self, wait: Duration) -> Result<std::fs::File, String> {
        let file = self
            .open()
            .map_err(|error| format!("the kept states cannot be opened ({error})"))?;
        let deadline = tokio::time::Instant::now() + wait;
        // On a file system without locks, go on as if there were no other process.
        while let Err(std::fs::TryLockError::WouldBlock) = file.try_lock() {
            if tokio::time::Instant::now() >= deadline {
                return Err("another process is working on this checkout's states".to_string());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if !self.exists() {
            // A folder is known as one of ours, and deleted when it is old, by its index.
            self.save(&mut Index::default())?;
        }
        Ok(file)
    }

    /// What is known about the checkout. An index that cannot be read is an empty one.
    pub fn load(&self) -> Index {
        read_index(&self.index_path()).unwrap_or_default()
    }

    pub fn save(&self, index: &mut Index) -> Result<(), String> {
        index.version = INDEX_VERSION;
        index.root = self.root.to_string_lossy().into_owned();
        self.write_json(&self.index_path(), index)
            .map_err(|error| format!("the kept states cannot be written ({error})"))
    }

    fn write_json(&self, path: &Path, value: &impl Serialize) -> std::io::Result<()> {
        let mut temporary = tempfile::NamedTempFile::new_in(&self.dir)?;
        set_private(temporary.path())?;
        temporary.write_all(&serde_json::to_vec(value)?)?;
        temporary.persist(path).map_err(|error| error.error)?;
        Ok(())
    }

    /// The files of a kept state.
    pub fn files(&self, tree: &str) -> Option<Files> {
        serde_json::from_slice(&std::fs::read(self.files_path(tree)).ok()?).ok()
    }

    /// Keep the files of `snapshot`. When this tree was kept before, the contents are there, but
    /// not everything else has to be as it was: which commit it stands on now, and which files
    /// were left out.
    pub async fn keep(&self, repo: &Repo, snapshot: &CheckoutSnapshot) -> Result<(), String> {
        let files = Files::of(snapshot);
        let whole = files
            .entries
            .iter()
            .all(|(_, id, _)| self.object_path(id).is_file());
        if !whole {
            let pack = snapshot
                .initial_pack()
                .await
                .map_err(|error| error.to_string())?;
            repo.unpack(pack, &self.objects()).await?;
        }
        self.write_json(&self.files_path(&snapshot.target_tree), &files)
            .map_err(|error| format!("the state cannot be written ({error})"))
    }

    /// The kept contents by id, with their size on disk.
    pub fn contents(&self) -> HashMap<String, (PathBuf, u64)> {
        let mut found = HashMap::new();
        for folder in entries(&self.objects()) {
            let head = folder.file_name().to_string_lossy().into_owned();
            if head.len() != 2 {
                continue;
            }
            for file in entries(&folder.path()) {
                let size = file.metadata().map_or(0, |meta| meta.len());
                let id = format!("{head}{}", file.file_name().to_string_lossy());
                found.insert(id, (file.path(), size));
            }
        }
        found
    }

    /// Drop the states that are not worth keeping, or are too much together, and save the
    /// index. Only then is anything deleted that it no longer names, so that a state it names
    /// is always whole.
    pub fn tidy(
        &self,
        index: &mut Index,
        clock: DateTime<Utc>,
        max_bytes: u64,
    ) -> Result<(), String> {
        let contents = self.contents();
        let mut needed: HashSet<String> = HashSet::new();
        let mut kept: HashSet<String> = HashSet::new();
        let mut bytes = 0;
        for tree in index.worth_keeping(clock) {
            let Some(files) = self.files(&tree) else {
                continue;
            };
            let new: HashSet<String> = files
                .entries
                .into_iter()
                .map(|(_, id, _)| id)
                .filter(|id| !needed.contains(id))
                .collect();
            let size: u64 = new
                .iter()
                .filter_map(|id| contents.get(id))
                .map(|(_, size)| size)
                .sum();
            // The first is the most needed. It stays whatever its size, and takes no room
            // from the others.
            if !kept.is_empty() {
                if bytes + size > max_bytes {
                    continue;
                }
                bytes += size;
            }
            needed.extend(new);
            kept.insert(tree);
        }
        index.keep_only(&kept);
        self.save(index)?;

        for (id, (path, _)) in contents {
            if !needed.contains(&id) {
                let _ = swap::remove_file(&path);
            }
        }
        for file in entries(&self.dir.join("states")) {
            let name = file.file_name().to_string_lossy().into_owned();
            let named = name
                .strip_suffix(".json")
                .is_some_and(|tree| kept.contains(tree));
            if !named {
                let _ = swap::remove_file(&file.path());
            }
        }
        // What a process that was stopped halfway left behind.
        for entry in entries(&self.dir) {
            let name = entry.file_name().to_string_lossy().into_owned();
            let own = ["index.json", "lock", "states", "objects"].contains(&name.as_str());
            if own || age_days(&entry.path()).is_none_or(|days| days < KEEP_DAYS as u64) {
                continue;
            }
            let path = entry.path();
            let _ = if path.is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                swap::remove_file(&path)
            };
        }
        Ok(())
    }
}

fn entries(dir: &Path) -> impl Iterator<Item = std::fs::DirEntry> {
    std::fs::read_dir(dir).into_iter().flatten().flatten()
}

fn read_index(path: &Path) -> Option<Index> {
    let index: Index = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    (index.version == INDEX_VERSION).then_some(index)
}

/// What is known of every checkout below `dir`.
pub fn indexes(dir: &Path) -> Vec<Index> {
    entries(dir)
        .filter_map(|entry| read_index(&entry.path().join("index.json")))
        .collect()
}

fn age_days(path: &Path) -> Option<u64> {
    let changed = std::fs::metadata(path).ok()?.modified().ok()?;
    let age = SystemTime::now().duration_since(changed).ok()?;
    Some(age.as_secs() / DAY)
}

/// Delete the states below `dir` that nobody can use any more: of checkouts that are gone, and
/// of those where nothing was kept for so long that every state is too old. A folder without
/// an index of ours is not ours to delete.
pub fn forget_old_checkouts(dir: &Path) {
    for entry in entries(dir) {
        let path = entry.path().join("index.json");
        let (Some(index), Some(days)) = (read_index(&path), age_days(&path)) else {
            continue;
        };
        let gone = days >= FORGET_DAYS && !Path::new(&index.root).exists();
        if gone || days > KEEP_DAYS as u64 {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}
