# Agent Guide

This file explains how to work in this repo. Read it before you change anything. For setup, see [README.md](README.md). Specs, design notes and the reasons for important decisions go in `docs/`.

## 1. Steps, in order

Finish one step before you start the next one.

1. **GitHub epic and issue.** Each iteration has one epic. Several epics may be in progress at once. Each task is a sub-issue of the epic. The epic states the goal, the scope and the order. The issue states acceptance criteria that a test can check. Look for an existing epic or issue first.
   *Done when* the issue exists and its acceptance criteria are testable.
2. **Docs.** Write or update the spec, the design and the reason for each important decision in `docs/`.
   *Done when* the docs match the issue.
3. **Claude Design.** If the change is visible to users (a screen, layout, style, component or state), update the "Ember Design" canvas first. The repo owner confirms it. Do not put the canvas link in the repo. If nothing visible changes, skip this step and say so in the pull request.
   *Done when* the repo owner has confirmed the design, or the pull request says the step was skipped.
4. **TDD.** Write the tests first, from the acceptance criteria. Run them, and check that they fail because the feature is missing, not because the test is wrong. Commit the tests before the code. Then write the code that makes them pass. Never weaken or delete a test to make it pass. A bug fix starts with a test that shows the bug.
   *Done when* the tests are committed, they failed for the right reason, and the code passes them.
5. **Review.** A person or session that did not write the code reviews the diff, the tests and the results of steps 1 to 4. Fix every problem the review finds.
   *Done when* the review has no open problems.
6. **Merge.** Merge only when the required checks and the review pass, and the repo owner agrees.
   *Done when* the pull request is merged into `main` with all required checks passing.

A change that only touches docs skips step 4, but it still needs step 5.

## 2. Decisions for the repo owner

Agents do not make these decisions. Ask the repo owner first:

- Close issues.
- Create release tags.
- Deploy.
- Change repo settings or rulesets.
- Publish a security advisory.

## 3. Working method

- Do not change `main` directly.
- Each piece of work has its own branch and its own pull request.
- Record progress in comments on the issue: what is done, what is next, and what is blocked.
- Commit in small steps, and push after each commit.
- Do not change `CLAUDE.md`, `.claude/` or other tool settings unless the repo owner asks.

## 4. Checks

`.github/workflows/ci.yml` is the source of truth for the checks. If it differs from the list below, follow the workflow. The commands below match it today. Run them before you push. CI runs the full test suite.

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo check -p ember-domain --target wasm32-unknown-unknown
cargo check -p ember-hub --lib --target wasm32-unknown-unknown --no-default-features --features hydrate --locked
for script in scripts/*.sh; do bash -n "$script"; done
./scripts/test-script-ports.sh
node --test examples/hub/tests/*.test.mjs
```

The Rust version is pinned in `rust-toolchain.toml`.

CI also runs the end-to-end test, against the `(default)` and a named Firestore database, with fixed versions of the Firebase CLI and Java (see the workflow).

The browser check uses the features of `weave build`. If a new Weave revision builds the browser package with other features, change the command in the workflow and here.

To run the end-to-end test on your machine, you need the Firebase CLI (or Node.js with `npx`), Java 25 or later, Cargo (see `rust-toolchain.toml`), `curl`, `jq` and `cmp`:

```bash
./scripts/e2e-emulator.sh
```

## 5. Repo map

- `crates/ember-domain`: domain models, rules, mention parsing and API key hashing. It must also build for `wasm32`.
- `crates/ember-infra`: storage (Firestore and local), artifact storage (GCS), push notifications (FCM), and auth.
- `crates/ember-api`: Axum HTTP API, auth middleware and `/healthz`.
- `crates/ember-ui`: web UI components built with Weave.
- `crates/ember-cli`: the `ember` CLI, which talks to the hub over HTTP.
- `examples/hub`: the reference hub app, with Firebase emulator config and `firestore.rules`.
- `scripts`: `dev-local.sh` runs the hub with the emulators. `e2e-emulator.sh` runs the end-to-end test.

## 6. Public repo rules

This repo is public. Do not write these in code, docs, commits, issues, pull requests or pushed tests:

- Passwords, keys, tokens or other secrets.
- Personal data.
- Project IDs.
- Deployment details. Those belong in the private deployment repo.
- Local paths, such as `/Users/...`.

A security problem that is not fixed yet must stay private. Do not describe it in an issue, a comment, a commit, a pull request or a pushed test. Keep the details in a draft security advisory. Do not push an unfinished fix. Push the test and the fix together when the fix is complete.
