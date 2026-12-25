//! What a check of a commit runs on, in real git checkouts in temporary folders.

use super::*;
use crate::green::tests::{set_executable, Project};

impl Project {
    fn id(&self, name: &str) -> String {
        self.git(&["rev-parse", name]).trim().to_string()
    }

    /// The snapshot of a check on `name`, with `with` on it.
    async fn placed(&self, name: &str, with: &[&str]) -> Result<CheckoutSnapshot, String> {
        let mut snapshot = CheckoutSnapshot::capture(&self.root).await.unwrap();
        let with: Vec<String> = with.iter().map(|path| path.to_string()).collect();
        let at = At::named(&self.root, None, name, &with).await?;
        place(&mut snapshot, &at, None).await?;
        Ok(snapshot)
    }

    /// The tree of `name` with files put on it, as git itself makes it.
    fn tree_with(&self, name: &str, files: &[&str]) -> String {
        let index = self.root.with_file_name("other-index");
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(&self.root)
                .env("GIT_INDEX_FILE", &index)
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "git {args:?}: {said}");
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        };
        git(&["read-tree", name]);
        let mut add = vec!["add", "--force", "--"];
        add.extend(files);
        git(&add);
        git(&["write-tree"])
    }
}

fn paths(snapshot: &CheckoutSnapshot) -> Vec<&str> {
    let mut paths: Vec<&str> = snapshot.overlay.iter().map(|e| e.path.as_str()).collect();
    paths.sort_unstable();
    paths
}

/// Two commits, and a checkout that is like neither of them.
fn project() -> Project {
    let project = Project::new();
    project.write("src/new.rs", "new\n");
    project.write("tests/tax.rs", "first\n");
    project.commit("second");
    project.write("src/lib.rs", "changed\n");
    project.write("tests/tax.rs", "second\n");
    project.write("tests/deep/more.rs", "more\n");
    project.write("check.sh", "#!/bin/sh\n");
    set_executable(&project.root.join("check.sh"), true);
    project.write("mine.local", "ignored\n");
    project.write(".env", "TOKEN=abcdefghijklmnop\n");
    std::fs::remove_file(project.root.join("src/old.rs")).unwrap();
    project
}

#[tokio::test]
async fn a_commit_is_checked_as_it_is() {
    let project = project();
    for name in ["HEAD", "HEAD~1", "main"] {
        let snapshot = project.placed(name, &[]).await.unwrap();
        let tree = project.id(&format!("{name}^{{tree}}"));
        assert_eq!((&snapshot.base_tree, &snapshot.target_tree), (&tree, &tree));
        assert_eq!((snapshot.overlay.len(), snapshot.deletes.len()), (0, 0));
        assert!(snapshot.withheld.is_empty());
    }
}

#[tokio::test]
async fn files_of_the_checkout_go_onto_it() {
    let project = project();
    for (name, with, files) in [
        // A changed file, a new one, and all of a folder.
        ("HEAD", &["src/lib.rs"][..], &["src/lib.rs"][..]),
        ("HEAD", &["check.sh"], &["check.sh"]),
        ("HEAD", &["tests"], &["tests/deep/more.rs", "tests/tax.rs"]),
        // One that is in the checkout as it was committed, and that the older commit lacks.
        ("HEAD~1", &["src/new.rs"], &["src/new.rs"]),
        ("HEAD~1", &["src"], &["src/lib.rs", "src/new.rs"]),
        // One that is the same there changes nothing.
        (
            "HEAD~1",
            &["README.md", "./tests/tax.rs"],
            &["tests/tax.rs"],
        ),
    ] {
        let snapshot = project.placed(name, with).await.unwrap();
        assert_eq!(paths(&snapshot), files, "{name} {with:?}");
        assert_eq!(snapshot.base_tree, project.id(&format!("{name}^{{tree}}")));
        assert_eq!(
            snapshot.target_tree,
            project.tree_with(name, files),
            "{name} {with:?}"
        );
        // The tree is known beforehand.
        let repo = Repo::open(&project.root).await.unwrap();
        let with: Vec<String> = with.iter().map(|path| path.replace("./", "")).collect();
        let held = Held::of(&project.root, with, Vec::new()).await.unwrap();
        let commit = repo.commit(name).await.unwrap();
        let tree = tree_of(&repo, &commit, &held.going).await.unwrap();
        assert_eq!(tree, snapshot.target_tree, "{name} {:?}", held.with);
    }
    let snapshot = project.placed("HEAD", &["src/new.rs"]).await.unwrap();
    assert_eq!(snapshot.target_tree, project.id("HEAD^{tree}"));
    assert!(snapshot.overlay.is_empty());
}

/// Somebody goes on working in the checkout while a search goes from commit to commit.
#[tokio::test]
async fn what_goes_along_with_a_search_stays_as_it_was() {
    let project = project();
    let root = &project.root;
    project.write("tests/tax.rs", "as it was\n");
    let new = ["tests/deep/more.rs", ".env", "none.rs"].map(str::to_string);
    let held = Held::of(root, vec!["tests/tax.rs".to_string()], new.to_vec());
    let held = Arc::new(held.await.unwrap());
    // Of the new files those that may be sent.
    assert_eq!(held.with, ["tests/deep/more.rs", "tests/tax.rs"]);
    project.write("tests/tax.rs", "as it is now\n");
    project.write("tests/another.rs", "new\n");
    let mut lent = Vec::new();
    for name in ["HEAD", "HEAD~1"] {
        let at = At {
            commit: Repo::open(root).await.unwrap().commit(name).await.unwrap(),
            with: held.with.clone(),
        };
        let mut snapshot = held.clone().lend().await.unwrap();
        place(&mut snapshot, &at, Some(&held)).await.unwrap();
        assert_eq!(paths(&snapshot), held.with, "{name}");
        let entry = snapshot
            .overlay
            .iter()
            .find(|one| one.path == "tests/tax.rs");
        let entry = entry.unwrap().clone();
        let text = snapshot.read_overlay_blob(&entry, 100).await.unwrap();
        assert_eq!(String::from_utf8(text).unwrap(), "as it was\n", "{name}");
        lent.push(snapshot);
    }
    // Two runs at a time are the most there are, and each gives its copy back.
    let error = held.clone().lend().await.err().unwrap();
    assert_eq!(error, "no copy of the checkout is left");
    lent.clear();
    held.clone().lend().await.unwrap();
    // Without any of it, a copy is taken when one is needed, and used again.
    let none = Arc::new(Held::of(root, Vec::new(), Vec::new()).await.unwrap());
    drop((
        none.clone().lend().await.unwrap(),
        none.clone().lend().await.unwrap(),
    ));
    assert_eq!(none.free.lock().unwrap().len(), 2);
    let error = Held::of(root, vec!["none.rs".to_string()], Vec::new()).await;
    assert_eq!(error.err().unwrap(), "there is no none.rs in the checkout");
}

#[tokio::test]
async fn what_cannot_go_onto_it_is_said() {
    let project = project();
    let refused = |name: &'static str, with: &'static str| {
        let project = &project;
        async move { project.placed(name, &[with]).await.err().unwrap() }
    };
    assert_eq!(
        refused("HEAD", "none.rs").await,
        "there is no none.rs in the checkout"
    );
    assert_eq!(
        refused("HEAD", "src/old.rs").await,
        "there is no src/old.rs in the checkout"
    );
    assert_eq!(
        refused("HEAD", "../else").await,
        "../else is no file of this repository"
    );
    assert_eq!(
        refused("HEAD", ".").await,
        ". is no file of this repository"
    );
    let ignored = "git ignores mine.local, so it does not go along";
    assert_eq!(refused("HEAD", "mine.local").await, ignored);
    let secret = refused("HEAD", ".env").await;
    assert!(
        secret.starts_with(".env stays on this machine ("),
        "{secret}"
    );
    assert_eq!(refused("v9", "check.sh").await, "no commit is called v9");

    // A file where the commit has a folder, and the other way round.
    std::fs::remove_file(project.root.join("tests/tax.rs")).unwrap();
    project.write("tests/tax.rs/one.rs", "one\n");
    std::fs::remove_dir_all(project.root.join("src")).unwrap();
    project.write("src", "a file\n");
    for (with, place) in [("tests/tax.rs", "tests/tax.rs"), ("src", "src")] {
        let why = refused("HEAD", with).await;
        assert!(
            why.ends_with(&format!(" has something else at {place}")),
            "{why}"
        );
    }
}

/// A project whose framework writes types that git ignores.
fn with_generated_types() -> Project {
    let project = Project::new();
    project.write(".gitignore", ".next/\nnext-env.d.ts\nnode_modules/\n");
    let config = r#"{"include": ["next-env.d.ts", "**/*.ts", ".next/types/**/*.ts"]}"#;
    project.write("tsconfig.json", config);
    project.write("app/page.tsx", "export default 1;\n");
    project.commit("one page");
    project.write("app/docs/page.tsx", "export default 2;\n");
    project.commit("two pages");
    project.write(
        "next-env.d.ts",
        "/// <reference types=\"next\" />\nimport \"./.next/types/routes.d.ts\";\n",
    );
    project.write(".next/types/routes.d.ts", "type Routes = '/' | '/docs';\n");
    let pages = "import type { Routes } from \"./routes.js\";\n\
        type One = typeof import(\"../../app/page.js\");\n\
        type Two = typeof import('../../app/docs/page.js');\n";
    project.write(".next/types/validator.ts", pages);
    // It is about nothing of the checkout itself, and goes where the validator goes.
    project.write(
        ".next/types/all.ts",
        "import './validator';\nimport \"./gone\";\n",
    );
    project
}

#[tokio::test]
async fn generated_files_go_along_where_they_fit() {
    let project = with_generated_types();
    let fitted = |name: &'static str| {
        let project = &project;
        async move {
            let mut snapshot = project.placed(name, &[]).await.unwrap();
            let own = snapshot.overlay.len();
            let folder = Some("");
            let command = "npx tsc --noEmit";
            snapshot
                .carry_type_check_inputs(folder, command)
                .await
                .unwrap();
            assert_eq!(snapshot.overlay.len(), own + 4);
            let commit = crate::green::commit_of(&project.root, name).await.unwrap();
            keep_what_fits(&mut snapshot, &commit, own).await.unwrap();
            snapshot
        }
    };
    let both = fitted("HEAD").await;
    let all = [
        ".next/types/all.ts",
        ".next/types/routes.d.ts",
        ".next/types/validator.ts",
        "next-env.d.ts",
    ];
    assert_eq!(paths(&both), all);
    // The older commit has one page only. What names the other one would fail there.
    let older = fitted("HEAD~1").await;
    let kept = [".next/types/routes.d.ts", "next-env.d.ts"];
    assert_eq!(paths(&older), kept);
    // The service hears of the folder all the same, so nothing of an earlier run is left in it.
    assert!(
        older.exact.iter().any(|path| path == ".next/types"),
        "{:?}",
        older.exact
    );
    assert_eq!(both.target_tree, project.tree_with("HEAD", &all));
    assert_eq!(older.target_tree, project.tree_with("HEAD~1", &kept));
}

#[test]
fn what_a_command_names_is_found() {
    for (command, folder, names) in [
        // What a tool is to do is no path, whatever is in the repository.
        ("cargo test --test total", "", &[][..]),
        ("npm test", "", &[]),
        ("go test ./...", "", &[]),
        (
            "npx vitest run src/tax.test.ts:12",
            "web",
            &["web/src/tax.test.ts"],
        ),
        (
            "cd web && npx jest 'src/tax.test.ts' -t \"adds tax\"",
            "",
            &["web", "web/src/tax.test.ts"],
        ),
        ("python check.py --all", "api", &["api/check.py"]),
        (
            "pytest tests/test_tax.py::TestTax::test_total ../lib",
            "api",
            &["api/tests/test_tax.py", "lib"],
        ),
        ("go test ./tax/... ./money", "", &["money", "tax"]),
        (
            "CI=true ./scripts/check.sh --config=conf/ci.toml > out.txt",
            "",
            &["conf/ci.toml", "scripts/check.sh"],
        ),
        ("eslint . 'src/**/*.ts' /etc/hosts ../../else", "web", &[]),
    ] {
        assert_eq!(named_in(command, folder), names, "{command}");
    }
}

#[test]
fn the_files_of_commits_are_kept_apart_whatever_the_folder_is_called() {
    use mcp_client::checkout_snapshot::repo_key;
    let digest = "0123456789abcdef".repeat(4);
    for name in [
        "shop",
        "a-folder-with-a-name-of-more-than-forty-characters",
        "Käse & Brot",
        "…",
    ] {
        let key = repo_key(&kept_as(name), &digest);
        assert!(key.ends_with("commits-01234567"), "{key}");
        assert_ne!(key, repo_key(name, &digest));
    }
}

#[test]
fn a_test_is_told_by_its_path() {
    for path in [
        "tests/receipt.rs",
        "src/total.test.ts",
        "pkg/total_test.go",
        "test_total.py",
        "spec/total_spec.rb",
        "src/test/java/shop/Cart.java",
        "web/e2e/cart.ts",
        "Shop/CartTests.cs",
        "CartSpec.scala",
    ] {
        assert!(is_a_test(path), "{path}");
    }
    for path in [
        "src/receipt.rs",
        "notes.md",
        "src/latest.ts",
        "contest/cart.py",
        "inspect.sh",
    ] {
        assert!(!is_a_test(path), "{path}");
    }
}

#[test]
fn a_new_test_is_found_by_its_name() {
    let new = [
        "tests/receipt.rs",
        "src/total.test.ts",
        "pkg/total_test.go",
        "tests/test_total.py",
        "spec/total_spec.rb",
        "tests/common/mod.rs",
        "test.sh",
        "notes.md",
    ];
    let new = new.map(str::to_string);
    for (command, names) in [
        ("cargo test --test receipt", &["tests/receipt.rs"][..]),
        (
            "cargo test --test=receipt -- --nocapture",
            &["tests/receipt.rs"],
        ),
        (
            "npx vitest run Total",
            &[
                "src/total.test.ts",
                "pkg/total_test.go",
                "tests/test_total.py",
                "spec/total_spec.rb",
            ],
        ),
        (
            "python -m unittest tests.test_total.T",
            &["tests/test_total.py"],
        ),
        ("cargo test", &[]),
        ("npm run test:unit -- all", &[]),
        ("cargo test --test totals", &[]),
    ] {
        assert_eq!(named_among(command, &new), names, "{command}");
    }
}

#[tokio::test]
async fn what_a_commit_lacks_for_a_command_is_named() {
    let project = project();
    let repo = Repo::open(&project.root).await.unwrap();
    let lacking =
        |name: &'static str, with: &[&str], folder: &'static str, command: &'static str| {
            let with: Vec<String> = with.iter().map(|path| path.to_string()).collect();
            let (project, repo) = (&project, &repo);
            async move {
                let at = At::named(&project.root, None, name, &with).await.unwrap();
                let needed = needed(repo, folder, command, None).await;
                lacks(repo, &at, folder, &needed).await
            }
        };
    let none = None::<String>;
    let some = |path: &str| Some(path.to_string());
    let test = "fixture tests/tax.rs";
    assert_eq!(lacking("HEAD", &[], "", test).await, none);
    assert_eq!(lacking("HEAD~1", &[], "", test).await, some("tests/tax.rs"));
    assert_eq!(lacking("HEAD~1", &["tests/tax.rs"], "", test).await, none);
    assert_eq!(lacking("HEAD~1", &["tests"], "", test).await, none);
    // The folder it runs in has to be there; one file in it does not make it.
    assert_eq!(
        lacking("HEAD~1", &[], "tests", "fixture gate").await,
        some("tests")
    );
    assert_eq!(
        lacking("HEAD~1", &["tests/tax.rs"], "tests", "fixture gate").await,
        some("tests")
    );
    assert_eq!(
        lacking("HEAD~1", &["tests"], "tests", "fixture gate").await,
        none
    );
    // What is in no commit yet, what git ignores, and what is not there at all.
    assert_eq!(
        lacking("HEAD", &[], "", "fixture tests/deep").await,
        some("tests/deep")
    );
    assert_eq!(
        lacking("HEAD", &[], "", "fixture --cache mine.local").await,
        none
    );
    assert_eq!(
        lacking("HEAD~1", &[], "", "cd tests && fixture gate").await,
        some("tests")
    );
    assert_eq!(
        lacking("HEAD", &[], "", "fixture --out=made/report.txt gate").await,
        none
    );
}

#[tokio::test]
async fn files_are_named_from_the_folder_of_the_command_first() {
    let project = project();
    project.write("api/tests/tax.rs", "api\n");
    let api = project.root.join("api");
    let whole = |root: &Path, cwd: Option<&str>, path: &str| {
        from_the_top(root, cwd, &[path.to_string()])
            .unwrap()
            .remove(0)
    };
    assert_eq!(whole(&project.root, None, "tests/tax.rs"), "tests/tax.rs");
    assert_eq!(
        whole(&project.root, Some("api"), "tests/tax.rs"),
        "api/tests/tax.rs"
    );
    assert_eq!(whole(&api, None, "tests/tax.rs"), "api/tests/tax.rs");
    // From the working folder, or from the top, when that is where it is.
    assert_eq!(
        whole(&project.root, Some("api"), "api/tests/tax.rs"),
        "api/tests/tax.rs"
    );
    assert_eq!(whole(&api, None, "src/new.rs"), "src/new.rs");
    assert_eq!(whole(&api, None, "none.rs"), "api/none.rs");
}
