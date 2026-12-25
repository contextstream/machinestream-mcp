//! The scripts of `package.json`, and whose script a command means.
//!
//! `npm run lint` runs a script of the nearest package. In a repository of many packages the
//! command may name another one (`-w web`, `--filter web`, `yarn workspace web`), or all of
//! them (`-r`, `--workspaces`), and the scripts are read from there. Where it cannot be told
//! which are meant, all of them are.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::line::is_assignment;
use crate::own_programs;

/// How many packages of a repository are read at most. In a larger one, what a script does is
/// not known.
const MOST_PACKAGES: usize = 400;

/// How deep a `**` is followed.
const DEEPEST: usize = 4;

/// Folders with packages in them that are not the repository's.
const NOT_LOOKED_IN: &[&str] = &["node_modules", ".git", "dist", "build", "target"];

/// A package with its scripts.
#[derive(Debug, Clone)]
pub struct Package {
    pub folder: PathBuf,
    pub name: String,
    pub scripts: Map<String, Value>,
}

impl Package {
    /// The one in `folder`, when there is one.
    fn at(folder: &Path) -> Option<Self> {
        let text = std::fs::read(folder.join("package.json")).ok()?;
        let package: Value = serde_json::from_slice(&text).ok()?;
        Some(Self {
            folder: folder.to_path_buf(),
            name: package["name"].as_str().unwrap_or_default().to_string(),
            scripts: package["scripts"].as_object().cloned().unwrap_or_default(),
        })
    }

    /// What a script of it runs.
    pub fn script(&self, name: &str) -> Option<&str> {
        self.scripts.get(name)?.as_str()
    }
}

/// Whose script a command means.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Whose<'a> {
    /// The nearest package's.
    Nearest,
    /// That of the package at the top of the repository.
    Top,
    /// Those of the packages with one of these names, or in one of these folders.
    Of(Vec<&'a str>),
    /// Everybody's.
    All,
}

/// A script a package manager is asked to run.
#[derive(Debug)]
pub struct Script<'a> {
    pub name: &'a str,
    /// What it is given.
    pub more: Vec<&'a str>,
    /// The folder the line names for it.
    folder: Option<&'a str>,
    whose: Whose<'a>,
}

impl<'a> Script<'a> {
    pub fn read(words: &[&'a str]) -> Option<Self> {
        let mut rest = words.iter().copied().skip_while(|word| is_assignment(word));
        let mut manager = rest.next()?;
        if manager == "timeout" {
            rest.next();
            manager = rest.next()?;
        }
        if manager == "corepack" {
            manager = rest.next()?;
        }
        if !matches!(manager, "npm" | "pnpm" | "yarn" | "bun") {
            return None;
        }
        let mut script = Self {
            name: "",
            more: Vec::new(),
            folder: None,
            whose: Whose::Nearest,
        };
        while let Some(word) = rest.next() {
            let (option, value) = word
                .split_once('=')
                .map_or((word, None), |(option, value)| (option, Some(value)));
            // npm takes its own options after the script's name too, up to a `--`.
            let its_own = script.name.is_empty() || manager == "npm";
            match option {
                "-C" | "--dir" | "--prefix" | "--cwd" if its_own => {
                    script.folder = value.or_else(|| rest.next());
                }
                "-r" | "--recursive" | "-ws" | "--workspaces" if its_own => {
                    script.whose = Whose::All;
                }
                "-w" | "--workspace-root" if its_own && manager != "npm" => {
                    script.whose = Whose::Top;
                }
                "-F" | "--filter" | "-w" | "--workspace" if its_own => {
                    script.names(value.or_else(|| rest.next())?);
                }
                "workspace" if script.name.is_empty() => script.names(rest.next()?),
                "--" if manager == "npm" => {
                    script.more.extend(rest);
                    break;
                }
                _ if !script.name.is_empty() => script.more.push(word),
                "run" | "run-script" => {}
                "exec" | "x" | "dlx" => return None,
                _ if option.starts_with('-') => {}
                _ => script.name = if word == "t" { "test" } else { word },
            }
        }
        (!script.name.is_empty()).then_some(script)
    }

    /// A package is named, besides those that were already.
    fn names(&mut self, package: &'a str) {
        let package = package.trim_matches(['\'', '"']);
        match &mut self.whose {
            Whose::Of(packages) => packages.push(package),
            Whose::All => {}
            whose => *whose = Whose::Of(vec![package]),
        }
    }

    /// Whether nothing can be read of what it runs, called in `folder`.
    pub fn is_unknown(&self, folder: Option<&Path>) -> bool {
        let packages = self.packages(folder);
        packages
            .iter()
            .all(|one| !one.scripts.contains_key(self.name))
    }

    /// The packages whose script is meant, called in `folder`. None, when that cannot be read.
    pub fn packages(&self, folder: Option<&Path>) -> Vec<Package> {
        let Some(folder) = folder else {
            return Vec::new();
        };
        let folder = self
            .folder
            .map_or_else(|| folder.to_path_buf(), |to| folder.join(to));
        let nearest = || folder.ancestors().find_map(Package::at);
        match &self.whose {
            Whose::Nearest => nearest().into_iter().collect(),
            Whose::Top => top_of(&folder)
                .as_deref()
                .and_then(Package::at)
                .into_iter()
                .collect(),
            Whose::All => all_around(&folder),
            Whose::Of(named) => {
                let all = all_around(&folder);
                // `web...` takes in what it depends on, `!web` leaves one out: these are more
                // than is read here.
                if named
                    .iter()
                    .any(|one| one.contains("...") || one.starts_with('!'))
                {
                    return all;
                }
                all.into_iter()
                    .filter(|one| named.iter().any(|name| is_named(one, name, &folder)))
                    .collect()
            }
        }
    }
}

/// Whether `package` goes by `name` for a command typed in `folder`: its name, with or without
/// its scope, its folder, or a pattern for either.
fn is_named(package: &Package, name: &str, folder: &Path) -> bool {
    let own = package.name.as_str();
    let without_scope = own.rsplit('/').next().unwrap_or(own);
    if name == own || (!name.is_empty() && name == without_scope) {
        return true;
    }
    if let Some((start, end)) = name.split_once('*') {
        return own.starts_with(start)
            && own.ends_with(end)
            && own.len() >= start.len() + end.len();
    }
    let path = name.trim_matches(['{', '}']).trim_end_matches('/');
    let path = path.strip_prefix("./").unwrap_or(path);
    let tops = [Some(folder.to_path_buf()), top_of(folder)];
    // npm takes a folder with several of them, too.
    !path.is_empty()
        && tops
            .into_iter()
            .flatten()
            .any(|top| package.folder.starts_with(top.join(path)))
}

/// The folder at the top of a repository of many packages, from one inside it.
fn top_of(folder: &Path) -> Option<PathBuf> {
    let checkout = own_programs::checkout_of(folder).unwrap_or(folder);
    folder
        .ancestors()
        .take_while(|one| one.starts_with(checkout))
        .find(|one| patterns_in(one).is_some())
        .map(Path::to_path_buf)
}

/// Where the packages of a repository are, by the words of the file in its top folder that says
/// so. `None`: this is not such a folder.
fn patterns_in(folder: &Path) -> Option<Vec<String>> {
    let listed = |value: &Value| -> Option<Vec<String>> {
        let list = value.as_array().or_else(|| value["packages"].as_array())?;
        let words = list.iter().filter_map(Value::as_str);
        Some(words.map(str::to_string).collect())
    };
    if let Ok(text) = std::fs::read_to_string(folder.join("pnpm-workspace.yaml")) {
        return Some(yaml_list(&text, "packages:"));
    }
    let text = std::fs::read(folder.join("package.json")).ok()?;
    let package: Value = serde_json::from_slice(&text).ok()?;
    listed(package.get("workspaces")?)
}

/// The words of the list under `key` in a YAML file of the plain kind these are.
fn yaml_list(text: &str, key: &str) -> Vec<String> {
    let mut lines = text.lines().skip_while(|line| line.trim_end() != key);
    lines.next();
    lines
        .map(|line| line.split(" #").next().unwrap_or("").trim())
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map_while(|line| line.strip_prefix('-'))
        .map(|word| word.trim().trim_matches(['\'', '"']).to_string())
        .collect()
}

/// Every package of the repository around `folder`, the one at its top too. None, when there
/// are too many to read.
pub fn all_around(folder: &Path) -> Vec<Package> {
    let Some(top) = top_of(folder) else {
        return Vec::new();
    };
    let mut folders = vec![top.clone()];
    let patterns = patterns_in(&top).unwrap_or_default();
    // A `!` in front leaves some out. Reading them too is a guess in the safe direction.
    for pattern in patterns.iter().filter(|one| !one.starts_with('!')) {
        let mut found = vec![top.clone()];
        for part in pattern.split('/').filter(|part| !matches!(*part, "" | ".")) {
            found = match part {
                "**" => with_all_inside(found),
                part => found.iter().flat_map(|one| inside(one, part)).collect(),
            };
            if found.len() > MOST_PACKAGES * 8 {
                return Vec::new();
            }
        }
        folders.extend(found);
    }
    folders.sort();
    folders.dedup();
    let packages: Vec<Package> = folders.iter().filter_map(|one| Package::at(one)).collect();
    if packages.len() > MOST_PACKAGES {
        return Vec::new();
    }
    packages
}

/// The folders in `folder` whose name goes by one part of a pattern.
fn inside(folder: &Path, part: &str) -> Vec<PathBuf> {
    let Some((start, end)) = part.split_once('*') else {
        return Some(folder.join(part))
            .filter(|one| one.is_dir())
            .into_iter()
            .collect();
    };
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    entries
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            !NOT_LOOKED_IN.contains(&&*name)
                && name.starts_with(start)
                && name.ends_with(end)
                && name.len() >= start.len() + end.len()
        })
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect()
}

/// `folders` with everything in them, as deep as that is followed.
fn with_all_inside(folders: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut all = folders.clone();
    let mut last = folders;
    for _ in 0..DEEPEST {
        last = last.iter().flat_map(|one| inside(one, "*")).collect();
        all.extend(last.iter().cloned());
        if all.len() > MOST_PACKAGES * 8 {
            break;
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A repository of four packages, and the way it says where they are.
    fn repository(top: &str, pnpm: Option<&str>) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let write = |file: &str, text: &str| {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        write("package.json", top);
        if let Some(pnpm) = pnpm {
            write("pnpm-workspace.yaml", pnpm);
        }
        for (folder, name) in [
            ("packages/web", "@mono/web"),
            ("packages/api", "api"),
            ("apps/group/admin", "admin"),
            ("packages/web/node_modules/other", "other"),
            ("examples/one", "example"),
        ] {
            write(
                &format!("{folder}/package.json"),
                &format!(r#"{{"name": "{name}", "scripts": {{"lint": "lint {name}"}}}}"#),
            );
        }
        dir
    }

    /// The names of the packages whose script a command means, typed in this folder.
    fn meant(dir: &tempfile::TempDir, inside: &str, command: &str) -> Vec<String> {
        let words: Vec<&str> = command.split(' ').collect();
        let script = Script::read(&words).unwrap();
        assert_eq!(script.name, "lint", "{command}");
        let packages = script.packages(Some(&dir.path().join(inside)));
        let mut names: Vec<String> = packages.into_iter().map(|one| one.name).collect();
        names.sort();
        names
    }

    const NPM: &str = r#"{"name": "top", "workspaces": ["packages/*", "apps/**", "!apps/x"]}"#;

    #[test]
    fn a_command_means_the_package_it_names() {
        let npm = repository(NPM, None);
        let yaml = "# where they are\npackages:\n  - 'packages/*'\n  - \"apps/**\"   # deeper\n\ncatalog:\n  x: 1\n";
        let pnpm = repository(r#"{"name": "top"}"#, Some(yaml));
        let everybody = ["@mono/web", "admin", "api", "top"];
        for (command, names) in [
            ("npm run lint", &["top"][..]),
            ("npm run lint -w @mono/web", &["@mono/web"]),
            ("npm run lint --workspace=api", &["api"]),
            ("npm run lint -w api -w packages/web", &["@mono/web", "api"]),
            ("npm run lint -w ./packages", &["@mono/web", "api"]),
            ("npm run lint --workspaces", &everybody),
            ("npm --prefix packages/web run lint", &["@mono/web"]),
            ("pnpm --filter @mono/web lint", &["@mono/web"]),
            ("pnpm --filter web lint", &["@mono/web"]),
            ("pnpm --filter=@mono/* run lint", &["@mono/web"]),
            ("pnpm -F './apps/group/admin' lint", &["admin"]),
            ("pnpm --filter {packages} lint", &["@mono/web", "api"]),
            ("pnpm --filter web... lint", &everybody),
            ("pnpm --filter !web lint", &everybody),
            ("pnpm -r lint", &everybody),
            ("pnpm -w lint", &["top"]),
            ("yarn workspace api lint", &["api"]),
            ("yarn workspace api run lint", &["api"]),
            ("npm run lint -w missing", &[]),
        ] {
            for dir in [&npm, &pnpm] {
                assert_eq!(meant(dir, "", command), names, "{command}");
            }
        }
        // From inside, the nearest one, or one of the same repository.
        assert_eq!(
            meant(&npm, "packages/web/src", "npm run lint"),
            ["@mono/web"]
        );
        assert_eq!(meant(&npm, "packages/web", "pnpm -w lint"), ["top"]);
        assert_eq!(meant(&npm, "packages/web", "npm run lint -w api"), ["api"]);
    }

    #[test]
    fn a_repository_of_one_package_has_no_others() {
        let dir = repository(r#"{"name": "top"}"#, None);
        assert_eq!(meant(&dir, "", "npm run lint"), ["top"]);
        assert_eq!(meant(&dir, "", "npm run lint -w api"), [""; 0]);
        assert_eq!(meant(&dir, "", "pnpm -r lint"), [""; 0]);
    }

    #[test]
    fn a_very_large_repository_is_not_read() {
        let dir = repository(NPM, None);
        for number in 0..=MOST_PACKAGES {
            let folder = dir.path().join(format!("packages/p{number}"));
            std::fs::create_dir(&folder).unwrap();
            std::fs::write(folder.join("package.json"), "{}").unwrap();
        }
        assert_eq!(meant(&dir, "", "pnpm -r lint"), [""; 0]);
    }
}
