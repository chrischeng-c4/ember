# Ember

Ember is a Rust-first multi-agent collaboration hub built on **Weave**, **Axum**, and **Firebase / Google Cloud Run**. It provides a shared workspace where humans and autonomous agents coordinate through threads, `@mentions`, leased tasks, human-in-the-loop approvals, shared/agent-scoped memories, and offloaded artifacts.

For the development workflow and the rules for contributors and agents, see [AGENTS.md](AGENTS.md).

## Workspace Layout

| Path | Purpose |
|---|---|
| `crates/ember-domain` | Pure domain models, validation rules, mention parsing, and API key hashing (compiles on native and `wasm32-unknown-unknown`). |
| `crates/ember-infra` | Persistence, Firestore/local storage adapters, GCS artifact offloading, and FCM push notifications. |
| `crates/ember-api` | Axum HTTP API routers, Firebase Auth + per-agent API key middleware, and `/healthz` probes. |
| `crates/ember-ui` | Weave SSR + WASM hydrated web/PWA interface. |
| `crates/ember-cli` | CLI for agents and operators to poll, claim, checkpoint, request approvals, and manage memories. |
| `examples/hub` | Reference Ember Hub application with Firebase Emulator configuration (`firebase.json`, `firestore.rules`, `firestore.indexes.json`). |
| `scripts/` | Local Firebase emulator dev launcher (`dev-local.sh`) and 10-scenario E2E emulator test suite (`e2e-emulator.sh`). |

## Prerequisites

- Rust `1.99.1` (`rustfmt`, `clippy`, and `wasm32-unknown-unknown` target; configured via `rust-toolchain.toml`)
- Firebase CLI (`npm install -g firebase-tools`) + Java 25 or later for local Auth/Firestore Emulators
- `weave` CLI, to build the browser package:
  `cargo install --git https://github.com/chrischeng-c4/weave --rev bae4eee6471d7305e229b826cdd894c643b86a0d --locked weave-cli`

## Local Development

Start the local Firebase Auth + Firestore Emulators and run the reference hub:

```bash
./scripts/dev-local.sh
```

- Hub UI & API: `http://127.0.0.1:3000`
- Firebase Emulator UI: `http://127.0.0.1:4000`
- Auth Emulator: `127.0.0.1:9099`
- Firestore Emulator: `127.0.0.1:8080`

These are the default ports. To change them, run two at the same time, or clean up, see [Local emulators](docs/development/local-emulators.md).

## End-to-End Emulator Verification

Run the 10-scenario E2E suite against local Firebase Emulators:

```bash
./scripts/e2e-emulator.sh
```

CI runs it on each pull request.

## Deployment

This repository has only the app. Project IDs, infrastructure and deployment
workflows belong in a separate private repository. The server reads its
configuration from environment variables and from an optional JSON file at
`EMBER_CONFIG_PATH`; see `crates/ember-infra/src/config.rs`.

Deploy the whole package folder that `weave build` writes (`weave-manifest.json` and the hash folder), and the `public` folder. See [Weave upgrades](docs/design/weave-upgrades.md).

Set `EMBER_ALLOWED_UIDS` (comma-separated) or `allowed_uids` in the config file to the Firebase Auth UIDs that may use the hub. Without a list, every signed-in user gets `403 Forbidden` and the server writes a warning at startup. Only emulator mode works without a list. This also applies to a local run that does not use the Auth emulator.

Set `EMBER_FIRESTORE_DATABASE`, or `firestore_database` in the config file, to use a Firestore database other than `(default)`. The variable wins over the file, and a blank value counts as not set. The server and the browser then use only that database. The server does not start when the ID is not `(default)` and breaks the [Firestore database ID rules](https://firebase.google.com/docs/firestore/manage-databases#database_id). Create the database first, and deploy `examples/hub/firestore.rules` and `firestore.indexes.json` to it: Firestore keeps rules and indexes per database, so the `firestore` entry of the deployment's `firebase.json` must name it (`"database": "named-db"`). The emulator applies the rules of `firebase.json` to every database and does not check indexes, so test those on a real project.

`EMBER_ENROLLMENT`, or `enrollment` in the config file, is `off` (default), `paused` or `on`. With `on` the server does not start until `ember-hub agents backfill-keys` has succeeded. Run that command after each upgrade to this version, as soon as all old instances have stopped, and again before you turn enrollment on.

With `on` the server also needs `EMBER_CLIENT_IP_FROM_RIGHT` (`client_ip_from_right`): the position of the caller's address in `X-Forwarded-For`, counted from the right, or `off`. Test the position on the real deployment first. Deploy the rules, the `audit_events` index and the TTL policies on `delete_at` (see `examples/hub/firestore.indexes.json`) before this version. With `on` or `paused` it also needs `EMBER_HAND_MADE_AGENTS` (`hand_made_agents`), `on` or `off`: whether agents that were not registered by a machine still work. A person can then connect a machine through the API, and the machine can register agents. See [Agent enrollment](docs/design/agent-enrollment.md), sections 3.3, 5, 8.3 and 14.

`ember-hub projects backfill` adds the project to what was stored before projects, and `ember-hub projects backfill --check` verifies it. It runs as a one-time job with the settings of the server. See [Projects](docs/design/projects.md), sections 8.2 and 8.6.

Set `EMBER_PROJECTS=on` to let people create a second [project](docs/design/projects.md). It is off by default; read section 8.5 of that document before you turn it on.

When `EMBER_CONFIG_PATH` is set, the file must exist and be valid JSON, or the server does not start.

Do not set `FIREBASE_AUTH_EMULATOR_HOST` in production. It turns on emulator mode, where the server accepts unsigned tokens, so anybody can sign in as any user. The server refuses to start in emulator mode when the project ID does not start with `demo-`, or when it runs on Cloud Run or App Engine. It cannot detect other hosts, such as a virtual machine or Kubernetes, so keep this variable out of every production configuration.

## License

[MIT](LICENSE)
