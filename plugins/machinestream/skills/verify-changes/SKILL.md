---
name: verify-changes
description: Verify the current changes with this project's own checks (lint, types, tests), run remotely all at once. Use it when the user asks to verify or check their changes, or to run all checks.
---

Verify the current changes in this repository with the tools of the machinestream server. When the user named a part of the project, verify only that part.

On every checkout-related call, pass your current working folder as an absolute path in `cwd`. Verify the checkout in the response.

1. Find this project's checks: read the build files (for example Cargo.toml, package.json scripts, pyproject.toml, go.mod, a Makefile) and any CI configuration to learn the lint, type-check and test commands this project really uses.
2. Run them in one call with the `check_parallel` tool (2 to 8 commands; for a single command use `check`). Leave out anything that deploys, publishes, changes files, starts a server or needs secrets.
3. If a command did not run remotely, first resolve any request for the correct working folder. Run it locally only if it is safe, authorized and read-only. Skip anything that would change files, including formatters in write mode such as `cargo fmt`. Report what you skipped and why.
4. Summarise the outcome: which checks passed, and for each failure the file and line, the message, and the fix you propose. When a result names the files that changed since the command last passed, start with those. When a result was truncated, read more with `run_output`.

Do not change any code until you have reported the failures.
