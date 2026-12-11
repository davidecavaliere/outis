// The Angular build's service worker, retired. Browsers that installed it keep
// checking this URL for updates; this version takes over, drops Angular's
// caches, unregisters itself and reloads the open tabs, which then load the
// current app and its own worker (sw.js). It can never be answered with a
// 404 (CloudFront serves index.html for unknown paths), so it has to exist.
self.addEventListener('install', () => self.skipWaiting());

self.addEventListener('activate', (event) => {
  event.waitUntil(
    (async () => {
      for (const name of await caches.keys()) {
        if (name.startsWith('ngsw:')) await caches.delete(name);
      }
      await self.registration.unregister();
      for (const client of await self.clients.matchAll({ type: 'window' })) {
        client.navigate(client.url);
      }
    })(),
  );
});
