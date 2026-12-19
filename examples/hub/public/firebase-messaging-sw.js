// Ember Hub — Background Push Notification Service Worker

self.addEventListener("push", (event) => {
  let payload = {};
  try {
    payload = event.data ? event.data.json() : {};
  } catch {
    payload = { notification: { title: "Ember Hub", body: event.data?.text() || "" } };
  }

  const notification = payload.notification || {};
  const data = payload.data || {};
  const title = notification.title || data.title || "Ember Hub";
  const body = notification.body || data.body || "You have a new update.";

  event.waitUntil(
    self.registration.showNotification(title, {
      body,
      icon: "/icon.svg",
      badge: "/icon.svg",
      data: {
        thread_id: data.thread_id || data.thread || "",
        task_id: data.task_id || data.task || "",
      },
    })
  );
});

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  const data = event.notification.data || {};
  const params = new URLSearchParams();
  if (data.thread_id) params.set("thread", data.thread_id);
  if (data.task_id) params.set("task", data.task_id);
  const query = params.toString();
  const targetUrl = query ? `/?${query}` : "/";

  event.waitUntil(
    self.clients
      .matchAll({ type: "window", includeUncontrolled: true })
      .then((clients) => {
        for (const client of clients) {
          if ("focus" in client) {
            client.navigate(targetUrl).catch(() => {});
            return client.focus();
          }
        }
        return self.clients.openWindow(targetUrl);
      })
  );
});
