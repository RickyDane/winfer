<!-- Written by WinferOS's setup.sh; changes are lost when it runs again. -->
# This machine runs WinferOS

A headless Debian 13 for coding agents. A project's own instructions and the user's come before these.

- Commands here take milliseconds, each round trip to you takes seconds. Put searches, reads and edits
  that don't depend on each other into one command, and read whole files instead of slices.
- In JavaScript and TypeScript packages, `winfer-check` replaces running the test, type check, lint and
  format commands one by one. It runs the project's own tools at the same time and prints only failures,
  so its result counts as theirs: one passing run is enough, don't repeat the tools after it.
  - `winfer-check --fix` after an edit, in the same command as the edit: formats and lints the changed
    files, type checks, runs the tests related to the change. `--since <ref>` includes commits.
  - `winfer-check --all` for the whole package: when CI is red, or the task asks for all tests.
- Installed: `rg`, `fd`, `jq`, `git`, `node`, `npm`, `pnpm` and `yarn` (the version the project asks
  for), `python3`, `zip`, `patch`, `xxd`. There are no compilers, and no display.
