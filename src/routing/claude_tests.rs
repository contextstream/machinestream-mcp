use super::*;
use crate::routing::settings::Done;

fn with_routing(text: Option<&str>, program: &str) -> Result<Option<String>, String> {
    ENTRIES.put_into(text, program)
}

fn without_routing(text: &str) -> Result<Option<String>, String> {
    ENTRIES.take_out(text)
}

fn state_of(text: &str) -> State {
    ENTRIES.state_of(text)
}

const PROGRAM_PATH: &str = "/opt/bin/machinestream-mcp";

fn value(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

#[test]
fn a_new_file_holds_the_hooks_and_the_one_permission() {
    let text = with_routing(None, PROGRAM_PATH).unwrap().unwrap();
    let command =
        "[ ! -x /opt/bin/machinestream-mcp ] || /opt/bin/machinestream-mcp hook claude-code";
    let later = json!([{"matcher": "Bash", "hooks": [
        {"type": "command", "command": command, "timeout": 10, "async": true}]}]);
    assert_eq!(
        value(&text),
        json!({
            "hooks": {
                "PreToolUse": [{"matcher": "Bash", "hooks": [
                    {"type": "command", "command": command, "timeout": 5}]}],
                "PostToolUse": later,
                "PostToolUseFailure": later,
            },
            "permissions": {"allow": ["Bash(/opt/bin/machinestream-mcp check *)"]}
        })
    );
    assert!(text.ends_with("}\n"));
    assert_eq!(state_of(&text), State::On(PathBuf::from(PROGRAM_PATH)));
    assert_eq!(
        with_routing(Some(&text), PROGRAM_PATH).unwrap(),
        None,
        "a second time changes nothing"
    );
    assert_eq!(value(&without_routing(&text).unwrap().unwrap()), json!({}));
}

/// A file as people have them: their own order and layout, hooks and rules.
const LIVED_IN: &str = r#"{
    "theme": "dark",
    "permissions": {
        "deny": ["Bash(rm -rf *)"],
        "allow": [
            "Bash(npm test *)",
            "Read(./docs/**)"
        ]
    },
    "model": "sonnet",
    "hooks": {
        "Stop": [{ "hooks": [{ "type": "command", "command": "say done" }] }],
        "PreToolUse": [
            { "matcher": "Bash", "hooks": [{ "type": "command", "command": "guard.sh" }] }
        ]
    },
    "env": { "ZED": "1", "ALPHA": "2" }
}
"#;

#[test]
fn nothing_else_in_a_lived_in_file_changes() {
    let text = with_routing(Some(LIVED_IN), PROGRAM_PATH).unwrap().unwrap();
    // Every line that was there is there, in its order, and only a comma may have joined it.
    let mut lines = text.lines();
    for line in LIVED_IN.lines() {
        let bare = line.trim_end_matches(',');
        assert!(
            lines.any(|there| there.trim_end_matches(',') == bare),
            "{line} is gone from:\n{text}"
        );
    }
    let settings = parse(&text).unwrap().to_serde_value().unwrap();
    assert_eq!(
        settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
        "guard.sh"
    );
    assert_eq!(settings["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);
    assert_eq!(
        settings["permissions"]["allow"],
        json!([
            "Bash(npm test *)",
            "Read(./docs/**)",
            "Bash(/opt/bin/machinestream-mcp check *)"
        ])
    );
    assert_eq!(state_of(&text), State::On(PathBuf::from(PROGRAM_PATH)));
    // And back: the very same file.
    assert_eq!(without_routing(&text).unwrap().as_deref(), Some(LIVED_IN));
    assert_eq!(without_routing(LIVED_IN).unwrap(), None);
}

#[test]
fn a_program_that_moved_is_followed_and_not_added_twice() {
    let text = with_routing(Some(LIVED_IN), PROGRAM_PATH).unwrap().unwrap();
    let moved = with_routing(Some(&text), "'/home/A B/machinestream-mcp'")
        .unwrap()
        .unwrap();
    assert_eq!(
        state_of(&moved),
        State::On(PathBuf::from("/home/A B/machinestream-mcp"))
    );
    assert!(!moved.contains("/opt/bin"));
    let settings = parse(&moved).unwrap().to_serde_value().unwrap();
    assert_eq!(
        settings["hooks"]["PostToolUse"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        settings["permissions"]["allow"][2],
        "Bash('/home/A B/machinestream-mcp' check *)"
    );
    assert_eq!(without_routing(&moved).unwrap().as_deref(), Some(LIVED_IN));
}

#[test]
fn a_file_that_claude_code_does_not_read_is_not_said_to_be_on() {
    let dir = tempfile::tempdir().unwrap();
    let file = SettingsFile {
        path: dir.path().join("settings.json"),
        entries: &ENTRIES,
    };
    let on = with_routing(Some(LIVED_IN), PROGRAM_PATH).unwrap().unwrap();
    for (text, what) in [
        (
            LIVED_IN.replacen('{', "{\n    // mine", 1),
            "a comment or a comma too many at line 2",
        ),
        (
            LIVED_IN.replace("\"2\" }\n", "\"2\" },\n"),
            "a comment or a comma too many at line",
        ),
        ("{ \"theme\" }".to_string(), "a mistake at line 1"),
        (
            on.replacen('{', "{ // mine", 1),
            "a comment or a comma too many at line 1",
        ),
    ] {
        std::fs::write(&file.path, &text).unwrap();
        let said = file.turn_on(Path::new(PROGRAM_PATH)).unwrap_err();
        assert!(said.contains("does not read this file at all"), "{said}");
        assert!(said.contains(what), "{said}");
        assert_eq!(std::fs::read_to_string(&file.path).unwrap(), text);
        assert!(matches!(file.state(), State::Unreadable(_)));
    }
    // What is ours still comes out of it.
    assert_eq!(file.turn_off(), Ok(Done::Written));
    let left = std::fs::read_to_string(&file.path).unwrap();
    assert_eq!(left, LIVED_IN.replacen('{', "{ // mine", 1));
    // The mark some editors put at the start is no reason.
    std::fs::write(&file.path, format!("\u{feff}{LIVED_IN}")).unwrap();
    assert_eq!(file.turn_on(Path::new(PROGRAM_PATH)), Ok(Done::Written));
    assert_eq!(file.state(), State::On(PathBuf::from(PROGRAM_PATH)));
    assert_eq!(file.turn_off(), Ok(Done::Written));
    let left = std::fs::read_to_string(&file.path).unwrap();
    assert_eq!(left, format!("\u{feff}{LIVED_IN}"));
}

#[test]
fn a_group_somebody_left_empty_is_theirs() {
    let own = r#"{"hooks": {"PreToolUse": [{"matcher": "Edit", "hooks": []}]}}"#;
    let on = with_routing(Some(own), PROGRAM_PATH).unwrap().unwrap();
    let off = without_routing(&on).unwrap().unwrap();
    assert_eq!(value(&off), value(own));
}

#[test]
fn a_file_that_is_not_what_it_should_be_is_left_alone() {
    for text in [
        "not json",
        "[]",
        "{\"hooks\": []}",
        "{\"hooks\": {\"PreToolUse\": {}}}",
        "{\"permissions\": {\"allow\": \"Bash\"}}",
        "{\"a\": 1 \"b\": 2}",
    ] {
        assert!(with_routing(Some(text), PROGRAM_PATH).is_err(), "{text}");
    }
    assert!(matches!(state_of("not json"), State::Unreadable(_)));
    assert_eq!(state_of("{}"), State::Off);
}

#[test]
fn the_file_is_written_whole_with_its_mode_and_through_a_link() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("dotfiles").join("settings.json");
    std::fs::create_dir_all(real.parent().unwrap()).unwrap();
    std::fs::write(&real, LIVED_IN).unwrap();
    let file = SettingsFile {
        path: dir.path().join("settings.json"),
        entries: &ENTRIES,
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&real, &file.path).unwrap();
        assert_eq!(file.turn_on(Path::new(PROGRAM_PATH)), Ok(Done::Written));
        assert!(std::fs::symlink_metadata(&file.path).unwrap().is_symlink());
        let mode = std::fs::metadata(&real).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(file.turn_on(Path::new(PROGRAM_PATH)), Ok(Done::Already));
        assert_eq!(file.state(), State::On(PathBuf::from(PROGRAM_PATH)));
        assert_eq!(file.turn_off(), Ok(Done::Written));
        assert_eq!(std::fs::read_to_string(&real).unwrap(), LIVED_IN);
    }
    let missing = SettingsFile {
        path: dir.path().join("none").join("settings.json"),
        entries: &ENTRIES,
    };
    assert_eq!(missing.state(), State::Off);
    assert_eq!(missing.turn_off(), Ok(Done::Already));
    assert_eq!(missing.turn_on(Path::new(PROGRAM_PATH)), Ok(Done::Written));
    assert_eq!(missing.state(), State::On(PathBuf::from(PROGRAM_PATH)));
}

#[test]
fn the_contextstream_mcps_own_hook_is_seen() {
    let dir = tempfile::tempdir().unwrap();
    let file = SettingsFile {
        path: dir.path().join("settings.json"),
        entries: &ENTRIES,
    };
    assert!(!file.contextstream_does_it());
    let hook = |command: &str| {
        json!({"hooks": {"PreToolUse": [{"hooks": [{"type": "command", "command": command}]}]}})
            .to_string()
    };
    std::fs::write(
        &file.path,
        hook("\"/x/contextstream-mcp\" hook pre-tool-use"),
    )
    .unwrap();
    assert!(
        !file.contextstream_does_it(),
        "without remote checks it leaves them alone"
    );
    std::fs::write(
        &file.path,
        hook("\"/x/contextstream-mcp\" hook pre-tool-use --remote-checks"),
    )
    .unwrap();
    assert!(file.contextstream_does_it());
}

#[test]
fn a_call_that_is_not_about_a_shell_line_is_answered_with_nothing() {
    for call in [
        "",
        "not json",
        "{}",
        r#"{"hook_event_name": "PreToolUse", "tool_name": "Read", "tool_input": {"file_path": "/x"}, "cwd": "/"}"#,
        r#"{"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {}, "cwd": "/"}"#,
        r#"{"hook_event_name": "Stop", "tool_name": "Bash", "tool_input": {"command": "npm test"}, "cwd": "/"}"#,
        r#"{"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": "npm test"}, "cwd": "/", "cursor_version": "9"}"#,
    ] {
        assert_eq!(answer(call), None, "{call}");
    }
}
