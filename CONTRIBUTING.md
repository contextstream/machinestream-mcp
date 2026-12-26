# Contributing

Thanks for helping. This project is deliberately small: an MCP server whose job is remote checks, and the way back to the last ones that passed. Changes that keep it that way are the easy ones to accept.

## Before you start

Open an issue before a change to the tool surface (names, arguments, result fields). Agents and marketplaces depend on those staying stable.

Changes to how a checkout is snapshotted, how a run's stream is driven or how sign-in works belong in the engine, [`contextstream/mcp-server`](https://github.com/contextstream/mcp-server). This repository pins that engine and must not fork it.

## Checks

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
npm test
```

`cargo test` starts the built binary against a fake API and a fake stream server on localhost. It needs git and bash, and no network or account.

## Rules for what goes in

- No credentials, account names, private host names or internal paths, in code, tests, docs or commit messages. Tests use generic fixtures.
- Nothing about a command or an address is hard-coded: tool definitions, command patterns and stream addresses come from the API at run time. The exceptions are `src/routing/purpose.rs`, which lists the words that make a check a thing of this machine (it fixes, watches or writes a report), `src/own_programs.rs`, which knows the files in which a version manager finds a program by its path, `src/push_checks.rs`, which tells a check of the project from a question about one test, `src/for_others.rs`, which tells what in a command belongs to a person or a machine, `src/nothing_there.rs`, which knows how tools say that a test or a script does not exist, and `src/how_it_fails.rs`, which knows how a line looks that names a failure. All they can do is keep a command here, a word from being shown to others, or a commit from being blamed.
- Describe the service only as its public documentation at [machinestream.io](https://machinestream.io) does.
- Plain, precise English.
- A tool description says when to use the tool and when not to. A result leads with the answer and says the next step.
- New behaviour comes with a test.
