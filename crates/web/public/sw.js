// PoPosta service worker: shows a notification when new mail arrives and
// opens the conversation when it is tapped. Pages are not cached: mail
// always comes from the server.
self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', (event) => event.waitUntil(self.clients.claim()));

self.addEventListener('push', (event) => {
  let d = {};
  try {
    d = event.data ? event.data.json() : {};
  } catch (e) {
    d = { body: event.data ? event.data.text() : '' };
  }
  event.waitUntil(
    self.registration.showNotification(d.title || 'PoPosta', {
      body: d.body || '',
      tag: d.tag || undefined,
      renotify: Boolean(d.tag),
      data: { url: d.url || '/' },
      icon: '/icons/icon-192.png',
      badge: '/icons/badge-96.png',
      timestamp: Date.now(),
    })
  );
});

self.addEventListener('notificationclick', (event) => {
  event.notification.close();
  const url = new URL((event.notification.data && event.notification.data.url) || '/', self.location.origin).href;
  event.waitUntil((async () => {
    const windows = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
    for (const w of windows) {
      if (new URL(w.url).origin === self.location.origin) {
        await w.focus();
        if (w.url !== url && 'navigate' in w) {
          try { await w.navigate(url); } catch (e) { /* not controlled yet */ }
        }
        return;
      }
    }
    await self.clients.openWindow(url);
  })());
});

// The push service renewed the subscription: tell PoPosta the new one.
self.addEventListener('pushsubscriptionchange', (event) => {
  event.waitUntil((async () => {
    const settings = await (await fetch('/api/v1/me/notifications', { credentials: 'same-origin' })).json();
    const key = Uint8Array.from(atob(settings.public_key.replace(/-/g, '+').replace(/_/g, '/')), (c) => c.charCodeAt(0));
    const sub = await self.registration.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: key });
    const j = sub.toJSON();
    await fetch('/api/v1/me/push', {
      method: 'POST',
      credentials: 'same-origin',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ endpoint: j.endpoint, p256dh: j.keys.p256dh, auth: j.keys.auth, device: 'Renewed' }),
    });
  })());
});
