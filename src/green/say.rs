//! What a look at the last green state and a restore say, as text and as structured content.

use chrono::{DateTime, Utc};
use serde_json::{json, Value};

use super::{Change, Choice, LastPassed, Left, Look, Restored, Seen, What};
use crate::format::{age_text, cut_line, MAX_OUTPUT_BYTES};
use crate::install::called;
use crate::status::one_line;

/// Changed files listed in a text, and in the structured form.
const FILES_SHOWN: usize = 20;
const FILES_LISTED: usize = 500;
/// Files, and commands, named in one sentence.
const IN_LINE: usize = 6;

/// Who reads it: the next step is a tool call for one and a command line for the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reader {
    Agent,
    Person,
}

fn counted(count: usize, what: &str) -> String {
    match count {
        1 => format!("1 {what}"),
        count => format!("{count} {what}s"),
    }
}

/// The first of `names` in one sentence, and how many more there are.
pub(super) fn named(
    names: impl IntoIterator<Item = String>,
    count: usize,
    separator: &str,
) -> String {
    let mut shown: Vec<String> = names.into_iter().take(IN_LINE).collect();
    if count > shown.len() {
        shown.push(format!("{} more", count - shown.len()));
    }
    shown.join(separator)
}

/// A path as text. A file may have any name, and none may write to a terminal by it.
pub(super) fn path_text(path: &str) -> String {
    path.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

fn paths_text(paths: &[String]) -> String {
    named(paths.iter().map(|path| path_text(path)), paths.len(), ", ")
}

fn left_text(left: &[Left]) -> String {
    let each = left
        .iter()
        .map(|item| format!("{} ({})", path_text(&item.path), item.reason));
    named(each, left.len(), "; ")
}

pub(super) fn command_text(command: &str, cwd: &str) -> String {
    let command = one_line(command, 120);
    match cwd {
        "" => format!("`{command}`"),
        cwd => format!("`{command}` in {}", path_text(cwd)),
    }
}

pub(super) fn commands_text(seen: &[Seen]) -> String {
    let each = seen
        .iter()
        .map(|seen| command_text(&seen.command, &seen.cwd));
    named(each, seen.len(), ", ")
}

/// When a state last passed, and on which branch.
fn when_text(choice: &Choice, now: DateTime<Utc>) -> String {
    let age = age_text(choice.at(), now);
    match &choice.state.head.branch {
        Some(branch) => format!("{age} on {branch}"),
        None => age,
    }
}

/// For a command that failed: when it last passed and what is different since.
pub fn last_passed_text(last: &LastPassed, reader: Reader, now: DateTime<Utc>) -> String {
    let age = age_text(&last.at, now);
    if last.same_files {
        return format!(
            "This command passed on exactly these files {age}, so no change in them explains the failure. It may depend on files git ignores, or on time, order or chance."
        );
    }
    let changed = last.changed.iter().map(|path| path_text(path));
    let next = match reader {
        Reader::Agent => " With the same `cwd`, last_green shows these changes (diff: true) and restore_last_green undoes them all, when the user agrees.".to_string(),
        Reader::Person => format!("\nSee the changes: {0} last-green diff. Go back: {0} last-green restore.", called()),
    };
    format!(
        "This command last passed {age} (state {}). Changed since: {}.{next}",
        last.state,
        named(changed, last.changed_count, ", ")
    )
}

/// The start of a patch, and whether some of it was left out.
fn start_of(patch: &str, max_lines: usize) -> (String, bool) {
    let mut kept = String::new();
    let mut lines = patch.lines();
    for line in lines.by_ref().take(max_lines) {
        let line = cut_line(line);
        if kept.len() + line.len() > MAX_OUTPUT_BYTES {
            return (kept, true);
        }
        kept.push_str(&line);
        kept.push('\n');
    }
    (kept, lines.next().is_some())
}

/// Which state it is, how the commands came out on it, and what was committed since.
fn state_lines(look: &Look, choice: &Choice, now: DateTime<Utc>) -> Vec<String> {
    let id = choice.state.id();
    let when = when_text(choice, now);
    let mut lines = vec![if choice.passed.is_empty() {
        format!("State {id}: what a restore replaced {when}. No check passed on it.")
    } else {
        format!(
            "Last green: {when}, state {id}. Passed then: {}.",
            commands_text(&choice.passed)
        )
    }];
    lines.extend(choice.failing.iter().map(|failing| {
        format!(
            "{} fails now and {} then.",
            command_text(&failing.command, &failing.cwd),
            if failing.passed_then {
                "passed"
            } else {
                "was not run"
            }
        )
    }));
    if !choice.failed.is_empty() {
        lines.push(format!("Failed then: {}.", commands_text(&choice.failed)));
    }
    match look.commits_since {
        Some(0) => {}
        Some(count) => lines.push(format!(
            "{} since then. Going back takes the changes out of the files; the commits stay.",
            counted(count as usize, "commit")
        )),
        None if choice.state.head.commit.is_some() => lines
            .push("It stood on a commit that is not in the history of this branch.".to_string()),
        None => {}
    }
    lines
}

/// The files that differ, at most `most` of them, one a line, each after the word `word` has for it.
pub(super) fn change_lines(
    changes: &[Change],
    most: usize,
    word: fn(What) -> &'static str,
) -> Vec<String> {
    let width = [What::Modified, What::Added, What::Deleted]
        .map(|what| word(what).len())
        .into_iter()
        .max()
        .unwrap_or(0);
    let mut lines: Vec<String> = changes
        .iter()
        .take(most)
        .map(|item| format!("  {:<width$}  {}", word(item.change), path_text(&item.path)))
        .collect();
    if changes.len() > most {
        lines.push(format!("  and {} more", changes.len() - most));
    }
    lines
}

fn not_kept_line(files: &[Left], so: &str) -> Option<String> {
    (!files.is_empty()).then(|| {
        format!(
            "No copy is ever kept of these, so they {so}: {}.",
            left_text(files)
        )
    })
}

/// A look as text. `max_lines` bounds the patch.
pub fn look_text(look: &Look, reader: Reader, now: DateTime<Utc>, max_lines: usize) -> String {
    let Some(choice) = &look.choice else {
        return format!(
            "No state of this branch that passed is kept yet. One is kept each time a remote check passes.\nNext: {}",
            match reader {
                Reader::Agent => "run a check.".to_string(),
                Reader::Person => format!("ask your agent to run a check, or run {} run -- <command>.", called()),
            }
        );
    };
    if look.current {
        let (id, when) = (choice.state.id(), when_text(choice, now));
        let mut lines = vec![if choice.passed.is_empty() {
            format!("The files are exactly state {id}. There is nothing to put back.")
        } else {
            format!(
                "The files are exactly the state that passed {} ({when}, state {id}). There is nothing to put back.",
                commands_text(&choice.passed)
            )
        }];
        lines.extend(not_kept_line(&look.not_kept, "were not compared"));
        return lines.join("\n");
    }
    let mut lines = state_lines(look, choice, now);
    lines.push(match look.changes.len() {
        1 => "1 file is different now:".to_string(),
        count => format!("{count} files are different now:"),
    });
    lines.extend(change_lines(
        &look.changes,
        FILES_SHOWN,
        |what| match what {
            What::Modified => "modified",
            What::Added => "new",
            What::Deleted => "deleted",
        },
    ));
    lines.extend(not_kept_line(
        &look.not_kept,
        "are not compared or put back",
    ));
    if let Some(patch) = &look.patch {
        let (start, cut) = start_of(patch, max_lines);
        lines.push(String::new());
        lines.push(if cut {
            format!("What changed, from that state to now (the first {max_lines} lines at most):")
        } else {
            "What changed, from that state to now:".to_string()
        });
        lines.push(start.trim_end().to_string());
        lines.push(String::new());
    }
    if !look.older.is_empty() {
        let each = look.older.iter().map(|other| {
            format!(
                "{} ({}: {})",
                other.state.id(),
                age_text(other.at(), now),
                commands_text(&other.passed)
            )
        });
        lines.push(format!(
            "Other states that passed: {}.",
            named(each, look.older.len(), "; ")
        ));
    }
    lines.push(
        match (reader, look.patch.is_some()) {
            (Reader::Agent, false) => "Next: call last_green with diff: true and the same `cwd`, and look for the cause in the changes. To go back, which undoes them all, ask the user, then call restore_last_green with that `cwd`.".to_string(),
            (Reader::Agent, true) => "Next: look for the cause in these changes and fix it. To go back instead, which undoes them all, ask the user, then call restore_last_green with the same `cwd`.".to_string(),
            (Reader::Person, false) => format!("See the changes: {0} last-green diff\nGo back:         {0} last-green restore", called()),
            (Reader::Person, true) => format!("Go back: {} last-green restore", called()),
        },
    );
    lines.join("\n")
}

/// What a person reads before they are asked whether to go back: what happens to each file.
pub fn before_restore_text(look: &Look, now: DateTime<Utc>) -> String {
    let Some(choice) = &look.choice else {
        return look_text(look, Reader::Person, now, 0);
    };
    let mut lines = state_lines(look, choice, now);
    lines.push("Going back will:".to_string());
    lines.extend(change_lines(
        &look.changes,
        FILES_SHOWN,
        |what| match what {
            What::Modified => "change back",
            What::Added => "take out",
            What::Deleted => "bring back",
        },
    ));
    lines.extend(not_kept_line(&look.not_kept, "stay as they are"));
    lines.push(format!(
        "What is there now is kept first, and {} last-green undo brings it back.",
        called()
    ));
    lines.join("\n")
}

/// Every kept state, one line each.
pub fn kept_text(states: &[Choice], now: DateTime<Utc>) -> String {
    if states.is_empty() {
        return "No state is kept for this checkout yet. One is kept each time a remote check passes."
            .to_string();
    }
    states
        .iter()
        .map(|choice| {
            let mut what = match &choice.state.head.branch {
                Some(branch) => format!("{branch}: "),
                None => String::new(),
            };
            what.push_str(&match choice.passed.as_slice() {
                [] => "replaced by a restore".to_string(),
                passed => format!("passed {}", commands_text(passed)),
            });
            if !choice.failed.is_empty() {
                what.push_str(&format!("; failed {}", commands_text(&choice.failed)));
            }
            format!(
                "{}  {:<10}  {what}",
                choice.state.id(),
                age_text(choice.at(), now)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A restore as text.
pub fn restored_text(done: &Restored, reader: Reader, now: DateTime<Utc>) -> String {
    let choice = &done.choice;
    let id = choice.state.id();
    let which = if done.undo {
        format!("as they were before the last restore (state {id})")
    } else if choice.passed.is_empty() {
        format!("state {id}")
    } else {
        format!(
            "the ones that passed {} {} (state {id})",
            commands_text(&choice.passed),
            age_text(choice.at(), now)
        )
    };
    let Some(before) = &done.before else {
        return if done.exact {
            format!("Nothing to do: the files already are exactly {which}.")
        } else {
            format!(
                "Nothing was changed. The files are not exactly {which}, but each one that differs was left as it is: {}.",
                left_text(&done.left)
            )
        };
    };
    let did = if done.undo { "Undone" } else { "Restored" };
    let mut lines = vec![if done.exact {
        format!("{did}. The files are exactly {which}.")
    } else {
        format!("{did}, but not completely: the files are not exactly {which}.")
    }];
    let mut counts = Vec::new();
    for (paths, what) in [(&done.written, "put back"), (&done.removed, "taken out")] {
        if !paths.is_empty() {
            counts.push(format!(
                "{} {what}: {}.",
                counted(paths.len(), "file"),
                paths_text(paths)
            ));
        }
    }
    lines.push(counts.join(" "));
    if !done.left.is_empty() {
        lines.push(format!("Left as they are: {}.", left_text(&done.left)));
    }
    let others: Vec<Left> = done
        .not_compared
        .iter()
        .filter(|item| !done.left.iter().any(|left| left.path == item.path))
        .cloned()
        .collect();
    lines.extend(not_kept_line(&others, "were not touched or compared"));
    lines.push(
        "Commits, branches, the staging area, the stash and the files git ignores were not touched."
            .to_string(),
    );
    lines.push(match reader {
        Reader::Agent => format!(
            "What was there before is kept as state {before}. To undo, call restore_last_green with undo: true and the same `cwd`."
        ),
        Reader::Person => format!(
            "What was there before is kept as state {before}. Undo: {} last-green undo",
            called()
        ),
    });
    lines.join("\n")
}

fn seen_json(seen: &[Seen]) -> Value {
    seen.iter()
        .map(|seen| {
            json!({"command": seen.command, "cwd": seen.cwd, "at": seen.at,
                "exit_code": seen.exit, "run_id": seen.run_id})
        })
        .collect()
}

fn choice_json(choice: &Choice) -> Value {
    json!({
        "state": choice.state.id(),
        "tree": choice.state.tree,
        "at": choice.at(),
        "branch": choice.state.head.branch,
        "commit": choice.state.head.commit,
        "passed": seen_json(&choice.passed),
        "failed": seen_json(&choice.failed),
    })
}

/// The structured form of every kept state.
pub fn kept_structured(states: &[Choice]) -> Value {
    let states: Vec<Value> = states
        .iter()
        .map(|choice| {
            let mut state = choice_json(choice);
            state["replaced_at"] = json!(choice.state.left_at);
            state
        })
        .collect();
    json!({"states": states})
}

/// The structured form of a look.
pub fn look_structured(look: &Look, max_lines: usize) -> Value {
    let patch = look.patch.as_ref().map(|patch| start_of(patch, max_lines));
    let next = match (&look.choice, look.current) {
        (None, _) => "Run a check: a state is kept each time a remote one passes.",
        (_, true) => "Nothing to put back.",
        _ => "Look for the cause in what changed. To go back instead, which undoes it all, ask the user, then call restore_last_green with the same `cwd`.",
    };
    json!({
        "found": look.choice.is_some(),
        "last_green": look.choice.as_ref().map(choice_json),
        "current": look.current,
        "failing_now": look.choice.as_ref().map(|choice| &choice.failing).unwrap_or(&Vec::new()),
        "changed": look.changes.iter().take(FILES_LISTED).collect::<Vec<_>>(),
        "changed_count": look.changes.len(),
        "commits_since": look.commits_since,
        "not_kept": look.not_kept,
        "diff": patch.as_ref().map(|(text, _)| text),
        "diff_truncated": patch.as_ref().is_some_and(|(_, cut)| *cut),
        "older": look.older.iter().map(|other| json!({
            "state": other.state.id(),
            "at": other.at(),
            "passed": other.passed.iter().map(|seen| &seen.command).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "next_step": next,
    })
}

/// The structured form of a restore.
pub fn restored_structured(done: &Restored) -> Value {
    json!({
        "restored": done.before.is_some(),
        "undo": done.undo,
        "exact": done.exact,
        "state": choice_json(&done.choice),
        "put_back": done.written.iter().take(FILES_LISTED).collect::<Vec<_>>(),
        "put_back_count": done.written.len(),
        "taken_out": done.removed.iter().take(FILES_LISTED).collect::<Vec<_>>(),
        "taken_out_count": done.removed.len(),
        "left_as_they_are": done.left,
        "not_compared": done.not_compared,
        "before": done.before,
    })
}

pub(super) fn nullable(kind: &str, description: &str) -> Value {
    json!({"anyOf": [{"type": kind}, {"type": "null"}], "description": description})
}

/// The schema of a list of results.
pub(super) fn results_schema() -> Value {
    json!({"type": "array", "items": {"type": "object", "properties": {
        "command": {"type": "string"},
        "cwd": {"type": "string"},
        "at": {"type": "string"},
        "exit_code": {"type": "integer"},
        "run_id": {"type": "string", "description": "Pass to run_output to read that run."}
    }}})
}

fn state_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "state": {"type": "string", "description": "The state's id: pass it as `state`."},
            "tree": {"type": "string", "description": "The git tree id of its files, the one the check was sent with."},
            "at": {"type": "string", "description": "When a check last passed on it."},
            "branch": nullable("string", "The branch that was checked out."),
            "commit": nullable("string", "The commit it stood on."),
            "passed": results_schema(),
            "failed": results_schema(),
        }
    })
}

fn left_schema(description: &str) -> Value {
    json!({"type": "array", "description": description, "items": {"type": "object", "properties": {
        "path": {"type": "string"}, "reason": {"type": "string"}}}})
}

/// The JSON Schema of [`look_structured`].
pub fn look_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "found": {"type": "boolean", "description": "Whether a state that passed is kept for this branch."},
            "last_green": {"anyOf": [state_schema(), {"type": "null"}]},
            "current": {"type": "boolean", "description": "The files are exactly that state now."},
            "failing_now": {"type": "array", "description": "Commands that fail now, and whether each passed on that state.", "items": {"type": "object", "properties": {
                "command": {"type": "string"}, "cwd": {"type": "string"}, "at": {"type": "string"},
                "passed_then": {"type": "boolean", "description": "False: it was not run on that state."}}}},
            "changed": {"type": "array", "description": "What happened to each file since then.", "items": {"type": "object", "properties": {
                "path": {"type": "string"}, "change": {"type": "string", "enum": ["modified", "added", "deleted"]}}}},
            "changed_count": {"type": "integer"},
            "commits_since": nullable("integer", "Commits made since then; null when that commit is not in this branch's history."),
            "not_kept": left_schema("Changed files no copy is ever kept of."),
            "diff": nullable("string", "The changes since then, when asked for."),
            "diff_truncated": {"type": "boolean"},
            "older": {"type": "array", "description": "Other kept states of this branch that passed.", "items": {"type": "object", "properties": {
                "state": {"type": "string"}, "at": {"type": "string"},
                "passed": {"type": "array", "items": {"type": "string"}}}}},
            "next_step": {"type": "string"}
        },
        "required": ["found", "current", "changed", "changed_count", "next_step"]
    })
}

/// The JSON Schema of [`restored_structured`].
pub fn restored_schema() -> Value {
    let paths = json!({"type": "array", "items": {"type": "string"}});
    json!({
        "type": "object",
        "properties": {
            "restored": {"type": "boolean", "description": "Whether any file was changed."},
            "undo": {"type": "boolean"},
            "exact": {"type": "boolean", "description": "The files are exactly that state now, apart from those in not_compared."},
            "state": state_schema(),
            "put_back": paths,
            "put_back_count": {"type": "integer"},
            "taken_out": paths,
            "taken_out_count": {"type": "integer"},
            "left_as_they_are": left_schema("Files that differ and were not touched, with the reason."),
            "not_compared": left_schema("Changed files no copy is ever kept of, so nobody knows whether they differ."),
            "before": nullable("string", "The state that keeps the files as they were; null when none was changed.")
        },
        "required": ["restored", "exact", "put_back", "taken_out", "left_as_they_are"]
    })
}
