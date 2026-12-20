// Run with: node --test examples/hub/tests/*.test.mjs
import assert from "node:assert/strict";
import { test } from "node:test";

import { createPushSession } from "../public/push-session.js";

const hang = () => new Promise(() => {});

function memoryStorage() {
  const items = new Map();
  return {
    getItem: (k) => items.get(k) ?? null,
    setItem: (k, v) => items.set(k, String(v)),
    removeItem: (k) => items.delete(k),
  };
}

function setup({ storage = memoryStorage(), deleteDevice, revoke, permission = "granted" } = {}) {
  const calls = [];
  const session = createPushSession({
    storage,
    deleteDevice: async (id, signal) => {
      calls.push(`delete ${id}`);
      await deleteDevice?.(id, signal);
    },
    revoke: async () => {
      calls.push("revoke");
      await revoke?.();
    },
    permission: () => permission,
    timeoutMs: 20,
  });
  return { session, calls, storage };
}

function registered(options) {
  const ctx = setup(options);
  ctx.session.obtained("user-a");
  ctx.session.registered("user-a", "dev-1");
  return ctx;
}

const failing = async () => {
  throw new Error("offline");
};

test("sign-out deletes the registration, then revokes", async () => {
  const { session, calls } = registered();
  await session.signOut("user-a");
  assert.deepEqual(calls, ["delete dev-1", "revoke"]);
});

test("a failed or hanging delete still revokes and ends", async () => {
  for (const deleteDevice of [failing, hang]) {
    const { session, calls } = registered({ deleteDevice });
    await session.signOut("user-a");
    assert.deepEqual(calls, ["delete dev-1", "revoke"]);
  }
});

test("another account's registration is not deleted, only revoked", async () => {
  const { session, calls } = registered();
  await session.signOut("user-b");
  assert.deepEqual(calls, ["revoke"]);
});

test("sign-out without a known registration still revokes", async () => {
  const { session, calls } = setup();
  await session.signOut("user-a");
  assert.deepEqual(calls, ["revoke"]);
});

test("a failed or hanging revoke is retried on the next open", async () => {
  for (const revoke of [failing, hang]) {
    const first = registered({ deleteDevice: failing, revoke });
    await first.session.signOut("user-a");
    const next = setup({ storage: first.storage });
    await next.session.authChanged("user-a");
    // The delete failed too, and this account can make it again.
    assert.deepEqual(next.calls, ["delete dev-1", "revoke"]);
    next.calls.length = 0;
    await next.session.authChanged("user-a");
    assert.deepEqual(next.calls, []);
  }
});

test("another account or no account revokes", async () => {
  for (const uid of ["user-b", null]) {
    const { session, calls } = registered();
    await session.authChanged(uid);
    assert.deepEqual(calls, ["revoke"]);
  }
});

test("the same account keeps its registration", async () => {
  const { session, calls } = registered();
  await session.authChanged("user-a");
  assert.deepEqual(calls, []);
});

test("a withdrawn permission deletes and revokes", async () => {
  const { session, calls } = registered({ permission: "denied" });
  await session.authChanged("user-a");
  assert.deepEqual(calls, ["delete dev-1", "revoke"]);
});

test("unusable storage does not stop sign-out", async () => {
  const broken = () => {
    throw new Error("denied");
  };
  const storage = { getItem: broken, setItem: broken, removeItem: broken };
  const { session, calls } = registered({ storage });
  await session.signOut("user-a");
  // The page still remembers the id.
  assert.deepEqual(calls, ["delete dev-1", "revoke"]);
});

test("idle waits for a cleanup in progress", async () => {
  let release;
  const { session } = registered({ revoke: () => new Promise((r) => (release = r)) });
  const done = session.authChanged(null);
  let idle = false;
  const waiting = session.idle().then(() => (idle = true));
  await new Promise((r) => setTimeout(r, 1));
  assert.equal(idle, false);
  release();
  await Promise.all([done, waiting]);
  assert.equal(idle, true);
});
