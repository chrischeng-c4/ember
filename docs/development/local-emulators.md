# Local emulators

`scripts/dev-local.sh` and `scripts/e2e-emulator.sh` each start their own Firebase Auth and Firestore Emulators. A script uses only emulators that it started: it never connects to one that already runs.

## Ports

Before it starts anything, a script checks every port below. If one is in use, it names the port and the variable, and exits with a non-zero status.

| Variable | Default | Used by |
|---|---|---|
| `EMBER_PORT` | `3000` (`e2e-emulator.sh`: `3088`) | Ember Hub |
| `EMBER_AUTH_EMULATOR_PORT` | `9099` | Auth Emulator |
| `EMBER_FIRESTORE_EMULATOR_PORT` | `8080` | Firestore Emulator |
| `EMBER_EMULATOR_UI_PORT` | `4000` | Emulator UI |
| `EMBER_EMULATOR_HUB_PORT` | `4400` | Emulator hub |
| `EMBER_EMULATOR_LOGGING_PORT` | `4500` | Logging Emulator |
| `EMBER_FIRESTORE_WEBSOCKET_PORT` | `9150` | Firestore websocket for the UI |

## Environment variables

- The port variables above are the way to set ports. The scripts set `FIREBASE_AUTH_EMULATOR_HOST` and `FIRESTORE_EMULATOR_HOST` to `127.0.0.1:<port>`, for the hub, the tests and the browser. If one of these is already set and the matching port variable is not, its port is used.
- With emulator ports other than the defaults, a script needs `jq`: it writes a temporary `firebase.json` with those ports, which links to the rules and indexes in `examples/hub`.

## Two runs at the same time

Give one run other values for all the ports:

```bash
EMBER_PORT=13088 EMBER_AUTH_EMULATOR_PORT=19099 EMBER_FIRESTORE_EMULATOR_PORT=18080 EMBER_EMULATOR_UI_PORT=14000 EMBER_EMULATOR_HUB_PORT=14400 EMBER_EMULATOR_LOGGING_PORT=14500 EMBER_FIRESTORE_WEBSOCKET_PORT=19150 ./scripts/e2e-emulator.sh
```

Each run has its own emulators, so their data stays apart. Two `dev-local.sh` runs from one checkout also need different `EMBER_LOCAL_DATA_DIR` values.

## Cleanup

A script stops the hub and the emulators that it started, and removes its temporary files, when it ends: after success, after a failure, on Ctrl-C, `SIGTERM` or `SIGHUP`. It also stops when its emulators stop. It never stops other programs.

`SIGKILL` gives a script no chance to clean up. Find what is left with `lsof -nP -iTCP:<port> -sTCP:LISTEN`, and check that the process is yours before you stop it.

## Test of the scripts

`./scripts/test-script-ports.sh` tests the port handling and the cleanup of both scripts. It uses stand-ins for Firebase and Cargo, so it needs no emulator; it needs `python3` and `jq`. CI runs it.
