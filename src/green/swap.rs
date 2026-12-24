//! Putting prepared files in the place of the ones in the checkout, all of them or none.
//!
//! The new files are complete, in a staging folder, before anything here starts. Each file
//! that goes is moved aside first; when any step fails, what was placed is taken out again
//! and what was moved aside goes back.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// What tells whether a file was written to: its size and when it last changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    size: u64,
    changed: Option<SystemTime>,
}

impl Stamp {
    /// Of the file or link at `path`; `None` when nothing is there.
    pub fn of(path: &Path) -> Option<Self> {
        std::fs::symlink_metadata(path)
            .ok()
            .map(|meta| (&meta).into())
    }
}

impl From<&std::fs::Metadata> for Stamp {
    fn from(meta: &std::fs::Metadata) -> Self {
        Self {
            size: meta.len(),
            changed: meta.modified().ok(),
        }
    }
}

/// What to do to the checkout. Paths are relative to its root, with `/`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Moves {
    /// Files to take out.
    pub remove: Vec<String>,
    /// Files to put in place, each complete below the staging folder.
    pub write: Vec<String>,
    /// The files that are there now, as they were when a copy of them was made. A file that
    /// is not here, or was written to since, stops the swap.
    pub known: HashMap<String, Stamp>,
}

/// Why a swap did not happen.
#[derive(Debug, PartialEq, Eq)]
pub struct Failure {
    pub reason: String,
    /// Files that could not be put back where they were, and where each is now.
    pub stranded: Vec<(String, PathBuf)>,
}

/// Where the swap happens.
#[derive(Debug, Clone, Copy)]
pub struct Place<'a> {
    pub root: &'a Path,
    /// A folder that is never removed: somebody works in it.
    pub stay: &'a Path,
}

/// A swap that was made, with what it takes to take it back.
#[derive(Debug, Default)]
pub struct Swapped {
    /// The files that were put in place, as they were then.
    placed: HashMap<String, Stamp>,
    /// The files that were moved out, and where each is now.
    moved: HashMap<String, PathBuf>,
}

/// Swap the files. `aside` is an empty folder that takes the files moved out.
pub fn swap(
    place: Place<'_>,
    staged: &Path,
    aside: &Path,
    moves: &Moves,
) -> Result<Swapped, Failure> {
    let mut swapped = Swapped::default();
    let Err(reason) = swapped.forward(place, staged, aside, moves) else {
        return Ok(swapped);
    };
    let stranded = swapped.take_all_back(place);
    for path in &moves.write {
        // One that was made for a file that never came.
        remove_empty_folders(place, path);
    }
    Err(Failure { reason, stranded })
}

impl Swapped {
    fn forward(
        &mut self,
        place: Place<'_>,
        staged: &Path,
        aside: &Path,
        moves: &Moves,
    ) -> Result<(), String> {
        let root = place.root;
        let failed = |path: &str, error: std::io::Error| format!("{path}: {error}");
        for path in moves.remove.iter().chain(&moves.write) {
            let from = root.join(path);
            match std::fs::symlink_metadata(&from) {
                Err(error) if gone(&error) => continue,
                Err(error) => return Err(failed(path, error)),
                // A folder is never moved out: the files in it are, one by one.
                Ok(meta) if meta.is_dir() => continue,
                Ok(meta) if moves.known.get(path) == Some(&Stamp::from(&meta)) => {}
                Ok(_) => return Err(format!("{path} was written to just now")),
            }
            if !inside(root, path) {
                return Err(format!("{path} is reached through a link"));
            }
            let kept = aside.join(self.moved.len().to_string());
            move_file(&from, &kept).map_err(|error| failed(path, error))?;
            self.moved.insert(path.clone(), kept);
        }
        for path in &moves.remove {
            remove_empty_folders(place, path);
        }
        for path in &moves.write {
            let to = root.join(path);
            if let Some(folder) = to.parent() {
                std::fs::create_dir_all(folder).map_err(|error| failed(path, error))?;
            }
            if !inside(root, path) {
                return Err(format!("{path} is reached through a link"));
            }
            // A folder in the way that holds no file holds nothing to lose; any other stays.
            if std::fs::symlink_metadata(&to).is_ok_and(|meta| meta.is_dir()) {
                if place.stay.starts_with(&to) {
                    return Err(format!("{path} is a folder now, and this runs in it"));
                }
                remove_hollow_folder(&to).map_err(|error| failed(path, error))?;
            }
            if std::fs::symlink_metadata(&to).is_ok() {
                return Err(format!("{path} was written to just now"));
            }
            move_file(&staged.join(path), &to).map_err(|error| failed(path, error))?;
            if let Some(stamp) = Stamp::of(&to) {
                self.placed.insert(path.clone(), stamp);
            }
        }
        Ok(())
    }

    /// Take out the file that was put at `path`, unless somebody wrote to it since. Whether
    /// the place is free of it.
    fn take_out(&mut self, place: Place<'_>, path: &str) -> bool {
        let Some(stamp) = self.placed.get(path) else {
            return true;
        };
        let full = place.root.join(path);
        let same = inside(place.root, path) && Stamp::of(&full) == Some(*stamp);
        if !same || remove_file(&full).is_err() {
            return false;
        }
        self.placed.remove(path);
        remove_empty_folders(place, path);
        true
    }

    /// Move the file that was at `path` back there, when the place is free. Whether nothing is
    /// left to give back.
    fn give_back(&mut self, place: Place<'_>, path: &str) -> bool {
        let Some(kept) = self.moved.get(path) else {
            return true;
        };
        let to = place.root.join(path);
        let made = to.parent().map_or(Ok(()), std::fs::create_dir_all);
        let given = made.is_ok()
            && inside(place.root, path)
            && std::fs::symlink_metadata(&to).is_err_and(|error| gone(&error))
            && move_file(kept, &to).is_ok();
        if given {
            self.moved.remove(path);
        }
        given
    }

    /// Take back what was done to one path. Whether it is as it was before.
    pub fn take_back(&mut self, place: Place<'_>, path: &str) -> bool {
        self.take_out(place, path) && self.give_back(place, path)
    }

    /// Take back everything. Says which files could not return, and where each is.
    pub fn take_all_back(mut self, place: Place<'_>) -> Vec<(String, PathBuf)> {
        // All that was put in place goes first: a file may be where a folder has to be again.
        let placed: Vec<String> = self.placed.keys().cloned().collect();
        for path in placed {
            self.take_out(place, &path);
        }
        let moved: Vec<String> = self.moved.keys().cloned().collect();
        for path in moved {
            self.give_back(place, &path);
        }
        let mut stranded: Vec<(String, PathBuf)> = self.moved.into_iter().collect();
        stranded.sort();
        stranded
    }
}

/// Whether `path` is reached from `root` through real folders only.
pub fn inside(root: &Path, path: &str) -> bool {
    let mut at = root.to_path_buf();
    let mut parts: Vec<&str> = path.split('/').collect();
    parts.pop();
    for part in parts {
        if part.is_empty() || part == "." || part == ".." {
            return false;
        }
        at.push(part);
        if !std::fs::symlink_metadata(&at).is_ok_and(|meta| meta.is_dir()) {
            return false;
        }
    }
    true
}

/// Nothing is there: no such name, or a file where a folder of it would be.
pub fn gone(error: &std::io::Error) -> bool {
    matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

/// Take out the folders `path` leaves empty, up to the root, as git does.
fn remove_empty_folders(place: Place<'_>, path: &str) {
    let mut at = place.root.join(path);
    while at.pop() && at != place.root && at.starts_with(place.root) {
        // Only an empty folder can be removed this way.
        if place.stay.starts_with(&at) || std::fs::remove_dir(&at).is_err() {
            break;
        }
    }
}

/// Remove a folder that holds nothing but folders. One with a file in it stays.
fn remove_hollow_folder(folder: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            remove_hollow_folder(&entry.path())?;
        }
    }
    std::fs::remove_dir(folder)
}

/// Move a file or a link, also to another file system.
fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    match std::fs::rename(from, to) {
        Err(error) if error.kind() == ErrorKind::CrossesDevices => {}
        done => return done,
    }
    if std::fs::symlink_metadata(from)?.file_type().is_symlink() {
        copy_link(from, to)?;
    } else if let Err(error) = std::fs::copy(from, to) {
        let _ = remove_file(to);
        return Err(error);
    }
    remove_file(from)
}

#[cfg(unix)]
fn copy_link(from: &Path, to: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(std::fs::read_link(from)?, to)
}

#[cfg(windows)]
fn copy_link(from: &Path, to: &Path) -> std::io::Result<()> {
    let target = std::fs::read_link(from)?;
    if std::fs::metadata(from).is_ok_and(|meta| meta.is_dir()) {
        std::os::windows::fs::symlink_dir(target, to)
    } else {
        std::os::windows::fs::symlink_file(target, to)
    }
}

/// Delete a file, a read-only one too.
pub fn remove_file(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() == ErrorKind::PermissionDenied && cfg!(windows) => {
            let mut permissions = std::fs::metadata(path)?.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            // Windows only, on a file that goes away
            permissions.set_readonly(false);
            std::fs::set_permissions(path, permissions)?;
            std::fs::remove_file(path)
        }
        done => done,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Scene {
        _dir: tempfile::TempDir,
        root: PathBuf,
        staged: PathBuf,
        aside: PathBuf,
    }

    fn scene(files: &[(&str, &str)], staged: &[(&str, &str)]) -> Scene {
        let dir = tempfile::tempdir().unwrap();
        let scene = Scene {
            root: dir.path().join("root"),
            staged: dir.path().join("staged"),
            aside: dir.path().join("aside"),
            _dir: dir,
        };
        for folder in [&scene.root, &scene.staged, &scene.aside] {
            fs::create_dir(folder).unwrap();
        }
        for (below, list) in [(&scene.root, files), (&scene.staged, staged)] {
            for (path, text) in list {
                let full = below.join(path);
                fs::create_dir_all(full.parent().unwrap()).unwrap();
                fs::write(full, text).unwrap();
            }
        }
        scene
    }

    impl Scene {
        fn place(&self) -> Place<'_> {
            Place {
                root: &self.root,
                stay: &self.root,
            }
        }
        /// The moves, with every file as it is now.
        fn moves(&self, remove: &[&str], write: &[&str]) -> Moves {
            let own = |list: &[&str]| list.iter().map(|path| path.to_string()).collect();
            Moves {
                remove: own(remove),
                write: own(write),
                known: remove
                    .iter()
                    .chain(write)
                    .filter_map(|path| Some((path.to_string(), Stamp::of(&self.root.join(path))?)))
                    .collect(),
            }
        }
        fn swap(&self, moves: &Moves) -> Result<Swapped, Failure> {
            swap(self.place(), &self.staged, &self.aside, moves)
        }
        fn text(&self, path: &str) -> String {
            fs::read_to_string(self.root.join(path)).unwrap()
        }
    }

    #[test]
    fn files_are_replaced_added_and_taken_out_with_their_empty_folders() {
        let scene = scene(
            &[
                ("a.txt", "new"),
                ("extra/deep/b.txt", "extra"),
                ("kept/c.txt", "c"),
            ],
            &[("a.txt", "old"), ("back/again/d.txt", "d")],
        );
        scene
            .swap(&scene.moves(&["extra/deep/b.txt"], &["a.txt", "back/again/d.txt"]))
            .unwrap();
        assert_eq!(scene.text("a.txt"), "old");
        assert_eq!(scene.text("back/again/d.txt"), "d");
        assert_eq!(scene.text("kept/c.txt"), "c");
        assert!(!scene.root.join("extra").exists());
    }

    #[test]
    fn one_path_can_be_taken_back_when_its_place_is_free() {
        let scene = scene(
            &[("deep/er/a.txt", "a"), ("b", "b"), ("c.txt", "mine")],
            &[("b/now/a/folder.txt", "f"), ("c.txt", "old")],
        );
        let mut swapped = scene
            .swap(&scene.moves(&["deep/er/a.txt", "b"], &["b/now/a/folder.txt", "c.txt"]))
            .unwrap();
        assert!(!scene.root.join("deep").exists());
        // A folder is where "b" was.
        let back =
            ["deep/er/a.txt", "b", "c.txt"].map(|path| swapped.take_back(scene.place(), path));
        assert_eq!(back, [true, false, true]);
        assert_eq!(scene.text("deep/er/a.txt"), "a");
        assert_eq!(scene.text("b/now/a/folder.txt"), "f");
        assert_eq!(scene.text("c.txt"), "mine");
    }

    #[test]
    fn a_whole_swap_can_be_taken_back() {
        let scene = scene(
            &[("deep/er/a.txt", "a"), ("b", "b"), ("c.txt", "mine")],
            &[
                ("b/now/a/folder.txt", "f"),
                ("c.txt", "old"),
                ("d.txt", "d"),
            ],
        );
        let moves = scene.moves(
            &["deep/er/a.txt", "b"],
            &["b/now/a/folder.txt", "c.txt", "d.txt"],
        );
        let stranded = scene.swap(&moves).unwrap().take_all_back(scene.place());
        assert_eq!(stranded, []);
        assert_eq!(scene.text("deep/er/a.txt"), "a");
        assert_eq!(scene.text("b"), "b");
        assert_eq!(scene.text("c.txt"), "mine");
        assert!(!scene.root.join("d.txt").exists());
    }

    #[test]
    fn what_somebody_wrote_meanwhile_is_not_taken_back() {
        let scene = scene(
            &[("a.txt", "mine a"), ("b.txt", "mine b")],
            &[("a.txt", "old a"), ("b.txt", "old b")],
        );
        let moves = scene.moves(&[], &["a.txt", "b.txt"]);
        let swapped = scene.swap(&moves).unwrap();
        fs::write(scene.root.join("a.txt"), "written after it").unwrap();
        let stranded = swapped.take_all_back(scene.place());
        assert_eq!(scene.text("a.txt"), "written after it");
        assert_eq!(scene.text("b.txt"), "mine b");
        // Its earlier content is not lost either.
        assert_eq!(stranded.len(), 1);
        assert_eq!(stranded[0].0, "a.txt");
        assert_eq!(fs::read_to_string(&stranded[0].1).unwrap(), "mine a");
    }

    #[test]
    fn a_folder_somebody_works_in_is_not_removed() {
        let scene = scene(&[("work/here/b.txt", "b")], &[]);
        let stay = scene.root.join("work/here");
        let place = Place {
            root: &scene.root,
            stay: &stay,
        };
        let moves = scene.moves(&["work/here/b.txt"], &[]);
        swap(place, &scene.staged, &scene.aside, &moves).unwrap();
        assert!(stay.is_dir());
        assert!(!stay.join("b.txt").exists());
    }

    #[test]
    fn a_file_and_a_folder_of_one_name_change_places() {
        let scene = scene(
            &[("was-folder/x.txt", "x"), ("was-file", "f")],
            &[("was-folder", "now a file"), ("was-file/y.txt", "y")],
        );
        scene
            .swap(&scene.moves(
                &["was-folder/x.txt", "was-file"],
                &["was-folder", "was-file/y.txt"],
            ))
            .unwrap();
        assert_eq!(scene.text("was-folder"), "now a file");
        assert_eq!(scene.text("was-file/y.txt"), "y");
    }

    #[test]
    fn a_folder_of_empty_folders_makes_way_unless_somebody_is_in_it() {
        let scene = scene(&[], &[("thing", "a file")]);
        let deep = scene.root.join("thing/with/nothing");
        fs::create_dir_all(&deep).unwrap();
        fs::create_dir_all(scene.root.join("thing/at/all")).unwrap();
        let moves = scene.moves(&[], &["thing"]);
        let place = Place {
            root: &scene.root,
            stay: &deep,
        };
        let failure = swap(place, &scene.staged, &scene.aside, &moves).unwrap_err();
        assert_eq!(failure.reason, "thing is a folder now, and this runs in it");
        assert!(deep.is_dir());
        scene.swap(&moves).unwrap();
        assert_eq!(scene.text("thing"), "a file");
    }

    #[test]
    fn when_one_file_cannot_be_placed_everything_is_as_it_was() {
        // The second file is missing from the staging folder, so placing it fails.
        let scene = scene(
            &[
                ("a.txt", "mine a"),
                ("b.txt", "mine b"),
                ("gone/c.txt", "c"),
            ],
            &[("a.txt", "old a"), ("new/folder/d.txt", "d")],
        );
        let failure = scene
            .swap(&scene.moves(&["gone/c.txt"], &["a.txt", "new/folder/d.txt", "b.txt"]))
            .unwrap_err();
        assert!(failure.reason.starts_with("b.txt: "), "{failure:?}");
        assert_eq!(failure.stranded, []);
        assert_eq!(scene.text("a.txt"), "mine a");
        assert_eq!(scene.text("b.txt"), "mine b");
        assert_eq!(scene.text("gone/c.txt"), "c");
        assert!(!scene.root.join("new").exists());
    }

    #[test]
    fn a_file_written_to_since_it_was_copied_stops_everything() {
        let scene = scene(
            &[("a.txt", "mine a"), ("b.txt", "mine b")],
            &[("a.txt", "old a"), ("b.txt", "old b"), ("c.txt", "old c")],
        );
        let edited = scene.moves(&[], &["a.txt", "b.txt"]);
        fs::write(scene.root.join("b.txt"), "mine b, and more").unwrap();
        let created = scene.moves(&[], &["a.txt", "b.txt", "c.txt"]);
        fs::write(scene.root.join("c.txt"), "mine c").unwrap();
        for (moves, path) in [(edited, "b.txt"), (created, "c.txt")] {
            let failure = scene.swap(&moves).unwrap_err();
            assert_eq!(failure.reason, format!("{path} was written to just now"));
            assert_eq!(failure.stranded, []);
            assert_eq!(scene.text("a.txt"), "mine a");
            assert_eq!(scene.text("b.txt"), "mine b, and more");
            assert_eq!(scene.text("c.txt"), "mine c");
        }
    }

    #[test]
    fn a_folder_that_still_holds_something_is_never_replaced() {
        let scene = scene(
            &[("thing/tracked.txt", "t"), ("thing/not-mine.txt", "n")],
            &[("thing", "a file")],
        );
        let failure = scene
            .swap(&scene.moves(&["thing/tracked.txt"], &["thing"]))
            .unwrap_err();
        assert!(failure.reason.starts_with("thing: "), "{failure:?}");
        assert_eq!(scene.text("thing/tracked.txt"), "t");
        assert_eq!(scene.text("thing/not-mine.txt"), "n");
    }

    #[cfg(unix)]
    #[test]
    fn nothing_is_written_or_taken_through_a_link() {
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("a.txt"), "outside").unwrap();
        let scene = scene(&[], &[("link/a.txt", "old"), ("link/new.txt", "old")]);
        std::os::unix::fs::symlink(outside.path(), scene.root.join("link")).unwrap();
        for moves in [
            scene.moves(&["link/a.txt"], &[]),
            scene.moves(&[], &["link/a.txt"]),
            scene.moves(&[], &["link/new.txt"]),
        ] {
            let failure = scene.swap(&moves).unwrap_err();
            assert!(failure.reason.contains("through a link"), "{failure:?}");
        }
        assert_eq!(
            fs::read_to_string(outside.path().join("a.txt")).unwrap(),
            "outside"
        );
        assert!(!outside.path().join("new.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_is_itself_replaced_makes_way_for_a_folder() {
        let outside = tempfile::tempdir().unwrap();
        let scene = scene(&[], &[("link/a.txt", "old")]);
        std::os::unix::fs::symlink(outside.path(), scene.root.join("link")).unwrap();
        scene
            .swap(&scene.moves(&["link"], &["link/a.txt"]))
            .unwrap();
        assert_eq!(scene.text("link/a.txt"), "old");
        assert!(fs::read_dir(outside.path()).unwrap().next().is_none());
    }

    #[test]
    fn a_path_that_leaves_the_checkout_is_not_inside() {
        let scene = scene(&[("a/b.txt", "b")], &[]);
        assert!(inside(&scene.root, "a/b.txt"));
        assert!(inside(&scene.root, "top.txt"));
        assert!(!inside(&scene.root, "../outside/b.txt"));
        assert!(!inside(&scene.root, "a/../../b.txt"));
        assert!(!inside(&scene.root, "missing/b.txt"));
    }
}
