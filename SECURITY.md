# Security policy

## Reporting a vulnerability

Please use GitHub private vulnerability reporting for this repository. Do not open a public issue that holds exploit details, credentials, private paths or anyone's data. If private reporting is not available to you, write to `security@contextstream.io` with the affected version, the impact and a minimal reproduction.

We will acknowledge the report, confirm its scope, coordinate a fix and its disclosure, and credit you if you want that. Please do not test against accounts or data you do not own.

## What this server handles

- **Your API key.** Read from `MACHINESTREAM_API_KEY` (or `CONTEXTSTREAM_API_KEY`), from the saved login, or from a request's `Authorization` header over HTTP. It is sent to the API only. It is never printed or logged: logs and messages carry a 12-character fingerprint (a digest) instead. The stream a check runs on receives a token for that one call, not the key, or one that is good for the checks of one repository for five minutes. The second kind is kept in `~/.contextstream/session-grants`, in a folder only you can read, and never for an account that came over HTTP.
- **The saved login** (`~/.contextstream/credentials.json`) is written with owner-only permissions, through a temporary file, and never through a symlink.
- **Your checkout.** A check sends a snapshot of it. In a checkout whose checks ran remotely in the last week, two more things do, for the machine to be ready before the next check: the start of a session, and any command that Claude Code types after a break of ten minutes, when it sends its checks by itself. A new worktree of such a repository is sent so once, before any check of its own. `MACHINESTREAM_PREPARE=off` or `MACHINESTREAM=off` turns that off. A check of a commit (`commit`, `bisect`) sends that commit's files in place of the checkout's. Of the checkout go along the files that somebody named, with the same ones withheld as ever, and the generated files that a type check reads. Such a command never runs on your machine, and nothing is checked out for it: no file, branch, index or ref of the repository changes. What is sent, what is withheld and the switches that turn it off are in the README under "What leaves your machine"; `machinestream-mcp doctor --explain-upload` shows it for the current folder without sending anything.
- **Saved output.** Each run's output is kept in `~/.cache/machinestream/runs` with owner-only permissions. Over HTTP each account's runs are kept in a folder of their own.
- **States that passed.** The changed and new files of a passing check are kept in `~/.cache/machinestream/green`, in folders only you can read, so that you can go back to them. They are never sent. Files that look like a credential are not kept. Going back writes only inside the checkout, never through a link that leads out of it, and never over a file whose present content was not kept first. None of this exists over HTTP.
- **Checks that Claude Code sends by itself.** Only when you turn it on (`routing on`, or a yes in `setup`), it adds three hooks and the permission `Bash(<path>/machinestream-mcp check *)` to Claude Code's user settings. The permission is as narrow as it can be made: `check` runs its command on the service or not at all, takes no folder but the one it is called in, and has no option that changes either. To describe your machine it asks tools for their version. In a checkout that could start a program of the checkout's own: a version manager starts what a file there names, and some tools read the project before they have said a word. So a tool is only asked when it is known to read nothing of a project, and when the version managers' files in the checkout hold plain versions and nothing else.

  The hook gives no permission of its own, and leaves a line alone that one of your deny or ask rules may mean, or when a settings file with rules cannot be read. It knows the rules in your user settings, in those of the checkout (in a linked worktree also the main one's), in the managed settings files, and in the options `--disallowedTools` and `--settings` of the Claude Code that called it. It does not know rules that only a device management profile holds.

  Claude Code runs all hooks at once, and when several change a command it takes the change of the one that ends last. If another hook of yours changes commands (one that makes `rm` a move to the trash, for example), keep that in mind. When the change can be read from the hook's script, a line with more than checks on it stays as typed, and a check goes without the command standing behind it, so that nothing runs here without that hook's change. `routing on` names the other hooks it finds.

  In a session that skips permission prompts, the line it makes holds your command as well, for the shell to run when the service does not: `if machinestream-mcp check ... 'npm test'; then ...; else npm test; fi`. Claude Code sees both on the line, so its own rules are held against your command there too.

  What the permission does allow, without a question, is what a remote check is: a snapshot of the checkout goes to the service, and one of the commands the service takes runs on it there, with [no external network](https://machinestream.io/security#network) while it runs. `routing off` takes the hooks and the permission out again, and what ran before it is no reason any more to get the machine ready.
- **Secrets on a command line.** A command with what looks like a secret on it (`STRIPE_SECRET_KEY=sk_live_... npm test`, `npm test -- --token=...`) is not sent, by any tool, and the secret is not written to any of this program's files. It is known by the name of its variable or option, or by how such keys begin. That is a guess, so do not count on it alone.
- **Commands.** The server sends commands to the service. It runs a command on your machine only when you set `MACHINESTREAM_LOCAL_FALLBACK=1`, and never over HTTP.

## The HTTP transport

`serve --http` accepts only loopback `Host` names unless told otherwise, refuses folders outside its `--root` allowlist (symlinks resolved), and does not authenticate callers beyond the MachineStream key they bring. Read "Who can reach it" in [docs/marketplaces.md](docs/marketplaces.md) before exposing it.

## Supply chain

The snapshot, stream and sign-in code is the engine of the open-source `contextstream/mcp-server`, pinned by tag in `Cargo.toml` and locked in `Cargo.lock`. `install.sh` and `install.ps1` download the binary for your machine from this repository's GitHub release, keep it only if it matches the release's `SHA256SUMS`, and install it for your user without administrator rights. The npm launcher does the same for its own version.
