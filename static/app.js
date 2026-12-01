// ───────── уведомление (тост) ─────────
function toast(msg, bad) {
  let box = document.getElementById('toasts');
  if (!box) { box = document.createElement('div'); box.id = 'toasts'; document.body.appendChild(box); }
  const el = document.createElement('div');
  el.className = 'toast ' + (bad ? 'err' : 'ok');
  el.setAttribute('role', bad ? 'alert' : 'status');
  el.innerHTML = '<svg class="ic" aria-hidden="true"><use href="/static/icons.svg#i-' + (bad ? 'triangle-alert' : 'circle-check') + '"></use></svg><span></span>';
  el.lastChild.textContent = msg;
  box.appendChild(el);
  setTimeout(() => { el.style.transition = 'opacity .25s'; el.style.opacity = '0'; setTimeout(() => el.remove(), 260); }, bad ? 4200 : 2400);
}

// ───────── диалоги: data-open="id" / data-close ─────────
document.addEventListener('click', (e) => {
  const open = e.target.closest('[data-open]');
  if (open) {
    const dlg = document.getElementById(open.dataset.open);
    if (dlg) { dlg.showModal(); dlg.querySelector('input[type=search],input[type=text]')?.focus(); }
    // закрыть выпадающее <details>
    open.closest('details')?.removeAttribute('open');
  }
  if (e.target.closest('[data-close]')) e.target.closest('dialog')?.close();
  if (e.target.tagName === 'DIALOG') e.target.close(); // клик по подложке

  // выбор соискателя из результатов поиска в диалоге
  const pick = e.target.closest('[data-pick]');
  if (pick) {
    const dlg = pick.closest('dialog');
    dlg.querySelector('input[name=candidate_id]').value = pick.dataset.pick;
    dlg.querySelector('.pick-name').textContent = 'Соискатель: ' + pick.dataset.name;
    dlg.querySelector('.pick-results').innerHTML = '';
  }

  // вкладки карточки
  const tab = e.target.closest('[data-tab]');
  if (tab) showTab(tab.dataset.tab);
});

function showTab(name) {
  document.querySelectorAll('[data-tab]').forEach((b) => {
    const on = b.dataset.tab === name;
    b.classList.toggle('border-brand-600', on);
    b.classList.toggle('text-brand-700', on);
    b.classList.toggle('border-transparent', !on);
    b.classList.toggle('text-slate-500', !on);
  });
  document.querySelectorAll('[data-pane]').forEach((p) => p.classList.toggle('hidden', p.dataset.pane !== name));
  try { history.replaceState(null, '', '?tab=' + name); } catch (_) {}
}
document.addEventListener('DOMContentLoaded', () => {
  const d = document.querySelector('[data-tab-default]');
  if (d) showTab(d.dataset.tabDefault);
});

// ───────── массовые действия в таблице ─────────
function updateBulk() {
  const bar = document.getElementById('bulk-bar');
  if (!bar) return;
  const n = document.querySelectorAll('.row-check:checked').length;
  bar.classList.toggle('hidden', n === 0);
  const cnt = document.getElementById('bulk-count');
  if (cnt) cnt.textContent = n;
}

// ───────── смена статуса ─────────
let pendingReject = null;

async function postStatus(ctx, reason, comment) {
  const body = new URLSearchParams({
    status_id: ctx.status || '', application_id: ctx.app || '', reason_id: reason || '', comment: comment || '',
  });
  const r = await fetch(`/candidates/${ctx.cid}/status`, { method: 'POST', body });
  if (!r.ok || r.redirected) throw new Error('status failed');
}

document.addEventListener('change', async (e) => {
  if (e.target.id === 'check-all') {
    document.querySelectorAll('.row-check').forEach((c) => (c.checked = e.target.checked));
  }
  if (e.target.matches('.row-check, #check-all')) updateBulk();

  const sel = e.target.closest('select.js-status');
  if (!sel) return;
  const opt = sel.selectedOptions[0];
  const ctx = { cid: sel.dataset.cid, app: sel.dataset.app, status: sel.value, sel, reload: sel.dataset.reload === '1' };
  if (opt && opt.dataset.grp === 'reject') {
    pendingReject = ctx;
    document.getElementById('reject-dlg')?.showModal();
    return;
  }
  try {
    await postStatus(ctx);
    sel.dataset.prev = sel.value;
    toast('Статус изменён');
    loadCounters();
    if (ctx.reload) location.reload();
  } catch (_) {
    sel.value = sel.dataset.prev || '';
    toast('Не удалось сохранить статус', true);
  }
});

document.addEventListener('submit', async (e) => {
  if (e.target.id !== 'reject-form') return;
  e.preventDefault();
  const ctx = pendingReject;
  if (!ctx) return;
  const fd = new FormData(e.target);
  try {
    await postStatus(ctx, fd.get('reason_id'), fd.get('comment'));
    document.getElementById('reject-dlg').close();
    e.target.reset();
    pendingReject = null;
    if (ctx.sel && !ctx.reload) { ctx.sel.dataset.prev = ctx.sel.value; toast('Отказ сохранён'); }
    else location.reload();
  } catch (_) {
    toast('Не удалось сохранить', true);
  }
});

document.addEventListener('click', (e) => {
  if (!e.target.closest('[data-reject-cancel]')) return;
  document.getElementById('reject-dlg')?.close();
  const ctx = pendingReject;
  pendingReject = null;
  if (ctx?.sel) ctx.sel.value = ctx.sel.dataset.prev || '';
  else if (ctx) location.reload(); // карточка вернулась на место
});

// ───────── канбан ─────────
function refreshCount(col) {
  const badge = document.querySelector(`[data-count="${col.dataset.col}"]`);
  if (badge) badge.textContent = col.querySelectorAll('[data-app]').length;
}

function onEnd(evt) {
  const to = evt.to;
  refreshCount(evt.from);
  refreshCount(to);
  if (to.dataset.grp === 'reject' && evt.from !== to) {
    pendingReject = { cid: evt.item.dataset.cid, app: evt.item.dataset.app, status: to.dataset.col, reload: true };
    document.getElementById('reject-dlg')?.showModal();
    return;
  }
  const ids = [...to.querySelectorAll('[data-app]')].map((el) => el.dataset.app);
  const body = new URLSearchParams({ stage_id: to.dataset.col, ids: ids.join(','), moved: evt.item.dataset.app });
  fetch('/applications/move', { method: 'POST', body })
    .then((r) => { if (!r.ok || r.redirected) throw new Error('save failed'); toast('Статус изменён'); loadCounters(); })
    .catch(() => { alert('Не удалось сохранить. Страница будет обновлена.'); location.reload(); });
}

function initKanban() {
  if (typeof Sortable === 'undefined') return;
  document.querySelectorAll('[data-col]').forEach((el) => {
    if (el._sortable) return;
    el._sortable = new Sortable(el, {
      group: 'kanban', animation: 150, ghostClass: 'sortable-ghost', dragClass: 'sortable-drag',
      forceFallback: true, fallbackTolerance: 4, fallbackOnBody: true,
      delay: 120, delayOnTouchOnly: true, onEnd,
    });
  });
}
document.addEventListener('DOMContentLoaded', initKanban);
document.body && initKanban();

// ───────── подтверждения и мелочи без inline-скриптов (строгий CSP) ─────────
// data-confirm="Текст" на <form> или <button>: спрашиваем перед отправкой.
document.addEventListener('submit', (e) => {
  const f = e.target;
  const msg = (e.submitter && e.submitter.dataset.confirm) || f.dataset.confirm;
  if (msg && !confirm(msg)) { e.preventDefault(); e.stopImmediatePropagation(); return; }
  const req = f.dataset.require;
  if (req && f.elements[req] && !f.elements[req].value) {
    e.preventDefault(); e.stopImmediatePropagation();
    alert(f.dataset.requireMsg || 'Заполните обязательное поле');
  }
}, true);

// отчёты: смена режима сбрасывает даты и отправляет форму
document.addEventListener('change', (e) => {
  const el = e.target.closest('[data-reset-dates]');
  if (!el) return;
  const f = el.form;
  if (f.elements.from) f.elements.from.value = '';
  if (f.elements.to) f.elements.to.value = '';
  f.submit();
});

// ───────── шаблоны сообщений и быстрая отправка ─────────
document.addEventListener('change', async (e) => {
  if (e.target.id !== 'msg-tpl') return;
  const dlg = e.target.closest('dialog');
  if (!e.target.value) return;
  try {
    const r = await fetch(`/candidates/${dlg.dataset.cid}/message?tpl=${encodeURIComponent(e.target.value)}`);
    if (r.ok) document.getElementById('msg-body').value = await r.text();
  } catch (_) { toast('Не удалось подставить шаблон', true); }
});

async function copyText(t) {
  try { await navigator.clipboard.writeText(t); return true; } catch (_) {
    const ta = document.createElement('textarea'); ta.value = t; document.body.appendChild(ta); ta.select();
    const ok = document.execCommand('copy'); ta.remove(); return ok;
  }
}

document.addEventListener('click', async (e) => {
  const btn = e.target.closest('[data-send]');
  if (btn) {
    const dlg = btn.closest('dialog');
    const text = document.getElementById('msg-body').value.trim();
    const enc = encodeURIComponent(text);
    const { phone, tg, email, cid } = dlg.dataset;
    const how = btn.dataset.send;
    let url = null, label = '';
    if (how === 'wa') { if (!phone) return toast('Нет телефона', true); url = `https://wa.me/${phone}?text=${enc}`; label = 'WhatsApp'; }
    if (how === 'tg') {
      if (!tg && !phone) return toast('Нет Telegram и телефона', true);
      url = tg ? `https://t.me/${tg}` : `https://t.me/+${phone}`; label = 'Telegram'; await copyText(text); toast('Текст скопирован — вставьте в чат');
    }
    if (how === 'viber') {
      if (!phone) return toast('Нет телефона', true);
      url = `viber://chat?number=%2B${phone}`; label = 'Viber'; await copyText(text); toast('Текст скопирован — вставьте в чат');
    }
    if (how === 'mail') { if (!email) return toast('Нет email', true); url = `mailto:${email}?body=${enc}`; label = 'Почта'; }
    if (how === 'copy') { await copyText(text); toast('Скопировано'); label = 'Скопировано'; }
    if (!text) return toast('Введите текст сообщения', true);
    // отметка в истории
    fetch(`/candidates/${cid}/activities`, { method: 'POST', body: new URLSearchParams({ kind: 'chat', body: `Сообщение (${label}): ${text}` }) }).catch(() => {});
    if (url) window.open(url, '_blank', 'noopener');
    return;
  }

  // «Копировать» из поля, абсолютные ссылки
  const cp = e.target.closest('[data-copy-from]');
  if (cp) {
    const el = document.getElementById(cp.dataset.copyFrom);
    if (el && await copyText(el.value)) toast('Скопировано');
  }
});

document.addEventListener('DOMContentLoaded', () => {
  document.querySelectorAll('[data-abs]').forEach((el) => { el.value = location.origin + el.dataset.abs; });
});


// ═════════ оболочка: всплывающие меню, тема, плотность, счётчики ═════════
function closePops(except) {
  document.querySelectorAll('.pop:not(.hidden)').forEach((p) => { if (p !== except) p.classList.add('hidden'); });
}
document.addEventListener('click', (e) => {
  const t = e.target.closest('[data-pop]');
  if (t) {
    const pop = document.getElementById(t.dataset.pop);
    const willOpen = pop.classList.contains('hidden');
    closePops(pop);
    pop.classList.toggle('hidden', !willOpen);
    if (willOpen && window.htmx) htmx.trigger(pop, 'pop-open');
    return;
  }
  if (!e.target.closest('.pop')) closePops();
  else if (e.target.closest('.pop a, .pop [data-theme-toggle], .pop [data-density-toggle], .pop [data-open-help]')) closePops();

  if (e.target.closest('[data-theme-toggle]')) {
    const next = document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark';
    document.documentElement.dataset.theme = next;
    try { localStorage.setItem('hf-theme', next); } catch (_) {}
  }
  if (e.target.closest('[data-density-toggle]')) {
    const on = document.documentElement.dataset.density !== 'compact';
    if (on) document.documentElement.dataset.density = 'compact'; else delete document.documentElement.dataset.density;
    try { localStorage.setItem('hf-compact', on ? '1' : '0'); } catch (_) {}
    toast(on ? 'Компактные таблицы' : 'Обычные таблицы');
  }
  if (e.target.closest('[data-open-more]')) document.getElementById('more-dlg')?.showModal();
  if (e.target.closest('[data-open-help]')) document.getElementById('help-dlg')?.showModal();
  if (e.target.closest('[data-open-cmdk]')) openCmdk();
});

// счётчики в меню и колокольчике
async function loadCounters() {
  try {
    const r = await fetch('/ui/counters', { headers: { Accept: 'application/json' } });
    if (!r.ok) return;
    const c = await r.json();
    document.querySelectorAll('[data-cnt]').forEach((el) => {
      const n = c[el.dataset.cnt] || 0;
      el.textContent = n > 99 ? '99+' : n;
      el.hidden = !n;
    });
  } catch (_) {}
}
document.addEventListener('DOMContentLoaded', () => {
  loadCounters();
  setInterval(() => { if (!document.hidden) loadCounters(); }, 60000);
  if (/Mac|iPhone|iPad/.test(navigator.platform)) document.querySelectorAll('[data-kbd]').forEach((k) => (k.textContent = '⌘ K'));
});
document.body.addEventListener('htmx:afterRequest', (e) => { if (e.detail.requestConfig?.verb !== 'get') loadCounters(); });
document.body.addEventListener('htmx:responseError', () => toast('Не удалось выполнить запрос', true));
document.body.addEventListener('htmx:sendError', () => toast('Нет связи с сервером', true));

// ═════════ командная палитра (Ctrl/⌘+K) ═════════
const CMD_PAGES = [
  ['Картина дня', '/', 'layout-dashboard', 'сегодня главная dashboard'],
  ['Соискатели', '/candidates', 'users', 'кандидаты база люди'],
  ['Новый соискатель', '/candidates/new', 'user-plus', 'добавить создать кандидат'],
  ['Импорт из Excel', '/candidates/import', 'upload', 'загрузить excel csv xlsx'],
  ['Дубли соискателей', '/candidates/duplicates', 'git-merge', 'слияние дубликаты'],
  ['Вакансии', '/vacancies', 'briefcase-business', 'канбан воронка'],
  ['Новая вакансия', '/vacancies/new', 'plus', 'создать вакансию'],
  ['Собеседования', '/interviews', 'calendar-days', 'календарь встречи'],
  ['Напоминания', '/tasks', 'clock', 'задачи'],
  ['Аналитика', '/analytics', 'chart-column', 'отчёты воронка конверсия источники'],
  ['Движение статусов', '/reports', 'table-2', 'отчёт статусы'],
  ['Настройки', '/settings', 'settings', 'воронки статусы причины отказа'],
  ['Интеграции и API', '/settings/integrations', 'webhook', 'токены вебхуки api retynex'],
  ['Шаблоны сообщений', '/settings/templates', 'message-square', 'шаблоны'],
  ['Журнал действий', '/audit', 'scroll-text', 'аудит история лог'],
  ['Команда', '/team', 'user-cog', 'пользователи рекрутёры'],
  ['Профиль и безопасность', '/profile', 'user', 'пароль 2fa двухфакторная'],
];
let cmdItems = [], cmdSel = 0, cmdTimer = null, cmdSeq = 0;
const esc = (t) => String(t ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
function icoHtml(n) { return '<svg class="ic ic-sm" aria-hidden="true"><use href="/static/icons.svg#i-' + n + '"></use></svg>'; }
function renderCmd(groups) {
  const list = document.getElementById('cmd-list');
  cmdItems = []; let html = '';
  groups.forEach((g) => {
    if (!g.items.length) return;
    html += '<div class="cmd-grp">' + esc(g.title) + '</div>';
    g.items.forEach((it) => {
      html += '<a class="cmd-it" role="option" data-i="' + cmdItems.length + '" href="' + esc(it.href) + '">' + icoHtml(it.icon) + '<span class="truncate">' + esc(it.label) + '</span>' + (it.sub ? '<span class="sub">' + esc(it.sub) + '</span>' : '') + '</a>';
      cmdItems.push(it);
    });
  });
  list.innerHTML = html || '<div class="p-6 text-center text-sm text-slate-400">Ничего не найдено</div>';
  cmdSel = 0; markCmd();
}
function markCmd() {
  document.querySelectorAll('#cmd-list .cmd-it').forEach((el, i) => { el.classList.toggle('sel', i === cmdSel); if (i === cmdSel) el.scrollIntoView({ block: 'nearest' }); });
}
function pagesFor(q) {
  const t = q.toLowerCase();
  return CMD_PAGES.filter((p) => !t || (p[0] + ' ' + p[3]).toLowerCase().includes(t)).slice(0, t ? 6 : 8).map((p) => ({ label: p[0], href: p[1], icon: p[2] }));
}
async function runCmd(q) {
  const seq = ++cmdSeq;
  q = q.trim();
  if (q.length < 2) { renderCmd([{ title: 'Быстрые переходы', items: pagesFor(q) }]); return; }
  let found = { candidates: [], vacancies: [] };
  try { const r = await fetch('/ui/search?q=' + encodeURIComponent(q)); if (r.ok) found = await r.json(); } catch (_) {}
  if (seq !== cmdSeq) return;
  renderCmd([
    { title: 'Соискатели', items: found.candidates.map((c) => ({ label: c.name, sub: [c.position, c.phone].filter(Boolean).join(' · '), href: '/candidates/' + c.id, icon: 'user' })) },
    { title: 'Вакансии', items: found.vacancies.map((v) => ({ label: v.title, sub: v.city || '', href: '/vacancies/' + v.id, icon: 'briefcase-business' })) },
    { title: 'Разделы', items: pagesFor(q) },
  ]);
}
function openCmdk() {
  const d = document.getElementById('cmdk'); if (!d) return;
  if (!d.open) d.showModal();
  const i = document.getElementById('cmd-in'); i.value = ''; i.focus(); runCmd('');
}
document.addEventListener('input', (e) => {
  if (e.target.id !== 'cmd-in') return;
  clearTimeout(cmdTimer); const v = e.target.value; cmdTimer = setTimeout(() => runCmd(v), 140);
});
document.addEventListener('mousemove', (e) => {
  const it = e.target.closest('#cmd-list .cmd-it'); if (it && +it.dataset.i !== cmdSel) { cmdSel = +it.dataset.i; markCmd(); }
});
document.addEventListener('keydown', (e) => {
  const d = document.getElementById('cmdk');
  if (d && d.open) {
    if (e.key === 'ArrowDown') { e.preventDefault(); cmdSel = Math.min(cmdSel + 1, cmdItems.length - 1); markCmd(); }
    else if (e.key === 'ArrowUp') { e.preventDefault(); cmdSel = Math.max(cmdSel - 1, 0); markCmd(); }
    else if (e.key === 'Enter') { e.preventDefault(); const it = cmdItems[cmdSel]; if (it) location.href = it.href; }
    return;
  }
  const typing = /INPUT|TEXTAREA|SELECT/.test(document.activeElement?.tagName) || document.activeElement?.isContentEditable;
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') { e.preventDefault(); openCmdk(); return; }
  if (typing || e.ctrlKey || e.metaKey || e.altKey || document.querySelector('dialog[open]')) return;
  if (e.key === '/') { e.preventDefault(); openCmdk(); return; }
  if (e.key === '?') { document.getElementById('help-dlg')?.showModal(); return; }
  if (e.key === 'n') { location.href = '/candidates/new'; return; }
  if (window._g) {
    const map = { c: '/candidates', v: '/vacancies', i: '/interviews', t: '/tasks', d: '/', r: '/analytics' };
    window._g = false; if (map[e.key]) location.href = map[e.key]; return;
  }
  if (e.key === 'g') { window._g = true; setTimeout(() => (window._g = false), 1200); }
});

// сервис-воркер (установка на экран телефона)
if ('serviceWorker' in navigator && location.protocol !== 'file:') {
  window.addEventListener('load', () => navigator.serviceWorker.register('/sw.js').catch(() => {}));
}

// ═════════ рейтинг звёздами (карточка соискателя) ═════════
document.addEventListener('click', async (e) => {
  const b = e.target.closest('[data-rate]');
  if (!b) return;
  const box = b.closest('.rate');
  const n = +b.dataset.rate === +box.dataset.rating ? 0 : +b.dataset.rate; // повторный клик снимает оценку
  try {
    const r = await fetch(`/candidates/${box.dataset.cid}/rating`, { method: 'POST', body: new URLSearchParams({ rating: n }), headers: { 'HX-Request': 'true' } });
    if (!r.ok) throw new Error();
    box.dataset.rating = n;
    box.querySelectorAll('[data-rate]').forEach((x) => { const on = +x.dataset.rate <= n; x.classList.toggle('text-amber-500', on); x.classList.toggle('text-slate-300', !on); });
    toast(n ? 'Оценка: ' + n + ' из 5' : 'Оценка снята');
  } catch (_) { toast('Не удалось сохранить оценку', true); }
});
