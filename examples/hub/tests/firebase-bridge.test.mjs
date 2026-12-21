// The bridge itself, with stand-ins for the browser and the Firebase SDK.
// Run with: node --test examples/hub/tests/*.test.mjs (Node 22.15 or later).
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { beforeEach, test } from "node:test";

// What the stand-ins do, shared with the SDK modules below.
const world = {};
globalThis.__world = world;

const SDK = {
  "firebase-app.js": `export const getApps = () => []; export const initializeApp = () => ({});`,
  "firebase-auth.js": `
    const w = globalThis.__world;
    export const getAuth = () => ({ get currentUser() { return w.user; } });
    export const connectAuthEmulator = () => {};
    export const onAuthStateChanged = (auth, listener) => { w.listener = listener; listener(w.user); };
    export const signOut = async () => { w.log.push("auth signOut"); w.signIn(null); };`,
  "firebase-firestore.js": `
    const w = globalThis.__world;
    export const getFirestore = () => ({});
    export const collection = (db, ...path) => path.join("/");
    export const onSnapshot = (path, next, error) => {
      w.snapshots = { path, next, error };
      return () => {};
    };`,
  "firebase-messaging.js": `
    const w = globalThis.__world;
    export const isSupported = async () => true;
    export const getMessaging = () => ({});
    export const getToken = async () => { w.subscribed = true; return "token-" + ++w.tokens; };
    export const deleteToken = async () => {
      if (!w.online) throw new Error("offline");
      await w.deleteGate;
      // Like the SDK, it removes whatever this browser holds at that moment.
      w.subscribed = false;
      w.log.push("deleteToken");
    };`,
};

registerHooks({
  resolve(specifier, context, next) {
    const sdk = SDK[specifier.split("/").pop()];
    if (specifier.startsWith("https://www.gstatic.com/") && sdk) {
      return { url: `data:text/javascript,${encodeURIComponent(sdk)}`, shortCircuit: true };
    }
    return next(specifier, context);
  },
});

const items = new Map();
const storage = {
  getItem: (k) => items.get(k) ?? null,
  setItem: (k, v) => items.set(k, String(v)),
  removeItem: (k) => items.delete(k),
};
const registration = {
  pushManager: {
    getSubscription: async () =>
      world.subscribed ? { unsubscribe: async () => !(world.subscribed = false) } : null,
  },
};
const define = (name, value) =>
  Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
define("window", { localStorage: storage, sessionStorage: storage });
define("navigator", {
  serviceWorker: {
    register: async () => registration,
    getRegistration: async () => registration,
  },
});
define("Notification", { permission: "granted", requestPermission: async () => "granted" });
define("fetch", async (url, init = {}) => {
  if (url === "/api/v1/config") {
    const config = { firebase_project_id: "demo", vapid_key: "key", firestore_database: "(default)" };
    return { ok: true, json: async () => config };
  }
  if (!world.online) throw new Error("offline");
  world.log.push(`${init.method} ${url} ${init.headers.Authorization}`);
  return { ok: true, status: 204 };
});

beforeEach(() => {
  items.clear();
  Object.assign(world, {
    user: null,
    online: true,
    subscribed: false,
    tokens: 0,
    log: [],
    deleteGate: undefined,
    signIn(uid) {
      world.user = uid ? { uid, getIdToken: async () => `id-${uid}` } : null;
      world.listener?.(world.user);
    },
  });
});

const settle = () => new Promise((r) => setTimeout(r, 30));

let loads = 0;
/** A page load: a new instance of the bridge over the same browser. */
async function load() {
  world.listener = undefined;
  await import(`../public/firebase-bridge.js?load=${++loads}`);
  const bridge = window.__emberFirebase;
  await bridge.init();
  await settle();
  return bridge;
}

async function enabled(uid = "user-a") {
  const bridge = await load();
  world.signIn(uid);
  await settle();
  await bridge.enablePush();
  bridge.pushRegistered("dev-1");
  world.log.length = 0;
  return bridge;
}

test("sign-out deletes while signed in, revokes, then signs out", async () => {
  const bridge = await enabled();
  await bridge.signOut();
  assert.deepEqual(world.log, [
    "DELETE /api/v1/devices/dev-1 Bearer id-user-a",
    "deleteToken",
    "auth signOut",
  ]);
  assert.equal(world.subscribed, false);
});

test("offline sign-out still removes the subscription and signs out", async () => {
  const bridge = await enabled();
  world.online = false;
  await bridge.signOut();
  assert.deepEqual(world.log, ["auth signOut"]);
  assert.equal(world.subscribed, false);
});

test("another account without sign-out revokes", async () => {
  await enabled();
  world.signIn("user-b");
  await settle();
  assert.equal(world.subscribed, false);
});

test("a reload keeps notifications on", async () => {
  await enabled();
  world.listener = undefined;
  await load();
  assert.equal(world.subscribed, true);
  assert.deepEqual(world.log, []);
});

test("a late deleteToken does not remove the next token", async () => {
  const bridge = await enabled();
  let release;
  world.deleteGate = new Promise((r) => (release = r));
  await bridge.signOut();
  world.signIn("user-a");
  const next = bridge.enablePush();
  await settle();
  release();
  await next;
  await settle();
  assert.equal(world.subscribed, true);
});

test("enabling fails while a deleteToken does not end", async () => {
  const bridge = await enabled();
  world.deleteGate = new Promise(() => {});
  await bridge.signOut();
  world.signIn("user-a");
  await assert.rejects(bridge.enablePush(), {
    message: "The last sign-out is still finishing. Reload the page and try again.",
  });
  assert.equal(world.subscribed, false);
});

test("changed documents are passed on, with times as text", async () => {
  const bridge = await load();
  const seen = [];
  bridge.subscribeDocuments("agent_presence", (json) => seen.push(JSON.parse(json)));
  assert.equal(world.snapshots.path, "agent_presence");
  const at = { toDate: () => new Date("2026-05-06T07:08:09.000Z") };
  const change = (type, id, data) => ({ type, doc: { id, data: () => data } });
  world.snapshots.next({
    docChanges: () => [
      change("added", "a1", { last_seen_at: at, state: "idle", slots: 1 }),
      change("modified", "a2", { last_seen_at: at, state: null }),
      change("removed", "a3", {}),
    ],
  });
  assert.deepEqual(seen, [
    [
      ["a1", { last_seen_at: "2026-05-06T07:08:09.000Z", state: "idle", slots: 1 }],
      ["a2", { last_seen_at: "2026-05-06T07:08:09.000Z", state: null }],
    ],
  ]);
  // A refused listener loads nothing again.
  world.snapshots.error({ code: "permission-denied" });
  assert.equal(seen.length, 1);
});

test("an upload names the project of its draft", async () => {
  const sent = [];
  define(
    "XMLHttpRequest",
    class {
      headers = {};
      upload = {};
      open() {}
      setRequestHeader(name, value) {
        this.headers[name] = value;
      }
      send() {
        sent.push(this.headers);
        Object.assign(this, { status: 201, responseText: "{}" });
        this.onload();
      }
    },
  );
  const bridge = await load();
  const file = { type: "text/plain" };
  await bridge.uploadArtifact(file, "a.txt", () => {}, "p-atlas").done;
  await bridge.uploadArtifact(file, "a.txt", () => {}, "").done;
  assert.equal(sent[0]["x-ember-project"], "p-atlas");
  assert.ok(!("x-ember-project" in sent[1]));
});
