// Минимальный сервис-воркер: ускоряет статику и показывает понятную страницу без сети.
// Данные кандидатов НЕ кэшируются (персональные данные не должны оседать на устройстве).
const V = 'hf-static-1';
self.addEventListener('install', (e) => { self.skipWaiting(); });
self.addEventListener('activate', (e) => {
  e.waitUntil(caches.keys().then((ks) => Promise.all(ks.filter((k) => k !== V).map((k) => caches.delete(k)))).then(() => self.clients.claim()));
});
self.addEventListener('fetch', (e) => {
  const r = e.request;
  if (r.method !== 'GET') return;
  const u = new URL(r.url);
  if (u.origin !== location.origin) return;
  if (u.pathname.startsWith('/static/') && /\.(woff2|svg|js|css)$/.test(u.pathname)) {
    e.respondWith(caches.open(V).then(async (c) => {
      const hit = await c.match(r); if (hit) { fetch(r).then((n) => n.ok && c.put(r, n.clone())).catch(() => {}); return hit; }
      const n = await fetch(r); if (n.ok) c.put(r, n.clone()); return n;
    }));
    return;
  }
  if (r.mode === 'navigate') {
    e.respondWith(fetch(r).catch(() => new Response(
      '<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><body style="font-family:system-ui;display:grid;place-items:center;height:100vh;margin:0;background:#0f172a;color:#e2e8f0;text-align:center"><div><h2>Нет связи с сервером</h2><p>Проверьте интернет и обновите страницу.</p></div>',
      { headers: { 'Content-Type': 'text/html; charset=utf-8' }, status: 503 })));
  }
});
