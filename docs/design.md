# Design

## What this is

`machinestream-mcp` is a small MCP server and CLI whose job is remote checks: run a build, test, lint or type-check command on MachineStream against the exact state of a checkout, and give back the command's own exit code and output. It also keeps the last states that passed, on the user's machine, so that a failure can be traced to what changed and undone.

It is one Rust binary. With no arguments it speaks MCP on stdin and stdout. `serve --http` speaks the same protocol over Streamable HTTP. The subcommands (`setup`, `login`, `status`, `run`, `check`, `bisect`, `routing`, `push-checks`, `last-green`, `proof`, `doctor`, `install`) are the same code paths for people and CI.

## Why the engine is shared

The hard part of a remote check is not the MCP surface. It is taking a faithful snapshot of a checkout without writing to the repository, withholding what looks like a credential, describing the local toolchain so the service can match it, driving the stream a run is answered on, and reading the result the same way every client does. That code already exists, tested, in the open-source ContextStream MCP server ([`contextstream/mcp-server`](https://github.com/contextstream/mcp-server), MIT). A second implementation would drift, and a drifted snapshot means a result that differs from the user's machine, which is the one thing the product must never do.

So this project depends on that repository's engine crates through Cargo git dependencies pinned to a release tag:

| Crate | What this project uses from it |
| --- | --- |
| `mcp-client` | The API client, device login, the checkout snapshot, the stream protocol (`frames`), command hints, how long checks took on either side (`check_routing`), account settings for remote checks, the description of the local environment |
| `mcp-tools` | The catalog of tools the API defines (`listing_entries`, `find`, `run`), and the pieces of a streamed call (`begin_snapshot`, `call_api`, `stream_call`, `drive_stream`, `enrich_frame_diagnostics`, `format_diagnostic_report`) |
| `mcp-session` | The session a call is made in (the working folder, workspace resolution) |
| `mcp-types` | Shared types (configuration, tool results, errors) |

Updating the engine is a one-line change of the tag in `Cargo.toml`, followed by the test suite and the live test.

Nothing in this repository knows which commands the service takes, where a run happens, or what a stream address or a call token looks like. The tool definitions and command patterns come from the API's catalog at run time, and each call's stream address and token come from the API's answer to that call. The only addresses in the code are the public API base (overridable) and the public sites.

## What this project adds

```
src/
  main.rs        the command line
  server.rs      the MCP surface: tools, resources, the prompt, instructions
  check.rs       one or several commands against one snapshot; turned-away answers; local fallback
  checkouts.rs   which checkout a folder is in, and which one a call is about
  client_folders.rs the folders a client has, asked when a call leaves it open
  format.rs      result text and its structured form; output bounding; run_output selection
  runlog.rs      saved runs (output and record), pruning
  green.rs       the states that passed: keeping them, comparing with them, going back to one
  green/proof.rs what passed on exactly the files of a commit
    index.rs       which states are kept, how commands came out on them, which one is meant
    shelf.rs       a checkout's states on disk
    compare.rs     what is different, and what may be done about each file
    swap.rs        putting files in place, all of them or none
    git.rs         the git commands this needs
    say.rs         what it says, as text and in its structured form
    proof.rs       what passed on exactly the files of a commit
  on_commit.rs   what a check of a commit runs on, and what of the checkout goes along
  bisect.rs      the search for the commit that broke a check: what is asked, and what goes along
    search.rs      which commit to look at next, and what to make of how it comes out there
    there.rs       the service, asked commit by commit, and what a run says of its commit
    report.rs      what a search found, in words and in its structured form
  nothing_there.rs how tools say that what they were asked for is not there
  how_it_fails.rs what a check's output says of its failure, and whether two are the same
  for_others.rs  a command as others may read it: without what belongs to a person or a machine
  routing.rs     checks typed in a shell that go to the service by themselves: where each one runs, and why
    line.rs        reading a shell line for its checks, and replacing them in it
    line/before.rs what may stand in front of a check that runs before its line does
    ahead.rs       a check that runs before its line does, for a client with a sandbox
    codex.rs       Codex: its hook, and what that may do outside the sandbox
    settings.rs    our entries in the settings file of a client
    purpose.rs     what a check does beside checking (it fixes, watches, writes a report)
    packages.rs    whose script a command means, in a repository of many packages
    rules.rs       the person's own deny and ask rules, and a sandbox
    started.rs     the rules a session of Claude Code was started with
    memory.rs      builds, pauses and commands that stay here
    claude.rs      Claude Code: the entries in its settings, and its hook calls
    cli.rs         the commands `check` and `routing`
  billing.rs     the credit estimate and the usage log
  status.rs      the readiness report
  own_programs.rs whether a checkout names a program of its own for a tool
  newer.rs       whether a newer version is out
  setup.rs       sign-in state and saving the login
  setup_cli.rs   the setup command: connect clients, sign in, show the price, ask before turning checks on
  config.rs      settings read from the environment
  catalog.rs     catalog tools: background read, memory and disk cache, change detection
  engine.rs      one account's handles on the engine, for one working folder
  ready.rs       the machine gets ready before the first check of a session
  first_check.rs the check of a project that setup offers to run
  push_checks.rs the file for push checks, from the checks that pass here
  credentials.rs the saved login (shared with the ContextStream MCP)
  install.rs     per-client MCP configuration writers
  cli.rs         login, logout, status, run, last-green, proof, doctor, install
  http.rs        the Streamable HTTP transport and its folder allowlist
  peer.rs        glue between the engine's progress channel and the MCP SDK
```

The MCP protocol itself is the official Rust SDK (`rmcp`). The server supports every protocol revision the SDK knows, from 2024-11-05 to 2026-07-28, and answers in the one the client asks for: through `initialize` for the older revisions, and per request (with `server/discover`) for 2026-07-28, which has no handshake.

On 2026-07-28 the tool list is marked as not cacheable, so a client sees a change the next time it lists; on older revisions a change is announced with `notifications/tools/list_changed`. `setup` returns the sign-in link as text on every revision, and also offers it through URL elicitation to clients of older revisions that declare it.

## How a check runs

`check` and `check_parallel` follow the sequence the engine's own `run` command follows:

1. Find the catalog's tool for running a command. If there is none (signed out, remote checks off, the API unreachable), the answer is "not run remotely" with the reason and the next step.
2. Begin a snapshot of the checkout. Who the repository is comes back at once; the rest is taken while the API is asked.
3. Ask the API for each call, with the command, the folder, and the options the tool's own schema names. The API answers with a stream for that one call, or refuses (out of credits, a command it does not take). A call like one it described in the last quarter of an hour skips the question when the API has vouched for a session (the engine's session grant, good for five minutes): it goes straight to the service, which saves about 0.4 seconds. If the session does not take it, nothing ran, and the call is made the ordinary way.
4. Finish the snapshot. There is one per tool call, however many commands it carries.
5. Drive each stream: send the snapshot's description and the changed files, answer the service's requests for files it lacks, and take output as it prints. Output goes to the run's log file and, when the client asked for progress, to progress notifications.
6. Read the result. A run the service stands by is a verdict whatever its exit status. Anything else (a decline, a failure the service reports as its own, a stream that ended early) is "not run remotely" with the reason.

7. When a run was a verdict, remember how the command came out on this tree, and keep the tree's files if it passed (`green.rs`). A failed one gets the last state it passed on and the files that differ. Nothing that goes wrong here changes the result of the check.

`check_parallel` does steps 3, 5 and 6 for all commands at the same time, against the one snapshot.

The tree of step 7 is what git would call a commit of exactly these files, changed and new ones included. That is what `proof` rests on: it takes the tree of a commit and looks up the results on it, in every checkout of this machine, since the same tree is the same files anywhere. A check that passed before the commit was made counts for it, and one that was sent with other files does not. The files that a type check takes along and git ignores are no part of that tree: they are kept with the result, and named with it. What an older version noted says nothing of them, so a type check that it saw pass is not told, nor what was asked in the same call. A run may also find what earlier ones left on the service, as one in a person's checkout does, and no record says so. For the commit that is checked out, it also compares the files of the last day's passes with the commit's, and names what is different.

Cancelling the MCP request drops the run's future, which closes its stream.

## Which checkout a call is about

A client starts this server once, in the folder a session starts in. The agent may move on after that, into a worktree where all its changes are, or be one of several that each have a worktree of their own. A check of the first folder would then pass for files that nobody changed, which is worse than no answer. So (`checkouts.rs`):

**The call says it.** `cwd` is a required argument: the absolute path of the folder the agent works in. Its model knows that, because clients tell it, each agent of a session its own folder. Nobody else knows it for sure. Claude Code locks the worktree that it makes for an agent, but not one that a hook of the user made, nor that of an agent that goes on later, and the locks are those of the project the session was in then. Its calls carry nothing that tells an agent from its session.

**In doubt nothing runs.** A client may let its model leave the argument out, or it is a relative path. Codex says beside each call where it comes from (`sandboxCwd`), to a server that lists `codex/sandbox-state-meta` among its experimental capabilities. In Claude Code, such a call is refused, and in other clients when the repository has more than one checkout, however it is kept: a bare one, a submodule, a git folder that lies apart. Otherwise it is about the folder the client has open, or the one this server was started in. A folder that somebody named for the server (`--root`) is meant for such calls, but not for those of Claude Code, whose agents may be elsewhere all the same. A server that is reached over HTTP has folders of its own, so there a call of Claude Code is only refused where the repository has more than one checkout.

**Nothing falls back.** A folder that is not there is an error, wherever it was named: in the call, by the client, or because the one this server was started in is gone. A relative path that leads into another repository is judged as the absolute one is. And paths are compared where their links lead.

**The result names the checkout**, in its second line, also when nothing came of it.

A call reaches the repository the session was started in, and what lies in the folders that its client has, or had when an earlier call asked for them, since an agent may still be at work there. A folder is no way to the checkout around it: in a home folder under git, that would be every project. Other repositories are refused: whoever lets an agent use the tool in one project has said nothing of the others. To know those folders, the client is asked, when the answer decides something (`client_folders.rs`; the protocol calls them roots). In the newest protocol a server asks nothing by itself: the call is answered with the question (`input_required`), and the client makes it again with the answer. One that does not answer gets no further than the repository it started in. A client may also start the server of a plugin in the plugin's own folder, which is no project of anybody. Then the call alone decides.

## What an agent reads

A tool's result may carry JSON beside its text, and the protocol says that the JSON represents the result. Several clients take that by its word and give their model the JSON alone. What a failing check printed, what changed since it passed and what to do next is in the text. So the text is all there is, unless `MACHINESTREAM_STRUCTURED` asks for the JSON, which is for programs. The tools then name a schema too. Without the JSON they name none, because a client may refuse a result that does not keep to it.

## A check of a commit

The service asks for what it lacks of a tree, and a repository has the trees of all its commits. So a check can run on any of them: the snapshot of step 4 says the commit's tree in place of the checkout's, with nothing on top (`on_commit.rs`). Files that somebody names go on top of it, as the snapshot found them, and so do the generated files of a type check. Those are of the checkout, though: Next.js, for example, writes one that imports every page, and a page that the commit does not have would fail the check there. So one that imports a file of the checkout which the commit lacks stays out.

The service keeps the files of one state for each name of a repository, with their packages and builds, so a run on another commit would make the checkout's next check wait. A check of a commit therefore says another name (`shop-commits`).

Such a command never runs on this machine, which holds other files, and its result is kept apart (`Index::on_commits`). It says nothing of what fails in the checkout now, so `last_green` does not go by it. `proof` does, since that is about the commit.

`bisect` asks for one commit after another. When nobody names a good one, it goes back along the first parents, twice as far each time. A good one that did not lead to the bad one, such as a release on its own branch, stands for the commit where the two ways parted. Between the two ends it asks `git rev-list --bisect-all`, so merges are treated as git's own `bisect` treats them. What it knows of a tree it does not run again.

Going back in such steps leaves long stretches that nobody looked at, and a test may have been repaired in one of them and broken again after it. So before a commit is named, the middle of the longest one is looked at. If it passes there, the search goes on from there. And when a merge brings an old failure back that had been repaired on the branch, that merge is named, and not what it merged.

What is known only answers a question that is asked. A failure from before a repair must not become the end of the search, however well it is known. So a search takes the same way each time, and one that is made again, or goes on, finds its answers there. There is one short cut: the newest commit whose files passed in somebody's checkout is as good as any that would be found.

A commit that cannot be checked says nothing, and the ones beside it are likely to say nothing either. So the search does not try its neighbours one after another. It goes to the middle of the longest way from there to one of the ends, until the commits that cannot be checked are fenced in. Those that lie between them come last, and only a few of them are tried. When what broke the check may be in there, the answer names them, tried or not. A commit with nothing to check is one of these, once the check has passed somewhere: a test that was away for a while hides what happened meanwhile. Before it ever passed, it only says that the test had not come yet.

It does not go by the exit status alone. What it looks for is the first commit on which the check fails *as it does on the one it began with*. A new test does not compile on a commit from before the code it is about, so a search by exit status would jump over the stretch where it passed. The folder and the files that a command names are looked up in a commit first, and the output is read for the words that tools have for a test, a script or a package that does not exist (`nothing_there.rs`). For the rest, what names a failure is compared (`how_it_fails.rs`): the tests that failed, each with the file, the package or the target it is from, or else the lines that tell of an error, without their numbers. Where a runner names tests, only the names count, because every test of it fails with the same words. It is the same failure when all that fails now fails there too. So a test that is always red, or was red once, hides nothing. What the project changed on the way does not count as a difference, and git says what that is: a test that was not written yet cannot speak against an older commit, and a file that moved is the same one. When the commit just before the one that was found fails in another way, it is also looked up since when: a test that got another name fails otherwise since then, and what broke it is older. And when an older commit fails in the same way, and nothing between the two says that it was repaired, the search goes on before that one, because then the way it fails says nothing.

A check that comes out in two ways on the same files would blame whom it happens to. So it runs once more on both sides of the place, unless it came out so there more than once already, and the answer names no commit when it comes out differently. When it fails both times, but in two ways, only what fails each time is looked for, or any failure when that is nothing, and the search goes over what it knows once more.

Somebody goes on working in the checkout meanwhile. What goes onto the commits is therefore held for the whole search (`on_commit::Held`): two commits that were checked with two versions of a test cannot be compared.

## How a typed check goes there by itself

Claude Code calls a hook before it runs a shell line. `machinestream-mcp hook claude-code` reads the line, finds the commands in it that the service takes (by the patterns the API publishes, kept on disk and read again in the background), decides for each one where it runs, and answers with the same line in which those checks read `machinestream-mcp check '<command>'`. Two more hooks note, after a command, how long it took here.

- **The hook changes a line and decides nothing about permission.** One permission in the settings lets `machinestream-mcp check` through, and everything else on the line is judged as before. That is safe because `check` has no way to run anything here: when the service does not run a command it ends with status 75 and says so, and the shell that typed the command is the one to run it.
- **A line does what it did, or it is left alone.** `line.rs` finds the commands of a line and gives up on what it does not follow to the end: loops, functions, something in the background, an output another program reads. Checks that follow one another go as one, so that each finds the files of the one before. A `cd` stays in the shell, because the next command counts on it.
- **A check that did not run is never taken for one that ran.** In the middle of a line, status 75 is a failure like any other: `npm test || git checkout .` would throw work away because of it, and `| grep error` would swallow the words that explain it. So there are two ways to carry a check:
  - Where Claude Code may ask for permission, the line holds `check` alone, and only when `line.rs` is sure that nothing on the line acts on its status. For that it follows the failure through the lists and groups of the line. In front of a pipe the check goes in two steps, `machinestream-mcp check --hold --taken <key> 'npx tsc' && machinestream-mcp check --status <key> | grep error`: the first says how it went, or that it did not run, which ends the pipeline before it begins, and the second gives the output to the pipe. With one step `grep -c error` would say 0 when nothing ran. Else the line stays as typed.
  - In a session that skips permission prompts, the line holds the command as well: `if machinestream-mcp check --taken <key> 'npm test'; then machinestream-mcp check --status <key>; else npm test; fi`. The first call ends with 0 when the service ran the command, whatever came of it, and the second gives the command's own status. So the line does the same when the service turns the command away, when it cannot be reached, and when this program is gone. The first way would work here too, but leaves the agent to type the command again.
- **What the check says of itself goes past pipes and files.** The service sends output and errors as one stream, so a `2>&1` behind a check has nothing left to join, and is taken out: the pipe or the file gets the output, as it is printed, and our own words go to whoever typed the line. Behind the command as it was typed, which the shell may run here, the `2>&1` stands as before.
- **The service says what it takes, and `purpose.rs` what belongs here all the same.** The published patterns take `eslint . --fix`, whose fixes would be lost there. Such options are listed here, by what they do. This is the one place that knows words of particular tools, with `own_programs.rs`, which knows the files a version manager reads. At worst they keep a check here that could have gone.
- **Trouble is met once.** When the service cannot be reached, does not know the account or has too much to do, everything stays here for a while. When it turns away one command, that one stays, and when it says the same of a second one, everything does.
- **Where it was quicker.** Both sides' times come from the engine's store, which the ContextStream MCP reads and writes too. A build and the checks after it that may read its files stay on one side, because the files it makes stay where it ran. A linter does not care.
- **It is quick.** Every shell command waits for the hook. It answers in about 5 milliseconds when nothing on the line can be a check, because it first looks whether a pattern names one of the line's programs, and compiles patterns only then.
- **The settings file stays the person's.** Entries are added and taken out by editing the text, so order and layout stay, and the result is compared with the original before it is written. Claude Code passes over a file with a comment in it as a whole, so nothing is added to one, and the person is told.

## How a check goes from a sandbox

Codex runs commands in a sandbox without a network, so `check` on the line would not get anywhere. Its hooks run outside, may take as long as they want, and may change the command. So `hook codex` runs the check itself, and the line it answers with holds `machinestream-mcp check --status <key> '<command>'` in its place, which prints the kept output, says how it went, and ends with the check's own status. When the service does not run the check, the hook changes nothing.

- **The outcome is known before the line is made.** So none of the care for a check that did not run is needed here: `npm test || git checkout .` is as good as any other line, and so is a `grep -c`.
- **A check may run before its line only when that makes no difference.** `line/before.rs` judges what stands in front of it. Any command may do anything, so it knows the few that change nothing, and of those the ones that are sure to pass, each with the options that every version of it knows: `cd` to a folder that is there, `echo`, `git status`, `cat` of a file that is there, an `export` that a check is sent with. One that may say no (`grep`, `test`) is all right where its status decides nothing: in front of a `;`, or of a `|`. Several checks go one after another, and one behind an `&&` only when the one before it passed. Behind a check that stays on the line and changes files (`eslint --fix`) nothing goes.
- **What was sent is shown.** It is paid for by then. So nothing goes where another hook changes commands too, as far as that can be read from it, or where the shell could not open the file that the check's output is for. The result waits in a folder that no variable moves, because the hook and the shell need not have the same ones. When all of it cannot be kept, the line stays as typed.
- **A child runs it.** An interrupt ends a hook without a word. The child is in a process group of its own and watches its input, which the hook holds open, so it notices, and stops the run at the service.
- **It gets the variables that Codex gives its commands.** A hook has those Codex itself was started with, and a command those of the person's shell, of which Codex keeps a snapshot for each session. The `PATH` decides which version a tool is, so it comes from there.
- **The text of the hook does not change.** Codex keeps a digest of it with the person's approval, and the place of the hook in its list. So ours is added at the end, and leaves an empty group behind when others have come after it.

A fourth random test runs lines so and compares them with the same lines as typed. It also holds that every result that was made is asked for.

## Decisions

**A turned-away check is not an error.** `isError` is true only when the tool itself failed (bad arguments, an unreadable local file). A check that failed is a result (`passed: false`). A check that was not run remotely is a routing answer (`ran: false`, the reason, the command to run locally). Agents handle both far better as results than as errors.

**The server does not run commands locally unless asked.** The agent that called the tool has its own permission model for running commands; quietly running them inside an MCP server would go around it. `MACHINESTREAM_LOCAL_FALLBACK=1` opts in. It is never honoured over HTTP, where the caller is not the machine's owner.

**The machine gets ready before somebody waits for it.** The first check of a session would wait for the machine to wake, the checkout to arrive and its packages to be installed. The service does that when it is asked to, for nothing, and it is sent what a check is sent. So `ready.rs` asks only for a checkout whose checks went there in the last week, where a check may still go, and once at most after each of them: when a client starts this server, and when Claude Code or Codex types a command after a break. A session in which no check is typed wakes the machine once.

**Setup ends with the person's own project.** `first_check.rs` finds a check the project has, a quick one that only looks and that the service takes, and `setup` offers to run it. That says more than a line that everything is ready, and leaves the machine ready for the first agent.

**Nothing is turned on or spent without an explicit argument.** `setup` explains and waits for `enable_remote_checks: true`.

**Output is bounded, and never lost.** A result carries a tail (200 lines for a failing command, 30 for a passing one, a few per command in a parallel call, all adjustable) and the path of the full log. `run_output` reads the rest.

**What is kept is what was checked.** A state that passed is the very snapshot the check was sent with, not a second look at the checkout after the run: somebody may have edited it meanwhile. It is the tree of the commit and the changed files on top of it, so it needs the commit but takes little room. The results of commands are matched word for word, without a `2>&1` or a `tail` at the end, which only shape what is shown. Nothing here knows what a command does, so a state counts as a way back only for the commands that passed on it.

**A checkout is told from the one before it.** Agents make worktrees, remove them and make new ones by the same name, on a branch of the same name. The states that were kept in the first one are not offered in the second. Git writes a file once when it makes a worktree, and a disk knows since when a folder is there, so what was seen before that was seen in another checkout. What passed as it was committed still counts.

**Going back cannot lose work.** The rule is that no file is overwritten or deleted unless a copy of its present content was kept first. So the checkout is snapshotted and kept before anything is touched; a file whose content on disk is not what that copy holds is left alone and named (a withheld file, one git ignores, a change git was told not to see); and a file written to in the last moment stops the whole restore. New files are made ready in a folder of their own, so a filter that fails or a full disk ends it before the checkout is touched, and then they change places with the old ones, all of them or none. Git's own index, refs, objects and stash are never written.

**Every change can be undone, or it is not made.** An undo goes by what a snapshot shows. So the checkout is looked at once more when the files are in place, and a change the snapshot does not show is taken back: to a file from an old commit that looks like a credential, to one that is ignored now, to one git was told not to look at. When no snapshot can be taken any more, the whole restore is. And what looks different then, although it was not touched, was not recorded as it was, so an undo leaves it alone.

**The credit figure is an estimate.** It is the published price times the command time the service reports, rounded up per check. The account's ledger is the authority, and the field is named and flagged accordingly.

**`tools/list` never waits on the network.** The catalog is read in the background and cached in memory and on disk; a listing answers with what is known and a change is announced with `notifications/tools/list_changed`.

**The plugin follows a release.** It names a version and has the checksums of its programs, so it can only be written when that release is out, and is committed after it. Until then its users have the one before. Its starter is a shell script, so that nothing has to be installed first. It goes on with the program it has when a newer one cannot be fetched, and never goes back to an older one.

**The login is the shared one.** The saved login lives where the ContextStream MCP keeps it, so signing in once covers both. The file is written with owner-only permissions, through a temporary file, never through a symlink, and keys this project does not know are preserved.

## What the engine does that is worth knowing

- It keeps small files under `~/.contextstream` (the saved login, cached command hints, a few timestamp markers). They hold digests and settings, never file contents.
- After a failing check it asks the API for context on the extracted failures (a call bounded to a fraction of a second) so the failure report can separate new failures from ones the base already had.
- Its switches work here as they do in the ContextStream MCP: `CONTEXTSTREAM_HOSTED_TOOLS=off`, `CONTEXTSTREAM_CHECKOUT_SNAPSHOT=off`, `CONTEXTSTREAM_CHECKOUT_SNAPSHOT_REPOS`, `CONTEXTSTREAM_HOSTED_ENV=off`.

## Written here, on the engine's public items

Four pieces live in this repository because the engine keeps its own versions in its command-line crate, not in the library crates this project depends on:

- **Reading a result** (`check.rs`): whether a run is a verdict or a "run it locally" answer. It is built on the engine's public helpers (`frames::declined_reason`, `frames::decline_explanation`, `frames::display_text`).
- **Saving the login** (`credentials.rs`). The engine's library crates hold the device login and the type of the saved file; this writes the same file.
- **Running a command locally**, for the opt-in fallback.
- **Handing a typed check over** (`routing.rs`). The two hooks agree through the engine's library: the same command patterns, the same store of times.

## Tests

- Unit tests beside the code: result formatting, output bounding, the run store, argument validation, the credit estimate, the configuration writers, the saved login.
- Integration tests (`tests/`) start the built binary and speak JSON-RPC to it over stdio or HTTP, against a fake API and a fake stream server on localhost. The fakes define generic tools (a `check` whose behaviour is chosen by its command, and an `echo`). They cover listing, catalog tools, a check, the cache, failures, progress, cancellation, turned-away checks, out of credits, signed out, a stream broken mid-run, parallel checks on one snapshot, setup, saved runs, the local fallback, the usage log, going back to the last state that passed, checks that Claude Code sends by itself, the CLI and the HTTP transport.
- `tests/routing.rs` does what Claude Code does: it calls the hook in the settings, runs the line it gets back in bash, and calls the hooks after it.
- Four random tests of shell lines are in `routing/line_tests.rs`. They run lines in bash as typed and as changed, and compare what they print, their status, the folder they end in and the files they leave: with the service at work, with a service that runs nothing, with this program gone, and with the checks run before their line. The third looks at lines where a check did not run: it must be heard of, and nothing may happen that does not happen after a check that passed. `ROUTING_ROUNDS=4000 cargo test --lib random` runs more of them, `ROUTING_SEED` starts them elsewhere, and `ROUTING_SHELL=zsh` types them into another shell.
- The tests of `green.rs` work on real git checkouts: bytes, modes and links before and after, with the repository's own files compared too. One of them does random things to a checkout and goes back and forth in between. `LAST_GREEN_ROUNDS=500 cargo test --lib no_mixture` runs more of it, and `LAST_GREEN_SEED` starts it elsewhere.
- A live end-to-end test (`tests/e2e_live.rs`, ignored by default) runs a real check through the stdio interface.
