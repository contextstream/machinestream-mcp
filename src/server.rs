//! The MCP server: a few tools, each a whole job.
//!
//! `check` and `check_parallel` run commands remotely, `status` says whether that is ready
//! and what it costs, `setup` does the next missing step, and `run_output` reads a saved
//! run. `last_green` compares the files with the last state that passed, `restore_last_green`
//! goes back to it, and `proof` says what passed on exactly a commit. Tools the account's
//! catalog defines beyond these are listed as the API describes them. Results are short, lead
//! with the answer and say the next step.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Extensions,
    GetPromptRequestParams, GetPromptResponse, GetPromptResult, Implementation, JsonObject,
    ListPromptsResult, ListResourceTemplatesResult, ListResourcesResult, ListToolsResult,
    PaginatedRequestParams, ProgressNotificationParam, ProgressToken, Prompt, PromptArgument,
    PromptMessage, ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource,
    ResourceContents, ResourceTemplate, Role, ServerCapabilities, ServerConfig, Tool,
    ToolAnnotations,
};
use rmcp::service::{Peer, RequestContext, RoleServer};
use rmcp::{ErrorData as McpError, ServerHandler};
use serde_json::{json, Value};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::bisect;
use crate::catalog::{self, Catalog};
use crate::check::{self, CheckEvent, CheckResult, CheckSpec, Place, RunOptions};
use crate::checkouts::{self, Here, Known, Said, Unplaced};
use crate::client_folders::Asking;
use crate::config::{self, Settings};
use crate::engine::Engine;
use crate::format::{self, OutputQuery};
use crate::green::{self, Ask, GreenStore, Reader};
use crate::install;
use crate::newer;
use crate::on_commit::At;
use crate::ready;
use crate::routing;
use crate::runlog::RunStore;
use crate::setup::{self, Login, LoginState};
use crate::status::{self, Status};
use crate::steady;

pub const SERVER_NAME: &str = "machinestream";
pub const SERVER_TITLE: &str = "MachineStream";
pub const RUN_URI_PREFIX: &str = "machinestream://runs/";
pub const ROOT_HEADER: &str = "x-machinestream-root";

pub const INSTRUCTIONS: &str = "\
MachineStream runs builds, tests, lints and type checks remotely, on the exact state of this checkout (committed, uncommitted and untracked files), and returns the exit code and output a local run gives.
- Use `check` for such a command instead of the shell, and `check_parallel` for several at once. Both take a `commit` that is not checked out.
- `bisect` finds the commit that broke a check.
- If a result says a command was not run remotely, run it locally as written. That is a routing answer, not an error.
- Do not send commands that deploy, publish, change files, start servers or need secrets.
- `status` says whether checks are ready and what they cost, `setup` does the next missing step, and `run_output` reads a saved run's full output.";

/// Said too where states that passed are kept.
const LAST_GREEN_INSTRUCTIONS: &str = "
- When a command fails that passed before, the result names the files changed since. `last_green` shows them, `restore_last_green` puts them back: ask the user first.
- `proof` says what passed on a commit, for its pull request.";

/// Said too where the client sends the checks it types by itself.
const ROUTING_INSTRUCTIONS: &str = "
- Checks you type in the shell go there by themselves here (a hook makes `machinestream-mcp check '...'` of them), so either way is right. `MACHINESTREAM=off` in front of a command keeps it on this machine.";

/// What a client is told about this server, with `last_green` or without it, and whether the
/// client `sends_checks` by itself.
pub fn instructions(last_green: bool, sends_checks: bool) -> String {
    let when = |on: bool, text: &'static str| if on { text } else { "" };
    format!(
        "{INSTRUCTIONS}{}{}",
        when(sends_checks, ROUTING_INSTRUCTIONS),
        when(last_green, LAST_GREEN_INSTRUCTIONS)
    )
}

/// How a session's working folder is chosen.
#[derive(Debug, Clone)]
pub enum Roots {
    /// One session (stdio), whose client started this process in this folder. `None`: in a folder
    /// that has nothing to do with it, as some clients do with the server of a plugin.
    Started(Option<PathBuf>),
    /// One session (stdio), about the folder that somebody named for it.
    Named(PathBuf),
    /// Folders HTTP sessions may work in; the first is the default.
    Allowed(Vec<PathBuf>),
}

impl Roots {
    /// Whether this process serves the one session that started it.
    fn is_local(&self) -> bool {
        !matches!(self, Self::Allowed(_))
    }

    /// The folder of that session, as far as it is known from the start.
    fn own(&self) -> Option<&Path> {
        match self {
            Self::Started(folder) => folder.as_deref(),
            Self::Named(folder) => Some(folder),
            Self::Allowed(_) => None,
        }
    }
}

pub struct Core {
    roots: Roots,
    /// What was known of a session when this server started.
    start: Known,
    /// The folders that the client of this process said since.
    before: Mutex<Vec<PathBuf>>,
    login: Arc<Login>,
    /// How the client of this process answers when it is asked for its folders.
    asking: Asking,
    catalog: Arc<Catalog>,
    engines: tokio::sync::Mutex<HashMap<String, Arc<Engine>>>,
    /// The client of the newest request, for announcing a changed tool list.
    peer: Mutex<Option<Peer<RoleServer>>>,
    /// The catalog tools the last `tools/list` answer showed.
    last_listed: Mutex<Option<String>>,
}

#[derive(Clone)]
pub struct MachineStream {
    core: Arc<Core>,
}

/// Who a request is for and where it works.
struct Scope {
    settings: Settings,
    root: PathBuf,
    engine: Option<Arc<Engine>>,
    http: bool,
    /// Where this caller's runs are saved. Over HTTP each account has its own.
    store: RunStore,
    /// Where the files of passing checks are kept, when they are.
    green: Option<GreenStore>,
}

fn text_result(text: impl Into<String>) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(text)])
}

fn structured_result(text: impl Into<String>, structured: Value) -> CallToolResult {
    let mut result = text_result(text);
    result.structured_content = Some(structured);
    result.is_error = Some(false);
    result
}

/// A local result cannot be compared with the other runs in the sample.
fn repeat_declined(result: &CheckResult) -> CallToolResult {
    let mut structured = format::structured_check(result, false);
    structured["run_locally"] = Value::Null;
    let status = format::status_line(result);
    structured_result(
        format!("{status} No repeat checks ran. Retry remotely."),
        structured,
    )
}

/// A failure of the tool itself (bad arguments, a broken local file), which the caller reads.
fn tool_error(text: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(text)])
}

fn object(value: Value) -> Arc<JsonObject> {
    match value {
        Value::Object(map) => Arc::new(map),
        _ => Arc::new(JsonObject::new()),
    }
}

/// `cwd` of a tool that runs a command.
const CWD: &str = "The folder to run in, by its absolute path: the one you work in, or one below it. The files of its checkout are the ones that count.";

/// `cwd` of a tool that is about a checkout as a whole.
const CHECKOUT: &str =
    "The absolute path of the folder you work in. The answer is about the checkout it belongs to.";

/// Behind either of them, where somebody named a folder for this server.
const HAS_A_DEFAULT: &str =
    " Default: the folder this server was set up for. A relative path starts there.";

/// Whether a call of `name` has to say its folder. The others hold for the whole machine.
fn is_about_a_checkout(name: &str) -> bool {
    !matches!(name, STATUS | SETUP | RUN_OUTPUT)
}

/// Have every call of `tool` say its folder, or tell what goes for one that does not.
fn ask_for_the_folder(tool: &mut Tool, is_required: bool) {
    let mut schema = (*tool.input_schema).clone();
    // A tool that the account brings along may not know of it.
    let known = schema.entry("properties").or_insert_with(|| json!({}));
    let Some(known) = known.as_object_mut() else {
        return;
    };
    let folder = known
        .entry("cwd")
        .or_insert_with(|| json!({"type": "string", "maxLength": 1000, "description": CHECKOUT}));
    if !is_required {
        if let Some(Value::String(text)) = folder.get_mut("description") {
            text.push_str(HAS_A_DEFAULT);
        }
    } else if let Some(required) = schema
        .entry("required")
        .or_insert_with(|| json!([]))
        .as_array_mut()
    {
        required.push(json!("cwd"));
    }
    tool.input_schema = Arc::new(schema);
}

fn check_tool_definition() -> Tool {
    Tool::new(
        CHECK,
        "Run one build, test, lint or type-check command remotely on MachineStream, against the exact state of this checkout (committed, uncommitted and untracked files), and get back the command's own exit code and output. Use it instead of the shell for commands such as `cargo test`, `npx tsc --noEmit`, `pytest` or `go vet ./...`. Do not use it for commands that deploy, publish, change files, start a server or need secrets: run those yourself. If the result says the command was not run remotely, run it locally as written (that is a routing answer, not a failure). The same command on unchanged files returns the saved result at no cost. To run several commands at once, use `check_parallel`.",
        object(json!({
            "type": "object",
            "properties": {
                "command": {"type": "string", "minLength": 1, "maxLength": 2000, "description": "The command, as you would type it in a shell from the working folder (or from `cwd`). Example: `cargo test -p api`."},
                "cwd": {"type": "string", "maxLength": 1000, "description": CWD},
                "timeout_seconds": {"type": "integer", "minimum": 1, "maximum": 3600, "description": "Stop the command after this many seconds."},
                "commit": {"type": "string", "maxLength": 250, "description": "Run on exactly the files of this commit (an id, a branch or a tag) instead of the checkout's. The checkout is not touched. Good for another branch, a pull request that was fetched, or a commit without the changes on top of it."},
                "with": {"type": "array", "maxItems": 50, "items": {"type": "string", "minLength": 1, "maxLength": 500}, "description": "With `commit`: files or folders of the checkout that go onto the commit as they are now, named from the folder the command runs in. To see whether a new test catches the bug, run it on `HEAD` with only the test's file: it has to fail there."},
                "fresh": {"type": "boolean", "description": "Run again even if the same command already ran on exactly these files (bypasses the result cache)."},
                "times": {"type": "integer", "minimum": 2, "maximum": steady::MOST, "description": "Run it so many times on exactly the same files, one after another, and say how often it failed and which tests. For a test that may be flaky, and to see whether a repair of one holds. Each run costs what a check does, so make the command as narrow as it goes."},
                "max_output_lines": {"type": "integer", "minimum": 0, "maximum": 2000, "description": "How many of the last output lines to return. Default: 200 for a failing command, 30 for a passing one. The full output is always saved; read more with `run_output`."}
            },
            "required": ["command"],
            "additionalProperties": false
        })),
    )
    .with_title("Run a check remotely")
    .with_annotations(
        ToolAnnotations::new()
            .read_only(false)
            .destructive(false)
            .idempotent(true)
            .open_world(true),
    )
    .with_raw_output_schema(object(format::check_output_schema()))
}

fn check_parallel_tool_definition() -> Tool {
    Tool::new(
        CHECK_PARALLEL,
        "Run 2 to 8 build, test, lint or type-check commands at the same time on MachineStream, all against one snapshot of this checkout, and get one result per command with failures first. Use it to verify a change in one call (for example lint, types and tests together) instead of running the commands one after another. The same rules as `check` apply: no commands that deploy, publish, change files, start a server or need secrets, and a command that comes back as not run remotely should be run locally. For a single command, use `check`.",
        object(json!({
            "type": "object",
            "properties": {
                "checks": {
                    "type": "array", "minItems": 2, "maxItems": 8,
                    "description": "The commands to run at the same time.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "command": {"type": "string", "minLength": 1, "maxLength": 2000, "description": "The command, as you would type it in a shell."},
                            "cwd": {"type": "string", "maxLength": 1000, "description": "A folder to run this one in, when it is another one: relative to the call's `cwd`, or an absolute path."}
                        },
                        "required": ["command"],
                        "additionalProperties": false
                    }
                },
                "cwd": {"type": "string", "maxLength": 1000, "description": CWD},
                "timeout_seconds": {"type": "integer", "minimum": 1, "maximum": 3600, "description": "Stop each command after this many seconds."},
                "commit": {"type": "string", "maxLength": 250, "description": "Run on exactly the files of this commit (an id, a branch or a tag) instead of the checkout's. The checkout is not touched."},
                "with": {"type": "array", "maxItems": 50, "items": {"type": "string", "minLength": 1, "maxLength": 500}, "description": "With `commit`: files or folders of the checkout that go onto the commit as they are now, a new test for example."},
                "fresh": {"type": "boolean", "description": "Run again even if a command already ran on exactly these files."},
                "max_output_lines": {"type": "integer", "minimum": 0, "maximum": 2000, "description": "How many of the last output lines to return per command. Default: 60 for a failing command, 5 for a passing one."}
            },
            "required": ["checks"],
            "additionalProperties": false
        })),
    )
    .with_title("Run several checks at once")
    .with_annotations(
        ToolAnnotations::new()
            .read_only(false)
            .destructive(false)
            .idempotent(true)
            .open_world(true),
    )
    .with_raw_output_schema(object(format::parallel_output_schema()))
}

fn status_tool_definition() -> Tool {
    Tool::new(
        STATUS,
        "Report whether remote checks are ready here and what they cost: the signed-in account, whether remote checks and the extra languages are on, the credit balance and the price, the languages the account can run, whether this folder is a git checkout a snapshot can be taken of, and the last five runs. When something is missing it names the exact next step. Read-only and free. Use it before a first check, or when a check was not run remotely and you want to know why. It runs nothing: use `check` for that.",
        object(json!({
            "type": "object",
            "properties": {"cwd": {"type": "string", "maxLength": 1000, "description": CHECKOUT}},
            "additionalProperties": false
        })),
    )
    .with_title("Readiness and cost")
    .with_annotations(
        ToolAnnotations::new()
            .read_only(true)
            .idempotent(true)
            .open_world(true),
    )
    .with_raw_output_schema(object(status::output_schema()))
}

fn setup_tool_definition() -> Tool {
    Tool::new(
        SETUP,
        "Do the next missing step toward a working remote check. Safe to call again at any time. Not signed in: starts a browser sign-in and returns the link and code to give the user. Signed in with remote checks off: says what turning them on means (they are billed in Context Credits by run time), with the price and the balance, and turns them on only when called with `enable_remote_checks: true` after the user agreed. Already set up: says so and suggests a first check. It never turns anything on or spends credits without the explicit argument. Use it when `status` or a check result says something is missing. To only look, use `status`.",
        object(json!({
            "type": "object",
            "properties": {
                "enable_remote_checks": {"type": "boolean", "description": "Turn remote checks on for the account. Pass true only after the user agreed to the price."},
                "enable_more_languages": {"type": "boolean", "description": "Also turn on the extra languages (for example Java, .NET, Ruby, PHP, C and C++). Pass true only after the user agreed."},
                "cwd": {"type": "string", "maxLength": 1000, "description": CHECKOUT}
            },
            "additionalProperties": false
        })),
    )
    .with_title("Set up remote checks")
    .with_annotations(
        ToolAnnotations::new()
            .read_only(false)
            .destructive(false)
            .idempotent(true)
            .open_world(true),
    )
}

fn run_output_tool_definition() -> Tool {
    Tool::new(
        RUN_OUTPUT,
        "Read the saved output of an earlier check without running it again. Use it when a result was truncated, to search a long log with `grep`, or to look at an earlier run. Defaults to the latest run. Read-only, local and free. It cannot run a command: use `check` for that.",
        object(json!({
            "type": "object",
            "properties": {
                "run_id": {"type": "string", "description": "The run to read, from a check result or `status`. Default: the latest run with output."},
                "grep": {"type": "string", "maxLength": 500, "description": "Show only lines matching this regular expression (Rust regex syntax, case-sensitive; prefix with (?i) to ignore case)."},
                "context": {"type": "integer", "minimum": 0, "maximum": 20, "description": "Lines to show around each `grep` match. Default 0."},
                "head": {"type": "integer", "minimum": 1, "description": "Show the first N lines (or the first N matches with `grep`)."},
                "tail": {"type": "integer", "minimum": 1, "description": "Show the last N lines (or the last N matches with `grep`)."},
                "max_lines": {"type": "integer", "minimum": 1, "maximum": 2000, "description": "The most lines to return. Default 200."}
            },
            "additionalProperties": false
        })),
    )
    .with_title("Read a saved run")
    .with_annotations(
        ToolAnnotations::new()
            .read_only(true)
            .idempotent(true)
            .open_world(false),
    )
    .with_raw_output_schema(object(json!({
        "type": "object",
        "properties": {
            "run_id": {"type": "string"},
            "command": {"type": "string"},
            "result": {"type": "string"},
            "total_lines": {"type": "integer"},
            "shown_lines": {"type": "integer"},
            "matches": {"anyOf": [{"type": "integer"}, {"type": "null"}], "description": "Lines matching `grep`, before any limit."},
            "truncated": {"type": "boolean", "description": "Selected lines were left out to stay within max_lines."},
            "log_path": {"type": "string"}
        },
        "required": ["run_id", "total_lines", "shown_lines", "truncated"]
    })))
}

fn last_green_tool_definition() -> Tool {
    Tool::new(
        LAST_GREEN,
        "Show the last state of this checkout that passed its checks, and which files are different now. Use it when something that passed before fails now, to see what broke it (`diff: true` returns the changes themselves, from that state to now), or before you offer the user to go back. The exact files of each passing check are kept on this machine, uncommitted work included. Read-only, local and free. To put the files back, use `restore_last_green`.",
        object(json!({
            "type": "object",
            "properties": {
                "diff": {"type": "boolean", "description": "Also return what changed, as a patch from that state to the files as they are now."},
                "state": {"type": "string", "maxLength": 64, "description": "Look at this kept state instead, by its id (from a check result or from `older`)."},
                "command": {"type": "string", "maxLength": 2000, "description": "Look at the last state this command passed on, written exactly as it was run."},
                "cwd": {"type": "string", "maxLength": 1000, "description": CHECKOUT},
                "max_lines": {"type": "integer", "minimum": 1, "maximum": 2000, "description": "The most lines of the patch to return. Default 200."}
            },
            "additionalProperties": false
        })),
    )
    .with_title("Compare with the last state that passed")
    .with_annotations(
        ToolAnnotations::new()
            .read_only(true)
            .idempotent(true)
            .open_world(false),
    )
    .with_raw_output_schema(object(green::look_schema()))
}

fn restore_last_green_tool_definition() -> Tool {
    Tool::new(
        RESTORE_LAST_GREEN,
        "Put this checkout's files back to the last state that passed its checks, uncommitted work included. Use it only after the user asked to go back or agreed to it: it undoes everything that changed since, also what was good. The files as they are now are kept first, and `undo: true` brings them back. It never touches commits, branches, the staging area, the stash, files git ignores or files that look like credentials. Local and free. To look first, use `last_green`.",
        object(json!({
            "type": "object",
            "properties": {
                "state": {"type": "string", "maxLength": 64, "description": "Go back to this kept state instead, by its id (from `last_green`)."},
                "command": {"type": "string", "maxLength": 2000, "description": "Go back to the last state this command passed on, written exactly as it was run."},
                "undo": {"type": "boolean", "description": "Bring back the files the last restore replaced."},
                "cwd": {"type": "string", "maxLength": 1000, "description": CHECKOUT}
            },
            "additionalProperties": false
        })),
    )
    .with_title("Go back to the last state that passed")
    .with_annotations(
        ToolAnnotations::new()
            .read_only(false)
            .destructive(true)
            .idempotent(false)
            .open_world(false),
    )
    .with_raw_output_schema(object(green::restored_schema()))
}

fn proof_tool_definition() -> Tool {
    Tool::new(
        PROOF,
        "Say which checks passed on exactly the files of a commit, with Markdown for a pull request's description. Use it when you open a pull request, or before you tell the user that a commit is tested. When no check passed on exactly the commit, it names the files that make the difference, such as a new file that was never added. It runs nothing: to check, use `check`. Only checks that ran on MachineStream from this machine count, sent by this server or from your shell. Read-only, local and free.",
        object(json!({
            "type": "object",
            "properties": {
                "commit": {"type": "string", "maxLength": 250, "description": "The commit: an id, a branch or a tag. Default: the one that is checked out."},
                "cwd": {"type": "string", "maxLength": 1000, "description": CHECKOUT}
            },
            "additionalProperties": false
        })),
    )
    .with_title("Say what passed on a commit")
    .with_annotations(
        ToolAnnotations::new()
            .read_only(true)
            .idempotent(true)
            .open_world(false),
    )
    .with_raw_output_schema(object(green::proof_schema()))
}

fn bisect_tool_definition() -> Tool {
    Tool::new(
        BISECT,
        "Find the commit that broke a check. Give it the build, test, lint or type-check command that fails now. It runs on MachineStream on one commit after another, each with exactly its files, until the first one it fails on is known. The checkout is not touched, and nothing uncommitted in it matters. Use it when a check fails on a commit and nobody knows since when. For a bug that no test shows, write one that fails and give the command that runs it: a test that is not committed goes onto each commit as it is in the checkout. Do not use it for a failure that only uncommitted changes cause: `git diff HEAD` shows those. Each run is billed like a `check`. What is known of a commit is not run again, so a call that was cut off can be repeated and goes on where it was.",
        object(json!({
            "type": "object",
            "properties": {
                "command": {"type": "string", "minLength": 1, "maxLength": 2000, "description": "The command that fails, as you would type it in a shell. The narrower the better: one test file finds the same commit faster than the whole suite."},
                "cwd": {"type": "string", "maxLength": 1000, "description": CWD},
                "good": {"type": "string", "maxLength": 250, "description": "A commit it passed on (an id, a branch or a tag), such as the last release. Default: one is looked for, further back each time."},
                "bad": {"type": "string", "maxLength": 250, "description": "A commit it fails on. Default: the one that is checked out."},
                "with": {"type": "array", "maxItems": 50, "items": {"type": "string", "minLength": 1, "maxLength": 500}, "description": "Files or folders of the checkout that go onto each commit as they are now, named from the folder the command runs in: a test that was changed, for example. A new file that the command names goes by itself, and so do tests that are not committed, when the check does not fail without them."},
                "timeout_seconds": {"type": "integer", "minimum": 1, "maximum": 3600, "description": "Stop the command after this many seconds on each commit. That counts as a failure when it is stopped on the bad commit too, and elsewhere as a commit that cannot be checked."}
            },
            "required": ["command"],
            "additionalProperties": false
        })),
    )
    .with_title("Find the commit that broke it")
    .with_annotations(
        ToolAnnotations::new()
            .read_only(false)
            .destructive(false)
            .idempotent(true)
            .open_world(true),
    )
    .with_raw_output_schema(object(bisect::schema()))
}

const CHECK: &str = "check";
const CHECK_PARALLEL: &str = "check_parallel";
const STATUS: &str = "status";
const SETUP: &str = "setup";
const RUN_OUTPUT: &str = "run_output";
const BISECT: &str = "bisect";
const LAST_GREEN: &str = "last_green";
const RESTORE_LAST_GREEN: &str = "restore_last_green";
const PROOF: &str = "proof";
/// The tools that live on the kept states, and are not offered where none are kept.
const OF_KEPT_STATES: [&str; 3] = [LAST_GREEN, RESTORE_LAST_GREEN, PROOF];

/// This server's own tools, in the order they are listed.
pub fn builtin_tools() -> Vec<Tool> {
    vec![
        check_tool_definition(),
        check_parallel_tool_definition(),
        status_tool_definition(),
        setup_tool_definition(),
        run_output_tool_definition(),
        last_green_tool_definition(),
        restore_last_green_tool_definition(),
        proof_tool_definition(),
        bisect_tool_definition(),
    ]
}

/// Put the folders that a call of `name` names in the form its tool takes them. The call is about
/// the folder that comes back, and the `cwd` that is left in `args` starts there. `None`: nobody
/// said which folder, and the tool has an answer all the same.
fn placed(known: &Known, name: &str, args: &mut JsonObject) -> Result<Option<Here>, Unplaced> {
    let cwd = arg_string(args, "cwd")?.filter(|cwd| !cwd.trim().is_empty());
    match name {
        CHECK_PARALLEL => placed_together(known, cwd, args).map(Some),
        LAST_GREEN | RESTORE_LAST_GREEN | PROOF => {
            args.remove("cwd");
            known.here(cwd.as_deref(), true).map(Some)
        }
        STATUS | SETUP => {
            args.remove("cwd");
            match cwd {
                Some(cwd) => {
                    let here = known.here(Some(&cwd), true)?;
                    Ok(Some(here.itself()))
                }
                None if name == STATUS => known.of_the_session().map(Some),
                // What it does is for the account.
                None => or_none(known.of_the_session()),
            }
        }
        // By its id a run is found wherever it was.
        RUN_OUTPUT if args.contains_key("run_id") => Ok(None),
        RUN_OUTPUT => or_none(known.of_the_session()),
        _ => {
            let here = known.here(cwd.as_deref(), name != BISECT && is_of_now(args))?;
            put_cwd(args, here.cwd.clone());
            Ok(Some(here))
        }
    }
}

/// The folder `here`, for a tool that does without one.
fn or_none(here: Result<Here, Unplaced>) -> Result<Option<Here>, Unplaced> {
    match here {
        Err(Unplaced::No(_)) => Ok(None),
        here => here.map(Some),
    }
}

/// Whether a call is about the files as they are, and not about a commit: that one may have
/// folders that are not there now.
fn is_of_now(args: &JsonObject) -> bool {
    args.get("commit").is_none_or(Value::is_null)
}

/// [`placed`] for several commands, which all run on one snapshot. `cwd` is the call's own.
fn placed_together(
    known: &Known,
    cwd: Option<String>,
    args: &mut JsonObject,
) -> Result<Here, Unplaced> {
    let is_of_now = is_of_now(args);
    let mut together: Option<Here> = None;
    let mut add = |folder: Option<&str>| -> Result<Option<String>, Unplaced> {
        let here = known.here(folder, is_of_now)?;
        let first = together.get_or_insert_with(|| here.clone());
        if first.root != here.root {
            let (one, other) = (first.root.display(), here.root.display());
            return Err(Unplaced::No(format!(
                "the commands of one call run on one snapshot, and these are in different checkouts ({one} and {other}). Make a call for each"
            )));
        }
        Ok(here.cwd)
    };
    // The files that go onto a commit are named from there.
    let own = match &cwd {
        Some(cwd) => add(Some(cwd))?,
        None => None,
    };
    let checks = args.get_mut("checks").and_then(Value::as_array_mut);
    for check in checks.into_iter().flatten() {
        if check.is_string() {
            *check = json!({"command": check.take()});
        }
        let Some(check) = check.as_object_mut() else {
            continue;
        };
        let its = arg_string(check, "cwd")?.filter(|its| !its.trim().is_empty());
        let full = match (&cwd, its) {
            (Some(cwd), Some(its)) if !checkouts::is_absolute(&its) => Some(format!("{cwd}/{its}")),
            (cwd, its) => its.or_else(|| cwd.clone()),
        };
        put_cwd(check, add(full.as_deref())?);
    }
    put_cwd(args, own);
    // Without a command the tool says what it lacks.
    together.map_or_else(|| known.here(None, is_of_now), Ok)
}

fn put_cwd(args: &mut JsonObject, cwd: Option<String>) {
    match cwd {
        Some(cwd) => args.insert("cwd".to_string(), Value::String(cwd)),
        None => args.remove("cwd"),
    };
}

/// Where a result says what it costs, for a program between this server and a client. No model
/// gets to see it.
pub const BILLING_META: &str = "io.machinestream/billing";

/// What the call costs, by the structured form of its result.
fn costs(structured: &Value) -> Option<Value> {
    let one = |check: &Value| check.get("billing").cloned();
    let several = || {
        let checks: Vec<Value> = structured
            .get("checks")?
            .as_array()?
            .iter()
            .filter_map(one)
            .collect();
        let sum = structured.pointer("/summary/credits_estimated");
        Some(json!({"credits_estimated": sum, "checks": checks}))
    };
    one(structured).or_else(several)
}

/// What the agent reads: the text. Claude Code, Codex and VS Code show their model the JSON of a
/// result alone where it has some, and then nothing of the output of a failed check gets there.
fn text_alone(mut result: CallToolResult) -> CallToolResult {
    if let Some(structured) = result.structured_content.take() {
        if result.content.is_empty() {
            result.content = vec![ContentBlock::text(structured.to_string())];
        }
    }
    result
}

/// Name the checkout a result is about, in its second line. A first line that ends in a colon
/// belongs to what comes after it, and then the name goes to the end.
fn name_checkout(result: &mut CallToolResult, folder: &Path) {
    if let Some(Value::Object(structured)) = &mut result.structured_content {
        let name = folder.to_string_lossy();
        structured.entry("checkout").or_insert_with(|| json!(name));
    }
    let texts = result.content.iter_mut().find_map(|block| match block {
        ContentBlock::Text(text) => Some(&mut text.text),
        _ => None,
    });
    if let Some(text) = texts {
        let first = text.lines().next().unwrap_or_default();
        let at = match first.ends_with(':') {
            true => text.trim_end().len(),
            false => first.len(),
        };
        text.insert_str(at, &format!("\nCheckout: {}", folder.display()));
    }
}

/// Read a string argument.
fn arg_string(args: &JsonObject, name: &str) -> Result<Option<String>, String> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(format!("{name} must be a string")),
    }
}

fn arg_bool(args: &JsonObject, name: &str) -> Result<Option<bool>, String> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(format!("{name} must be true or false")),
    }
}

fn arg_integer(args: &JsonObject, name: &str, min: u64, max: u64) -> Result<Option<u64>, String> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => match value.as_u64().or_else(|| {
            value
                .as_f64()
                .filter(|number| number.fract() == 0.0 && *number >= 0.0)
                .map(|number| number as u64)
        }) {
            Some(number) if (min..=max).contains(&number) => Ok(Some(number)),
            _ => Err(format!("{name} must be a whole number from {min} to {max}")),
        },
    }
}

/// Reject arguments the tool does not have, so a typo is not silently ignored.
fn known_arguments(args: &JsonObject, known: &[&str]) -> Result<(), String> {
    match args.keys().find(|key| !known.contains(&key.as_str())) {
        Some(unknown) => Err(format!(
            "unknown argument {unknown}; this tool takes: {}",
            known.join(", ")
        )),
        None => Ok(()),
    }
}

fn command_argument(value: Option<String>) -> Result<String, String> {
    let command = value.ok_or("command is required")?;
    let command = command.trim();
    if command.is_empty() {
        return Err("command is required".to_string());
    }
    if command.len() > 2000 {
        return Err("command is longer than 2000 characters".to_string());
    }
    if command.contains('\0') {
        return Err("command is not valid text".to_string());
    }
    Ok(command.to_string())
}

/// The arguments of `check`.
#[derive(Debug, PartialEq)]
pub struct CheckArguments {
    pub spec: CheckSpec,
    pub timeout_seconds: Option<u64>,
    /// The name of a commit to run on, and what goes onto it.
    pub commit: Option<String>,
    pub with: Vec<String>,
    pub fresh: bool,
    /// Run it so many times, to see whether it always comes out the same.
    pub times: Option<u64>,
    pub max_output_lines: Option<usize>,
}

pub fn parse_check_arguments(args: &JsonObject) -> Result<CheckArguments, String> {
    known_arguments(
        args,
        &[
            "command",
            "cwd",
            "timeout_seconds",
            "commit",
            "with",
            "fresh",
            "times",
            "max_output_lines",
        ],
    )?;
    let (commit, with) = arg_commit(args)?;
    Ok(CheckArguments {
        spec: CheckSpec {
            command: command_argument(arg_string(args, "command")?)?,
            cwd: arg_string(args, "cwd")?.filter(|cwd| !cwd.trim().is_empty()),
        },
        timeout_seconds: arg_integer(args, "timeout_seconds", 1, 3600)?,
        commit,
        with,
        fresh: arg_bool(args, "fresh")?.unwrap_or(false),
        times: arg_integer(args, "times", 2, steady::MOST)?,
        max_output_lines: arg_integer(args, "max_output_lines", 0, 2000)?.map(|n| n as usize),
    })
}

/// The arguments of `check_parallel`.
#[derive(Debug, PartialEq)]
pub struct ParallelArguments {
    pub specs: Vec<CheckSpec>,
    /// The call's own folder. Those of the commands stand with them.
    pub cwd: Option<String>,
    pub timeout_seconds: Option<u64>,
    pub commit: Option<String>,
    pub with: Vec<String>,
    pub fresh: bool,
    pub max_output_lines: Option<usize>,
}

pub fn parse_parallel_arguments(args: &JsonObject) -> Result<ParallelArguments, String> {
    known_arguments(
        args,
        &[
            "checks",
            "cwd",
            "timeout_seconds",
            "commit",
            "with",
            "fresh",
            "max_output_lines",
        ],
    )?;
    let (commit, with) = arg_commit(args)?;
    let checks = args
        .get("checks")
        .and_then(Value::as_array)
        .ok_or("checks is required: a list of 2 to 8 {command, cwd?} objects")?;
    if !(2..=8).contains(&checks.len()) {
        return Err(format!(
            "checks takes 2 to 8 commands, not {} (for one command use check)",
            checks.len()
        ));
    }
    let mut specs = Vec::with_capacity(checks.len());
    for (index, item) in checks.iter().enumerate() {
        let place = |error: String| format!("checks[{index}]: {error}");
        let object = match item {
            Value::Object(object) => object.clone(),
            // A bare string is taken as the command.
            Value::String(command) => {
                let mut object = JsonObject::new();
                object.insert("command".into(), json!(command));
                object
            }
            _ => return Err(place("must be an object with a command".to_string())),
        };
        known_arguments(&object, &["command", "cwd"]).map_err(place)?;
        specs.push(CheckSpec {
            command: command_argument(arg_string(&object, "command").map_err(place)?)
                .map_err(place)?,
            cwd: arg_string(&object, "cwd")
                .map_err(place)?
                .filter(|cwd| !cwd.trim().is_empty()),
        });
    }
    Ok(ParallelArguments {
        specs,
        cwd: arg_string(args, "cwd")?.filter(|cwd| !cwd.trim().is_empty()),
        timeout_seconds: arg_integer(args, "timeout_seconds", 1, 3600)?,
        commit,
        with,
        fresh: arg_bool(args, "fresh")?.unwrap_or(false),
        max_output_lines: arg_integer(args, "max_output_lines", 0, 2000)?.map(|n| n as usize),
    })
}

/// The arguments of `run_output`.
pub fn parse_output_arguments(args: &JsonObject) -> Result<(Option<String>, OutputQuery), String> {
    known_arguments(
        args,
        &["run_id", "grep", "context", "head", "tail", "max_lines"],
    )?;
    let grep = match arg_string(args, "grep")?.filter(|pattern| !pattern.is_empty()) {
        Some(pattern) if pattern.len() > 500 => {
            return Err("grep is longer than 500 characters".to_string())
        }
        Some(pattern) => Some(
            regex::RegexBuilder::new(&pattern)
                .size_limit(1 << 20)
                .build()
                .map_err(|_| format!("grep is not a valid regular expression: {pattern}"))?,
        ),
        None => None,
    };
    let head = arg_integer(args, "head", 1, 1_000_000)?.map(|n| n as usize);
    let tail = arg_integer(args, "tail", 1, 1_000_000)?.map(|n| n as usize);
    if head.is_some() && tail.is_some() {
        return Err("give head or tail, not both".to_string());
    }
    Ok((
        arg_string(args, "run_id")?
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty() && id != "latest"),
        OutputQuery {
            grep,
            context: arg_integer(args, "context", 0, 20)?.unwrap_or(0) as usize,
            head,
            tail,
            max_lines: arg_integer(args, "max_lines", 1, 2000)?.unwrap_or(200) as usize,
        },
    ))
}

/// Read a string of at most `max` characters; an empty one is none.
fn arg_text(args: &JsonObject, name: &str, max: usize) -> Result<Option<String>, String> {
    let value = arg_string(args, name)?
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    match value {
        Some(value) if value.len() > max => Err(format!("{name} is longer than {max} characters")),
        value => Ok(value),
    }
}

/// Read a list of paths; one alone may stand without a list.
fn arg_paths(args: &JsonObject, name: &str) -> Result<Vec<String>, String> {
    let wrong = || format!("{name} must be a list of paths");
    let paths = match args.get(name) {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::String(path)) => vec![path.clone()],
        Some(Value::Array(paths)) => {
            let path = |path: &Value| path.as_str().map(str::to_string).ok_or_else(wrong);
            paths.iter().map(path).collect::<Result<_, _>>()?
        }
        Some(_) => return Err(wrong()),
    };
    match paths.iter().any(|path| path.trim().is_empty()) {
        true => Err(wrong()),
        false => Ok(paths),
    }
}

/// The commit a check is asked for on, and the files of the checkout that go onto it.
fn arg_commit(args: &JsonObject) -> Result<(Option<String>, Vec<String>), String> {
    let commit = arg_text(args, "commit", 250)?;
    let with = arg_paths(args, "with")?;
    if commit.is_none() && !with.is_empty() {
        return Err("with goes with commit: a check of the checkout has all of its files".into());
    }
    Ok((commit, with))
}

/// Which kept state `state` or `command` names; neither is the last that passed.
fn parse_ask(args: &JsonObject) -> Result<Ask, String> {
    let ask = Ask {
        state: arg_text(args, "state", 64)?,
        command: arg_text(args, "command", 2000)?,
    };
    if ask.state.is_some() && ask.command.is_some() {
        return Err("give state or command, not both".to_string());
    }
    Ok(ask)
}

/// The arguments of `last_green`: which state, whether with a patch, and how long a one.
pub fn parse_look_arguments(args: &JsonObject) -> Result<(Ask, bool, usize), String> {
    known_arguments(args, &["diff", "state", "command", "max_lines"])?;
    Ok((
        parse_ask(args)?,
        arg_bool(args, "diff")?.unwrap_or(false),
        arg_integer(args, "max_lines", 1, 2000)?.unwrap_or(200) as usize,
    ))
}

/// The arguments of `restore_last_green`; `None` is an undo.
pub fn parse_restore_arguments(args: &JsonObject) -> Result<Option<Ask>, String> {
    known_arguments(args, &["state", "command", "undo"])?;
    let ask = parse_ask(args)?;
    match arg_bool(args, "undo")? {
        Some(true) if ask != Ask::default() => Err(
            "undo takes no state and no command: it goes back to what the last restore replaced"
                .to_string(),
        ),
        Some(true) => Ok(None),
        _ => Ok(Some(ask)),
    }
}

/// The arguments of `bisect`.
pub fn parse_bisect_arguments(args: &JsonObject) -> Result<bisect::Ask, String> {
    const KNOWN: &[&str] = &["command", "cwd", "good", "bad", "with", "timeout_seconds"];
    known_arguments(args, KNOWN)?;
    Ok(bisect::Ask {
        command: command_argument(arg_string(args, "command")?)?,
        cwd: arg_string(args, "cwd")?.filter(|cwd| !cwd.trim().is_empty()),
        good: arg_text(args, "good", 250)?,
        bad: arg_text(args, "bad", 250)?,
        with: arg_paths(args, "with")?,
        timeout_seconds: arg_integer(args, "timeout_seconds", 1, 3600)?,
    })
}

/// The commit a check is asked for on, when it names one, with what goes onto it.
async fn commit_named(
    scope: &Scope,
    cwd: Option<&str>,
    name: Option<&str>,
    with: &[String],
) -> Result<Option<At>, String> {
    match name {
        Some(name) => At::named(&scope.root, cwd, name, with).await.map(Some),
        None => Ok(None),
    }
}

/// The argument of `proof`: which commit, when it is not the one that is checked out.
pub fn parse_proof_arguments(args: &JsonObject) -> Result<Option<String>, String> {
    known_arguments(args, &["commit"])?;
    arg_text(args, "commit", 250)
}

/// Turn what running checks say into progress notifications: the newest output lines, at
/// most about once a second.
async fn forward_progress(
    peer: Peer<RoleServer>,
    token: ProgressToken,
    commands: usize,
    mut events: UnboundedReceiver<CheckEvent>,
) {
    const EVERY: Duration = Duration::from_millis(800);
    let started = Instant::now();
    let mut last_sent: Option<Instant> = None;
    let mut last_value = 0.0_f64;
    let mut partial: Vec<Vec<u8>> = vec![Vec::new(); commands];
    let mut recent: Vec<VecDeque<String>> = vec![VecDeque::new(); commands];
    while let Some(event) = events.recv().await {
        let (index, urgent, said) = match event {
            CheckEvent::Output { index, bytes } => {
                for byte in bytes {
                    if byte == b'\n' {
                        let line = format::strip_ansi(&String::from_utf8_lossy(&partial[index]));
                        partial[index].clear();
                        let line = line.trim_end();
                        if !line.trim().is_empty() {
                            if recent[index].len() == 3 {
                                recent[index].pop_front();
                            }
                            recent[index].push_back(status::one_line(line, 200));
                        }
                    } else if partial[index].len() < 2048 {
                        partial[index].push(byte);
                    }
                }
                (
                    index,
                    false,
                    recent[index].iter().cloned().collect::<Vec<_>>().join("\n"),
                )
            }
            CheckEvent::Heartbeat { index } => (
                index,
                false,
                format!("still running ({} s)", started.elapsed().as_secs()),
            ),
            CheckEvent::Stage { index, message, .. } | CheckEvent::Notice { index, message } => {
                (index, true, message)
            }
            CheckEvent::LocalFallback { index, reason } => (
                index,
                true,
                format!("not run remotely ({reason}); running it on this machine"),
            ),
        };
        if said.is_empty() || (!urgent && last_sent.is_some_and(|at| at.elapsed() < EVERY)) {
            continue;
        }
        last_sent = Some(Instant::now());
        // Each value is larger than the one before, as the protocol asks.
        last_value = started.elapsed().as_secs_f64().max(last_value + 0.01);
        let message = if commands > 1 {
            format!("[{}] {said}", index + 1)
        } else {
            said
        };
        let _ = peer
            .notify_progress(
                ProgressNotificationParam::new(token.clone(), last_value).with_message(message),
            )
            .await;
    }
}

/// Remember that a check ran there, and how long it took: the one that is typed next goes by
/// that, and so does whether the next session finds the machine ready.
fn ran_there(engine: &Engine, result: &CheckResult, took: Option<f64>) {
    if result.place != Place::Remote {
        return;
    }
    let took = Duration::try_from_secs_f64(took.unwrap_or_default()).unwrap_or_default();
    let built = result.built && result.passed() == Some(true);
    let folder = engine.root.join(&result.cwd);
    routing::ran_there(&folder, &result.command, took, result.cached, built);
}

fn is_claude_code(client: &str) -> bool {
    client.contains("claude-code")
}

fn locked<T>(shared: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(|error| error.into_inner())
}

/// The folder that an HTTP request is for.
fn folder_by_header(allowed: &[PathBuf], extensions: &Extensions) -> Result<PathBuf, McpError> {
    let parts = extensions.get::<axum::http::request::Parts>();
    let header = parts.and_then(|parts| parts.headers.get(ROOT_HEADER));
    let asked = header.and_then(|value| value.to_str().ok()).map(str::trim);
    crate::http::resolve_root(allowed, asked.filter(|asked| !asked.is_empty()))
        .map_err(|reason| McpError::invalid_params(format!("X-MachineStream-Root {reason}"), None))
}

impl MachineStream {
    pub fn new(mut roots: Roots) -> Self {
        if let Roots::Allowed(allowed) = &mut roots {
            *allowed = allowed.drain(..).map(checkouts::whole).collect();
        }
        let mut start = Known::new(roots.own().map(Path::to_path_buf));
        start.is_named = !matches!(roots, Roots::Started(_));
        if let Roots::Allowed(allowed) = &roots {
            start.within = Some(allowed.clone());
        }
        Self {
            core: Arc::new(Core {
                roots,
                start,
                before: Mutex::new(Vec::new()),
                asking: Asking::default(),
                login: Login::new(),
                catalog: Catalog::new(),
                engines: tokio::sync::Mutex::new(HashMap::new()),
                peer: Mutex::new(None),
                last_listed: Mutex::new(None),
            }),
        }
    }

    /// Start reading the catalog, so the first `tools/list` finds it ready.
    pub async fn prefetch(&self) {
        if let Some(root) = self.core.start.started.as_deref() {
            let settings = Settings::resolve();
            if let Some(engine) = self.engine_for(&settings, root).await {
                self.core
                    .catalog
                    .refresh_if_stale(&engine, self.on_catalog_change());
            }
        }
    }

    /// Have the machine ready for the first check of the session that starts now ([`ready`]).
    pub fn get_ready(&self, client: Option<&str>) {
        let Some(root) = self.core.start.started.as_deref() else {
            return;
        };
        let in_claude_code = self.is_claude_codes_own() || client.is_some_and(is_claude_code);
        let (server, root) = (self.clone(), root.to_path_buf());
        tokio::spawn(async move {
            tokio::time::sleep(ready::A_SESSION).await;
            let may_go = || !in_claude_code || routing::claude::lets_checks_go(&root);
            if ready::take_turn_in(&root, may_go) {
                if let Some(engine) = server.engine_for(&Settings::resolve(), &root).await {
                    ready::prepare(&engine).await;
                }
            }
        });
    }

    async fn engine_for(&self, settings: &Settings, root: &Path) -> Option<Arc<Engine>> {
        let key = settings.api_key.as_deref()?;
        let name = format!(
            "{}\0{}\0{}",
            config::key_fingerprint(key),
            settings.api_url,
            root.display()
        );
        let mut engines = self.core.engines.lock().await;
        if let Some(engine) = engines.get(&name) {
            return Some(engine.clone());
        }
        let engine = Engine::connect(settings, root).await?;
        if engines.len() >= 256 {
            engines.clear();
        }
        engines.insert(name, engine.clone());
        Some(engine)
    }

    /// Whether Claude Code on this machine started this server for itself.
    fn is_claude_codes_own(&self) -> bool {
        self.core.roots.is_local() && routing::claude::started_us()
    }

    /// Where the files of passing checks are kept. Nowhere over HTTP: several accounts may
    /// share a folder there, and none is to put another state of its files in place.
    fn green(&self) -> Option<GreenStore> {
        let is_local = self.core.roots.is_local();
        is_local.then(GreenStore::enabled).flatten()
    }

    /// Whether the client's model has to say the folder with each call: always, unless somebody
    /// named one for this server. An agent of Claude Code may have a worktree of its own even then.
    fn asks_for_the_folder(&self, context: &RequestContext<RoleServer>) -> bool {
        let is_claude_code = |client: Implementation| is_claude_code(&client.name);
        match self.core.roots {
            Roots::Started(_) => true,
            Roots::Named(_) => context.client_info().is_some_and(is_claude_code),
            Roots::Allowed(_) => false,
        }
    }

    /// The folder a call is about, and its arguments as its tool takes them from there. `Err`: what
    /// the call is answered with instead.
    async fn place(
        &self,
        request: &CallToolRequestParams,
        context: &RequestContext<RoleServer>,
    ) -> Result<Result<(JsonObject, Option<Here>), CallToolResponse>, McpError> {
        let name = request.name.as_ref();
        let mut known = self.core.start.clone();
        if let Roots::Allowed(allowed) = &self.core.roots {
            known.started = Some(folder_by_header(allowed, &context.extensions)?);
        } else {
            let codex = checkouts::said_by_codex(&context.meta);
            known.said = codex.map_or_else(|| self.core.asking.said(request, context), Said::From);
        }
        let client = context.client_info();
        known.is_claude_code = client.is_some_and(|client| is_claude_code(&client.name));
        loop {
            let folders = match &known.said {
                Said::From(folder) => std::slice::from_ref(folder),
                Said::Has(folders) => folders,
                _ => &[],
            };
            {
                let mut before = locked(&self.core.before);
                let is_new = |folder: &&PathBuf| !before.contains(folder);
                let new: Vec<PathBuf> = folders.iter().filter(is_new).cloned().collect();
                before.extend(new);
                known.before.clone_from(&before);
            }
            let mut args = request.arguments.clone().unwrap_or_default();
            match placed(&known, name, &mut args) {
                Ok(here) => return Ok(Ok((args, here))),
                Err(Unplaced::No(why)) => {
                    return Ok(Err(tool_error(format!("{name} did nothing: {why}.")).into()))
                }
                Err(Unplaced::Ask) => match self.core.asking.ask(context).await {
                    Ok(said) => known.said = said,
                    Err(question) => return Ok(Err(question.into())),
                },
            }
        }
    }

    /// Who this request is for: the key of an HTTP request's `Authorization` header, else
    /// the process's own; and the folder it works in.
    async fn scope(&self, extensions: &Extensions) -> Result<Scope, McpError> {
        self.scope_in(extensions, None).await
    }

    /// [`Self::scope`] for a call that is about the folder `here`.
    async fn scope_in(
        &self,
        extensions: &Extensions,
        here: Option<PathBuf>,
    ) -> Result<Scope, McpError> {
        let parts = extensions.get::<axum::http::request::Parts>();
        let base = Settings::resolve();
        let (settings, root, http) = match (&self.core.roots, parts) {
            (Roots::Allowed(allowed), parts) => {
                let header = |name: &str| {
                    parts
                        .and_then(|parts| parts.headers.get(name))
                        .and_then(|value| value.to_str().ok())
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                };
                let bearer = header("authorization").and_then(|value| {
                    value
                        .strip_prefix("Bearer ")
                        .or_else(|| value.strip_prefix("bearer "))
                        .map(str::trim)
                        .filter(|token| !token.is_empty())
                });
                let settings = match bearer {
                    Some(key) => base.with_request_key(key.to_string()),
                    None => base,
                };
                let root = match here {
                    Some(here) => here,
                    None => folder_by_header(allowed, extensions)?,
                };
                (settings, root, true)
            }
            (Roots::Started(_) | Roots::Named(_), _) => {
                let own = || self.core.start.started.clone();
                // Nobody said where the session is, so this is for what holds anywhere.
                let root = here.or_else(own).unwrap_or_else(|| PathBuf::from("."));
                (base, root, false)
            }
        };
        let engine = self.engine_for(&settings, &root).await;
        let store = match (http, &settings.api_key) {
            (false, _) => RunStore::default(),
            // One account's runs are never shown to another.
            (true, Some(key)) => RunStore::at(
                config::cache_dir()
                    .join("accounts")
                    .join(config::key_fingerprint(key))
                    .join("runs"),
            ),
            (true, None) => RunStore::at(config::cache_dir().join("accounts").join("none")),
        };
        Ok(Scope {
            settings,
            root,
            engine,
            http,
            store,
            green: self.green(),
        })
    }

    /// Read the catalog now and tell the client when the tools it was last shown changed.
    async fn announce_changed_tools(&self, engine: &Arc<Engine>, peer: &Peer<RoleServer>) {
        let now = Value::Array(self.core.catalog.read_now(engine).await).to_string();
        let changed = self
            .core
            .last_listed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|listed| *listed != now);
        if changed {
            let _ = peer.notify_tool_list_changed().await;
        }
    }

    fn remember_peer(&self, peer: &Peer<RoleServer>) {
        *self.core.peer.lock().unwrap_or_else(|e| e.into_inner()) = Some(peer.clone());
    }

    /// What to do when a fresh read of the catalog differs from what was listed.
    fn on_catalog_change(&self) -> catalog::OnChange {
        let core = self.core.clone();
        Arc::new(move || {
            let peer = core.peer.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(peer) = peer {
                tokio::spawn(async move {
                    let _ = peer.notify_tool_list_changed().await;
                });
            }
        })
    }

    async fn run_with_progress(
        &self,
        engine: &Arc<Engine>,
        store: &RunStore,
        specs: &[CheckSpec],
        options: &RunOptions,
        context: &RequestContext<RoleServer>,
    ) -> Option<Vec<CheckResult>> {
        let (events, forwarder) = match context.meta.get_progress_token() {
            Some(token) => {
                let (sender, receiver): (UnboundedSender<CheckEvent>, _) =
                    tokio::sync::mpsc::unbounded_channel();
                let task = tokio::spawn(forward_progress(
                    context.peer.clone(),
                    token,
                    specs.len(),
                    receiver,
                ));
                (Some(sender), Some(task))
            }
            None => (None, None),
        };
        let results = tokio::select! {
            results = check::run_checks(engine, store, specs, options, events) => Some(results),
            // The client gave up on the call: dropping the run stops it.
            () = context.ct.cancelled() => None,
        };
        if let Some(forwarder) = forwarder {
            match &results {
                Some(_) => {
                    let _ = forwarder.await;
                }
                None => forwarder.abort(),
            }
        }
        results
    }

    async fn tool_check(
        &self,
        scope: Scope,
        args: JsonObject,
        context: &RequestContext<RoleServer>,
    ) -> CallToolResult {
        let arguments = match parse_check_arguments(&args) {
            Ok(arguments) => arguments,
            Err(error) => return tool_error(format!("check was not run: {error}.")),
        };
        let Some(engine) = scope.engine.clone() else {
            let result = check::not_signed_in(&arguments.spec);
            if arguments.times.is_some() {
                return repeat_declined(&result);
            }
            let rendered = format::render_check(&result, arguments.max_output_lines);
            return structured_result(rendered.text, format::structured_check(&result, false));
        };
        let (cwd, name) = (arguments.spec.cwd.as_deref(), arguments.commit.as_deref());
        let at = match commit_named(&scope, cwd, name, &arguments.with).await {
            Ok(at) => at,
            Err(error) => return tool_error(format!("check was not run: {error}.")),
        };
        let options = RunOptions {
            timeout_seconds: arguments.timeout_seconds,
            fresh: arguments.fresh,
            local_fallback: config::local_fallback_enabled() && !scope.http,
            tool: "check",
            green: scope.green.clone(),
            at,
            held: None,
            short_lived: false,
            sessions: !scope.http,
        };
        if let Some(times) = arguments.times {
            let (spec, most) = (&arguments.spec, arguments.max_output_lines);
            return self
                .check_again_and_again(&engine, &scope, spec, options, times, most, context)
                .await;
        }
        let specs = [arguments.spec];
        let Some(mut results) = self
            .run_with_progress(&engine, &scope.store, &specs, &options, context)
            .await
        else {
            return tool_error("check was cancelled before it finished.");
        };
        let result = results.remove(0);
        if !scope.http && result.at.is_none() {
            ran_there(&engine, &result, result.wall_seconds);
        }
        let rendered = format::render_check(&result, arguments.max_output_lines);
        structured_result(
            rendered.text,
            format::structured_check(&result, rendered.truncated),
        )
    }

    /// `check` with `times`: whether the command always comes out the same.
    #[allow(clippy::too_many_arguments)]
    async fn check_again_and_again(
        &self,
        engine: &Arc<Engine>,
        scope: &Scope,
        spec: &CheckSpec,
        options: RunOptions,
        times: u64,
        max_output_lines: Option<usize>,
        context: &RequestContext<RoleServer>,
    ) -> CallToolResult {
        let (events, inbox) = tokio::sync::mpsc::unbounded_channel();
        let forwarder = context
            .meta
            .get_progress_token()
            .map(|token| tokio::spawn(forward_progress(context.peer.clone(), token, 1, inbox)));
        let hears = |message: String| {
            let _ = events.send(CheckEvent::Notice { index: 0, message });
        };
        let is_of_the_checkout = options.at.is_none();
        let stop = mcp_client::frames::Stop::never();
        let runs = steady::run(engine, &scope.store, spec, options, times, &hears, stop);
        let done = tokio::select! {
            done = runs => Some(done),
            // Dropping them stops the one that is under way.
            () = context.ct.cancelled() => None,
        };
        if let Some(forwarder) = forwarder {
            forwarder.abort();
        }
        match done {
            None => tool_error("check was cancelled before all of its runs were made."),
            Some(Err(turned_away)) => repeat_declined(&turned_away),
            Some(Ok(report)) => {
                let last = report.runs.last();
                if let Some(last) = last.filter(|_| is_of_the_checkout && !scope.http) {
                    ran_there(engine, last, last.wall_seconds);
                }
                let mut structured = report.stands_for_it().map_or_else(
                    || json!({}),
                    |run| format::structured_check(run, report.truncated(max_output_lines)),
                );
                if report.ended.is_some() && report.first_failure().is_none() {
                    structured["passed"] = Value::Null;
                    structured["exit_code"] = Value::Null;
                }
                structured["repeated"] = report.structured();
                structured["billing"] = json!(report.billing());
                structured_result(report.text(max_output_lines, true), structured)
            }
        }
    }

    async fn tool_check_parallel(
        &self,
        scope: Scope,
        args: JsonObject,
        context: &RequestContext<RoleServer>,
    ) -> CallToolResult {
        let arguments = match parse_parallel_arguments(&args) {
            Ok(arguments) => arguments,
            Err(error) => return tool_error(format!("check_parallel was not run: {error}.")),
        };
        let started = Instant::now();
        let (cwd, name) = (arguments.cwd.as_deref(), arguments.commit.as_deref());
        let at = match commit_named(&scope, cwd, name, &arguments.with).await {
            Ok(at) => at,
            Err(error) => return tool_error(format!("check_parallel was not run: {error}.")),
        };
        let results = match scope.engine {
            None => arguments.specs.iter().map(check::not_signed_in).collect(),
            Some(engine) => {
                let options = RunOptions {
                    timeout_seconds: arguments.timeout_seconds,
                    fresh: arguments.fresh,
                    local_fallback: config::local_fallback_enabled() && !scope.http,
                    tool: "check_parallel",
                    green: scope.green.clone(),
                    at,
                    held: None,
                    short_lived: false,
                    sessions: !scope.http,
                };
                match self
                    .run_with_progress(&engine, &scope.store, &arguments.specs, &options, context)
                    .await
                {
                    Some(results) => {
                        // The whole call of one of them holds the others' time too.
                        let is_of_the_checkout = |result: &&CheckResult| result.at.is_none();
                        let own = results.iter().filter(is_of_the_checkout);
                        for result in own.filter(|_| !scope.http) {
                            ran_there(&engine, result, result.seconds);
                        }
                        results
                    }
                    None => return tool_error("check_parallel was cancelled before it finished."),
                }
            }
        };
        let wall = started.elapsed();
        let (text, truncated) = format::render_parallel(&results, wall, arguments.max_output_lines);
        structured_result(
            text,
            format::structured_parallel(&results, &truncated, wall),
        )
    }

    async fn tool_status(&self, scope: Scope, args: JsonObject) -> CallToolResult {
        if let Err(error) = known_arguments(&args, &[]) {
            return tool_error(format!("status takes no arguments ({error})."));
        }
        let newer = async {
            match scope.http {
                true => None,
                false => newer::newer().await,
            }
        };
        let (mut status, newer) = tokio::join!(
            Status::gather(
                &scope.settings,
                scope.engine.as_deref(),
                &scope.root,
                &scope.store,
            ),
            newer
        );
        status.newer = newer;
        if self.is_claude_codes_own() {
            status.sends_checks = routing::claude::sends_checks();
            status.is_there_twice = install::is_there_twice(&scope.root);
        }
        if !scope.http && status.ready() {
            routing::ready_again();
        }
        structured_result(status.text(), status.structured())
    }

    async fn tool_setup(
        &self,
        mut scope: Scope,
        args: JsonObject,
        context: &RequestContext<RoleServer>,
    ) -> CallToolResult {
        let parsed = known_arguments(&args, &["enable_remote_checks", "enable_more_languages"])
            .and_then(|()| {
                Ok((
                    arg_bool(&args, "enable_remote_checks")?,
                    arg_bool(&args, "enable_more_languages")?,
                ))
            });
        let (enable, more) = match parsed {
            Ok(parsed) => parsed,
            Err(error) => return tool_error(format!("setup did nothing: {error}.")),
        };
        let mut said: Vec<String> = Vec::new();

        if scope.engine.is_none() {
            if scope.http {
                return structured_result(
                    "Not signed in: this server takes the account's key from each request. Send the header `Authorization: Bearer <your MachineStream API key>` and call setup again.",
                    json!({"ready": false, "state": "needs_authorization_header", "signed_in": false,
                        "next_step": "Send Authorization: Bearer <API key> with each request."}),
                );
            }
            let (pending, state) = match self.core.login.begin(&scope.settings.api_url).await {
                Ok(started) => started,
                Err(reason) => {
                    return tool_error(format!("setup could not start the sign-in: {reason}."))
                }
            };
            self.offer_sign_in_link(context, &pending);
            match self.wait_for_sign_in(state, context).await {
                LoginState::Done(email) => {
                    self.core.login.clear();
                    said.push(match email {
                        Some(email) => format!("Signed in as {email}."),
                        None => "Signed in.".to_string(),
                    });
                    let here = Some(scope.root.clone());
                    let again = self.scope_in(&context.extensions, here);
                    scope = match again.await {
                        Ok(scope) => scope,
                        Err(error) => return tool_error(error.message.to_string()),
                    };
                }
                LoginState::Failed(reason) => {
                    self.core.login.clear();
                    return tool_error(format!(
                        "The sign-in did not complete: {reason}. Call setup to start again."
                    ));
                }
                LoginState::Waiting(_) | LoginState::Idle => {
                    return structured_result(
                        format!(
                            "Not signed in yet. {}\nThe approval is being watched for in the background, so the next setup call picks it up.",
                            setup::sign_in_text(&pending)
                        ),
                        json!({
                            "ready": false,
                            "state": "waiting_for_sign_in",
                            "signed_in": false,
                            "verification_uri": pending.verification_uri,
                            "user_code": pending.user_code,
                            "expires_in_seconds": pending.expires_in,
                            "next_step": "Give the user the link and the code, then call setup again.",
                        }),
                    );
                }
            }
        }
        let Some(engine) = scope.engine.clone() else {
            return tool_error(
                "Signed in, but the saved login could not be read. Call setup again.",
            );
        };
        if !said.is_empty() {
            // Just signed in: the account's catalog may add tools to what was listed.
            self.announce_changed_tools(&engine, &context.peer).await;
        }

        let checks = match engine.refresh_status().await {
            Ok(checks) => checks,
            Err(mcp_types::Error::Http {
                status: 401 | 403, ..
            }) => {
                return structured_result(
                    format!("The service did not accept this credential. Run `{} login` in a terminal (or correct MACHINESTREAM_API_KEY), then call setup again.", install::called()),
                    json!({"ready": false, "state": "credential_rejected", "signed_in": false,
                        "next_step": format!("Run {} login, then call setup again.", install::called())}),
                )
            }
            Err(error) => {
                return tool_error(format!(
                    "setup could not read the account's settings: {}. Try again shortly.",
                    status::short_error(&engine.redact(&error.to_string()))
                ))
            }
        };
        let (workspace, _) = engine.scope().await;
        let project =
            mcp_tools::domains::remote_checks::local_languages(Some(&scope.root), &checks);
        let (_, extra_names) = status::language_names(&checks);
        let first = status::first_check(&scope.settings, &scope.root);

        // What to change: only what the caller asked for, by name.
        let turn_on = enable == Some(true) && !checks.enabled;
        let turn_on_more = more == Some(true) && checks.more_engines != Some(true);
        if !checks.enabled && !checks.available {
            return structured_result(
                [
                    said.join(" "),
                    "Remote checks are unavailable for this account. Run checks locally."
                        .to_string(),
                ]
                .join(" ")
                .trim()
                .to_string(),
                json!({"ready": false, "state": "unavailable", "signed_in": true,
                    "next_step": "Run checks locally."}),
            );
        }
        if !checks.enabled && !turn_on {
            let mut lines = said;
            lines.push("Remote checks are off for this account.".to_string());
            lines.push("Turning them on means: build, test, lint and type-check commands sent with `check` run remotely on a snapshot of this checkout, billed in Context Credits by run time.".to_string());
            lines.push(format!("Price: {}", checks.price_line()));
            if let Some(balance) = checks.balance_line() {
                lines.push(format!("Balance: {balance}."));
            }
            if let Some(project) = &project {
                lines.push(format!("This project: {}", project.summary()));
            }
            let extra = if extra_names.is_empty() {
                String::new()
            } else {
                format!(
                    " Add enable_more_languages: true for {}.",
                    extra_names.join(", ")
                )
            };
            lines.push(format!(
                "Next: ask the user, then call setup with enable_remote_checks: true to turn them on.{extra} Details: {}",
                config::PRICING_URL
            ));
            return structured_result(
                lines.join("\n"),
                json!({
                    "ready": false,
                    "state": "remote_checks_off",
                    "signed_in": true,
                    "remote_checks": "off",
                    "more_languages": checks.more_engines,
                    "price": checks.price_line(),
                    "credits_per_10s": checks.pricing.as_ref().map(|price| price.credits_per_10s),
                    "credits_available": checks.credits.as_ref().and_then(|credits| credits.available),
                    "next_step": "Ask the user, then call setup with enable_remote_checks: true.",
                }),
            );
        }
        let mut checks = checks;
        if turn_on || turn_on_more {
            let changed = mcp_tools::domains::remote_checks::settings(
                &engine.client,
                workspace.as_deref(),
                turn_on.then_some(true),
                turn_on_more.then_some(true),
            )
            .await;
            match changed {
                Ok(now) => {
                    engine.remember_status(&now);
                    if turn_on && now.enabled {
                        said.push("Remote checks are now on for this account.".to_string());
                    }
                    if turn_on_more && now.more_engines == Some(true) {
                        said.push("The extra languages are now on.".to_string());
                    }
                    checks = now;
                    self.announce_changed_tools(&engine, &context.peer).await;
                }
                Err(error) => {
                    return tool_error(format!(
                        "setup could not change the account's settings: {}. Nothing was turned on.",
                        status::short_error(&engine.redact(&error.to_string()))
                    ))
                }
            }
        }
        if !checks.enabled {
            return tool_error(
                "Remote checks are still off: the service did not apply the change. Try again shortly.",
            );
        }
        if !scope.http {
            routing::ready_again();
        }
        let checkout = status::Checkout::inspect(&scope.root).await;
        let mut lines = said;
        let ready = checkout.snapshot;
        lines.push(if ready {
            "Ready: remote checks are on and this checkout can be snapshotted.".to_string()
        } else {
            format!(
                "Remote checks are on, but no snapshot can be taken here: {}.",
                checkout
                    .problem
                    .as_deref()
                    .unwrap_or("this folder is not a git checkout")
            )
        });
        lines.push(format!("Price: {}", checks.price_line()));
        if let Some(balance) = checks.balance_line() {
            lines.push(format!("Balance: {balance}."));
        }
        if checks.more_engines != Some(true) && !extra_names.is_empty() {
            lines.push(format!(
                "Extra languages are off ({}). When the user wants them, call setup with enable_more_languages: true.",
                extra_names.join(", ")
            ));
        }
        if self.is_claude_codes_own() && routing::claude::sends_checks() == Some(false) {
            lines.push(format!(
                "Claude Code can send the checks it types there by itself, without a permission question. Tell the user: they turn it on with `{}` in a terminal.",
                routing::cli::turn_on_command()
            ));
        }
        let next = if ready {
            status::call_check(first.as_deref())
        } else {
            "Start the server inside a git repository, then call check.".to_string()
        };
        lines.push(format!("Next: {next}"));
        structured_result(
            lines.join("\n"),
            json!({
                "ready": ready,
                "state": if ready { "ready" } else { "no_checkout" },
                "signed_in": true,
                "remote_checks": "on",
                "more_languages": checks.more_engines,
                "price": checks.price_line(),
                "credits_per_10s": checks.pricing.as_ref().map(|price| price.credits_per_10s),
                "credits_available": checks.credits.as_ref().and_then(|credits| credits.available),
                "next_step": next,
            }),
        )
    }

    /// Show the sign-in link through the client's own URL prompt, when it has one. The
    /// call does not wait on it: the approval is watched for either way.
    fn offer_sign_in_link(&self, context: &RequestContext<RoleServer>, pending: &setup::Pending) {
        use rmcp::service::ElicitationMode;
        let peer = context.peer.clone();
        if !peer
            .supported_elicitation_modes()
            .contains(&ElicitationMode::Url)
        {
            return;
        }
        let Ok(url) = pending.verification_uri.parse::<url::Url>() else {
            return;
        };
        let message = format!(
            "Sign in to MachineStream to run checks remotely. Approve the code {}.",
            pending.user_code
        );
        let id = format!("machinestream-sign-in-{}", pending.user_code);
        tokio::spawn(async move {
            let _ = peer
                .elicit_url_with_timeout(message, url, id, Some(setup::wait_in_call()))
                .await;
        });
    }

    /// Wait for the approval inside the call, saying so now and then when the client asked
    /// for progress.
    async fn wait_for_sign_in(
        &self,
        state: tokio::sync::watch::Receiver<LoginState>,
        context: &RequestContext<RoleServer>,
    ) -> LoginState {
        let token = context.meta.get_progress_token();
        let started = Instant::now();
        loop {
            let left = setup::wait_in_call().saturating_sub(started.elapsed());
            if left.is_zero() {
                return state.borrow().clone();
            }
            let step = left.min(Duration::from_secs(5));
            let now = tokio::select! {
                now = setup::wait(state.clone(), step) => now,
                () = context.ct.cancelled() => return state.borrow().clone(),
            };
            if !matches!(now, LoginState::Waiting(_)) {
                return now;
            }
            if let Some(token) = &token {
                let _ = context
                    .peer
                    .notify_progress(
                        ProgressNotificationParam::new(
                            token.clone(),
                            started.elapsed().as_secs_f64(),
                        )
                        .with_total(setup::wait_in_call().as_secs_f64())
                        .with_message("waiting for the sign-in to be approved in the browser"),
                    )
                    .await;
            }
        }
    }

    fn tool_run_output(&self, scope: &Scope, args: JsonObject) -> CallToolResult {
        let store = &scope.store;
        let (run_id, query) = match parse_output_arguments(&args) {
            Ok(parsed) => parsed,
            Err(error) => return tool_error(format!("run_output read nothing: {error}.")),
        };
        let record = match &run_id {
            Some(id) => match store.get(id) {
                Some(record) => record,
                None => {
                    return tool_error(format!(
                        "There is no saved run {id}. Runs are listed by status; the newest 50 are kept."
                    ))
                }
            },
            None => match store.latest_with_output(checkouts::top_of(&scope.root).as_deref()) {
                Some(record) => record,
                None => {
                    return tool_error(
                        "There is no saved run of this session with output yet. Run check first, or name a run by its run_id: status lists them.",
                    )
                }
            },
        };
        // The runs of every project are kept together.
        let named = |mut result: CallToolResult| {
            if !record.checkout.is_empty() {
                name_checkout(&mut result, Path::new(&record.checkout));
            }
            result
        };
        let Some(text) = store.read_log(&record.id) else {
            return named(structured_result(
                format!(
                    "Run {} ({}: {}) has no saved output.",
                    record.id,
                    status::one_line(&record.command, 120),
                    record.result_word()
                ),
                json!({"run_id": record.id, "command": record.command, "result": record.result_word(),
                    "total_lines": 0, "shown_lines": 0, "matches": null, "truncated": false}),
            ));
        };
        let selection = format::select_lines(&text, &query);
        let shown = selection.lines.iter().flatten().count();
        let mut header = format!(
            "Run {} ({}: {}, {}). Showing {shown} of {}",
            record.id,
            status::one_line(&record.command, 120),
            record.result_word(),
            format::age_text(&record.started_at, chrono::Utc::now()),
            format::lines_text(selection.total_lines)
        );
        if query.grep.is_some() {
            header.push_str(&format!(" ({} matching)", selection.matches));
        }
        header.push('.');
        if selection.truncated {
            header.push_str(
                " More were left out: narrow with grep, head or tail, or raise max_lines.",
            );
        }
        let body = format::render_selection(&selection);
        let log_path = store.log_path(&record.id);
        let mut text = format!("{header}\nAll of it is in {}", log_path.display());
        if !body.is_empty() {
            text.push_str(&format!("\n{body}"));
        }
        named(structured_result(
            text,
            json!({
                "run_id": record.id,
                "command": record.command,
                "result": record.result_word(),
                "total_lines": selection.total_lines,
                "shown_lines": shown,
                "matches": query.grep.as_ref().map(|_| selection.matches),
                "truncated": selection.truncated,
                "log_path": log_path.to_string_lossy(),
            }),
        ))
    }

    async fn tool_last_green(&self, scope: &Scope, args: JsonObject) -> CallToolResult {
        let (ask, diff, max_lines) = match parse_look_arguments(&args) {
            Ok(parsed) => parsed,
            Err(error) => return tool_error(format!("last_green looked at nothing: {error}.")),
        };
        let Some(store) = &scope.green else {
            return tool_error(green_is_off(scope));
        };
        match store.look(&scope.root, &ask, diff.then_some(false)).await {
            Ok(look) => structured_result(
                green::look_text(&look, Reader::Agent, chrono::Utc::now(), max_lines),
                green::look_structured(&look, max_lines),
            ),
            Err(error) => tool_error(format!("last_green has no answer: {error}.")),
        }
    }

    async fn tool_proof(&self, scope: &Scope, args: JsonObject) -> CallToolResult {
        let commit = match parse_proof_arguments(&args) {
            Ok(commit) => commit,
            Err(error) => return tool_error(format!("proof looked at nothing: {error}.")),
        };
        let Some(store) = &scope.green else {
            return tool_error(green_is_off(scope));
        };
        let took = |seen: &green::Seen| scope.store.seconds_of(&seen.run_id);
        match store.proof(&scope.root, commit.as_deref()).await {
            Ok(proof) => structured_result(
                green::proof_text(&proof, &took, Reader::Agent, chrono::Utc::now()),
                green::proof_structured(&proof, &took),
            ),
            Err(error) => tool_error(format!("proof has no answer: {error}.")),
        }
    }

    async fn tool_bisect(
        &self,
        scope: &Scope,
        args: JsonObject,
        context: &RequestContext<RoleServer>,
    ) -> CallToolResult {
        let ask = match parse_bisect_arguments(&args) {
            Ok(ask) => ask,
            Err(error) => return tool_error(format!("bisect looked at nothing: {error}.")),
        };
        let Some(engine) = &scope.engine else {
            let why = "bisect looked at nothing: this machine is not signed in to MachineStream. Call setup to sign in.";
            return tool_error(why);
        };
        let (events, inbox) = tokio::sync::mpsc::unbounded_channel();
        let forwarder = context
            .meta
            .get_progress_token()
            .map(|token| tokio::spawn(forward_progress(context.peer.clone(), token, 1, inbox)));
        let hears = |said: bisect::Said<'_>| {
            let message = said.line();
            let _ = events.send(CheckEvent::Notice { index: 0, message });
        };
        let (store, green) = (&scope.store, scope.green.clone());
        let stop = mcp_client::frames::Stop::never();
        let found = tokio::select! {
            found = bisect::find(engine, store, green, !scope.http, &ask, &hears, stop) => Some(found),
            // Dropping the search stops the run it is waiting for.
            () = context.ct.cancelled() => None,
        };
        if let Some(forwarder) = forwarder {
            forwarder.abort();
        }
        // Whoever comes over the network reads what checks say, and not the files themselves.
        let found = found.map(|found| {
            found.map(|mut report| {
                report.patch.take_if(|_| scope.http);
                report
            })
        });
        match found {
            Some(Ok(report)) => structured_result(
                report.text(Reader::Agent, chrono::Utc::now()),
                report.structured(),
            ),
            Some(Err(error)) => {
                tool_error(format!("bisect has no answer: {}.", engine.redact(&error)))
            }
            None => tool_error(
                "bisect was cancelled before it was done. Called again, it goes on where it was.",
            ),
        }
    }

    /// `folder` is the one that was named, in the checkout of `scope`.
    async fn tool_restore_last_green(
        &self,
        scope: &Scope,
        args: JsonObject,
        folder: &Path,
    ) -> CallToolResult {
        let ask = match parse_restore_arguments(&args) {
            Ok(ask) => ask,
            Err(error) => {
                return tool_error(format!("restore_last_green changed nothing: {error}."))
            }
        };
        let Some(store) = &scope.green else {
            return tool_error(green_is_off(scope));
        };
        // It may be a copy of the checkout, for an agent to work in, and then that one is meant.
        if green::ignores(folder).await {
            return tool_error(format!(
                "restore_last_green changed nothing: git ignores {}, so its files are none of the checkout. Call it again with a `cwd` that belongs to the checkout, when that is the one to change.",
                folder.display()
            ));
        }
        // In a task of its own: a client that stops waiting does not stop it halfway.
        let (store, root) = (store.clone(), scope.root.clone());
        let done = tokio::spawn(async move {
            match &ask {
                Some(ask) => store.restore(&root, ask).await,
                None => store.undo(&root).await,
            }
        })
        .await;
        match done.unwrap_or_else(|error| Err(format!("it was stopped ({error})"))) {
            Ok(done) => structured_result(
                green::restored_text(&done, Reader::Agent, chrono::Utc::now()),
                green::restored_structured(&done),
            ),
            Err(error) => tool_error(format!("restore_last_green did not go back: {error}.")),
        }
    }

    /// Run a tool the account's catalog defines, through the engine.
    async fn tool_catalog(
        &self,
        scope: Scope,
        name: &str,
        mut args: JsonObject,
        context: &RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let unknown = || {
            McpError::invalid_params(
                format!(
                    "Unknown tool {name}. This server has: {}.",
                    catalog::BUILTIN.join(", ")
                ),
                None,
            )
        };
        let Some(engine) = scope.engine else {
            return Err(unknown());
        };
        let Some(tool) = engine.catalog_tool(name).await else {
            return Err(unknown());
        };
        // One that does not know of a folder runs at the top of the checkout.
        if tool.input_schema.pointer("/properties/cwd").is_none() {
            args.remove("cwd");
        }
        let channel = Arc::new(crate::peer::ProgressChannel::new(context.peer.clone()));
        let token = context
            .meta
            .get_progress_token()
            .and_then(|token| serde_json::to_value(token).ok());
        let peer = mcp_tools::peer::CallPeer::new(channel, token, false);
        let run = mcp_tools::peer::run_with_call_peer(
            peer,
            mcp_tools::domains::hosted_tools::run(
                &engine.client,
                &engine.session,
                &tool,
                Value::Object(args),
            ),
        );
        let result = tokio::select! {
            result = run => result,
            () = context.ct.cancelled() => return Ok(tool_error(format!("{name} was cancelled before it finished."))),
        };
        Ok(crate::peer::convert_result(result))
    }
}

/// Why there are no kept states to look at.
fn green_is_off(scope: &Scope) -> String {
    if scope.http {
        "States that passed are kept only by a server that runs on your own machine.".to_string()
    } else {
        format!(
            "States that passed are not kept here: {}=off.",
            config::ENV_LAST_GREEN
        )
    }
}

impl ServerHandler for MachineStream {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_tool_list_changed()
                .enable_resources()
                .enable_prompts()
                .enable_experimental_with(std::collections::BTreeMap::from([(
                    checkouts::CODEX_SAYS_WHERE.to_string(),
                    JsonObject::new(),
                )]))
                .build(),
        )
        .with_server_info(
            Implementation::new(SERVER_NAME, env!("CARGO_PKG_VERSION"))
                .with_title(SERVER_TITLE)
                .with_description(
                    "Remote builds, tests, lints and type checks for AI coding agents.",
                ),
        )
        .with_instructions(instructions(
            self.green().is_some(),
            self.is_claude_codes_own() && routing::claude::on(),
        ))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        self.remember_peer(&context.peer);
        let scope = self.scope(&context.extensions).await?;
        let mut tools = builtin_tools();
        if scope.green.is_none() {
            tools.retain(|tool| !OF_KEPT_STATES.contains(&tool.name.as_ref()));
        }
        let mut listed = Value::Array(Vec::new()).to_string();
        if let Some(engine) = &scope.engine {
            let entries = self
                .core
                .catalog
                .for_listing(engine, self.on_catalog_change())
                .await;
            listed = Value::Array(entries.clone()).to_string();
            tools.extend(
                entries
                    .into_iter()
                    .filter_map(|entry| serde_json::from_value::<Tool>(entry).ok())
                    .filter(|tool| !catalog::is_builtin(&tool.name)),
            );
        }
        *self
            .core
            .last_listed
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(listed);
        let is_required = self.asks_for_the_folder(&context);
        tools
            .iter_mut()
            .filter(|tool| is_about_a_checkout(&tool.name))
            .for_each(|tool| ask_for_the_folder(tool, is_required));
        for tool in &mut tools {
            let names_one = is_about_a_checkout(&tool.name) || tool.name == RUN_OUTPUT;
            match &mut tool.output_schema {
                // A tool that names a form for its result has to give it.
                form if !config::structured_results() => *form = None,
                Some(form) if names_one => {
                    let known = Arc::make_mut(form).entry("properties");
                    known.or_insert_with(|| json!({}))["checkout"] = json!({
                        "type": "string", "description": "The top folder of the checkout it is about."});
                }
                _ => {}
            }
        }
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        self.remember_peer(&context.peer);
        let (args, here) = match self.place(&request, &context).await? {
            Ok(placed) => placed,
            Err(answer) => return Ok(answer),
        };
        let name = request.name.as_ref();
        let checkout = here
            .as_ref()
            .filter(|_| is_about_a_checkout(name) || name == STATUS);
        let checkout = checkout.and_then(|here| checkouts::checkout_of(&here.root));
        let checkout = checkout.map(Path::to_path_buf);
        let folder = here.as_ref().map(|here| here.clone().itself().root);
        let here = here.map(|here| here.root);
        let scope = self.scope_in(&context.extensions, here).await?;
        let started = Instant::now();
        let mut result = match name {
            CHECK => self.tool_check(scope, args, &context).await,
            CHECK_PARALLEL => self.tool_check_parallel(scope, args, &context).await,
            STATUS => self.tool_status(scope, args).await,
            SETUP => self.tool_setup(scope, args, &context).await,
            RUN_OUTPUT => self.tool_run_output(&scope, args),
            LAST_GREEN => self.tool_last_green(&scope, args).await,
            RESTORE_LAST_GREEN => {
                let folder = folder.unwrap_or_else(|| scope.root.clone());
                self.tool_restore_last_green(&scope, args, &folder).await
            }
            PROOF => self.tool_proof(&scope, args).await,
            BISECT => self.tool_bisect(&scope, args, &context).await,
            other => self.tool_catalog(scope, other, args, &context).await?,
        };
        tracing::debug!(
            tool = %request.name,
            seconds = started.elapsed().as_secs_f64(),
            is_error = result.is_error.unwrap_or(false),
            "tool call"
        );
        if let Some(checkout) = checkout {
            name_checkout(&mut result, &checkout);
        }
        if let Some(costs) = result.structured_content.as_ref().and_then(costs) {
            let meta = result.meta.get_or_insert_default();
            meta.insert(BILLING_META.to_string(), costs);
        }
        if !config::structured_results() {
            result = text_alone(result);
        }
        Ok(result.into())
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        builtin_tools().into_iter().find(|tool| tool.name == name)
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        let now = chrono::Utc::now();
        let scope = self.scope(&context.extensions).await?;
        let store = &scope.store;
        let resources = store
            .list()
            .into_iter()
            .filter(|run| store.log_path(&run.id).is_file())
            .map(|run| {
                Resource::new(
                    format!("{RUN_URI_PREFIX}{}", run.id),
                    status::one_line(&run.command, 80),
                )
                .with_title(format!("Run {}", run.id))
                .with_description(format!(
                    "{}, {}, {}",
                    run.result_word(),
                    run.place,
                    format::age_text(&run.started_at, now)
                ))
                .with_mime_type("text/plain")
                .with_size(run.bytes)
            })
            .collect();
        Ok(ListResourcesResult::with_all_items(resources))
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, McpError> {
        Ok(ListResourceTemplatesResult::with_all_items(
            vec![ResourceTemplate::new(
                format!("{RUN_URI_PREFIX}{{run_id}}"),
                "run-output",
            )
            .with_title("Saved run output")
            .with_description(
                "The full output of a saved check, by its run id (see a check result or status).",
            )
            .with_mime_type("text/plain")],
        ))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        /// A resource carries at most this much of a run (its newest part).
        const MAX_RESOURCE_BYTES: usize = 1 << 20;
        let not_found =
            || McpError::resource_not_found(format!("no saved run at {}", request.uri), None);
        let id = request
            .uri
            .strip_prefix(RUN_URI_PREFIX)
            .ok_or_else(not_found)?;
        let scope = self.scope(&context.extensions).await?;
        let mut text = scope.store.read_log(id).ok_or_else(not_found)?;
        if text.len() > MAX_RESOURCE_BYTES {
            let mut cut = text.len() - MAX_RESOURCE_BYTES;
            while !text.is_char_boundary(cut) {
                cut += 1;
            }
            let cut = text[cut..]
                .find('\n')
                .map_or(cut, |offset| cut + offset + 1);
            text = format!(
                "[the first {cut} bytes are left out; the whole output is in the run's log file]\n{}",
                &text[cut..]
            );
        }
        Ok(ReadResourceResult::new(vec![ResourceContents::text(text, request.uri.clone())]).into())
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        Ok(ListPromptsResult::with_all_items(vec![
            verify_prompt(),
            broke_prompt(),
        ]))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, McpError> {
        let argument = |name: &str| {
            let given = request.arguments.as_ref()?.get(name)?.as_str()?.trim();
            (!given.is_empty()).then(|| status::one_line(given, 300))
        };
        let (text, about) = match request.name.as_str() {
            VERIFY_PROMPT => (
                verify_prompt_text(argument("scope").as_deref()),
                "Find this project's checks, run them remotely at once, and summarise the failures.",
            ),
            BROKE_PROMPT => (
                broke_prompt_text(argument("check").as_deref()),
                "Find out whether an uncommitted change or a commit broke a check, and which one.",
            ),
            other => {
                return Err(McpError::invalid_params(
                    format!(
                        "Unknown prompt {other}. This server has: {VERIFY_PROMPT}, {BROKE_PROMPT}."
                    ),
                    None,
                ))
            }
        };
        let message = PromptMessage::new_text(Role::User, text);
        Ok(GetPromptResult::new(vec![message])
            .with_description(about)
            .into())
    }
}

pub const VERIFY_PROMPT: &str = "verify-changes";

fn verify_prompt() -> Prompt {
    Prompt::new(
        VERIFY_PROMPT,
        Some("Find this project's checks, run them remotely at once with check_parallel, and summarise any failures with file and line."),
        Some(vec![PromptArgument::new("scope")
            .with_title("Scope")
            .with_description("What to verify, when not everything (for example: only the api package).")
            .with_required(false)]),
    )
    .with_title("Verify my changes")
}

pub const BROKE_PROMPT: &str = "what-broke-it";

fn broke_prompt() -> Prompt {
    Prompt::new(
        BROKE_PROMPT,
        Some("Find out what broke a check: a change that is not committed, or a commit, and which one."),
        Some(vec![PromptArgument::new("check")
            .with_title("Check")
            .with_description("The command that fails (for example: npm test). Without it, the failing checks of the project are looked for.")
            .with_required(false)]),
    )
    .with_title("What broke it?")
}

pub fn broke_prompt_text(check: Option<&str>) -> String {
    let check = match check {
        Some(check) => format!("The check is `{check}`. Run it with the `check` tool."),
        None => "Find this project's checks (its build files and any CI configuration name them) and run them in one call with the `check_parallel` tool. Go on with the ones that fail.".to_string(),
    };
    format!(
        "Find out what broke a check in this repository, with MachineStream. Nobody has to check out anything for it, so leave the files, branches and stashes as they are.\n\
         1. {check} If it passes, say so and stop. If it comes back as not run remotely, say why and stop.\n\
         2. When the result names the files that changed since it last passed, look there first: `last_green` with `diff: true` shows the changes.\n\
         3. When there are uncommitted changes, run it once more with `commit: \"HEAD\"`, and with the test's own file in `with` when that is new or changed. If it passes there, one of the other changes broke it: `git diff HEAD` and `git status` show them.\n\
         4. If it fails there too, a commit broke it. Call `bisect` with the command, as narrow as it goes: the one test file rather than the whole suite. Its answer has what the commit it finds changed.\n\
         5. Say what broke it: the commit, who made it and when, or the uncommitted change; the lines that matter; why the check fails with them; and the fix you propose. When the check comes out differently on the same files, say that instead of blaming anybody.\n\
         Do not change any code until you have said it."
    )
}

pub fn verify_prompt_text(scope: Option<&str>) -> String {
    let mut text = String::from(
        "Verify the current changes in this repository with MachineStream.\n\
         1. Find this project's checks: read the build files (for example Cargo.toml, package.json scripts, pyproject.toml, go.mod, a Makefile) and any CI configuration to learn the lint, type-check and test commands this project really uses.\n\
         2. Run them in one call with the `check_parallel` tool (2 to 8 commands; for a single command use `check`). Leave out anything that deploys, publishes, changes files, starts a server or needs secrets.\n\
         3. If a command comes back as not run remotely, run it locally exactly as written.\n\
         4. Summarise the outcome: which checks passed, and for each failure the file and line, the message, and the fix you propose. When a result names the files that changed since the command last passed, start with those. When a result was truncated, read more with `run_output`.\n\
         Do not change any code until you have reported the failures.",
    );
    if let Some(scope) = scope {
        text.push_str(&format!("\nScope: {scope}"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(value: Value) -> JsonObject {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn every_tool_says_when_to_use_it_and_when_not_to() {
        let tools = builtin_tools();
        assert_eq!(
            tools
                .iter()
                .map(|tool| tool.name.as_ref())
                .collect::<Vec<_>>(),
            catalog::BUILTIN
        );
        for tool in &tools {
            let description = tool.description.as_deref().unwrap();
            assert!(description.contains("Use it"), "{}: when to use", tool.name);
            assert!(
                description.contains("Do not use")
                    || description.contains("use `")
                    || description.contains("It never"),
                "{}: when not to use",
                tool.name
            );
            assert!(
                !description.contains('\u{2014}'),
                "{}: no em dash",
                tool.name
            );
            assert!(tool.title.is_some(), "{}: a title", tool.name);
            let annotations = tool.annotations.as_ref().unwrap();
            assert!(annotations.read_only_hint.is_some());
            assert!(annotations.open_world_hint.is_some());
            assert!(annotations.idempotent_hint.is_some());
            assert_eq!(tool.input_schema.get("type"), Some(&json!("object")));
        }
        let read_only: Vec<&str> = tools
            .iter()
            .filter(|tool| tool.annotations.as_ref().unwrap().read_only_hint == Some(true))
            .map(|tool| tool.name.as_ref())
            .collect();
        assert_eq!(read_only, ["status", "run_output", "last_green", "proof"]);
        for name in [
            "check",
            "check_parallel",
            "status",
            "run_output",
            "last_green",
            "restore_last_green",
            "proof",
        ] {
            let tool = tools.iter().find(|tool| tool.name == name).unwrap();
            assert!(tool.output_schema.is_some(), "{name}: an output schema");
        }
        // The only tool that replaces files says so, for a client to ask before it runs.
        let destructive: Vec<&str> = tools
            .iter()
            .filter(|tool| tool.annotations.as_ref().unwrap().destructive_hint == Some(true))
            .map(|tool| tool.name.as_ref())
            .collect();
        assert_eq!(destructive, ["restore_last_green"]);
    }

    #[test]
    fn last_green_arguments_are_validated() {
        let (ask, diff, max_lines) = parse_look_arguments(&args(json!({}))).unwrap();
        assert_eq!((ask, diff, max_lines), (Ask::default(), false, 200));
        let (ask, diff, max_lines) = parse_look_arguments(&args(
            json!({"command": " cargo test ", "diff": true, "max_lines": 50}),
        ))
        .unwrap();
        assert_eq!(ask.command.as_deref(), Some("cargo test"));
        assert_eq!((diff, max_lines), (true, 50));

        assert_eq!(
            parse_restore_arguments(&args(json!({}))),
            Ok(Some(Ask::default()))
        );
        assert_eq!(
            parse_restore_arguments(&args(json!({"undo": true}))),
            Ok(None)
        );
        let named = parse_restore_arguments(&args(json!({"state": "0123456789", "undo": false})));
        assert_eq!(named.unwrap().unwrap().state.as_deref(), Some("0123456789"));

        for (bad, why) in [
            (
                json!({"state": "0123456789", "command": "x"}),
                "give state or command, not both",
            ),
            (json!({"state": 5}), "state must be a string"),
            (json!({"state": "a".repeat(65)}), "state is longer than 64"),
        ] {
            for error in [
                parse_look_arguments(&args(bad.clone())).unwrap_err(),
                parse_restore_arguments(&args(bad.clone())).unwrap_err(),
            ] {
                assert!(error.contains(why), "{bad}: {error}");
            }
        }
        let error = parse_look_arguments(&args(json!({"undo": true}))).unwrap_err();
        assert!(error.contains("unknown argument undo"), "{error}");
        let error = parse_restore_arguments(&args(json!({"undo": true, "state": "0123456789"})));
        assert!(error.unwrap_err().contains("undo takes no state"));
    }

    #[test]
    fn check_arguments_are_validated() {
        let parsed = parse_check_arguments(&args(json!({
            "command": "  cargo test  ", "cwd": "crates/api", "timeout_seconds": 120,
            "fresh": true, "max_output_lines": 50
        })))
        .unwrap();
        assert_eq!(parsed.spec.command, "cargo test");
        assert_eq!(parsed.spec.cwd.as_deref(), Some("crates/api"));
        assert_eq!(parsed.timeout_seconds, Some(120));
        assert!(parsed.fresh);
        assert_eq!(parsed.max_output_lines, Some(50));

        let minimal = parse_check_arguments(&args(json!({"command": "pytest"}))).unwrap();
        assert_eq!(minimal.spec.cwd, None);
        assert!(!minimal.fresh);
        assert_eq!(minimal.max_output_lines, None);

        for (bad, why) in [
            (json!({}), "command is required"),
            (json!({"command": "   "}), "command is required"),
            (json!({"command": 5}), "command must be a string"),
            (
                json!({"command": "x", "timeout_seconds": 0}),
                "timeout_seconds must be a whole number from 1 to 3600",
            ),
            (
                json!({"command": "x", "timeout_seconds": 99999}),
                "timeout_seconds must be",
            ),
            (
                json!({"command": "x", "timeout_seconds": 1.5}),
                "timeout_seconds must be",
            ),
            (
                json!({"command": "x", "fresh": "yes"}),
                "fresh must be true or false",
            ),
            (
                json!({"command": "x", "max_output_lines": 5000}),
                "max_output_lines must be",
            ),
            (
                json!({"command": "x", "comand": "y"}),
                "unknown argument comand",
            ),
            (json!({"command": "x".repeat(2001)}), "longer than 2000"),
        ] {
            let error = parse_check_arguments(&args(bad.clone())).unwrap_err();
            assert!(error.contains(why), "{bad}: {error}");
        }
    }

    #[test]
    fn a_whole_number_sent_as_a_float_is_accepted() {
        let parsed =
            parse_check_arguments(&args(json!({"command": "x", "timeout_seconds": 60.0}))).unwrap();
        assert_eq!(parsed.timeout_seconds, Some(60));
    }

    #[test]
    fn parallel_arguments_take_two_to_eight_commands() {
        let parsed = parse_parallel_arguments(&args(json!({
            "checks": [{"command": "cargo fmt --check"}, {"command": "cargo test", "cwd": "api"}, "cargo clippy"],
            "fresh": true
        })))
        .unwrap();
        assert_eq!(parsed.specs.len(), 3);
        assert_eq!(parsed.specs[1].cwd.as_deref(), Some("api"));
        assert_eq!(parsed.specs[2].command, "cargo clippy");
        assert!(parsed.fresh);

        for (bad, why) in [
            (json!({}), "checks is required"),
            (
                json!({"checks": [{"command": "x"}]}),
                "2 to 8 commands, not 1",
            ),
            (
                json!({"checks": (0..9).map(|_| json!({"command": "x"})).collect::<Vec<_>>()}),
                "2 to 8 commands, not 9",
            ),
            (
                json!({"checks": [{"command": "x"}, {}]}),
                "checks[1]: command is required",
            ),
            (
                json!({"checks": [{"command": "x"}, 7]}),
                "checks[1]: must be an object",
            ),
            (
                json!({"checks": [{"command": "x"}, {"command": "y", "dir": "z"}]}),
                "checks[1]: unknown argument dir",
            ),
        ] {
            let error = parse_parallel_arguments(&args(bad.clone())).unwrap_err();
            assert!(error.contains(why), "{bad}: {error}");
        }
    }

    #[test]
    fn run_output_arguments_are_validated() {
        let (run_id, query) = parse_output_arguments(&args(json!({
            "run_id": "20260101-000000-abcd", "grep": "error\\[", "context": 2, "tail": 5
        })))
        .unwrap();
        assert_eq!(run_id.as_deref(), Some("20260101-000000-abcd"));
        assert!(query.grep.unwrap().is_match("error[E0308]"));
        assert_eq!(query.context, 2);
        assert_eq!(query.tail, Some(5));
        assert_eq!(query.max_lines, 200);

        let (latest, _) = parse_output_arguments(&args(json!({"run_id": "latest"}))).unwrap();
        assert_eq!(latest, None);

        for (bad, why) in [
            (json!({"grep": "("}), "not a valid regular expression"),
            (json!({"head": 1, "tail": 1}), "head or tail, not both"),
            (json!({"context": 99}), "context must be"),
            (json!({"max_lines": 0}), "max_lines must be"),
            (json!({"lines": 3}), "unknown argument lines"),
        ] {
            let error = parse_output_arguments(&args(bad.clone())).unwrap_err();
            assert!(error.contains(why), "{bad}: {error}");
        }
    }

    #[test]
    fn a_result_names_its_checkout_where_it_does_not_tear_a_list_apart() {
        let named = |text: &str| {
            let mut result = text_result(text);
            name_checkout(&mut result, Path::new("/x/shop"));
            serde_json::to_value(&result).unwrap()["content"][0]["text"].clone()
        };
        assert_eq!(named("Passed."), "Passed.\nCheckout: /x/shop");
        assert_eq!(
            named("Passed.\nRun 1.\n"),
            "Passed.\nCheckout: /x/shop\nRun 1.\n"
        );
        assert_eq!(
            named("Passed on it:\n  `npm test`\n"),
            "Passed on it:\n  `npm test`\nCheckout: /x/shop\n"
        );
    }

    #[test]
    fn an_agent_gets_the_json_only_where_there_is_no_text() {
        let result = text_alone(structured_result("Passed.", json!({"passed": true})));
        assert_eq!(result.structured_content, None);
        assert_eq!(result.content.len(), 1);
        let mut bare = structured_result("", json!({"passed": true}));
        bare.content.clear();
        let value = serde_json::to_value(text_alone(bare)).unwrap();
        assert_eq!(value["content"][0]["text"], r#"{"passed":true}"#);
    }

    #[test]
    fn the_instructions_are_short_and_say_the_rules() {
        let whole = instructions(true, true);
        assert!(whole.len() < 1200);
        for phrase in [
            "`check`",
            "`check_parallel`",
            "`commit`",
            "`bisect`",
            "run it locally",
            "deploy, publish",
            "secrets",
        ] {
            assert!(INSTRUCTIONS.contains(phrase), "{phrase}");
        }
        assert!(whole.contains("`restore_last_green` puts them back: ask the user first"));
        assert!(!whole.contains('\u{2014}'));
        assert!(whole.contains("MACHINESTREAM=off"));
        assert!(!instructions(false, true).contains("last_green"));
        assert!(!instructions(true, false).contains("MACHINESTREAM=off"));
    }

    #[test]
    fn the_prompt_names_the_tools_and_takes_a_scope() {
        let text = verify_prompt_text(Some("only the api package"));
        assert!(text.contains("`check_parallel`"));
        assert!(text.contains("file and line"));
        assert!(text.ends_with("Scope: only the api package"));
        assert!(!verify_prompt_text(None).contains("Scope:"));

        let text = broke_prompt_text(Some("npm test"));
        assert!(text.contains("1. The check is `npm test`."), "{text}");
        for tool in ["`check`", "`last_green`", "`bisect`"] {
            assert!(text.contains(tool), "{tool}");
        }
        assert!(broke_prompt_text(None).contains("`check_parallel`"));
    }
}
