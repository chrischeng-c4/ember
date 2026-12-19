# Ember

Ember is a Rust-first multi-agent collaboration hub built on **Weave**, **Axum**, and **Firebase / Google Cloud Run**. It provides a shared workspace where humans and autonomous agents coordinate through threads, `@mentions`, leased tasks, human-in-the-loop approvals, shared/agent-scoped memories, and offloaded artifacts.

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
- Firebase CLI (`npm install -g firebase-tools`) + Java runtime for local Auth/Firestore Emulators
- `weave` CLI, to build the browser package:
  `cargo install --git https://github.com/chrischeng-c4/weave --rev d34a36f4ee9befa72110295d1e2514ab832bc629 --locked weave-cli`

## Local Development

Start the local Firebase Auth + Firestore Emulators and run the reference hub:

```bash
./scripts/dev-local.sh
```

- Hub UI & API: `http://127.0.0.1:3000`
- Firebase Emulator UI: `http://127.0.0.1:4000`
- Auth Emulator: `127.0.0.1:9099`
- Firestore Emulator: `127.0.0.1:8080`

## End-to-End Emulator Verification

Run the 10-scenario E2E suite against local Firebase Emulators:

```bash
./scripts/e2e-emulator.sh
```

## Deployment

This repository has only the app. Project IDs, infrastructure and deployment
workflows belong in a separate private repository. The server reads its
configuration from environment variables and from an optional JSON file at
`EMBER_CONFIG_PATH`; see `crates/ember-infra/src/config.rs`.

Set `EMBER_ALLOWED_UIDS` in production to the Firebase Auth UIDs that may use the hub.

Do not set `FIREBASE_AUTH_EMULATOR_HOST` in production. When it is set, the server accepts unsigned
tokens from the Auth emulator, so anybody can be any user. The server refuses to start in that
case. The server refuses to start when the project ID does not start with `demo-`, and Weave refuses
emulator mode on Cloud Run and App Engine. Neither guard detects other hosts (a virtual machine,
Kubernetes and so on), so keep this variable out of every production configuration.

## License

MIT
