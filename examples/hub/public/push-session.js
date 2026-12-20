// Keeps this device's push registration tied to the signed-in account.
// See docs/design/notifications.md. The effects are passed in, so tests can replace them.

const KEY = "ember.push_device.v1";

export function createPushSession({ storage, deleteDevice, revoke, permission, timeoutMs = 3000 }) {
  let pending = Promise.resolve();

  // The marker is `{uid, id?, stale?}`. Storage can be unusable, then only memory holds it.
  let memory = null;
  function load() {
    try {
      const raw = storage.getItem(KEY);
      return raw ? JSON.parse(raw) : null;
    } catch {
      return memory;
    }
  }
  function save(marker) {
    memory = marker;
    try {
      if (marker) storage.setItem(KEY, JSON.stringify(marker));
      else storage.removeItem(KEY);
    } catch {
      // Kept in memory only.
    }
  }

  /** Runs `effect` for at most `timeoutMs`. False when it failed or took too long. */
  async function bounded(effect) {
    const abort = new AbortController();
    let timer;
    try {
      await Promise.race([
        effect(abort.signal),
        new Promise((_, reject) => {
          timer = setTimeout(() => {
            abort.abort();
            reject(new Error("timeout"));
          }, timeoutMs);
        }),
      ]);
      return true;
    } catch (err) {
      console.warn("[ember-push] cleanup step failed:", err?.message || err);
      return false;
    } finally {
      clearTimeout(timer);
    }
  }

  /** Deletes the registration if it is `uid`'s, then revokes. */
  async function stop(uid) {
    const marker = load();
    // Marked first: the page may close before the steps end.
    if (marker) save({ ...marker, stale: true });
    if (uid && marker?.uid === uid && marker.id) {
      await bounded((signal) => deleteDevice(marker.id, signal));
    }
    const revoked = await bounded(() => revoke());
    if (revoked) save(null);
    else save({ ...(marker || { uid }), stale: true });
  }

  function track(work) {
    pending = Promise.allSettled([pending, work]);
    return work;
  }

  return {
    obtained(uid) {
      const marker = load();
      save(marker?.uid === uid ? { uid, id: marker.id } : { uid });
    },
    registered(uid, id) {
      const marker = load();
      if (marker?.uid === uid && !marker.stale) save({ uid, id });
    },
    signOut(uid) {
      return track(stop(uid));
    },
    /** Called with each auth state, `null` when signed out. */
    authChanged(uid) {
      const marker = load();
      const keep =
        uid && (!marker || (marker.uid === uid && !marker.stale && permission() === "granted"));
      return keep ? Promise.resolve() : track(stop(uid));
    },
    /** Resolves when no cleanup is running. */
    idle() {
      return pending.then(() => {});
    },
  };
}
