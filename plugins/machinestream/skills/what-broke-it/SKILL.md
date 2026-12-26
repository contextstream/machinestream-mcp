---
name: what-broke-it
description: Find out what broke a check - a change that is not committed, or a commit, and which one. Use it when something that passed before fails now and nobody knows why, or when the user asks what broke it.
---

Find out what broke a check in this repository, with the tools of the machinestream server. Nobody has to check out anything for it, so leave the files, branches and stashes as they are.

On every checkout-related call, pass your current working folder as an absolute path in `cwd`. Verify the checkout in the response.

1. When the user named the check, run it with the `check` tool. Otherwise find this project's checks (its build files and any CI configuration name them), run them in one call with `check_parallel`, and go on with the ones that fail. If it passes, say so and stop. If it comes back as not run remotely, say why and stop.
2. When the result names the files that changed since it last passed, look there first: `last_green` with `diff: true` shows the changes.
3. When there are uncommitted changes, run it once more with `commit: "HEAD"`, and with the test's own file in `with` when that is new or changed. If it passes there, one of the other changes broke it: `git diff HEAD` and `git status` show them.
4. If it fails there too, a commit broke it. Call `bisect` with the command, as narrow as it goes: the one test file rather than the whole suite. Its answer has what the commit it finds changed.
5. Say what broke it: the commit, who made it and when, or the uncommitted change; the lines that matter; why the check fails with them; and the fix you propose. When the check comes out differently on the same files, say that instead of blaming anybody.

Do not change any code until you have said it.
