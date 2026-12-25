use super::*;
use crate::routing::settings::Done;

const PROGRAM_PATH: &str = "/opt/bin/machinestream-mcp";

fn value(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

#[test]
fn a_new_file_holds_the_one_hook() {
    let text = ENTRIES.put_into(None, PROGRAM_PATH).unwrap().unwrap();
    assert_eq!(
        value(&text),
        json!({"hooks": {"PreToolUse": [{"matcher": "^Bash$", "hooks": [{
            "type": "command",
            // Codex knows by this text that the person approved it.
            "command": "[ ! -x /opt/bin/machinestream-mcp ] || /opt/bin/machinestream-mcp hook codex",
            "timeout": 3600,
            "statusMessage": "MachineStream"
        }]}]}})
    );
    assert_eq!(
        ENTRIES.state_of(&text),
        State::On(PathBuf::from(PROGRAM_PATH))
    );
    assert_eq!(ENTRIES.put_into(Some(&text), PROGRAM_PATH).unwrap(), None);
    assert_eq!(value(&ENTRIES.take_out(&text).unwrap().unwrap()), json!({}));
}

/// Codex knows a hook by its place in the list, and asks about it again in another one.
#[test]
fn the_hooks_of_others_keep_their_places() {
    let other = |name: &str| json!({"hooks": [{"type": "command", "command": name}]});
    let folder = tempfile::tempdir().unwrap();
    let file = SettingsFile {
        path: folder.path().join("hooks.json"),
        entries: &ENTRIES,
    };
    let write = |groups: Value| {
        let text = json!({"hooks": {"PreToolUse": groups}}).to_string();
        std::fs::write(&file.path, text).unwrap();
    };
    let groups = || {
        let text = std::fs::read_to_string(&file.path).unwrap();
        value(&text)["hooks"]["PreToolUse"].clone()
    };
    write(json!([other("one")]));
    assert_eq!(file.place_of("PreToolUse"), None);
    let program = Path::new(PROGRAM_PATH);
    assert_eq!(file.turn_on(program), Ok(Done::Written));
    assert_eq!(file.place_of("PreToolUse"), Some((1, 0)));
    let ours = groups()[1].clone();
    assert_eq!(file.turn_off(), Ok(Done::Written));
    assert_eq!(groups(), json!([other("one")]));
    // One came later, and an empty group stays in between.
    write(json!([other("one"), ours, other("two")]));
    assert_eq!(file.turn_off(), Ok(Done::Written));
    assert_eq!(
        groups(),
        json!([other("one"), {"matcher": "^Bash$", "hooks": []}, other("two")])
    );
    assert_eq!(file.state(), State::Off);
    assert_eq!(file.turn_off(), Ok(Done::Already));
    assert_eq!(file.turn_on(program), Ok(Done::Written));
    assert_eq!(file.place_of("PreToolUse"), Some((3, 0)));
}

#[test]
fn a_rule_that_forbids_or_asks_is_known() {
    let text = r#"
# prefix_rule(pattern=["cargo", "test"], decision="forbidden")
prefix_rule(pattern=["git", "fetch"], decision="allow")
prefix_rule(
    pattern = ["npm", ["publish", "test"]],
    decision = "prompt",
    match = [["npm", "test"]],
)
prefix_rule(pattern=['npx', 'jest'], decision='forbidden')
prefix_rule(pattern=["pytest"])
"#;
    let rules = rules_in(text);
    assert_eq!(rules.len(), 2, "{rules:?}");
    let meant = |command: &str| {
        let words: Vec<&str> = command.split(' ').collect();
        rules.iter().any(|rule| rule.may_mean(&words))
    };
    for command in [
        "npm test",
        "CI=1 npm test -- --run",
        "/usr/bin/npm publish",
        "npx 'jest'",
    ] {
        assert!(meant(command), "{command}");
    }
    for command in [
        "npm run lint",
        "npm",
        "npx vitest",
        "cargo test",
        "pytest -q",
    ] {
        assert!(!meant(command), "{command}");
    }
    // One that is not understood may mean anything.
    let odd = rules_in("prefix_rule(pattern=NAMES, decision=\"prompt\")");
    assert!(odd[0].may_mean(&["npm", "test"]));
}

#[test]
fn the_variables_of_the_shell_are_read_as_it_prints_them() {
    let read = |line: &str| exported(line).map(|(name, value)| format!("{name}={value}"));
    let read = |line: &str| read(line).unwrap_or_default();
    assert_eq!(
        read(r#"declare -x PATH="/home/me/.nvm/bin:/usr/bin""#),
        "PATH=/home/me/.nvm/bin:/usr/bin"
    );
    assert_eq!(read("export TZ=Europe/Vienna"), "TZ=Europe/Vienna");
    assert_eq!(read("export PATH='/a b:/usr/bin'"), "PATH=/a b:/usr/bin");
    assert_eq!(
        read(r#"declare -x RUSTFLAGS="-C link-arg=\"x\" \$y""#),
        r#"RUSTFLAGS=-C link-arg="x" $y"#
    );
    for line in [
        // Nothing a check asks for.
        r#"declare -x API_KEY="secret""#,
        r#"declare -x HOME="/home/me""#,
        // It could load a file.
        r#"declare -x NODE_OPTIONS="--require ./x.js""#,
        r"export PATH=$'/a\nb'",
        "declare -x PATH",
        "PATH=/usr/bin",
    ] {
        assert_eq!(read(line), "", "{line}");
    }
}

#[test]
fn no_program_is_looked_for_where_an_agent_can_write() {
    let folder = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
    let (project, tools) = (folder.path().join("project"), folder.path().join("tools"));
    std::fs::create_dir_all(project.join(".git")).unwrap();
    std::fs::create_dir_all(project.join("bin")).unwrap();
    std::fs::create_dir_all(&tools).unwrap();
    std::os::unix::fs::symlink(project.join("bin"), folder.path().join("link")).unwrap();
    let path = std::env::join_paths([
        project.join("node_modules/.bin"),
        folder.path().join("link"),
        PathBuf::from("bin"),
        PathBuf::from("/tmp/bin"),
        tools.clone(),
        PathBuf::from("/usr/bin"),
    ])
    .unwrap();
    let variables = vec![
        ("PATH".to_string(), path.into_string().unwrap()),
        ("CI".to_string(), "1".to_string()),
    ];
    let kept = without_own(variables, &project.join("bin"));
    let path = format!("{}:/usr/bin", tools.display());
    assert_eq!(
        kept,
        [
            ("PATH".to_string(), path),
            ("CI".to_string(), "1".to_string())
        ]
    );
}

#[test]
fn settings_that_start_a_program_are_known() {
    let plain = "[core]\n\tbare = false\n\thooksPath = .husky/_\n[remote \"origin\"]\n\turl = git@example.com:a/b.git\n[branch \"main\"]\n\tremote = origin\n";
    let lfs = "[filter \"lfs\"]\n\tclean = git-lfs clean -- %f\n\tprocess = git-lfs filter-process\n\trequired = true\n";
    for text in ["", plain, lfs, &format!("{plain}{lfs}# mine\n")] {
        assert!(settings_start_nothing(text), "{text}");
    }
    for text in [
        "[filter \"x\"]\n\tclean = ./clean.sh\n",
        "[Filter \"x\"] clean = ./clean.sh\n",
        "[ filter \"x\" ]\n process = tool\n",
        "[filter \"lfs\"]\n\tclean = git-lfs clean; ./other.sh\n",
        "[include]\n\tpath = ../.gitconfig\n",
        "[includeIf \"gitdir:~/work/\"]\n\tpath = ../x\n",
    ] {
        assert!(!settings_start_nothing(text), "{text}");
    }
    let folder = tempfile::tempdir().unwrap();
    let git = folder.path().join(".git");
    std::fs::create_dir_all(git.join("worktrees/one")).unwrap();
    std::fs::write(git.join("config"), plain).unwrap();
    assert!(git_starts_nothing(folder.path()));
    std::fs::write(git.join("worktrees/one/config.worktree"), "[include]\n").unwrap();
    assert!(!git_starts_nothing(folder.path()));
}

#[test]
fn a_repository_inside_the_checkout_is_another_one() {
    let folder = tempfile::tempdir().unwrap();
    let top = folder.path().join("project");
    std::fs::create_dir_all(top.join(".git")).unwrap();
    std::fs::create_dir_all(top.join("web/src")).unwrap();
    std::fs::create_dir_all(top.join("made/.git")).unwrap();
    let other = folder.path().join("other");
    std::fs::create_dir_all(other.join(".git")).unwrap();
    std::os::unix::fs::symlink(&other, top.join("link")).unwrap();
    for (session, is_one) in [("", true), ("web", true), ("made", false), ("link", false)] {
        let session = top.join(session);
        assert_eq!(
            is_in_the_same_checkout(&top.join("web/src"), &session),
            is_one,
            "{session:?}"
        );
    }
    assert!(!is_in_the_same_checkout(&top.join("made"), &top));
    assert!(!is_in_the_same_checkout(&top.join("none"), &top));
}
