//! The commands people and CI run: `login`, `logout`, `status`, `run`, `last-green`, `proof`,
//! `doctor`, `install`.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mcp_client::checkout_snapshot::CheckoutSnapshot;
use mcp_client::command_hints;

use crate::bisect;
use crate::check::{self, CheckEvent, CheckResult, CheckSpec, RunOptions};
use crate::checkouts::checkout_of;
use crate::config::{self, Settings};
use crate::engine::{Engine, CHECK_TOOL};
use crate::format;
use crate::green::{self, Ask, GreenStore, Reader};
use crate::install::{self, called, Client, Launch, Outcome};
use crate::newer;
use crate::on_commit::At;
use crate::ready;
use crate::routing::{self, cli::Typing};
use crate::runlog::RunStore;
use crate::setup::{self, Login, LoginState};
use crate::status::{self, Status};
use crate::steady;

/// The exit status of a command that was handed back and not run (`--no-local`).
pub const EXIT_NOT_RUN: i32 = 75;

/// What stands in front of everything that is said beside a command's output.
pub(crate) const PROGRAM_SAYS: &str = "machinestream:";

pub(crate) fn say(line: &str) {
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "{PROGRAM_SAYS} {line}");
}

/// `login`: sign in through the browser and save the login.
pub async fn login(no_browser: bool) -> i32 {
    let settings = Settings::resolve();
    if matches!(
        settings.source,
        Some(config::KeySource::Env | config::KeySource::EnvAlt)
    ) {
        println!(
            "Note: {} is set and takes precedence over a saved login.",
            settings.source.map_or("", |source| source.describe())
        );
    }
    let login = Login::new();
    let (pending, state) = match login.begin(&settings.api_url).await {
        Ok(started) => started,
        Err(reason) => {
            eprintln!("Sign-in failed: {reason}.");
            return 1;
        }
    };
    println!("Open this link to sign in to MachineStream:");
    println!("  {}", pending.verification_uri);
    println!("Code: {}", pending.user_code);
    if !no_browser && open::that(&pending.verification_uri).is_ok() {
        println!("(Opened in your browser.)");
    }
    println!("Waiting for the approval...");
    let limit = Duration::from_secs(pending.expires_in.clamp(60, 1800));
    match setup::wait(state, limit).await {
        LoginState::Done(email) => {
            let saved = crate::credentials::path()
                .map(|path| path.display().to_string())
                .unwrap_or_default();
            match email {
                Some(email) => println!("Signed in as {email}."),
                None => println!("Signed in."),
            }
            println!("The login is saved in {saved}.");
            println!("Next: {} status", called());
            0
        }
        LoginState::Failed(reason) => {
            eprintln!("Sign-in failed: {reason}.");
            1
        }
        LoginState::Waiting(_) | LoginState::Idle => {
            eprintln!("Sign-in timed out before it was approved. Run login again.");
            1
        }
    }
}

/// `logout`: forget the saved login.
pub fn logout() -> i32 {
    match crate::credentials::delete() {
        Ok(true) => println!("Signed out: the saved login was removed."),
        Ok(false) => println!("There was no saved login."),
        Err(error) => {
            eprintln!("The saved login could not be removed: {error}.");
            return 1;
        }
    }
    for name in [config::ENV_API_KEY, config::ENV_API_KEY_ALT] {
        if std::env::var_os(name).is_some() {
            println!("Note: {name} is still set in this environment and will be used.");
        }
    }
    0
}

/// `status`: the same look the `status` tool gives. Exits 0 when a check can be asked for.
pub async fn status(root: &Path, json: bool) -> i32 {
    let settings = Settings::resolve();
    let engine = Engine::connect(&settings, root).await;
    let store = RunStore::default();
    let (mut status, newer) = tokio::join!(
        Status::gather(&settings, engine.as_deref(), root, &store),
        newer::newer()
    );
    status.newer = newer;
    status.reader = Reader::Person;
    status.sends_checks = routing::claude::sends_checks();
    if status.ready() {
        routing::ready_again();
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&status.structured()).unwrap_or_default()
        );
    } else {
        println!("{}", status.text());
    }
    i32::from(!status.ready())
}

/// Options of `run`.
pub struct RunArgs {
    pub command: String,
    pub cwd: Option<String>,
    /// Run on exactly this commit, whatever the checkout holds.
    pub commit: Option<String>,
    /// Files of the checkout that go onto it.
    pub with: Vec<String>,
    pub timeout_seconds: Option<u64>,
    pub fresh: bool,
    /// Run it so many times, to see whether it always comes out the same.
    pub times: Option<u64>,
    pub no_local: bool,
}

/// `run -- <command>`: run the command remotely with its output as it prints, and end with
/// the command's own exit status. A command that is not run remotely runs here, unless
/// `no_local`, or when it is about a commit: this machine holds other files.
pub async fn run(root: &Path, args: RunArgs) -> i32 {
    let settings = Settings::resolve();
    let spec = CheckSpec {
        command: args.command.clone(),
        cwd: args.cwd.clone(),
    };
    let at = match &args.commit {
        None => None,
        Some(name) => match At::named(root, args.cwd.as_deref(), name, &args.with).await {
            Ok(at) => Some(at),
            Err(error) => {
                say(&format!("nothing ran: {error}"));
                return EXIT_NOT_RUN;
            }
        },
    };
    let here = |reason: Option<&str>| {
        if args.no_local || args.times.is_some() || at.is_some() {
            let why = match &at {
                Some(at) => format!("the checkout is not commit {}", at.commit.short()),
                None if args.times.is_some() => "--times".to_string(),
                None => "--no-local".to_string(),
            };
            let reason = reason.map(|reason| format!(" ({reason})"));
            say(&format!(
                "not run remotely{}; not running it here ({why})",
                reason.unwrap_or_default()
            ));
            return EXIT_NOT_RUN;
        }
        let limit = args.timeout_seconds.map(|limit| {
            format!("the limit of {limit} s is for a run on MachineStream, so this one has none")
        });
        match (reason, limit) {
            (Some(reason), Some(limit)) => {
                say(&format!("running it here instead ({reason}); {limit}"))
            }
            (Some(reason), None) => say(&format!("running it here instead ({reason})")),
            (None, Some(limit)) => say(&format!("running it here; {limit}")),
            (None, None) => {}
        }
        run_here(&args.command, &local_folder(root, args.cwd.as_deref()))
    };
    let Some(engine) = Engine::connect(&settings, root).await else {
        return here(Some(&format!("not signed in; run {} login", called())));
    };
    if !takes_command(&engine, &args.command).await {
        // Not a command remote checks take (or they are off): it runs as it always did.
        return here(None);
    }
    let options = RunOptions {
        timeout_seconds: args.timeout_seconds,
        fresh: args.fresh,
        local_fallback: false,
        tool: "run",
        green: GreenStore::enabled(),
        at: at.clone(),
        held: None,
        short_lived: true,
        sessions: true,
    };
    if let Some(times) = args.times {
        return match again_and_again(&engine, &spec, options, times).await {
            Ok(status) => status,
            Err(reason) => here(Some(&reason)),
        };
    }
    let started = Instant::now();
    let result = match run_there(&engine, spec, &options, Voice::Person, None).await {
        Ended::Done { result, .. } => result,
        Ended::Stopped(status) => return status,
    };
    if result.ran {
        if at.is_none() {
            routing::ran_there(
                &local_folder(root, args.cwd.as_deref()),
                &args.command,
                started.elapsed(),
                result.cached,
                result.built && result.passed() == Some(true),
            );
        }
        if let Some(report) = &result.diagnostic_report {
            eprintln!("{report}");
        }
        say(&format!(
            "{} (run {})",
            format::status_line(&result),
            result.run_id
        ));
        if let Some(last) = &result.last_passed {
            let text = green::last_passed_text(last, Reader::Person, chrono::Utc::now());
            text.lines().for_each(say);
        }
        format::before_the_changes(&result)
            .iter()
            .for_each(|line| say(line));
        if result.fails_as_committed() {
            let (cwd, limit) = (args.cwd.as_deref(), args.timeout_seconds);
            say(&format::how_to_find_the_commit(&args.command, cwd, limit));
        }
        return result.exit_code.unwrap_or(1);
    }
    if let Some(next) = &result.next_step {
        say(next);
    }
    here(result.reason.as_deref())
}

/// Run a command so many times on the same files, with a line for each run and the report at the
/// end. The status to end with, or why the service did not run it.
pub(crate) async fn again_and_again(
    engine: &Arc<Engine>,
    spec: &CheckSpec,
    options: RunOptions,
    times: u64,
) -> Result<i32, String> {
    println!(
        "Running `{}` {times} times on the same files.\n",
        status::one_line(&spec.command, 120)
    );
    let hears = |line: String| println!("  {line}");
    let store = RunStore::default();
    let (stopper, stop) = mcp_client::frames::stop_switch();
    let asked = asked_to_stop();
    let runs = steady::run(engine, &store, spec, options, times, &hears, stop);
    tokio::pin!(runs);
    let mut status = None;
    let done = tokio::select! {
        done = &mut runs => done,
        with = asked => {
            status = Some(with);
            stopper.stop();
            match tokio::time::timeout(STOP_WAIT, &mut runs).await {
                Ok(done) => done,
                Err(_) => return Ok(with),
            }
        }
    };
    match done {
        Ok(report) => {
            println!("\n{}", report.text(None, false));
            Ok(status.unwrap_or(report.exit_code()))
        }
        Err(_) if status.is_some() => Ok(status.unwrap_or(EXIT_NOT_RUN)),
        Err(result) => {
            if let Some(next) = &result.next_step {
                say(next);
            }
            Err(result
                .reason
                .unwrap_or_else(|| "no reason was given".to_string()))
        }
    }
}

/// How long a stopped run is given to tell the service. On a call's own stream that takes no
/// time; on a session that calls share, the engine takes two seconds.
const STOP_WAIT: Duration = Duration::from_secs(4);

/// How a run on the service came out for this process.
pub(crate) enum Ended {
    Done {
        result: Box<CheckResult>,
        /// Some output of it was printed.
        printed: bool,
        /// Its output was to be held, and not all of it could be.
        lost: bool,
    },
    /// A signal asked this process to end, so the run was stopped. The status to end with.
    Stopped(i32),
}

/// Who hears what is said about a run beside its output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Voice {
    /// Somebody at a terminal: where it runs, and what happens on the way.
    Person,
    /// An agent, after the fact: what happens on the way, and how it ended.
    Agent,
    /// Something reads the errors with the output, so every word more is in its way.
    Pipe,
}

/// Run one command remotely, with its output on standard output as it comes, or in `held`.
pub(crate) async fn run_there(
    engine: &Arc<Engine>,
    spec: CheckSpec,
    options: &RunOptions,
    voice: Voice,
    mut held: Option<std::fs::File>,
) -> Ended {
    // Watched before anything is started, so that no signal finds a run nobody stops.
    let asked_to_stop = asked_to_stop();
    let (events, mut inbox) = tokio::sync::mpsc::unbounded_channel();
    let printer = tokio::spawn(async move {
        let mut last = None;
        let mut lost = false;
        while let Some(event) = inbox.recv().await {
            match event {
                CheckEvent::Output { bytes, .. } => {
                    if last.is_none() && voice == Voice::Person {
                        say("running remotely on MachineStream (output as it prints)");
                    }
                    if let Some(file) = &mut held {
                        lost |= file.write_all(&bytes).is_err();
                        continue;
                    }
                    last = bytes.last().copied().or(last);
                    let mut stdout = std::io::stdout().lock();
                    // A reader that went away is no reason to stop the run.
                    let _ = stdout.write_all(&bytes).and_then(|()| stdout.flush());
                }
                CheckEvent::Stage { message, .. } | CheckEvent::Notice { message, .. }
                    if voice != Voice::Pipe =>
                {
                    say(&message)
                }
                _ => {}
            }
        }
        // What is said next starts on a line of its own.
        if last.is_some_and(|byte| byte != b'\n') {
            let _ = writeln!(std::io::stderr().lock());
        }
        (last.is_some(), lost)
    });
    let store = RunStore::default();
    let specs = [spec];
    let (stopper, stop) = mcp_client::frames::stop_switch();
    let run = check::run_checks_with_stop(engine, &store, &specs, options, Some(events), stop);
    tokio::pin!(run);
    let mut results = tokio::select! {
        results = &mut run => results,
        status = asked_to_stop => {
            stopper.stop();
            // Until the service has heard of it, or it would go on with the run.
            let _ = tokio::time::timeout(STOP_WAIT, &mut run).await;
            say("interrupted");
            return Ended::Stopped(status);
        }
    };
    let (printed, lost) = printer.await.unwrap_or((false, true));
    Ended::Done {
        result: Box::new(results.remove(0)),
        printed,
        lost,
    }
}

/// Wait until somebody asks this process to end: Ctrl-C, a caller's time limit, a terminal
/// that closes. The status a process ended that way has.
#[cfg(unix)]
fn asked_to_stop() -> impl std::future::Future<Output = i32> {
    use tokio::signal::unix::{signal, SignalKind};
    let mut watched: Vec<_> = [
        (SignalKind::interrupt(), 130),
        (SignalKind::terminate(), 143),
        (SignalKind::hangup(), 129),
    ]
    .into_iter()
    .filter(|(kind, _)| !is_ignored(kind.as_raw_value()))
    .filter_map(|(kind, status)| Some((signal(kind).ok()?, status)))
    .collect();
    async move {
        if watched.is_empty() {
            std::future::pending::<()>().await;
        }
        let waiting = watched
            .iter_mut()
            .map(|(signal, status)| Box::pin(async move { signal.recv().await.map(|()| *status) }));
        futures::future::select_all(waiting).await.0.unwrap_or(130)
    }
}

/// Whether this process was started to go on in spite of `signal`, as `nohup` does it.
#[cfg(unix)]
fn is_ignored(signal: i32) -> bool {
    let mut present = std::mem::MaybeUninit::<libc::sigaction>::zeroed();
    // SAFETY: given no new action, `sigaction` only writes the present one to `present`.
    unsafe {
        libc::sigaction(signal, std::ptr::null(), present.as_mut_ptr()) == 0
            && present.assume_init().sa_sigaction == libc::SIG_IGN
    }
}

#[cfg(not(unix))]
async fn asked_to_stop() -> i32 {
    let _ = tokio::signal::ctrl_c().await;
    130
}

/// What `last-green` is to do.
pub enum GreenAction {
    Show,
    Diff(Ask),
    Restore { ask: Ask, yes: bool },
    Undo { yes: bool },
    List,
}

/// Where the states that passed are kept, or a word that they are not.
fn kept_states() -> Option<GreenStore> {
    let store = GreenStore::enabled();
    if store.is_none() {
        eprintln!(
            "States that passed are not kept here: {}=off.",
            config::ENV_LAST_GREEN
        );
    }
    store
}

/// How `proof` is to be printed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofForm {
    Text,
    /// What a pull request's description can say, and nothing else.
    Markdown,
    Json,
}

/// `proof`: which checks passed on exactly the files of a commit. Ends with 0 when some did and
/// none failed, with 1 when not, and with 2 when nobody can say. Local: no account and no
/// network.
///
/// `run`: first, what passed here in the last day runs on exactly the commit, where that is not
/// known yet.
pub async fn proof(root: &Path, commit: Option<&str>, form: ProofForm, run: bool) -> i32 {
    const NOBODY_KNOWS: i32 = 2;
    let Some(store) = kept_states() else {
        return NOBODY_KNOWS;
    };
    if run {
        if let Err(error) = prove(&store, root, commit).await {
            eprintln!("Nothing ran: {error}.");
            return NOBODY_KNOWS;
        }
    }
    let proof = match store.proof(root, commit).await {
        Ok(proof) => proof,
        Err(error) => {
            eprintln!("{error}.");
            return NOBODY_KNOWS;
        }
    };
    let runs = RunStore::default();
    let took = |seen: &green::Seen| runs.seconds_of(&seen.run_id);
    let text = || green::proof_text(&proof, &took, Reader::Person, chrono::Utc::now());
    match form {
        ProofForm::Text => println!("{}", text()),
        ProofForm::Markdown => match green::proof_markdown(&proof, &took) {
            Some(markdown) => println!("{markdown}"),
            // Whoever puts it into a description gets nothing, and reads why.
            None => eprintln!("{}", text()),
        },
        ProofForm::Json => println!(
            "{}",
            serde_json::to_string_pretty(&green::proof_structured(&proof, &took))
                .unwrap_or_default()
        ),
    }
    i32::from(!proof.is_proven())
}

/// Run on exactly `commit` what passed in this checkout lately and is not known of it.
async fn prove(store: &GreenStore, root: &Path, commit: Option<&str>) -> Result<(), String> {
    const HOURS: i64 = 24;
    /// As many as `check_parallel` takes.
    const MOST: usize = 8;
    let commit = green::commit_of(root, commit.unwrap_or("HEAD")).await?;
    let top = checkout_of(root).unwrap_or(root);
    let is_known = |one: &green::Passing| {
        store
            .outcomes(&one.cwd, &one.command, None)
            .contains_key(&commit.tree)
    };
    let mut wanted = store.passing(top, Some(HOURS));
    let passed_any = !wanted.is_empty();
    wanted.retain(|one| !is_known(one));
    wanted.truncate(MOST);
    if wanted.is_empty() {
        return match passed_any {
            true => Ok(()),
            false => Err(format!(
                "no check passed in this checkout in the last day, so nobody knows which ones to run. Say one: {} run --commit {} -- npm test",
                called(),
                commit.short()
            )),
        };
    }
    let engine = Engine::connect(&Settings::resolve(), top).await;
    let signed_out = || {
        format!(
            "this machine is not signed in. Sign in with: {} login",
            called()
        )
    };
    let engine = engine.ok_or_else(signed_out)?;
    let named: Vec<String> = wanted
        .iter()
        .map(|one| format!("`{}`", status::one_line(&one.command, 80)))
        .collect();
    say(&format!(
        "running on exactly commit {}: {}",
        commit.text(),
        named.join(", ")
    ));
    let specs: Vec<CheckSpec> = wanted
        .into_iter()
        .map(|one| CheckSpec {
            command: one.command,
            cwd: Some(one.cwd).filter(|cwd| !cwd.is_empty()),
        })
        .collect();
    let options = RunOptions {
        timeout_seconds: None,
        fresh: false,
        local_fallback: false,
        tool: "proof",
        green: Some(store.clone()),
        at: Some(At::of(commit)),
        held: None,
        short_lived: true,
        sessions: true,
    };
    let runs = RunStore::default();
    let (stopper, stop) = mcp_client::frames::stop_switch();
    let asked = asked_to_stop();
    let run = check::run_checks_with_stop(&engine, &runs, &specs, &options, None, stop);
    tokio::pin!(run);
    let results = tokio::select! {
        results = &mut run => results,
        _ = asked => {
            stopper.stop();
            let _ = tokio::time::timeout(STOP_WAIT, &mut run).await;
            return Err("it was interrupted".into());
        }
    };
    for result in results.iter().filter(|result| !result.ran) {
        say(&format!(
            "`{}`: {}",
            status::one_line(&result.command, 80),
            format::status_line(result)
        ));
    }
    match results.iter().any(|result| result.ran) {
        true => Ok(()),
        false => Err("the service ran none of them".into()),
    }
}

/// `bisect`: find the commit that broke a check. Ends with 0 when one was found, with 1 when no
/// commit did, and with 2 when it could not be looked for.
pub async fn bisect(root: &Path, ask: bisect::Ask, json: bool) -> i32 {
    const NOT_LOOKED_FOR: i32 = 2;
    let Some(engine) = Engine::connect(&Settings::resolve(), root).await else {
        eprintln!(
            "This machine is not signed in. Sign in with: {} login",
            called()
        );
        return NOT_LOOKED_FOR;
    };
    if !json {
        println!(
            "Looking for the commit that broke `{}`. Your checkout stays as it is.\n",
            status::one_line(&ask.command, 120)
        );
    }
    let hears = |said: bisect::Said<'_>| {
        if !json {
            println!("  {}", said.line());
        }
    };
    let runs = RunStore::default();
    let (stopper, stop) = mcp_client::frames::stop_switch();
    let asked = asked_to_stop();
    let green = GreenStore::enabled();
    let search = bisect::find(&engine, &runs, green, true, &ask, &hears, stop);
    tokio::pin!(search);
    let found = tokio::select! {
        found = &mut search => found,
        status = asked => {
            stopper.stop();
            let _ = tokio::time::timeout(STOP_WAIT, &mut search).await;
            say("interrupted. The same command goes on where it was");
            return status;
        }
    };
    let report = match found {
        Ok(report) => report,
        Err(error) => {
            eprintln!("It could not be looked for: {}.", engine.redact(&error));
            return NOT_LOOKED_FOR;
        }
    };
    if json {
        let structured = report.structured();
        println!(
            "{}",
            serde_json::to_string_pretty(&structured).unwrap_or_default()
        );
    } else {
        println!("\n{}", report.text(Reader::Person, chrono::Utc::now()));
    }
    i32::from(report.found().is_none())
}

/// `last-green`: the last state that passed, what changed since, and the way back to it.
/// Local: no account and no network.
pub async fn last_green(root: &Path, action: GreenAction, json: bool) -> i32 {
    let Some(store) = kept_states() else {
        return 1;
    };
    match last_green_in(&store, root, action, json).await {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("{error}.");
            1
        }
    }
}

async fn last_green_in(
    store: &GreenStore,
    root: &Path,
    action: GreenAction,
    json: bool,
) -> Result<(), String> {
    let now = chrono::Utc::now();
    let print = |value: serde_json::Value| {
        println!(
            "{}",
            serde_json::to_string_pretty(&value).unwrap_or_default()
        );
    };
    match action {
        GreenAction::Show => {
            let look = store.look(root, &Ask::default(), None).await?;
            if json {
                print(green::look_structured(&look, 0));
            } else {
                println!("{}", green::look_text(&look, Reader::Person, now, 0));
            }
        }
        GreenAction::Diff(ask) => {
            let colour = !json && std::io::stdout().is_terminal();
            let look = store.look(root, &ask, Some(colour)).await?;
            if json {
                print(green::look_structured(&look, usize::MAX));
            } else if let Some(patch) = &look.patch {
                // The patch alone, for a pager or `git apply`.
                let mut stdout = std::io::stdout().lock();
                let _ = stdout.write_all(patch.as_bytes());
            } else {
                println!("{}", green::look_text(&look, Reader::Person, now, 0));
            }
        }
        GreenAction::Restore { yes: false, .. } | GreenAction::Undo { yes: false } if json => {
            return Err("This changes files, and --json leaves no room to ask. Add --yes once the person whose files they are has agreed".into());
        }
        GreenAction::Restore { mut ask, yes } => {
            if !yes {
                let look = store.look(root, &ask, None).await?;
                let Some(choice) = look.choice.as_ref().filter(|_| !look.current) else {
                    println!("{}", green::look_text(&look, Reader::Person, now, 0));
                    return Ok(());
                };
                println!("{}\n", green::before_restore_text(&look, now));
                if !agreed("Go back?")? {
                    println!("Nothing was changed.");
                    return Ok(());
                }
                // What was shown, also when a check passes meanwhile.
                ask = Ask {
                    state: Some(choice.state.tree.clone()),
                    command: None,
                };
            }
            say_restored(&store.restore(root, &ask).await?, json, print);
        }
        GreenAction::Undo { yes } => {
            if !yes && !agreed("Bring back the files the last restore replaced?")? {
                println!("Nothing was changed.");
                return Ok(());
            }
            say_restored(&store.undo(root).await?, json, print);
        }
        GreenAction::List => {
            let kept = store.list(root).await?;
            if json {
                print(green::kept_structured(&kept));
            } else {
                println!("{}", green::kept_text(&kept, now));
            }
        }
    }
    Ok(())
}

fn say_restored(done: &green::Restored, json: bool, print: impl Fn(serde_json::Value)) {
    if json {
        print(green::restored_structured(done));
    } else {
        println!(
            "{}",
            green::restored_text(done, Reader::Person, chrono::Utc::now())
        );
    }
}

fn agreed(question: &str) -> Result<bool, String> {
    crate::setup_cli::confirm(question)
        .ok_or_else(|| "This changes files, and there is no terminal to ask on. Add --yes once the person whose files they are has agreed".into())
}

/// Whether the catalog's check tool says it takes `command` (the engine's own hints).
async fn takes_command(engine: &Arc<Engine>, command: &str) -> bool {
    if command_hints::switched_off(std::env::var(command_hints::ENV_SWITCH).ok().as_deref()) {
        return false;
    }
    engine
        .command_hints(Duration::from_millis(2500))
        .await
        .is_some_and(|hints| {
            hints
                .tool_for(command)
                .is_some_and(|tool| tool.name == CHECK_TOOL)
        })
}

fn local_folder(root: &Path, cwd: Option<&str>) -> PathBuf {
    match cwd.map(str::trim).filter(|cwd| !cwd.is_empty()) {
        Some(cwd) => root.join(cwd),
        None => root.to_path_buf(),
    }
}

/// Run the command here, as a shell would: its own streams, its own exit status.
pub fn run_here(command: &str, dir: &Path) -> i32 {
    let mut shell = if cfg!(windows) {
        let mut shell = std::process::Command::new("cmd");
        shell.arg("/C").arg(command);
        shell
    } else {
        let mut shell = std::process::Command::new("bash");
        shell.arg("-c").arg(command);
        shell
    };
    match shell.current_dir(dir).status() {
        Ok(status) => exit_code(status),
        Err(error) => {
            say(&format!("could not run it here: {error}"));
            127
        }
    }
}

#[cfg(unix)]
fn exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

#[cfg(not(unix))]
fn exit_code(status: std::process::ExitStatus) -> i32 {
    status.code().unwrap_or(1)
}

fn mark(ok: bool) -> &'static str {
    if ok {
        "ok  "
    } else {
        "FAIL"
    }
}

/// `doctor`: check each thing a remote check needs, and say what to do about what is missing.
pub async fn doctor(root: &Path, explain_upload: bool) -> i32 {
    let mut failed = false;
    let mut line = |ok: bool, text: String| {
        failed |= !ok;
        println!("[{}] {text}", mark(ok));
    };
    println!("machinestream-mcp {}", env!("CARGO_PKG_VERSION"));
    println!("Folder: {}", root.display());

    let git = std::process::Command::new("git")
        .arg("--version")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string());
    match &git {
        Some(version) => line(true, format!("git: {version}")),
        None => line(
            false,
            "git: not found (a snapshot of the checkout needs git)".to_string(),
        ),
    }

    let checkout = status::Checkout::inspect(root).await;
    match (&checkout.repo, &checkout.problem) {
        (Some(repo), _) => line(true, format!("checkout: {repo}, a snapshot can be taken")),
        (None, problem) => line(
            false,
            format!(
                "checkout: {} (run inside a git repository)",
                problem.as_deref().unwrap_or("no snapshot can be taken")
            ),
        ),
    }

    let settings = Settings::resolve();
    match (&settings.api_key, settings.source) {
        (Some(key), Some(source)) => line(
            true,
            format!(
                "credentials: from {} (fingerprint {})",
                source.describe(),
                config::key_fingerprint(key)
            ),
        ),
        _ => line(
            false,
            format!(
                "credentials: none (run {} login, or set MACHINESTREAM_API_KEY)",
                called()
            ),
        ),
    }
    println!("       API: {}", settings.api_url);

    let engine = Engine::connect(&settings, root).await;
    if let Some(engine) = &engine {
        match engine.refresh_status().await {
            Ok(checks) => {
                line(true, "service: reachable".to_string());
                line(
                    checks.enabled,
                    if checks.enabled {
                        format!(
                            "remote checks: on (extra languages {})",
                            match checks.more_engines {
                                Some(true) => "on",
                                Some(false) => "off",
                                None => "unknown",
                            }
                        )
                    } else if checks.available {
                        "remote checks: off (ask your agent to call setup, or turn them on in the console)".to_string()
                    } else {
                        "remote checks: unavailable for this account".to_string()
                    },
                );
                println!("       {}", checks.price_line());
                if let Some(balance) = checks.balance_line() {
                    println!("       {balance}.");
                }
            }
            Err(mcp_types::Error::Http {
                status: 401 | 403, ..
            }) => line(
                false,
                format!(
                    "service: the credential was not accepted (run {} login)",
                    called()
                ),
            ),
            Err(error) => line(
                false,
                format!(
                    "service: not reachable ({})",
                    status::short_error(&engine.redact(&error.to_string()))
                ),
            ),
        }
        let entries = engine
            .catalog_entries(Duration::from_secs(8), |_| false)
            .await;
        let names: Vec<&str> = entries
            .iter()
            .filter_map(|entry| entry.get("name").and_then(serde_json::Value::as_str))
            .collect();
        line(
            names.contains(&CHECK_TOOL),
            if names.is_empty() {
                "catalog: no tools (remote checks are off, or the service is unreachable)"
                    .to_string()
            } else {
                format!("catalog: {}", names.join(", "))
            },
        );
    }

    let cache = config::cache_dir();
    let writable = std::fs::create_dir_all(&cache)
        .and_then(|()| tempfile::NamedTempFile::new_in(&cache).map(|_| ()))
        .is_ok();
    line(
        writable,
        format!("saved runs: {}", cache.join("runs").display()),
    );
    if config::local_fallback_enabled() {
        println!(
            "       local fallback: on ({}=1)",
            config::ENV_LOCAL_FALLBACK
        );
    }
    if let Some(path) = config::usage_log_path() {
        println!("       usage log: {}", path.display());
    }
    match GreenStore::enabled() {
        Some(store) => println!(
            "       last green: {} kept for this checkout, in {}",
            match store.list(root).await.map_or(0, |kept| kept.len()) {
                1 => "1 state".to_string(),
                count => format!("{count} states"),
            },
            store.dir().display()
        ),
        None => println!("       last green: off ({}=off)", config::ENV_LAST_GREEN),
    }
    let in_the_way =
        || routing::cli::in_the_way(root).or_else(|| routing::cli::in_claude_codes_way(root));
    let blocked = routing::claude::on().then(in_the_way).flatten();
    match (blocked, routing::claude::sends_checks()) {
        (Some(problem), _) => line(
            false,
            format!(
                "Claude Code: sends its checks by itself, but none goes from here now: {problem}"
            ),
        ),
        (None, Some(true)) => println!("       Claude Code: sends the checks it types by itself"),
        (None, Some(false)) => println!(
            "       Claude Code: runs the checks it types here (have them sent with: {})",
            routing::cli::turn_on_command(Typing::ClaudeCode)
        ),
        (None, None) => {}
    }
    match routing::codex::sends_checks() {
        Some(true) if routing::cli::in_the_way(root).is_none() && routing::codex::waits_for_approval() => println!(
            "       Codex: sends the checks it types by itself once you trust the hook (type /hooks in it)"
        ),
        Some(true) => match routing::cli::in_the_way(root).or_else(|| routing::codex::in_its_way(root)) {
            Some(problem) => line(
                false,
                format!("Codex: sends its checks by itself, but none goes from here now: {problem}"),
            ),
            None => println!("       Codex: sends the checks it types by itself"),
        },
        Some(false) => println!(
            "       Codex: runs the checks it types here (have them sent with: {})",
            routing::cli::turn_on_command(Typing::Codex)
        ),
        None => {}
    }
    println!("       {}", ready::state(root));
    if command_hints::switched_off(std::env::var(command_hints::ENV_SWITCH).ok().as_deref()) {
        line(
            false,
            format!(
                "switch: {}=off keeps every check on this machine",
                command_hints::ENV_SWITCH
            ),
        );
    }

    if let Some(version) = newer::newer().await {
        println!("       {}", newer::sentence(&version));
    }

    if explain_upload {
        println!();
        if let Err(reason) = explain_upload_of(root).await {
            line(false, format!("snapshot: {reason}"));
        }
    }
    if failed {
        println!("\nSomething is missing: see the FAIL lines above.");
    } else {
        println!("\nEverything a remote check needs is in place.");
    }
    i32::from(failed)
}

fn bytes_text(bytes: u64) -> String {
    match bytes {
        0..=999 => format!("{bytes} B"),
        1000..=999_999 => format!("{:.1} kB", bytes as f64 / 1e3),
        1_000_000..=999_999_999 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.2} GB", bytes as f64 / 1e9),
    }
}

fn git_lines(root: &Path, args: &[&str]) -> Vec<String> {
    mcp_types::git::command()
        .args(args)
        .current_dir(root)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| {
            String::from_utf8_lossy(&output.stdout)
                .split('\0')
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Take the snapshot a check would take and describe it. Nothing is sent anywhere.
async fn explain_upload_of(root: &Path) -> Result<(), String> {
    let snapshot = CheckoutSnapshot::capture(root)
        .await
        .map_err(|error| error.to_string())?;

    let pack = snapshot
        .initial_pack()
        .await
        .map_err(|error| error.to_string())?;
    let changed_bytes: u64 = snapshot
        .overlay
        .iter()
        .filter_map(|entry| std::fs::symlink_metadata(snapshot.root.join(&entry.path)).ok())
        .map(|metadata| metadata.len())
        .sum();
    println!("What a check of this checkout would send (nothing was sent):");
    println!(
        "  Repository: {} (named by its folder name and a digest of its origin, never the URL)",
        snapshot.repo_name
    );
    println!(
        "  With each check: the command, the folder inside the repository, time limits, the two tree ids below, and the checkout's path for mapping output"
    );
    println!("    last commit's tree: {}", snapshot.base_tree);
    println!("    this checkout's tree: {}", snapshot.target_tree);
    println!(
        "  Changed or new since the last commit: {} file(s), {} ({} packed); {} deleted",
        snapshot.overlay.len(),
        bytes_text(changed_bytes),
        bytes_text(pack.len() as u64),
        snapshot.deletes.len()
    );
    for entry in snapshot.overlay.iter().take(20) {
        println!("    + {}", entry.path);
    }
    if snapshot.overlay.len() > 20 {
        println!("    (+{} more)", snapshot.overlay.len() - 20);
    }
    for path in snapshot.deletes.iter().take(10) {
        println!("    - {path}");
    }
    if snapshot.withheld.is_empty() {
        println!("  Withheld (looks like a credential, or listed in .contextignore): none");
    } else {
        println!("  Withheld, never sent ({}):", snapshot.withheld.len());
        for item in snapshot.withheld.iter().take(20) {
            println!("    ! {} ({})", item.path, item.reason);
        }
    }
    let tracked = git_lines(&snapshot.root, &["ls-tree", "-r", "-l", "-z", "HEAD"]);
    let tracked_bytes: u64 = tracked
        .iter()
        .filter_map(|line| {
            line.split('\t')
                .next()?
                .split_whitespace()
                .nth(3)?
                .parse::<u64>()
                .ok()
        })
        .sum();
    println!(
        "  The last commit: {} tracked file(s), {}. Sent only when the service does not hold them yet (a first check of a repository can send most of them)",
        tracked.len(),
        bytes_text(tracked_bytes)
    );
    let ignored = git_lines(
        &snapshot.root,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ],
    );
    println!(
        "  Ignored by git, never sent: {} path(s){}",
        ignored.len(),
        if ignored.is_empty() {
            String::new()
        } else {
            format!(
                ": {}{}",
                ignored
                    .iter()
                    .take(8)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", "),
                if ignored.len() > 8 { ", ..." } else { "" }
            )
        }
    );
    println!(
        "  About this machine: operating system and architecture, CPU count, whether it runs as root, the time zone's name, and the first line of --version of the tools the command uses (user, home and host names removed)"
    );
    println!("  Environment variables: only the ones the service names for the command's language (never ones that look like credentials), and only when set");
    println!("  Limits: 4,000 changed files, 64 MiB in all, 16 MiB per file. Over a limit the check runs on this machine.");
    Ok(())
}

/// `install <client>`: write, or print, the client's MCP configuration.
pub fn install(root: &Path, client: Client, print: bool, global: bool, npx: bool) -> i32 {
    let base = match (npx, config::own_program()) {
        (false, Ok(binary)) if !config::started_by(config::NPX) => Launch::binary(&binary),
        _ => Launch::npx(),
    };
    let launch = install::launch_for(client, base, root);
    let target = install::target(client, root, &install::Folders::here(), global);
    if !target.project_scoped {
        if let Some(why) = install::passed_over(client) {
            eprintln!("{why}.");
        }
    }
    if print {
        println!("# {}: add to {}", client.label(), target.path.display());
        println!("{}", install::snippet(&target, &launch));
        return 0;
    }
    match install::install(&target, &launch) {
        Ok(Outcome::Written(path)) => {
            println!("{}: wrote {}", client.label(), path.display());
            if target.project_scoped {
                println!("This file belongs to the project. It holds no credential, so it can be committed.");
            }
            println!("Next: {}", client.after());
            0
        }
        Ok(Outcome::AlreadySet(path)) => {
            println!("{}: already set up in {}", client.label(), path.display());
            0
        }
        Ok(Outcome::LeftAlone {
            path,
            reason,
            snippet,
        }) => {
            eprintln!(
                "{}: {} was left as it is ({reason}). Add this to it by hand:",
                client.label(),
                path.display()
            );
            println!("{snippet}");
            1
        }
        Err(error) => {
            eprintln!(
                "{}: could not write the configuration: {error}",
                client.label()
            );
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_naturally() {
        assert_eq!(bytes_text(0), "0 B");
        assert_eq!(bytes_text(312), "312 B");
        assert_eq!(bytes_text(1500), "1.5 kB");
        assert_eq!(bytes_text(2_500_000), "2.5 MB");
        assert_eq!(bytes_text(3_210_000_000), "3.21 GB");
    }

    #[test]
    fn a_local_run_ends_with_the_commands_own_status() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(run_here("exit 0", dir.path()), 0);
        assert_eq!(run_here("exit 7", dir.path()), 7);
    }

    #[test]
    fn the_local_folder_follows_cwd() {
        let root = Path::new("/work/project");
        assert_eq!(local_folder(root, None), root);
        assert_eq!(local_folder(root, Some("  ")), root);
        assert_eq!(local_folder(root, Some("web")), root.join("web"));
    }
}
