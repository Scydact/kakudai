// Copied from revit2print (https://github.com/Scydact/revit2print), AGPL-3.0-or-later.
// Cross-origin isolation for static hosts that cannot send headers (GitHub Pages).
// The page registers this service worker; it re-serves every response with
// COOP/COEP headers so SharedArrayBuffer, and with it WebAssembly threads, work.
// Hosts that already send the headers (tools/serve.py) never register it.

self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", (e) => e.waitUntil(self.clients.claim()));

self.addEventListener("fetch", (e) => {
  const r = e.request;
  if (r.cache === "only-if-cached" && r.mode !== "same-origin") return;
  e.respondWith(
    fetch(r).then((res) => {
      if (res.status === 0) return res; // opaque responses cannot be changed
      const h = new Headers(res.headers);
      h.set("Cross-Origin-Embedder-Policy", "require-corp");
      h.set("Cross-Origin-Opener-Policy", "same-origin");
      h.set("Cross-Origin-Resource-Policy", "cross-origin");
      return new Response(res.body, { status: res.status, statusText: res.statusText, headers: h });
    })
  );
});
