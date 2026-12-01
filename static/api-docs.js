// Справочник API строится из /api/v1/openapi.json (один источник правды)
(async () => {
  const root = document.getElementById('api-root');
  if (!root) return;
  const esc = (s) => String(s ?? '').replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
  const spec = await (await fetch(root.dataset.spec)).json();
  document.getElementById('api-intro').innerHTML = esc(spec.info.description).replace(/`([^`]+)`/g, '<code class="rounded bg-slate-100 px-1">$1</code>');
  const color = { get: 'bg-emerald-100 text-emerald-700', post: 'bg-sky-100 text-sky-700', patch: 'bg-amber-100 text-amber-700', delete: 'bg-rose-100 text-rose-700' };
  const groups = {};
  for (const [path, ops] of Object.entries(spec.paths))
    for (const [method, op] of Object.entries(ops)) (groups[op.tags[0]] ||= []).push({ path, method, op });

  const curl = (path, method, op) => {
    const url = 'https://ВАШ-САЙТ/api/v1' + path.replace('{id}', 'ID');
    let c = `curl${method === 'get' ? '' : ' -X ' + method.toUpperCase()} -H "Authorization: Bearer $TOKEN"`;
    const b = op.requestBody?.content?.['application/json']?.schema;
    if (b) {
      const ex = {};
      for (const [k, v] of Object.entries(b.properties)) if ((b.required || []).includes(k)) ex[k] = v.type === 'integer' ? 1 : v.type === 'boolean' ? true : v.type === 'array' ? [] : v.type === 'object' ? {} : '...';
      c += ` -H "Content-Type: application/json" \\\n  -d '${JSON.stringify(ex)}'`;
    }
    return c + ` \\\n  ${url}`;
  };

  const render = (filter) => {
    const f = filter.trim().toLowerCase();
    root.innerHTML = '';
    for (const [tag, items] of Object.entries(groups)) {
      const rows = items.filter((x) => !f || (x.method + ' ' + x.path + ' ' + x.op.summary).toLowerCase().includes(f));
      if (!rows.length) continue;
      const sec = document.createElement('section');
      sec.innerHTML = `<h2 class="mb-2 text-sm font-semibold uppercase tracking-wide text-slate-500">${esc(tag)}</h2><div class="space-y-2"></div>`;
      for (const { path, method, op } of rows) {
        const d = document.createElement('details');
        d.className = 'card';
        const params = (op.parameters || []).filter((p) => p.in === 'query');
        const schema = op.requestBody?.content?.['application/json']?.schema;
        d.innerHTML = `<summary class="flex cursor-pointer list-none flex-wrap items-center gap-2 px-4 py-2.5 text-sm">
            <span class="w-14 rounded px-1.5 py-0.5 text-center text-xs font-bold uppercase ${color[method]}">${method}</span>
            <code class="font-mono text-[13px]">/api/v1${esc(path)}</code>
            <span class="text-slate-500">${esc(op.summary)}</span>
            <span class="ml-auto text-xs ${op['x-scope'] === 'write' ? 'text-amber-600' : 'text-slate-400'}">${op['x-scope'] === 'write' ? 'запись' : 'чтение'}</span></summary>
          <div class="space-y-3 border-t border-slate-100 px-4 py-3 text-sm">
            ${op.description ? `<p class="text-slate-600">${esc(op.description)}</p>` : ''}
            ${params.length ? `<div><div class="mb-1 text-xs font-semibold text-slate-500">Параметры запроса</div><table class="w-full text-xs">${params.map((p) => `<tr><td class="w-40 py-0.5 font-mono">${esc(p.name)}</td><td class="w-20 text-slate-400">${esc(p.schema.type)}</td><td class="text-slate-600">${esc(p.description)}</td></tr>`).join('')}</table></div>` : ''}
            ${schema ? `<div><div class="mb-1 text-xs font-semibold text-slate-500">Тело JSON ${schema.required?.length ? '(обязательно: ' + schema.required.map(esc).join(', ') + ')' : ''}</div><table class="w-full text-xs">${Object.entries(schema.properties).map(([k, v]) => `<tr><td class="w-40 py-0.5 font-mono">${esc(k)}</td><td class="w-20 text-slate-400">${esc(v.type)}</td><td class="text-slate-600">${esc(v.description)}</td></tr>`).join('')}</table></div>` : ''}
            <pre class="overflow-x-auto rounded-lg bg-slate-900 p-3 text-xs text-slate-100"><code>${esc(curl(path, method, op))}</code></pre>
          </div>`;
        sec.lastElementChild.appendChild(d);
      }
      root.appendChild(sec);
    }
    if (!root.children.length) root.innerHTML = '<div class="card px-4 py-10 text-center text-sm text-slate-400">Ничего не найдено</div>';
  };
  render('');
  document.getElementById('api-filter').addEventListener('input', (e) => render(e.target.value));

  // события вебхуков
  const ev = document.createElement('section');
  ev.innerHTML = `<h2 class="mb-2 text-sm font-semibold uppercase tracking-wide text-slate-500">События вебхуков</h2>
    <div class="card divide-y divide-slate-100 text-sm">${Object.entries(spec['x-webhook-events']).map(([k, v]) => `<div class="flex gap-3 px-4 py-2"><code class="w-56 font-mono text-[13px]">${esc(k)}</code><span class="text-slate-600">${esc(v)}</span></div>`).join('')}</div>`;
  root.after(ev);
})();
