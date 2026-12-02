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

// ───────── смена этапа: единый диалог с вопросами (/ui/transition) ─────────
let trCtx = null;

async function openTransition(ctx) {
  trCtx = ctx;
  const q = new URLSearchParams({ cid: ctx.cid });
  if (ctx.app) q.set('application_id', ctx.app);
  if (ctx.status) q.set('status_id', ctx.status);
  if (ctx.state) q.set('state', ctx.state);
  if (ctx.interview) q.set('interview_id', ctx.interview);
  try {
    const r = await fetch('/ui/transition?' + q);
    if (!r.ok) throw new Error('form');
    document.getElementById('tr-body').innerHTML = await r.text();
    const dlg = document.getElementById('tr-dlg');
    if (!dlg.open) dlg.showModal();
    dlg.querySelector('input[type=datetime-local], select[name=reason_id], textarea')?.focus();
  } catch (_) {
    trRevert();
    toast('Не удалось открыть форму', true);
  }
}

// закрыли диалог без сохранения: вернуть выпадающий список / карточку на место
function trRevert() {
  const c = trCtx;
  trCtx = null;
  if (!c) return;
  if (c.sel) c.sel.value = c.sel.dataset.prev || '';
  else if (c.revert) c.revert();
}

document.addEventListener('DOMContentLoaded', () => {
  document.getElementById('tr-dlg')?.addEventListener('close', trRevert);
});

document.addEventListener('click', (e) => {
  if (e.target.closest('[data-tr-cancel]')) { document.getElementById('tr-dlg')?.close(); return; }
  const b = e.target.closest('[data-tr]');
  if (b) openTransition({ cid: b.dataset.cid, state: b.dataset.state, interview: b.dataset.interview, app: b.dataset.app, reload: true });
});

document.addEventListener('submit', async (e) => {
  const form = e.target.closest('form.tr-form');
  if (!form) return;
  e.preventDefault();
  const err = form.querySelector('.tr-error');
  err.classList.add('hidden');
  const empty = [...form.querySelectorAll('[required]')].find((el) => !el.value);
  if (empty) {
    err.textContent = 'Заполните обязательное поле: ' + (empty.closest('label')?.querySelector('.label')?.textContent.replace('*', '').trim() || '');
    err.classList.remove('hidden');
    empty.focus();
    return;
  }
  const btn = form.querySelector('button:not([type=button])');
  if (btn) btn.disabled = true;
  try {
    const r = await fetch(`/candidates/${form.dataset.cid}/transition`, { method: 'POST', body: new URLSearchParams(new FormData(form)) });
    if (r.status === 422) { err.textContent = await r.text(); err.classList.remove('hidden'); return; }
    if (!r.ok || r.redirected) throw new Error('save');
    const c = trCtx;
    trCtx = null;
    document.getElementById('tr-dlg').close();
    toast('Сохранено');
    if (c && c.sel && !c.reload) { c.sel.dataset.prev = c.sel.value; loadCounters(); } else location.reload();
  } catch (_) {
    err.textContent = 'Не удалось сохранить. Проверьте связь и повторите.';
    err.classList.remove('hidden');
  } finally {
    if (btn) btn.disabled = false;
  }
});

document.addEventListener('change', (e) => {
  if (e.target.id === 'check-all') {
    document.querySelectorAll('.row-check').forEach((c) => (c.checked = e.target.checked));
  }
  if (e.target.matches('.row-check, #check-all')) updateBulk();

  const sel = e.target.closest('select.js-status');
  if (!sel) return;
  openTransition({ cid: sel.dataset.cid, app: sel.dataset.app, status: sel.value, sel, reload: sel.dataset.reload === '1' });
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
  if (evt.from !== to) {
    // перенос в другой этап — всегда через диалог (даты, причины, итоги); отмена вернёт карточку на место
    openTransition({ cid: evt.item.dataset.cid, app: evt.item.dataset.app, status: to.dataset.col, reload: true, revert: () => location.reload() });
    return;
  }
  const ids = [...to.querySelectorAll('[data-app]')].map((el) => el.dataset.app);
  const body = new URLSearchParams({ stage_id: to.dataset.col, ids: ids.join(','), moved: evt.item.dataset.app });
  fetch('/applications/move', { method: 'POST', body })
    .then((r) => { if (!r.ok || r.redirected) throw new Error('save failed'); })
    .catch(() => { toast('Не удалось сохранить порядок', true); });
}

function initKanban() {
  if (typeof Sortable === 'undefined') return;
  document.querySelectorAll('[data-col]').forEach((el) => {
    if (el._sortable) return;
    el._sortable = new Sortable(el, {
      group: { name: 'kanban', put: (to) => to.el.dataset.col !== '' }, sort: !el.closest('[data-nosort]'), animation: 150, ghostClass: 'sortable-ghost', dragClass: 'sortable-drag',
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
  const dlg = e.target.closest('dialog, [data-composer]');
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
    const dlg = btn.closest('dialog, [data-composer]');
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
    if (how === 'max') { url = null; label = btn.dataset.label || 'MAX'; await copyText(text); toast('Текст скопирован — вставьте в чат MAX'); }
    if (how === 'viber') {
      if (!phone) return toast('Нет телефона', true);
      url = `viber://chat?number=%2B${phone}`; label = 'Viber'; await copyText(text); toast('Текст скопирован — вставьте в чат');
    }
    if (how === 'mail') { if (!email) return toast('Нет email', true); url = `mailto:${email}?body=${enc}`; label = 'Почта'; }
    if (how === 'copy') { await copyText(text); toast('Скопировано'); label = btn.dataset.label ? btn.dataset.label + ' (текст скопирован)' : 'Скопировано'; }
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
  // меню на <details> (Данные, ⋯, Фильтры) управляются самим <details>; здесь — только popover'ы с data-pop
  document.querySelectorAll('.pop:not(.hidden)').forEach((p) => { if (p !== except && !p.closest('details')) p.classList.add('hidden'); });
}
// клик вне открытого <details>-меню закрывает его
document.addEventListener('click', (e) => {
  document.querySelectorAll('details[open]').forEach((d) => {
    if (d.querySelector(':scope > .pop') && !d.contains(e.target)) d.removeAttribute('open');
  });
});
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
  ['Календарь', '/interviews', 'calendar-days', 'собеседования встречи напоминания'],
  ['Сообщения', '/inbox', 'message-square', 'чаты переписка мессенджер retynex'],
  ['Очередь звонков', '/calls/queue', 'phone', 'обзвон сценарий звонить'],
  ['Звонки', '/calls', 'smartphone', 'история звонков расшифровка'],
  ['Обзвон и связь', '/outreach', 'trending-up', 'статистика обзвон попытки ответы'],
  ['Сценарии обработки', '/settings/scenarios', 'workflow', 'сценарий обзвон дожим цепочка'],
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
    const map = { c: '/candidates', v: '/vacancies', i: '/interviews', t: '/tasks', d: '/', r: '/analytics', m: '/inbox', q: '/calls/queue' };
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


// ═════════ очередь звонков: результат шага сценария ═════════
document.addEventListener('submit', async (e) => {
  const f = e.target.closest('form.oc-form');
  if (!f) return;
  e.preventDefault();
  const body = new URLSearchParams(new FormData(f));
  if (e.submitter && e.submitter.name) body.set(e.submitter.name, e.submitter.value);
  try {
    const r = await fetch(f.getAttribute('action'), { method: 'POST', body });
    if (r.status === 422) { toast(await r.text(), true); return; }
    if (!r.ok) throw new Error('outcome');
    f.closest('[data-qrow]')?.remove();
    toast('Записано в историю');
    loadCounters();
    if (body.get('outcome') === 'declined' && f.dataset.reject) openTransition({ cid: f.dataset.cid, status: f.dataset.reject, reload: false, revert() {} });
  } catch (_) { toast('Не удалось сохранить результат', true); }
});

// ═════════ мессенджер: прокрутка к последнему сообщению ═════════
function scrollMsgs() { const m = document.getElementById('msgs'); if (m) m.scrollTop = m.scrollHeight; }
document.addEventListener('DOMContentLoaded', scrollMsgs);
let msgsKeep = null;
document.body.addEventListener('htmx:beforeSwap', (e) => {
  const m = e.target;
  if (m.id !== 'msgs') return;
  msgsKeep = { bottom: m.scrollHeight - m.scrollTop - m.clientHeight < 80, top: m.scrollTop, n: m.querySelectorAll('.wa-row').length };
});
document.body.addEventListener('htmx:afterSwap', (e) => {
  if (e.target.id === 'thread') { scrollMsgs(); return; }
  if (e.target.id === 'msgs') {
    if (!msgsKeep || msgsKeep.bottom) scrollMsgs();
    else {
      e.target.scrollTop = msgsKeep.top;
      if (e.target.querySelectorAll('.wa-row').length > msgsKeep.n) {
        const b = document.createElement('button');
        b.type = 'button'; b.className = 'wa-newmsg'; b.dataset.toBottom = '1';
        b.innerHTML = '<svg class="ic ic-sm" aria-hidden="true"><use href="/static/icons.svg#i-chevron-down"></use></svg> Новые сообщения';
        e.target.appendChild(b);
      }
    }
    msgsKeep = null;
  }
});

// select с data-autosubmit отправляет свою форму сразу (без inline-скриптов из-за CSP)
document.addEventListener('change', (e) => { const el = e.target.closest('[data-autosubmit]'); if (el && el.form) el.form.submit(); });

// ═════════ мессенджер: композер как в обычном мессенджере ═════════
// Enter — отправить, Shift+Enter — новая строка. Канал отправки = открытая вкладка (data-mode):
// api — отправка из HireFlow (WhatsApp через Green API); wa_link / tg_link — откроется приложение с текстом; copy — текст копируется.
function autosize(ta) { ta.style.height = 'auto'; ta.style.height = Math.min(ta.scrollHeight, 144) + 'px'; }
document.addEventListener('input', (e) => { if (e.target.matches('[data-compose] textarea')) autosize(e.target); });
document.addEventListener('keydown', (e) => {
  const ta = e.target.closest('[data-compose] textarea');
  if (!ta || e.key !== 'Enter' || e.shiftKey || e.isComposing) return;
  e.preventDefault();
  ta.form.requestSubmit();
});

function logContact(cid, label, text) {
  fetch(`/candidates/${cid}/activities`, { method: 'POST', body: new URLSearchParams({ kind: 'chat', body: `Сообщение (${label}): ${text}` }) }).catch(() => {});
}

document.addEventListener('submit', async (e) => {
  const f = e.target.closest('form[data-compose]');
  if (!f) return;
  e.preventDefault();
  const ta = f.querySelector('textarea');
  const text = ta.value.trim();
  if (!text) { ta.focus(); return; }
  const { cid, mode, phone, tg } = f.dataset;
  const btn = f.querySelector('.wa-send');
  if (mode === 'api') {
    btn.disabled = true;
    try {
      const r = await fetch('/inbox/send', { method: 'POST', body: new URLSearchParams({ cid, text }) });
      if (r.status === 422) { const msg = await r.text(); showSendError(msg); if (!/Введите текст/.test(msg)) { addFailedBubble(text); ta.value = ''; autosize(ta); } return; }
      if (!r.ok) throw new Error('send');
      ta.value = ''; autosize(ta);
      if (window.htmx) {
        htmx.ajax('GET', `/inbox/c/${cid}?ch=whatsapp`, { target: '#thread', swap: 'innerHTML' });
        refreshChatList();
      }
    } catch (_) { showSendError('Не отправлено: нет связи с сервером. Текст сохранён — повторите отправку.'); }
    finally { btn.disabled = false; }
    return;
  }
  await copyText(text);
  if (mode === 'wa_link' && phone) {
    window.open(`https://wa.me/${phone}?text=${encodeURIComponent(text)}`, '_blank', 'noopener');
    logContact(cid, 'WhatsApp', text);
  } else if (mode === 'tg_link') {
    window.open(tg ? `https://t.me/${tg}` : `https://t.me/+${phone}`, '_blank', 'noopener');
    toast('Текст скопирован — вставьте его в чат Telegram');
    logContact(cid, 'Telegram', text);
  } else {
    toast('Текст скопирован — вставьте его в чат');
    logContact(cid, f.dataset.ch || 'чат', text);
  }
  ta.value = ''; autosize(ta);
});

// шаблон → в поле ввода
document.addEventListener('click', async (e) => {
  const b = e.target.closest('[data-tpl]');
  if (!b) return;
  const f = document.querySelector('form[data-compose]');
  if (!f) return;
  b.closest('details')?.removeAttribute('open');
  try {
    const r = await fetch(`/candidates/${f.dataset.cid}/message?tpl=${encodeURIComponent(b.dataset.tpl)}`);
    if (r.ok) { const ta = f.querySelector('textarea'); ta.value = await r.text(); autosize(ta); ta.focus(); }
  } catch (_) { toast('Не удалось подставить шаблон', true); }
});

// панели: список ↔ чат на телефоне, карточка соискателя справа
document.addEventListener('click', (e) => {
  const wa = document.getElementById('wa');
  if (!wa) return;
  if (e.target.closest('[data-open-chat]')) wa.dataset.view = 'chat';
  if (e.target.closest('[data-wa-back]')) wa.dataset.view = 'list';
  if (e.target.closest('[data-wa-card]')) document.getElementById('wa-card')?.classList.toggle('open');
  const cp = e.target.closest('[data-copy-text]');
  if (cp) { copyText(cp.dataset.copyText).then(() => toast('Скопировано')); cp.closest('details')?.removeAttribute('open'); }
});
// выделить открытый чат в списке
document.body.addEventListener('htmx:afterSwap', (e) => {
  if (e.target.id !== 'thread') return;
  const m = location.search.match(/cand=(\d+)/);
  document.querySelectorAll('#chat-list .wa-item').forEach((a) => {
    const on = m && a.getAttribute('href').includes('cand=' + m[1]);
    a.classList.toggle('on', !!on);
    a.setAttribute('aria-current', on ? 'true' : 'false');
  });
  document.querySelector('form[data-compose] textarea')?.focus({ preventScroll: true });
});

// фильтр истории в карточке
document.addEventListener('change', (e) => {
  const r = e.target.closest('[data-hist-filter] input');
  if (!r) return;
  const box = r.closest('section').querySelector('[data-hist]');
  box?.querySelectorAll('[data-k]').forEach((el) => { el.hidden = !!r.value && el.dataset.k !== r.value; });
});

// фильтры соискателей: пустые параметры не тащим в адрес и запрос
document.body.addEventListener('htmx:configRequest', (e) => {
  if (!e.detail.elt.closest || !e.detail.elt.closest('#filters')) return;
  const p = e.detail.parameters;
  if (p instanceof FormData) { [...p.keys()].forEach((k) => { if (p.getAll(k).every((v) => v === '')) p.delete(k); }); }
  else if (p) { Object.keys(p).forEach((k) => { if (p[k] === '' || p[k] == null) delete p[k]; }); }
});

// ═════════ список соискателей: одно состояние фильтров в форме #filters ═════════
function filtersForm() { return document.getElementById('filters'); }
function submitFilters() { const f = filtersForm(); if (f && window.htmx) htmx.trigger(f, 'submit'); }
document.addEventListener('click', (e) => {
  const f = filtersForm();
  if (!f) return;
  // вкладки этапов пишут st в форму — остальные фильтры сохраняются
  const tab = e.target.closest('[data-set-st]');
  if (tab) { e.preventDefault(); f.elements.st.value = tab.dataset.setSt; submitFilters(); return; }
  // чип убирает свой фильтр из полей формы
  const chip = e.target.closest('[data-clear]');
  if (chip) {
    chip.dataset.clear.split(',').forEach((k) => {
      const els = f.querySelectorAll(`[name="${k}"]`);
      els.forEach((el) => {
        if (el.type === 'radio') el.checked = el.value === '';
        else if (el.type === 'checkbox') el.checked = false;
        else el.value = '';
      });
    });
    submitFilters();
    return;
  }
  // «Ещё фильтры» раскрывает панель внутри формы
  const adv = e.target.closest('[data-adv-toggle]');
  if (adv) {
    const p = document.getElementById('adv');
    p.hidden = !p.hidden;
    f.classList.toggle('adv-open', !p.hidden);
    adv.setAttribute('aria-expanded', String(!p.hidden));
    if (!p.hidden) p.querySelector('select, input')?.focus();
  }
});

// Esc закрывает открытые меню, панель фильтров и карточку соискателя в мессенджере
document.addEventListener('keydown', (e) => {
  if (e.key !== 'Escape' || document.querySelector('dialog[open]')) return;
  document.querySelectorAll('details[open]').forEach((d) => d.removeAttribute('open'));
  document.getElementById('wa-card')?.classList.remove('open');
});

function showSendError(msg) {
  const h = document.getElementById('wa-hint');
  if (!h) { toast(msg, true); return; }
  if (!h.dataset.orig) h.dataset.orig = h.innerHTML;
  h.classList.add('err');
  h.textContent = msg;
  if (/Настройк/.test(msg)) { const a = document.createElement('a'); a.href = '/settings/channels'; a.className = 'ml-1 underline'; a.textContent = 'Открыть настройки'; h.append(' ', a); }
  h.setAttribute('role', 'alert');
}
document.addEventListener('input', (e) => {
  if (!e.target.matches('[data-compose] textarea')) return;
  const h = document.getElementById('wa-hint');
  if (h && h.dataset.orig) { h.innerHTML = h.dataset.orig; delete h.dataset.orig; h.classList.remove('err'); h.removeAttribute('role'); }
});
function refreshChatList() {
  const form = document.querySelector('.wa-list form');
  if (!form || !window.htmx) return;
  const qs = new URLSearchParams(new FormData(form));
  const m = location.search.match(/cand=(\d+)/);
  if (m) qs.set('cand', m[1]);
  htmx.ajax('GET', '/inbox/list?' + qs.toString(), { target: '#chat-list', swap: 'innerHTML' });
}
function revealActiveChat() { document.querySelector('#chat-list .wa-item.on')?.scrollIntoView({ block: 'nearest' }); }
document.addEventListener('DOMContentLoaded', revealActiveChat);

// «назад» на телефоне — через историю браузера; системная кнопка «назад» тоже возвращает к списку
function syncWaView() { const wa = document.getElementById('wa'); if (wa) wa.dataset.view = /[?&]cand=/.test(location.search) ? 'chat' : 'list'; }
document.addEventListener('click', (e) => {
  if (!e.target.closest('[data-wa-back]')) return;
  e.stopImmediatePropagation();
  if (sessionStorage.getItem('waFromList') === '1' && history.length > 1) { sessionStorage.removeItem('waFromList'); history.back(); }
  else { history.replaceState(null, '', '/inbox'); syncWaView(); }
}, true);
document.addEventListener('click', (e) => { if (e.target.closest('[data-open-chat]')) { try { sessionStorage.setItem('waFromList', '1'); } catch (_) {} } });
window.addEventListener('popstate', () => setTimeout(syncWaView, 0));
document.body.addEventListener('htmx:historyRestore', syncWaView);

// список чатов: стрелки ↑/↓ двигают фокус, Enter открывает чат
document.addEventListener('keydown', (e) => {
  const it = e.target.closest('#chat-list .wa-item');
  if (!it || (e.key !== 'ArrowDown' && e.key !== 'ArrowUp')) return;
  e.preventDefault();
  const all = [...document.querySelectorAll('#chat-list .wa-item')];
  const i = all.indexOf(it) + (e.key === 'ArrowDown' ? 1 : -1);
  all[Math.max(0, Math.min(all.length - 1, i))]?.focus();
});

document.addEventListener('click', (e) => { if (e.target.closest('[data-to-bottom]')) { e.target.closest('[data-to-bottom]').remove(); scrollMsgs(); } });

// неотправленное сообщение остаётся в ленте с «Повторить»
function addFailedBubble(text) {
  const m = document.getElementById('msgs');
  if (!m) return;
  const row = document.createElement('div');
  row.className = 'wa-row out first failed';
  const b = document.createElement('div'); b.className = 'bubble';
  const t = document.createElement('span'); t.className = 'whitespace-pre-line'; t.textContent = text;
  const meta = document.createElement('span'); meta.className = 'meta';
  meta.innerHTML = 'не отправлено · <button type="button" data-retry>Повторить</button>';
  b.append(t, meta); row.append(b); m.append(row); scrollMsgs();
  row.querySelector('[data-retry]').addEventListener('click', () => {
    const f = document.querySelector('form[data-compose]'); const ta = f?.querySelector('textarea');
    if (!ta) return; ta.value = text; autosize(ta); row.remove(); f.requestSubmit();
  });
}
// «/» в пустом поле открывает шаблоны
document.addEventListener('keydown', (e) => {
  const ta = e.target.closest('[data-compose] textarea');
  if (!ta || e.key !== '/' || ta.value !== '') return;
  e.preventDefault();
  const d = ta.form.querySelector('details'); if (d) { d.open = true; d.querySelector('[data-tpl], a')?.focus(); }
});
