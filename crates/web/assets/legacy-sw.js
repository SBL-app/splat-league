// L'ancien site (PWA) a laissé un service worker qui sert encore son accueil depuis le cache, d'où l'envoi vers /home.
// Celui-ci le remplace à la même adresse, vide les caches, se désinscrit et recharge les onglets ouverts.
self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", (event) => {
  event.waitUntil(
    (async () => {
      for (const key of await caches.keys()) await caches.delete(key);
      await self.registration.unregister();
      for (const client of await self.clients.matchAll({ type: "window" })) client.navigate(client.url);
    })(),
  );
});
