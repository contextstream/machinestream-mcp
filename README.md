<p align="center">
  <a href="https://machinestream.io">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="assets/machinestream-logo-dark.svg">
      <source media="(prefers-color-scheme: light)" srcset="assets/machinestream-logo-light.svg">
      <img src="assets/machinestream-logo-light.svg" alt="MachineStream by ContextStream" width="300">
    </picture>
  </a>
</p>

<p align="center">
  <strong>Your agent's tests, type checks, linters and builds, run remotely.</strong><br>
  One small MCP server. The same exit code and output your machine gives.
</p>

<p align="center">
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-15212a?style=flat-square"></a>
  <a href="https://github.com/contextstream/machinestream-mcp/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/contextstream/machinestream-mcp?style=flat-square&label=release&color=0f859d"></a>
  <img alt="Platforms: macOS, Linux and Windows" src="https://img.shields.io/badge/platforms-macOS%20%C2%B7%20Linux%20%C2%B7%20Windows-15212a?style=flat-square">
</p>

<br>

**macOS and Linux**

```sh
curl -fsSL https://machinestream.io/install.sh | sh
```

**Windows PowerShell**

```powershell
irm https://machinestream.io/install.ps1 | iex
```

**Inside Claude Code**

```text
/plugin install machinestream --marketplace contextstream/machinestream-mcp
```

The installer puts one binary on your machine, connects the MCP clients you pick, signs you in, and shows the price before anything is turned on. With the plugin, say **"Set up MachineStream."** and your agent takes you through the same steps. [Codex, Copilot CLI and Gemini CLI](#as-a-plugin) take it from this repository too. In [Claude Code](#claude-code-checks-go-there-by-themselves) and [Codex](#codex-checks-go-there-by-themselves-too) you then work as usual: the checks they type run remotely by themselves. In any other agent, say: **"Run my tests with MachineStream."**

<br>

<p align="center">
  <a href="https://machinestream.io/media/four-agents.mp4">
    <img src="assets/film-preview.webp" alt="Four AI agents each run a full workspace check on MachineStream, side by side. None of them runs on the laptop." width="280">
  </a>
  <br>
  <sub>Four agents, four full workspace checks, none of them on your machine.<br><a href="https://machinestream.io/media/four-agents.mp4"><strong>Watch the film</strong></a> (61 seconds)</sub>
</p>

<br>

## What it does

[MachineStream](https://machinestream.io) runs a build, test, lint or type-check command remotely, on the exact state of your checkout: committed, uncommitted and untracked files. This server gives your agent that as five tools, and four more for what comes after: two go back to the last state that passed, one says what passed on a commit, and one finds the commit that broke a check.

```text
> check {"command": "cargo check", "cwd": "~/shop"}

Failed (exit 101) in 0.4 s, ran remotely.
Checkout: ~/shop
Run 20261226-034056-1db5. Full output (30 lines): ~/.cache/machinestream/runs/20261226-034056-1db5.log
This command last passed 1 s ago (state a97b5e1f7b). Changed since: src/lib.rs. [...]

Failures:
[diagnostics: 2 new failure(s), 0 base failure(s) suppressed]
- src/lib.rs:3:25 [E0308] mismatched types
- src/lib.rs:4:5 [E0308] mismatched types
[...]
Next: fix the failures and run the check again.
```

That is a real result: an uncommitted edit, checked remotely, with the compiler errors extracted as structured failures.

- **Exact.** A check sees your working tree as it is now, not your last commit.
- **Ready.** When a session starts, or an agent comes back after a break, the machine wakes and takes your project over in the background. The first check does not wait for that.
- **By itself.** Claude Code and Codex go on typing `npm test`. A small hook sends it there, with no tool to remember.
- **Honest.** When the service cannot run a command faithfully it says so, and the command runs on your machine as it always did.
- **Free to repeat.** The same command on unchanged files comes back from the cache at no cost.
- **A way back.** The files of each passing check are kept on your machine, uncommitted work included. When something fails that passed before, the result names the files changed since, and [one step puts them back](#last_green).
- **Proof for the pull request.** What passed on exactly the files of a commit, in a few lines for its description. When a new file never made it into the commit, [it says that instead](#proof).
- **Any commit, beside your work.** A check runs on [a branch, a tag or a pull request](#on-a-commit) that nobody checked out, and your files stay as they are. [`bisect`](#bisect) finds the commit that broke a test the same way.

## Install

The two commands at the top are all most people need. Each one:

1. downloads the binary for your machine from this repository's [releases](https://github.com/contextstream/machinestream-mcp/releases) and checks it against the release's SHA-256 checksums;
2. installs it for your user, without `sudo` or administrator rights (`~/.local/bin` on macOS and Linux, `%LOCALAPPDATA%\MachineStream\bin` on Windows);
3. runs `machinestream-mcp setup`, which finds your MCP clients, connects the ones you pick, signs you in through the browser, shows the price and your balance, and turns remote checks on only after you say yes. Then it asks whether Claude Code and Codex may send their checks by themselves, and offers to run a first check of the project you are in, at the price it names.

Run either command again to upgrade. You need git, and a ContextStream account (free to start; MachineStream runs through it).

| Option | Meaning |
| --- | --- |
| `MACHINESTREAM_VERSION=0.1.0` | Install that version, not the latest |
| `MACHINESTREAM_INSTALL_DIR=/some/bin` | Install there |
| `MACHINESTREAM_NO_SETUP=1` | Install only; run `machinestream-mcp setup` yourself later |
| `MACHINESTREAM_DRY_RUN=1` | Say what would be done, and do nothing |

### As a plugin

Your agent's client can fetch it itself. That brings the server and three skills: `setup`, `verify-changes` and `what-broke-it`.

| Agent | What to type |
| --- | --- |
| Claude Code | `/plugin install machinestream --marketplace contextstream/machinestream-mcp` |
| Codex | `codex plugin marketplace add contextstream/machinestream-mcp`<br>`codex plugin add machinestream@machinestream` |
| Copilot CLI | `copilot plugin marketplace add contextstream/machinestream-mcp`<br>`copilot plugin install machinestream@machinestream` |
| Gemini CLI | `gemini extensions install https://github.com/contextstream/machinestream-mcp` (the server alone, with Node.js) |

Then say to it: **"Set up MachineStream."** The first start fetches the program for your machine, about 10 MB, from this repository's release, and keeps it only when it has the checksum that is written in the plugin. That is for macOS and Linux. On Windows use the installer.

Use one of the two, the installer or the plugin. Should Claude Code have both, `status` says so.

<details>
<summary><strong>For a whole team, in Claude Code</strong></summary>

<br>

Commit this in the repository's `.claude/settings.json`. It names no path of your machine:

```json
{
  "extraKnownMarketplaces": {
    "machinestream": {
      "source": { "source": "github", "repo": "contextstream/machinestream-mcp" },
      "autoUpdate": true
    }
  },
  "enabledPlugins": { "machinestream@machinestream": true }
}
```

Whoever opens the project and trusts it then has the marketplace, and installs the plugin once: `/plugin install machinestream@machinestream`. Everybody signs in for themselves.

</details>

<details>
<summary><strong>Other ways to install, and connecting one client by hand</strong></summary>

<br>

**From a release.** Download the binary for your platform from the [releases page](https://github.com/contextstream/machinestream-mcp/releases) (the `.gz` is the same file, packed), check it against `SHA256SUMS`, make it executable and put it on your `PATH`.

**From source.** `cargo build --release`, then use `target/release/machinestream-mcp`.

**One client, in one project.** `setup` connects your clients user-wide. To add the server to a single project instead, run this in the project folder:

| Client | Command | File it writes |
| --- | --- | --- |
| Claude Code | `machinestream-mcp install claude-code` | `.mcp.json` |
| Cursor | `machinestream-mcp install cursor` | `.cursor/mcp.json` |
| VS Code | `machinestream-mcp install vscode` | `.vscode/mcp.json` |
| Gemini CLI | `machinestream-mcp install gemini-cli` | `.gemini/settings.json` |
| Codex | `machinestream-mcp install codex` | `~/.codex/config.toml` (or in `CODEX_HOME`) |
| Windsurf | `machinestream-mcp install windsurf` | `~/.codeium/windsurf/mcp_config.json` |
| Claude Desktop | `machinestream-mcp install claude-desktop` | Claude Desktop's own config |

`install` merges one entry into the client's own MCP file and leaves everything else in it alone. `--print` shows the entry without writing it. The entry is the same everywhere:

```json
{ "mcpServers": { "machinestream": { "command": "/path/to/machinestream-mcp", "args": [] } } }
```

</details>

If you already use the ContextStream MCP on this machine you are signed in: both read the same saved login.

## Claude Code: checks go there by themselves

A tool only helps when the agent picks it, and in the shell habits win: it types `npm test`. So on macOS and Linux, `setup` offers to let Claude Code hand such commands over. From then on it types what it always typed, and reads the answer it always read:

```text
> npm test

# tests 1
# pass 1
# fail 0
machinestream: Passed (exit 0) in 0.5 s, ran remotely. (run 20261225-022027-6ea2)
```

- **Only the check moves.** In `cd web && npm test 2>&1 | tail -20; git status` the rest of the line runs on your machine as typed, and the shell ends up where it would have. A failure is no longer hidden by a `| tail` at the end of a line: the exit status is the check's own.
- **No permission question.** The hook makes `machinestream-mcp check 'npm test'` of a check, and that command runs it on MachineStream or not at all, never on your machine. Your own deny and ask rules still count, also those Claude Code was started with: a line one of them may mean stays as typed.
- **What belongs here stays here.** That is a command that changes files (`eslint --fix`, `jest -u`), watches them, writes a report you asked for, names a file outside the checkout, or needs something only your machine has, such as a script that starts a container. So does a build whose files the rest of the line uses. A script in `package.json` is read for what it really runs, also that of another package of the repository (`-w web`, `--filter web`, `turbo run lint`).
- **Small checks stay too.** A check goes there the first time. After that it runs where it was quicker.
- **It never gets in the way.** When the service does not run a command, the answer says so, and the same command typed again runs on your machine. A pipe or a file (`npx tsc 2>&1 | grep error`, `npm test > test.log 2>&1`) gets the check's output as it comes, and what is said about it goes past them to you. Where a check that did not run could pass for one that failed (`npm test || git checkout .`), the line stays as typed. In a session that skips permission prompts nothing has to be typed again: the line carries your command too, and the shell runs it right then.

```sh
machinestream-mcp routing                    # on or off, and what keeps checks here right now
machinestream-mcp routing why 'npm test'     # where a command would run, and why
machinestream-mcp routing on                 # turn it on yourself
machinestream-mcp routing off                # take it out again
MACHINESTREAM=off npm test                   # keep one command here
```

It adds three hooks and one permission to `~/.claude/settings.json` and changes nothing else in that file. A check it sends costs what any check costs. If you use the ContextStream MCP, its own hook already does this, and `setup` leaves it to that one.

## Codex: checks go there by themselves too

Codex runs commands in a sandbox without a network, so a check cannot go from there. Its hooks run outside the sandbox. So on macOS and Linux, `setup` offers a hook that runs a typed check on MachineStream *before* its line does. Codex waits for it, and then runs the line in its sandbox as always, with a command in the check's place that shows the output and ends with the exit status:

```text
> npm test 2>&1 | tail -3
  machinestream-mcp check --status 601d0fa1e1e8 'npm test' | tail -3
```

- **You approve it once.** Codex asks about every new hook when it starts next. Until you trust this one, Codex runs its checks as typed. It takes Codex 0.131 or newer.
- **What MachineStream does not run stays as typed.** It runs in the sandbox, as it would without this program.
- **Only what comes out the same goes.** A check runs before its line only when what stands in front of it is known to change no file, and the line is sure to come to it. `cd web && npm test` goes. `npm install zod && npm test`, `grep -q x a.ts && npm test` and `eslint --fix . ; npm test` stay as typed.
- **Codex's approvals and your rules hold.** The changed line is judged by Codex as any other. A command that one of your `prefix_rule`s forbids, or asks about, is left to Codex.
- **It costs what any check costs, once it has run.** That is before Codex asks you about the line, should it ask, and also when you say no then.
- **If you interrupt Codex, the run on MachineStream stops too.**
- **One hook changes a command, not two.** When another hook of yours changes commands as well, as far as this program can tell, every check stays as typed.

`machinestream-mcp routing` shows both clients, and `routing on codex` or `routing off codex` is about this one alone. It adds one hook to `~/.codex/hooks.json`. What that hook may do outside the sandbox is in [SECURITY.md](SECURITY.md).

## The tools

Every result leads with the answer and says what to do next, as text. A program can have each one as JSON too, with `MACHINESTREAM_STRUCTURED=on`. That is off by default, because Claude Code, Codex and VS Code show their model the JSON alone where there is some.

**Each call says which checkout it is about.** Your agent gives `cwd`: the absolute path of the folder it works in. Nobody else can know that for sure. A session moves into a worktree, or its agents each get one of their own, while this server stays where it was started, and a check there would pass for files that nobody changed. So in Claude Code a call without `cwd` runs nothing, and in other clients neither does one in a repository with more than one checkout. Codex says it beside each call, and where you name the folder yourself, with `--root`, other clients may leave it out. A call reaches the repository its session was started in, with all the worktrees, and the folders that your client has open or had earlier in the session. No other project. And each of these results names its checkout.

The examples below leave `cwd` out where it says nothing new.

### `check`

Run one command remotely.

```json
{ "command": "npx tsc --noEmit", "cwd": "/home/me/shop/web", "timeout_seconds": 600 }
```

While it runs, the newest output lines arrive as MCP progress notifications, and the call can be cancelled. The result is one status line (passed or failed, exit code, seconds, whether it came from the cache, where it ran), the failures the service extracted, and a bounded tail of the output. The full output is saved on your machine under a run id.

A failed check is a result, not a tool error. So is a check that was not run remotely: it says so, with the reason, and "Run this command locally: ...".

<sub>Arguments: `command` and `cwd` (required), `timeout_seconds`, `commit` and `with` (below), `fresh` (run again even if the same command already ran on exactly these files), `max_output_lines`.</sub>

#### On a commit

With `commit`, a check runs on exactly the files of a commit, a branch or a tag. Nothing is checked out for it and nothing of it runs on your machine, so your work stays where it is. A colleague's pull request, for example:

```sh
git fetch origin pull/42/head
machinestream-mcp run --commit FETCH_HEAD -- npm test
```

That answers two questions that otherwise take a stash. **Did it fail before my changes?** Run it on `HEAD`. When somebody did already, a check that fails says so by itself.

**Does the new test catch the bug?** Run it on the last commit, without your fix. `with` puts files of your checkout onto it, here the test and nothing else. It has to fail there:

```json
{ "command": "cargo test --test total", "commit": "HEAD", "with": ["tests/total.rs"] }
```

What git ignores is in no commit. Only of the types that a framework generates (`.next/types`, for example) does a type check take those along that fit the commit.

### `check_parallel`

Run 2 to 8 commands at once, against one snapshot.

```json
{ "checks": [ { "command": "cargo fmt --check" }, { "command": "cargo clippy" }, { "command": "cargo test" } ] }
```

The snapshot is taken once and every command runs on it, in the folder of the call or in a `cwd` of its own. It takes `commit` and `with` too. The result is a one-line summary (`2 passed (1.0 s wall, one snapshot of the checkout).`, from a real run of `cargo check` and `cargo test`) and one block per command, failures first. This is the thing a shell cannot do for an agent: lint, types and tests in one call.

### `status`

Am I ready, and what will it cost?

```json
{}
```

Read-only and free. It reports the signed-in account, whether remote checks and the extra languages are on, the credit balance and the price, the languages the account can run, whether this folder is a git checkout a snapshot can be taken of, what ran there for you in the last seven days, and the last five runs. When something is missing it names the exact next step.

### `setup`

Do the next missing step.

```json
{ "enable_remote_checks": true }
```

Safe to call at any time. Not signed in: it starts a browser sign-in and returns the link and the code. Signed in with remote checks off: it explains what turning them on means, with the price and your balance, and turns them on only when called with `enable_remote_checks: true`. The extra languages have their own switch, `enable_more_languages: true`. It never turns anything on or spends credits without the explicit argument.

### `run_output`

Read a saved run without running anything.

```json
{ "grep": "error\\[", "context": 2, "max_lines": 50 }
```

Defaults to the newest run of this session or its checkout. It takes `run_id`, `grep` (a regular expression), `context`, `head`, `tail` and `max_lines`. Saved runs are also MCP resources (`machinestream://runs/<id>`).

### `last_green`

It passed before. What broke it?

```json
{ "diff": true }
```

Each time a remote check passes, the exact files it ran on are kept on your machine, uncommitted and untracked ones included. When a command fails that passed before, its result says so:

```text
This command last passed 47 s ago (state 6273c587ef). Changed since: src/discount.rs, src/lib.rs.
```

`last_green` shows that state, what passed on it, and every file that is different now. With `diff: true` it returns the changes themselves. It picks the newest state on which the commands that fail now passed: a state that only a formatter passed on is no way back from a failing test. Read-only, local and free.

<sub>Arguments: `cwd` (required), `diff`, `state` (a kept state, by its id), `command` (the last state this command passed on), `max_lines`.</sub>

### `restore_last_green`

Go back to it, when you say so.

```json
{}
```

Files that were changed since are changed back, new ones are taken out, and deleted ones return. These are exactly the files that passed, so running the check again is usually answered from the cache, at once and at no cost. The agent is told to ask you first, and the tool is marked as one that changes files, so that your client can ask too.

- **Nothing is lost.** The files as they are now are kept first, and `undo: true` brings them back.
- **Only files change.** Commits, branches, the staging area, the stash and the files git ignores are not touched. Commits made since then stay.
- **What it cannot give back, it leaves alone.** A file that looks like a credential, one that `.contextignore` lists, or a local change git was told to ignore stays as it is, and the result names it.
- **All or nothing.** When one file cannot be put in place, every other one goes back to where it was.

You can do the same yourself with `machinestream-mcp last-green`. Only checks that this program ran remotely count: one that ran on your machine instead keeps nothing. Over HTTP the two tools are not offered.

<sub>Arguments: `cwd` (required), `state` and `command`, as above, and `undo`.</sub>

### `proof`

What passed on exactly this commit?

```json
{}
```

```text
Passed on exactly the files of commit ba5378d45d (Add taxes):
  `cargo test`, 0.4 s, 20 s ago
  `cargo clippy`, 0.4 s, 21 s ago

For the pull request's description:

**Checked on exactly commit ba5378d45d:**

- `cargo test` passed in 0.4 s
- `cargo clippy` passed in 0.4 s

Run remotely with [MachineStream](https://machinestream.io).
```

A check runs on the files as they are, committed or not, and its result is kept with exactly those files. So a check that passed before you committed counts for the commit, when the commit holds the same ones. When it does not, the answer says what is different. Here the new file was never added:

```text
No check of MachineStream passed on exactly the files of commit 64c05e29ed (Add taxes).
Passed 0 s ago, on other files: `cargo test`; `cargo clippy`. Different in the commit:
  missing  src/tax.rs
Next: The checkout still holds exactly the files that passed. Commit the rest of them, and those checks count without another run. When one of them belongs in no commit, have git ignore it and check again.
```

- **It runs nothing.** It reads what is kept on your machine, so it answers at once and is free. With other changes in your checkout, `machinestream-mcp proof --run` first runs what passed there in the last day on exactly the commit. Checks that ran on MachineStream from this machine count, from any checkout or worktree. Those that ran here do not. Over HTTP it is not offered.
- **Failures are not left out.** What failed on the same files stands first in the Markdown. A check that failed there and then passed is told so.
- **Files that git ignores are named.** A type check takes along the generated types that its config names (`.next/types`, for example). No commit has them, so its line says that it had them. And what earlier runs left on MachineStream, such as build output, is there for the next one, as in your own checkout.
- **What is yours stays with you.** Where a command names an address, an account, a folder of your machine or a secret, the Markdown has a `…`: `npm test -- --host …`. The result is told all the same.
- **It is your word.** The record is on your machine. Whoever reads the pull request trusts it as they trust the rest of the description.

From a script, with nothing in the description when nothing passed:

```sh
gh pr create --title "Add taxes" --body "$(machinestream-mcp proof --markdown)"
```

It ends with 0 when some check passed on the commit and none failed, with 1 when not, and with 2 when nobody can say.

<sub>Arguments: `cwd` (required), `commit` (an id, a branch or a tag; by default the commit that is checked out).</sub>

### `bisect`

A test fails, and nobody knows since when. Which commit broke it?

```json
{ "command": "cargo test --test total" }
```

It checks one commit after another until the first one that fails is known. This is a real run, with a file in the checkout that was not committed:

```text
  fails   4b9548f015 (Ask about the newsletter), 0.5 s
  fails   d2fa298593 (Collect points), 0.4 s
  fails   50a0d3ba91 (Check the address), 0.4 s
  fails   4e166f27c5 (Show the ratings), 0.4 s
  fails   e71ce9c92d (Number the invoices), 0.4 s
  passes  63c4813571 (Add taxes), 0.3 s
  passes  18494130cf (Say what is in stock), 0.3 s  [7 left]
  passes  bdd78a1abe (Offer gift wrap), 0.3 s  [3 left]
  fails   9f989eec84 (Keep the deposit out of the total), 0.4 s  [1 left]
  Once more on both sides of it, to make sure.

9f989eec84 (Keep the deposit out of the total) is the first commit on which it fails.
  Jane Doe, 20 d ago
  src/cart.rs
It passes on bdd78a1abe (Offer gift wrap). Run again on both, it came out the same.
```

- **Your checkout is not touched.** `git bisect` checks out one commit after another in the folder it is started in. This checks out nothing, so you and your agent go on working there.
- **A new test finds an old bug.** Write one that shows it, and look with that. No commit has its file yet, so it goes onto each of them as it is in your checkout. Tests that are not committed go by themselves when the check does not fail without them, and `with` takes other files along.
- **It looks for this failure, not for any.** On an old commit the test may not exist yet, or the code it is about, or the suite was red for another reason, or it always is. None of that counts, and the answer says so. When the check had begun to fail earlier in another way, it names that commit too.
- **It says what it cannot know.** A commit that does not build, or that has nothing to check, is passed over. When it may hold what broke the check, the answer names it.
- **It makes sure.** The check runs once more on the commit it found and on the one before it, and once in the longest stretch that it had passed over, in case it was repaired there for a while. One that passes and fails on the same files blames nobody, and the answer says that instead.
- **It remembers.** What is known of a commit's files is not run again. A search that was stopped goes on where it was.
- **Your own checks do not wait for it.** The files of commits are kept apart from your checkout's on MachineStream too, with packages and builds of their own.

It ends with 0 when it found a commit. It ends with 1 when it has none to name: the check passes there, it never passed, or it comes out in two ways on the same files. It ends with 2 when it could not look. The narrower the command, the sooner it knows: one test file rather than the whole suite. Each run is billed as any check is.

<sub>Arguments: `command` and `cwd` (required), `good` (a commit it passed on, such as the last release; without one, it is looked for), `bad` (a commit it fails on; by default the one that is checked out), `with`, `timeout_seconds` (on each commit).</sub>

### On every push

What your agent checks, every push can check too. MachineStream runs the checks that a repository names in `.machinestream.yml` on each push to GitHub, and the result stands on the commit. This writes the file from the checks that pass in your checkout, after a yes:

```sh
machinestream-mcp push-checks
```

Then commit it and turn the repository on in the [console](https://console.machinestream.io/pushes). A push's checks use Context Credits by their run time, as those of your agent do. How it works, and who can run what: [push checks](https://machinestream.io/docs/push-checks).

### Also in the box

- **Two prompts,** which Claude Code offers as slash commands. `verify-changes` finds the project's checks, runs them with `check_parallel`, and summarises failures with file and line. `what-broke-it` finds out whether an uncommitted change or a commit broke a check, which one, and why.
- **Instructions for the model**, sent when the client connects: use `check` instead of the shell for builds, tests, lints and type checks; run locally when a result says so; never send commands that deploy, publish or need secrets.
- **Tools your account's catalog defines.** If the service defines more tools for your account, they are listed beside these exactly as the service describes them.

## MachineStream MCP or ContextStream MCP?

They use the same account and the same service. Pick by how much you want.

| | **MachineStream MCP** (this repository) | **[ContextStream MCP](https://github.com/contextstream/mcp-server)** |
| --- | --- | --- |
| What it is | Remote checks, and the way back to the last state that passed | The context platform for AI agents. It includes MachineStream |
| Remote builds, tests, lints and type checks | Yes | Yes |
| Checks an agent types go there by themselves | In Claude Code and Codex, when you say so | In Claude Code |
| Names what changed since a check last passed, and goes back to it | Yes | No |
| Checks a commit that nobody checked out, and finds the one that broke a check | Yes | No |
| Finds the right files and recalls saved decisions | No | Yes |
| Tools your agent sees | Nine | The full ContextStream set |
| Account | Your ContextStream account | The same account |
| Install | The two commands at the top of this page | See [its README](https://github.com/contextstream/mcp-server#readme) |
| Choose it when | You want your agent's checks off your machine, and only that | You also want your agent to know your code and the decisions behind it |

You can run both. They share the login and the account setting that turns checks on.

## What leaves your machine

A check starts from a snapshot of your checkout, taken by the same open-source engine the ContextStream MCP uses. See exactly what a check of the current folder would send, without sending it:

```sh
machinestream-mcp doctor --explain-upload
```

**Sent with each check**

- The command as written, the folder inside the repository it runs in, and time limits.
- Who the repository is: its folder name and a SHA-256 digest of its `origin` URL. The URL itself is never sent.
- Your checkout as git sees it on top of its last commit: the commit's tree id, the checkout's tree id, and for each changed, added or deleted path its name, mode and content hash. The contents of changed and added files go with the call.
- With `commit`, and in a search with `bisect`, a commit's files stand in place of your checkout's. Of the checkout go only the files you name in `with`, the generated files of a type check, and in a search the new files that its command names, and the tests that are not committed when the check does not fail without them.
- The checkout's absolute path, so paths in the output name your files.
- A description of the machine: operating system and CPU architecture, the number of CPUs, whether the process runs as root, the time zone's name, and for each tool the command uses the first line of its `--version` (user name, home folder name and host name removed, path-like words left out). No tool is asked in the checkout, where a version manager could start something of it. It is asked in a folder of its own under `~/.contextstream/versions`, which holds the plain versions that the checkout names.
- With a plain TypeScript check (`tsc --noEmit`), the generated files its config includes although git ignores them, for example `.next/types`. Without them it could not give your machine's answer.
- Environment variables the service names for the command's language (for example `RUSTFLAGS`, `NODE_ENV`, `CI`), only when your session sets them. A variable whose name looks like a credential (`KEY`, `TOKEN`, `SECRET`, `PASSWORD`, `AUTH` and the like) is never sent, nor is a value that holds a URL with a login in it.

**Sent only when the service asks**

- Files of the last commit, or of the one the check is about, that the service does not hold yet. On a first check of a repository that can be most of the files git tracks.

**Sent ahead of a check, so that the first one does not wait**

- The same snapshot without a command, for a checkout whose checks ran remotely in the last seven days: when a client starts a session there, and when Claude Code or Codex types a command after a break of more than ten minutes. The machine wakes, takes the checkout over and installs its packages. This happens once at most between two checks, once for a new worktree of such a repository, and costs nothing. In Claude Code it does not happen where no check may go: where a deny or ask rule of yours is about it, or, for the commands it types, in its sandbox. `MACHINESTREAM_PREPARE=off` never does it, nor does `MACHINESTREAM=off`, and `routing off` ends it until the next check that you or your agent send.

**Asked at most once a day, when you or your agent look at the status**

- Which release of this program is the newest, at GitHub. The question holds this program's name and version, and nothing about you. `MACHINESTREAM_UPDATE_CHECK=off` never asks.

**Sent once, when you sign in**

- The API key created for this machine is named after its host name, so you can tell your keys apart in your account.

**Never sent**

- Anything else `.gitignore` leaves out, untracked `node_modules` folders, and Cargo's `target` folder.
- A command with what looks like a secret on it (`STRIPE_SECRET_KEY=sk_live_... npm test`). None of it is sent, and the command is one for your machine.
- A changed or new file that looks like a credential: `.env` files, SSH and other private keys, service-account JSON, `.npmrc`, `.pypirc`, `.netrc` and similar. Those paths are withheld, and the result names them. Paths listed in `.contextignore` or `.contextstream/ignore` are withheld too.
- Your API key. It authenticates to the API only. The stream a check runs on gets a token for that one call, or one that is good for this repository's checks for five minutes.

Files that are already committed are not withheld: if the service asks for the last commit's files, a committed credential goes with them, because it is in your history already.

**Limits and switches**

- Up to 4,000 changed files per check, 64 MiB in all and 16 MiB per file. Over a limit, the check runs on your machine.
- `CONTEXTSTREAM_CHECKOUT_SNAPSHOT=off` never takes a snapshot. `CONTEXTSTREAM_HOSTED_TOOLS=off` keeps every check on this machine. `CONTEXTSTREAM_HOSTED_ENV=off` sends no description of the machine. (These are the engine's own switches, shared with the ContextStream MCP.)
- `"checkout_snapshot": false` in a repository's `.contextstream/config.json` turns snapshots off for everyone who works in it.

**Kept on your machine**

- The full output of each run, in `~/.cache/machinestream/runs` (readable by you only; the newest 50 runs, at most 200 MB).
- The changed and new files of the states that passed, in `~/.cache/machinestream/green`, so that you can go back to them (readable by you only; about 20 states and 200 MB for each checkout, for 30 days). They are never sent, and the files a check withholds are not among them. `MACHINESTREAM_LAST_GREEN=off` keeps none.

- What lets a repeated check skip a question to the API: such a token, and the call as the API described it, in `~/.contextstream/session-grants` (readable by you only, and of no use after some minutes). `CONTEXTSTREAM_SESSION_GRANT=off` keeps none.
- Where your checks ran and how long they took, in `~/.contextstream/check-times.json` and `~/.cache/machinestream/routing.json`: command lines and checkout folders, no output.

More on how checks are kept apart on the service: [machinestream.io/security](https://machinestream.io/security). The public description of what a check sends: [machinestream.io/docs#data](https://machinestream.io/docs#data).

## Pricing

Remote checks are paid with your ContextStream account's Context Credits, by remote command time, rounded up per check. Results served from the cache, checks that never start, checks handed back to your machine, local runs and getting the machine ready cost nothing. The current price is on [machinestream.io/pricing](https://machinestream.io/pricing); `status` shows the price the API publishes for your account and your balance.

Every check result carries a `billing` block with an estimate (`credits_estimated`, `billable_seconds`, `free_reason`). It is computed on the client from the published price. Your account's ledger is the authority.

## When a check is not run remotely

MachineStream is built around one rule: give back the same exit code, the same passes and failures and the same output your machine would. When the service cannot promise that, it does not guess. The result says that it did not run, gives the reason in plain words, and says which command to run locally. That happens when, for example:

- the command is not a shape the service takes, or it would change your source files;
- the project needs a tool version or environment the service cannot match;
- an install would need your credentials or a source other than a package registry;
- the account is out of credits, or the service cannot be reached.

By default the server never runs anything on your machine: your agent runs the command itself, with its usual permissions. If you want the server to do it, set `MACHINESTREAM_LOCAL_FALLBACK=1`; the status line then says the command ran locally and why.

## The command line

The same binary is a CLI for people and CI.

```sh
machinestream-mcp                      # the MCP server on stdin and stdout
machinestream-mcp setup                # connect your clients, sign in, get ready
machinestream-mcp status [--json]      # ready or not, price, balance, your last 7 days, recent runs (exit 0 when ready)
machinestream-mcp run -- cargo test    # run remotely, stream the output, exit with the command's status
machinestream-mcp run --commit REF -- cargo test   # on a commit, a branch or a tag, beside your work
machinestream-mcp bisect cargo test    # find the commit that broke it
machinestream-mcp check 'cargo test'   # as `run`, but never on this machine
machinestream-mcp routing [on|off]     # let Claude Code and Codex send the checks they type by themselves
machinestream-mcp last-green           # the last state that passed, and the files changed since
machinestream-mcp last-green diff      # the changes themselves, as a patch
machinestream-mcp last-green restore   # go back to it (it asks first; undo brings your files back)
machinestream-mcp last-green list      # every state that is kept
machinestream-mcp proof [COMMIT]       # what passed on exactly a commit (--markdown for a pull request, --json, --run)
machinestream-mcp push-checks          # write .machinestream.yml from the checks that pass here
machinestream-mcp doctor [--explain-upload]
machinestream-mcp install <client> [--print] [--global]
machinestream-mcp login                # sign in through the browser
machinestream-mcp logout               # forget the saved login
machinestream-mcp serve --http 127.0.0.1:8808 --root /path/to/checkout
```

`run` falls back to this machine when the command is not run remotely, as the shell would have run it. `--no-local` exits with status 75 instead, and so do `--commit`, since this machine holds other files, and `check`, which is about the folder it is called in and takes no other.

`setup` takes `--yes` (connect every client found, never turn on anything that costs), `--client a,b`, `--enable-remote-checks`, `--more-engines` (turn on the extra languages), `--route-checks` (let Claude Code and Codex send their checks by themselves), `--skip-login` and `--no-browser` for scripts. If the folder uses one of the extra languages, turning remote checks on turns those languages on too.

## Configuration

| Variable | Meaning |
| --- | --- |
| `MACHINESTREAM_API_KEY` | Your account's API key. `CONTEXTSTREAM_API_KEY` works too. Without either, the saved login is used. |
| `MACHINESTREAM_API_URL` | API base URL (default `https://api.contextstream.io`). `CONTEXTSTREAM_API_URL` works too. |
| `MACHINESTREAM` | `off` keeps the checks Claude Code and Codex type on this machine, `on` sends them however quick they were here. In front of one command, or in the environment, where `off` also keeps the machine from getting ready before a check. Your agent can still call `check`. |
| `MACHINESTREAM_ROOT` | The checkout that calls are about when they do not say it, for clients whose model does not know its folder. Same as `--root`. |
| `MACHINESTREAM_LOCAL_FALLBACK` | `1` lets the server run a turned-away command on this machine. Off by default, and always off over HTTP. |
| `MACHINESTREAM_LAST_GREEN` | `off` keeps no states that passed, and leaves out `last_green`, `restore_last_green` and `proof`. |
| `MACHINESTREAM_PREPARE` | `off` never has the machine get ready before a check. |
| `MACHINESTREAM_UPDATE_CHECK` | `off` never asks whether a newer version is out. |
| `MACHINESTREAM_USAGE_LOG` | A file that gets one JSON line per check, for per-use billing (see [docs/marketplaces.md](docs/marketplaces.md)). |
| `MACHINESTREAM_STRUCTURED` | `on` gives every tool result as JSON too (`structuredContent`, with a schema for each tool). For programs: several clients then show their model nothing else. |
| `MACHINESTREAM_LOG` | `debug` writes structured logs to stderr. Nothing but protocol is ever written to stdout. |
| `MACHINESTREAM_CACHE_DIR` | Where saved runs and the states that passed are kept (default `~/.cache/machinestream`). |
| `MACHINESTREAM_SETUP_WAIT_SECONDS` | How long a `setup` tool call waits for the browser approval (default 50). |

The key is never printed. Logs and error messages show a short fingerprint of it instead.

## Hosting it for others

`serve --http` is the same server over Streamable HTTP, for container platforms and cloud agents. Each request carries its account's key in `Authorization: Bearer`, so one process can serve several accounts; the folder a session works in comes from the `--root` allowlist. [docs/marketplaces.md](docs/marketplaces.md) describes the ways to offer it and what each needs.

## FAQ

**Do I need an account?** Yes. MachineStream runs through a ContextStream account, and remote checks are off until you turn them on. `setup` does both steps.

**Which languages and tools?** `status` lists the languages your account can run, as the API reports them. The versions and tools are on [machinestream.io/docs/support](https://machinestream.io/docs/support).

**Why did my check come back "not run remotely"?** The result gives the service's reason word for word. The usual ones are in [When a check is not run remotely](#when-a-check-is-not-run-remotely).

**Will a result differ from my machine?** That is the one thing MachineStream is built not to do. When the service cannot match your machine it hands the check back.

**What if MachineStream is down?** Checks answer "run it locally", and your agent runs them as before. Nothing waits on the service.

**Can this server run commands on my machine?** Not unless you set `MACHINESTREAM_LOCAL_FALLBACK=1`.

**Do Cursor, Gemini and the others send checks by themselves too?** Not yet: Claude Code and Codex do, on macOS and Linux. In the others the agent calls the `check` tool.

**Can it change my files?** A remote check never does. Only `restore_last_green` and `machinestream-mcp last-green restore` do, to go back to a state that passed, and they keep the files that are there first.

**Where do checks run?** On Linux, in an isolated environment of your account's own. A project that needs macOS or Windows to build or test should run those checks locally.

**How do I upgrade or remove it?** Run the install command again to upgrade, or `claude plugin update machinestream@machinestream` for the plugin; `status` says when there is something newer. To remove it, run `machinestream-mcp routing off`, then delete the binary and the `machinestream` entry from your client's MCP file; `machinestream-mcp logout` forgets the saved login. What it kept is in `~/.cache/machinestream`.

## Development

```sh
cargo build
cargo fmt --check && cargo clippy --all-targets -- -D warnings
cargo test          # unit tests, and the server against a fake API and stream on localhost
npm test            # the install scripts and the launcher
```

The parts that decide what a check sends and how its result is read (the snapshot, the stream protocol, the tool catalog, sign-in) are the engine crates of the open-source [`contextstream/mcp-server`](https://github.com/contextstream/mcp-server), pinned by tag. [docs/design.md](docs/design.md) explains the split. See also [CONTRIBUTING.md](CONTRIBUTING.md) and [SECURITY.md](SECURITY.md).

## License

MIT. See [LICENSE](LICENSE).
