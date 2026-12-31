/* The service worker of a device that turned its notices on (Settings, Notifications). It shows
   each notice and opens its page. It answers no request and keeps nothing, so a page is always the
   server's own. The server sends {title, body, path, tag} (crates/singularr-platform/src/push.rs). */
'use strict';

self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', e => e.waitUntil(self.clients.claim()));

/* A page of this workspace. Any other address opens the start page. */
function pageOf(path) {
  const start = self.registration.scope;
  try {
    const url = new URL(String(path || ''), start);
    if (url.href.startsWith(start)) return url.href;
  } catch { /* not an address */ }
  return start;
}

self.addEventListener('push', e => {
  let n = {};
  try { n = e.data?.json() || {}; } catch { /* a browser shows a notice for every message */ }
  e.waitUntil(self.registration.showNotification(String(n.title || 'Singularr'), {
    body: String(n.body || ''),
    tag: String(n.tag || ''),
    icon: 'brand/icon-192.png',
    badge: 'brand/badge-96.png',
    data: { url: pageOf(n.path) },
  }));
});

/* A window that shows the page already comes to the front. Another one is left as it is: it may
   hold something not saved yet. */
self.addEventListener('notificationclick', e => {
  e.notification.close();
  const url = pageOf(e.notification.data?.url);
  e.waitUntil((async () => {
    const open = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
    const same = open.find(c => c.url === url);
    return same ? same.focus() : self.clients.openWindow(url);
  })());
});
