// Ember Hub — Browser Firebase Bridge (ES Module)
// Exposes `window.__emberFirebase` for the Rust/WASM Weave workspace island.

import { createPushSession } from "./push-session.js";

const FIREBASE_SDK_VERSION = "13.4.0";
const FIREBASE_CDN = `https://www.gstatic.com/firebasejs/${FIREBASE_SDK_VERSION}`;
const MANUAL_SESSION_KEY = "ember.manual_session.v1";

const state = {
  initialized: false,
  initPromise: null,
  config: null,
  app: null,
  auth: null,
  authMod: null,
  db: null,
  firestoreMod: null,
  messaging: null,
  currentUser: null,
  manualToken: null,
  authListeners: new Set(),
  // Settles when no `deleteToken` is running, also one that was given up on.
  tokenDeletion: Promise.resolve(),
};

const push = createPushSession({
  storage: {
    getItem: (key) => window.localStorage.getItem(key),
    setItem: (key, value) => window.localStorage.setItem(key, value),
    removeItem: (key) => window.localStorage.removeItem(key),
  },
  deleteDevice: deleteDeviceRecord,
  revoke: revokePush,
  permission: () => (typeof Notification === "undefined" ? "denied" : Notification.permission),
});

async function deleteDeviceRecord(id, signal) {
  const headers = {};
  const token = await getIdToken();
  if (token) headers.Authorization = `Bearer ${token}`;
  const appCheck = await getAppCheckToken();
  if (appCheck) headers["x-firebase-appcheck"] = appCheck;
  const resp = await fetch(`/api/v1/devices/${encodeURIComponent(id)}`, {
    method: "DELETE",
    headers,
    signal,
    // Lets the request finish if the page closes.
    keepalive: true,
  });
  if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
}

async function loadMessaging() {
  const messagingMod = await import(`${FIREBASE_CDN}/firebase-messaging.js`);
  if (!(await messagingMod.isSupported())) {
    throw new Error("Firebase Cloud Messaging is not supported in this browser.");
  }
  state.messaging ||= messagingMod.getMessaging(state.app);
  return messagingMod;
}

/** Waits for `work` for at most `ms`. False when it is still running. */
async function endsWithin(work, ms) {
  let timer;
  const late = new Promise((resolve) => (timer = setTimeout(resolve, ms, false)));
  const ended = await Promise.race([work.then(() => true), late]);
  clearTimeout(timer);
  return ended;
}

/** Makes this browser's push token useless. Does nothing without a push subscription. */
async function revokePush() {
  if (!("serviceWorker" in navigator)) return;
  const registration = await navigator.serviceWorker.getRegistration("/");
  const subscription = await registration?.pushManager?.getSubscription();
  if (!subscription) return;

  // At the server of FCM. It needs the network, so it gets a limit of its own.
  const deleted = async () => {
    if (!state.app || !state.config?.vapid_key || Notification.permission !== "granted") return;
    const messagingMod = await loadMessaging();
    // `deleteToken` acts on the registration that `getToken` was given.
    await messagingMod.getToken(state.messaging, {
      vapidKey: state.config.vapid_key,
      serviceWorkerRegistration: registration,
    });
    await messagingMod.deleteToken(state.messaging);
  };
  const deletion = deleted().catch((err) =>
    console.warn("[ember-bridge] deleteToken failed:", err?.message || err),
  );
  state.tokenDeletion = Promise.all([state.tokenDeletion, deletion]);
  await endsWithin(deletion, 2000);
  // Works offline.
  const current = await registration.pushManager.getSubscription();
  if (current && !(await current.unsubscribe())) {
    throw new Error("The push subscription could not be removed.");
  }
}

function toAuthUser(fbUser, isDemo = false) {
  if (!fbUser) return null;
  return {
    uid: fbUser.uid || "",
    email: fbUser.email || "",
    display_name: fbUser.displayName || fbUser.display_name || "",
    is_demo: Boolean(isDemo),
  };
}

function notifyAuthListeners(user) {
  state.currentUser = user;
  // Not awaited: the screen does not wait for the cleanup.
  push.authChanged(user?.uid || null);
  for (const listener of state.authListeners) {
    try {
      listener(user);
    } catch (err) {
      console.warn("[ember-bridge] auth listener error:", err);
    }
  }
}

/** The `sub` claim of a JWT, or "" for a token that has none. */
function tokenSubject(token) {
  try {
    const payload = token.split(".")[1].replace(/-/g, "+").replace(/_/g, "/");
    const sub = JSON.parse(atob(payload)).sub;
    return typeof sub === "string" ? sub : "";
  } catch {
    return "";
  }
}

function restoreManualSession() {
  try {
    const raw = window.sessionStorage?.getItem(MANUAL_SESSION_KEY);
    if (!raw) return;
    const parsed = JSON.parse(raw);
    if (parsed && typeof parsed.token === "string" && parsed.token.length > 0) {
      state.manualToken = parsed.token;
      state.currentUser = {
        uid: parsed.uid || "local-dev",
        email: parsed.email || "local@ember.dev",
        display_name: parsed.display_name || "Local Owner",
        is_demo: true,
        token_sign_in: tokenSubject(parsed.token),
      };
    }
  } catch {
    // Ignore storage errors in private browsing modes.
  }
}

function parseHostPort(hostPort) {
  const cleaned = hostPort.replace(/^https?:\/\//, "").trim();
  const lastColon = cleaned.lastIndexOf(":");
  if (lastColon <= 0) {
    return { host: cleaned || "127.0.0.1", port: 8080 };
  }
  const host = cleaned.slice(0, lastColon);
  const port = Number.parseInt(cleaned.slice(lastColon + 1), 10) || 8080;
  return { host, port };
}

async function fetchClientConfig() {
  try {
    const resp = await fetch("/api/v1/config", {
      headers: { Accept: "application/json" },
    });
    if (!resp.ok) {
      throw new Error(`HTTP ${resp.status}`);
    }
    return await resp.json();
  } catch (err) {
    console.warn("[ember-bridge] failed to fetch /api/v1/config, using offline defaults:", err);
    return {
      firebase_api_key: "",
      firebase_auth_domain: "",
      firebase_project_id: "",
      firebase_storage_bucket: "",
      firebase_messaging_sender_id: "",
      firebase_app_id: "",
      vapid_key: null,
      app_check_site_key: null,
      auth_emulator_url: null,
      firestore_emulator_host: null,
      firestore_database: "(default)",
      allowed_uids: [],
      demo_users: [],
    };
  }
}

async function init() {
  if (state.initialized && state.config) {
    return state.config;
  }
  if (state.initPromise) {
    return state.initPromise;
  }

  state.initPromise = (async () => {
    restoreManualSession();
    const cfg = await fetchClientConfig();
    state.config = cfg;

    const hasFirebaseConfig = Boolean(
      cfg.firebase_project_id || cfg.auth_emulator_url || cfg.firestore_emulator_host
    );

    if (hasFirebaseConfig) {
      try {
        const appMod = await import(`${FIREBASE_CDN}/firebase-app.js`);
        const authMod = await import(`${FIREBASE_CDN}/firebase-auth.js`);
        const firestoreMod = await import(`${FIREBASE_CDN}/firebase-firestore.js`);

        state.authMod = authMod;
        state.firestoreMod = firestoreMod;

        if (window.__weaveFirebase?.app) {
          state.app = window.__weaveFirebase.app;
        } else if (appMod.getApps().length > 0) {
          state.app = appMod.getApp();
        } else {
          state.app = appMod.initializeApp({
            apiKey: cfg.firebase_api_key || "demo-ember-api-key",
            authDomain: cfg.firebase_auth_domain || `${cfg.firebase_project_id || "demo-ember"}.firebaseapp.com`,
            projectId: cfg.firebase_project_id || "demo-ember",
            storageBucket: cfg.firebase_storage_bucket || "",
            messagingSenderId: cfg.firebase_messaging_sender_id || "",
            appId: cfg.firebase_app_id || "1:000000000000:web:ember",
          });
        }

        state.auth = authMod.getAuth(state.app);
        if (cfg.auth_emulator_url) {
          try {
            authMod.connectAuthEmulator(state.auth, cfg.auth_emulator_url, {
              disableWarnings: true,
            });
          } catch {
            // Already connected on HMR/re-init.
          }
        }

        state.db = firestoreMod.getFirestore(state.app, cfg.firestore_database || "(default)");
        if (cfg.firestore_emulator_host) {
          try {
            const { host, port } = parseHostPort(cfg.firestore_emulator_host);
            firestoreMod.connectFirestoreEmulator(state.db, host, port);
          } catch {
            // Already connected.
          }
        }

        authMod.onAuthStateChanged(state.auth, (fbUser) => {
          if (fbUser) {
            state.manualToken = null;
            const isDemo = Boolean(cfg.auth_emulator_url);
            notifyAuthListeners(toAuthUser(fbUser, isDemo));
          } else if (!state.manualToken) {
            notifyAuthListeners(null);
          }
        });
      } catch (err) {
        console.warn("[ember-bridge] Firebase SDK unavailable (offline/in-memory mode):", err);
      }
    }

    state.initialized = true;
    if (state.currentUser) {
      notifyAuthListeners(state.currentUser);
    }
    return cfg;
  })();

  return state.initPromise;
}

async function signInGoogle() {
  await init();
  if (!state.auth || !state.authMod) {
    throw new Error("Firebase Auth is not configured or offline. Use the emulator or manual token fallback.");
  }
  const provider = new state.authMod.GoogleAuthProvider();
  // Without this, signing out and in again may reuse the account that has no access.
  provider.setCustomParameters({ prompt: "select_account" });
  const cred = await state.authMod.signInWithPopup(state.auth, provider);
  const user = toAuthUser(cred.user, false);
  notifyAuthListeners(user);
  return user;
}

async function signInEmulatorDemo(email, password, displayName) {
  await init();
  if (!state.auth || !state.authMod) {
    throw new Error("Firebase Auth Emulator is not reachable. Try the manual token fallback.");
  }

  let cred;
  try {
    cred = await state.authMod.signInWithEmailAndPassword(state.auth, email, password);
  } catch (err) {
    const code = err?.code || "";
    if (
      code === "auth/user-not-found" ||
      code === "auth/invalid-credential" ||
      code === "auth/invalid-login-credentials"
    ) {
      cred = await state.authMod.createUserWithEmailAndPassword(state.auth, email, password);
    } else {
      throw err;
    }
  }

  if (displayName && cred.user && cred.user.displayName !== displayName) {
    try {
      await state.authMod.updateProfile(cred.user, { displayName });
    } catch {
      // Non-fatal in emulator.
    }
  }

  const user = toAuthUser(
    {
      uid: cred.user.uid,
      email: cred.user.email || email,
      displayName: displayName || cred.user.displayName || email,
    },
    true
  );
  notifyAuthListeners(user);
  return user;
}

async function setManualToken(token, displayName) {
  const trimmed = String(token || "").trim();
  if (!trimmed) {
    throw new Error("Token cannot be empty.");
  }
  state.manualToken = trimmed;
  const user = {
    uid: "manual-token-user",
    email: "dev@ember.local",
    display_name: String(displayName || "").trim() || "Local Owner",
    is_demo: true,
    token_sign_in: tokenSubject(trimmed),
  };
  try {
    window.sessionStorage?.setItem(
      MANUAL_SESSION_KEY,
      JSON.stringify({ token: trimmed, ...user })
    );
  } catch {
    // Ignore storage failures.
  }
  notifyAuthListeners(user);
  return user;
}

async function signOut() {
  // While the sign-in still works. It ends within a few seconds, also offline.
  await push.signOut(state.currentUser?.uid || null);
  state.manualToken = null;
  try {
    window.sessionStorage?.removeItem(MANUAL_SESSION_KEY);
  } catch {
    // Ignore.
  }
  if (state.auth && state.authMod) {
    try {
      await state.authMod.signOut(state.auth);
    } catch (err) {
      console.warn("[ember-bridge] Firebase signOut warning:", err);
    }
  }
  notifyAuthListeners(null);
}

async function getIdToken() {
  if (state.auth?.currentUser) {
    try {
      return await state.auth.currentUser.getIdToken();
    } catch (err) {
      console.warn("[ember-bridge] getIdToken failed:", err);
    }
  }
  return state.manualToken || null;
}

async function getAppCheckToken() {
  try {
    if (typeof window.__weaveFirebase?.token === "function") {
      const tok = await window.__weaveFirebase.token();
      return tok || null;
    }
  } catch {
    // App Check is optional.
  }
  return null;
}

// XMLHttpRequest, because `fetch` cannot report upload progress.
function uploadArtifact(file, filenameHeader, onProgress, projectId) {
  const xhr = new XMLHttpRequest();
  let aborted = false;
  const done = (async () => {
    const token = await getIdToken();
    const appCheck = await getAppCheckToken();
    if (aborted) throw new Error("cancelled");
    return new Promise((resolve, reject) => {
      xhr.open("POST", "/api/v1/artifacts");
      xhr.setRequestHeader("Accept", "application/json");
      xhr.setRequestHeader("Content-Type", file.type || "application/octet-stream");
      xhr.setRequestHeader("x-filename", filenameHeader);
      // The project of the thread that the draft belongs to.
      if (projectId) xhr.setRequestHeader("x-ember-project", projectId);
      if (token) xhr.setRequestHeader("Authorization", `Bearer ${token}`);
      if (appCheck) xhr.setRequestHeader("x-firebase-appcheck", appCheck);
      xhr.upload.onprogress = (ev) => {
        if (ev.lengthComputable) onProgress(Math.round((ev.loaded / ev.total) * 100));
      };
      xhr.onload = () => resolve({ status: xhr.status, body: xhr.responseText });
      xhr.onerror = () => reject(new Error("network error"));
      xhr.onabort = () => reject(new Error("cancelled"));
      xhr.send(file);
    });
  })();
  return {
    done,
    abort: () => {
      aborted = true;
      xhr.abort();
    },
  };
}

function onAuthChange(callback) {
  if (typeof callback !== "function") {
    return () => {};
  }
  state.authListeners.add(callback);
  if (state.initialized) {
    try {
      callback(state.currentUser);
    } catch (err) {
      console.warn("[ember-bridge] immediate auth callback error:", err);
    }
  }
  return () => {
    state.authListeners.delete(callback);
  };
}

function subscribeCollection(path, callback) {
  if (!state.db || !state.firestoreMod || typeof callback !== "function") {
    return () => {};
  }
  try {
    const segments = String(path)
      .split("/")
      .map((s) => s.trim())
      .filter(Boolean);
    if (segments.length === 0) {
      return () => {};
    }
    const colRef = state.firestoreMod.collection(state.db, ...segments);
    let initial = true;
    const unsub = state.firestoreMod.onSnapshot(
      colRef,
      () => {
        if (initial) {
          initial = false;
          return;
        }
        try {
          callback();
        } catch (err) {
          console.warn("[ember-bridge] snapshot callback error:", err);
        }
      },
      (err) => {
        // The listener has ended. A reload asks the server, which says if access is gone.
        if (err?.code === "permission-denied") callback();
        // Gracefully ignore permission/offline errors (e.g. local in-memory mode).
        console.debug(`[ember-bridge] snapshot(${path}) inactive:`, err?.message || err);
      }
    );
    return unsub;
  } catch (err) {
    console.debug(`[ember-bridge] subscribeCollection(${path}) skipped:`, err);
    return () => {};
  }
}

/** A field as text: a Firestore time becomes RFC 3339. */
function plainValue(value) {
  return typeof value?.toDate === "function" ? value.toDate().toISOString() : value;
}

/**
 * Passes the added and changed documents of a collection to `callback`, as JSON
 * `[[id, fields], …]`. Nothing is loaded again, also not when access is gone:
 * the other listeners see to that.
 */
function subscribeDocuments(path, callback) {
  if (!state.db || !state.firestoreMod || typeof callback !== "function") {
    return () => {};
  }
  try {
    const colRef = state.firestoreMod.collection(state.db, path);
    return state.firestoreMod.onSnapshot(
      colRef,
      (snapshot) => {
        const changed = snapshot
          .docChanges()
          .filter((change) => change.type !== "removed")
          .map((change) => [
            change.doc.id,
            Object.fromEntries(
              Object.entries(change.doc.data()).map(([key, value]) => [key, plainValue(value)]),
            ),
          ]);
        if (changed.length === 0) return;
        try {
          callback(JSON.stringify(changed));
        } catch (err) {
          console.warn("[ember-bridge] snapshot callback error:", err);
        }
      },
      (err) => console.debug(`[ember-bridge] snapshot(${path}) inactive:`, err?.message || err),
    );
  } catch (err) {
    console.debug(`[ember-bridge] subscribeDocuments(${path}) skipped:`, err);
    return () => {};
  }
}

async function enablePush() {
  await init();
  if (typeof Notification === "undefined" || !("serviceWorker" in navigator)) {
    throw new Error("This browser does not support Web Push notifications.");
  }
  const permission = await Notification.requestPermission();
  if (permission !== "granted") {
    throw new Error("Notification permission was not granted.");
  }

  const registration = await navigator.serviceWorker.register("/firebase-messaging-sw.js");
  if (!state.app || !state.config?.vapid_key) {
    throw new Error("FCM VAPID key or Firebase app is not configured on this server.");
  }

  const messagingMod = await loadMessaging();
  // A cleanup in progress would revoke the new token.
  await push.idle();
  // A `deleteToken` that ends late would remove the new token.
  if (!(await endsWithin(state.tokenDeletion, 5000))) {
    throw new Error("The last sign-out is still finishing. Reload the page and try again.");
  }
  const uid = state.currentUser?.uid;
  if (!uid) throw new Error("Sign in first.");
  const token = await messagingMod.getToken(state.messaging, {
    vapidKey: state.config.vapid_key,
    serviceWorkerRegistration: registration,
  });
  if (!token) {
    throw new Error("Failed to obtain FCM registration token.");
  }
  if (state.currentUser?.uid !== uid) {
    await push.signOut(null);
    throw new Error("The account changed.");
  }
  push.obtained(uid);
  return token;
}

/** Records the server id of this device's registration, for sign-out. */
function pushRegistered(id) {
  push.registered(state.currentUser?.uid, id);
}

window.__emberFirebase = {
  init,
  signInGoogle,
  signInEmulatorDemo,
  setManualToken,
  signOut,
  getIdToken,
  getAppCheckToken,
  onAuthChange,
  subscribeCollection,
  subscribeDocuments,
  enablePush,
  pushRegistered,
  uploadArtifact,
};
