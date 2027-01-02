/* What a library's life needs beside its settings: archiving it with everything that follows said
   first, bringing an archived one back, and the order of the sidebar. */
(() => {
  'use strict';
  const { html, $, $$, icon, fmt } = MQ;
  const UNITS = { movie: 'movie', show: 'show', music: 'album', homevideo: 'recording', video: 'video' };
  const units = (kind, n) => MQ.plural(n, UNITS[kind] || 'title');
  const route = id => '/libraries/' + encodeURIComponent(id);
  const fresh = path => MQ.send('GET', path, undefined, AbortSignal.timeout(15000), { cache: 'no-store' });
  const media = kind => kind === 'movie' || kind === 'show';
  const cancel = html`<button type="button" class="mq-btn" data-close>Cancel</button><span class="mq-spacer"></span>`;

  /** Each thing archiving does, as a line: what stops first, what stays last. */
  function effects(e, name) {
    const stay = e.titles - e.leaving;
    const names = (e.beside || []).map(name);
    const other = names.length ? new Intl.ListFormat('en').format(names) : 'another library or service', has = names.length > 1 ? 'have' : 'has';
    const lines = [];
    if (media(e.kind)) {
      if (e.leaving) lines.push(['minus', html`<b>${units(e.kind, e.leaving)}</b> ${e.leaving === 1 ? 'leaves' : 'leave'} Singularr, and it stops following ${e.leaving === 1 ? 'it' : 'them'}.`]);
      if (e.leaving && stay) lines.push(['check', html`<b>${units(e.kind, stay)}</b> ${stay === 1 ? 'stays' : 'stay'} listed, because ${other} ${has} ${stay === 1 ? 'it' : 'them'} too.`]);
      if (!e.leaving && stay) lines.push(['minus', html`Singularr stops following <b>${units(e.kind, stay)}</b>. ${stay === 1 ? 'It stays' : 'They stay'} listed, because ${other} ${has} ${stay === 1 ? 'it' : 'them'} too.`]);
      if (e.own) lines.push(['minus', e.titles ? 'Searching, better files, new subtitles and imports stop for this library.' : 'Singularr no longer searches or imports for this library.']);
      if (e.underWay) lines.push(['clock', html`<b>${MQ.plural(e.underWay, 'download')}</b> under way ${e.underWay === 1 ? 'finishes' : 'finish'} in the download client and ${e.underWay === 1 ? 'waits' : 'wait'} there. Singularr imports nothing until the library is back.`]);
      lines.push(['check', 'The files on disk, their folders and your media server stay as they are.']);
    } else {
      lines.push(['minus', e.titles ? html`<b>${units(e.kind, e.titles)}</b> ${e.titles === 1 ? 'is' : 'are'} no longer shown.` : 'The library is no longer shown.']);
      lines.push(['check', e.kind === 'music' ? 'The files and their folders stay as they are.' : 'The files, their folders and your notes stay as they are.']);
    }
    lines.push(['check', media(e.kind) ? 'You can bring it back here at any time, with its titles, tags and history.' : 'You can bring it back here at any time.']);
    return html`<ul class="ls-effects">${lines.map(([mark, text]) => html`<li data-mark="${mark}">${icon(mark, 'mq-icon--sm')}<span>${text}</span></li>`)}</ul>`;
  }

  async function archive(l, name = id => id) {
    const r = await fresh(route(l.id) + '/archive');
    if (!r.ok) { MQ.toast(r.status === 409 ? 'This library is archived already. Reload the page.' : 'Singularr could not say what archiving this library does. Try again.', 'bad'); return; }
    const e = r.data;
    const same = s => s.trim().replace(/\s+/g, ' ').toLowerCase();
    const dialog = MQ.dialog({
      title: `Archive ${e.name}?`,
      body: html`<form id="ls-archive" class="mq-stack">${effects(e, name)}
        ${e.own && e.titles ? html`<label class="mq-field"><span>Type <b>${e.name}</b> to archive it</span><input class="mq-input" name="typed" autocomplete="off" spellcheck="false"></label>` : ''}
        <div role="alert"></div></form>`,
      foot: html`${cancel}<button type="submit" form="ls-archive" class="mq-btn mq-btn--primary" data-confirm-archive>Archive library</button>`,
    });
    const form = $('#ls-archive', dialog.el);
    const confirm = $('[data-confirm-archive]', dialog.el);
    const typed = form.elements.typed;
    const ready = () => !typed || same(typed.value) === same(e.name);
    confirm.disabled = !ready();
    typed?.addEventListener('input', () => { confirm.disabled = !ready(); });
    typed?.focus();
    form.addEventListener('submit', async event => {
      event.preventDefault();
      if (!ready() || confirm.disabled) return;
      confirm.disabled = true;
      const result = await MQ.send('DELETE', route(l.id) + '?revision=' + e.revision);
      if (!dialog.el.isConnected) return;
      if (result.ok) { MQ.hash.set({ open: null, library: null, archived: l.id }); location.reload(); return; }
      $('[role="alert"]', form).textContent = result.data?.detail || 'Singularr could not archive the library. Nothing changed.';
      confirm.disabled = result.status === 409;
    });
  }

  /** The archived libraries, closed until asked for; open after one was archived just now. */
  function list(slot, archived, { profiles, profileName, kinds }) {
    if (!archived?.length) return;
    const just = MQ.hash.get('archived');
    slot.innerHTML = String(html`<details class="ls-archived"${MQ.raw(just ? ' open' : '')}>
      <summary>${icon('right', 'mq-icon--sm')}<b>Archived libraries</b><span class="mq-count">${archived.length}</span></summary>
      <ul>${archived.map(a => html`<li data-archived-library="${a.id}"${MQ.raw(a.id === just ? ' data-just' : '')}>
        <span class="st-kind">${icon(a.kind)}</span>
        <span class="mq-cell-two"><b>${a.name}</b><small>${a.titles ? `${units(a.kind, a.titles)} set aside` : kinds[a.kind] || a.kind}${a.profile && media(a.kind) ? html` · Quality profile ${profileName(a.profile)}` : ''}</small><small role="alert" class="tone-bad"></small></span>
        <button type="button" class="mq-btn mq-btn--sm" data-bring-back>Bring back</button></li>`)}</ul></details>`);
    if (just) {
      MQ.hash.set({ archived: null });
      $('[data-just]', slot)?.scrollIntoView({ block: 'nearest' });
      $('[data-just] [data-bring-back]', slot)?.focus({ preventScroll: true });
    }
    slot.addEventListener('click', e => {
      const button = e.target.closest('[data-bring-back]');
      if (!button) return;
      const row = button.closest('[data-archived-library]');
      const a = archived.find(x => x.id === row.dataset.archivedLibrary);
      const fits = profiles(a.kind);
      const send = async (profile, refuse) => {
        const r = await MQ.send('POST', route(a.id) + '/restore', { revision: a.revision, ...(profile ? { profile } : {}) });
        if (r.ok) {
          const detail = media(a.kind);
          MQ.hash.set(detail && MQ.folderRoutes() ? { library: a.id, open: null } : { open: a.id });
          location.reload();
          return;
        }
        refuse(r.data?.detail || (r.status ? 'Singularr could not bring it back. Nothing changed.' : 'The answer did not arrive. Reload the page to see whether it is back.'));
      };
      if (a.profile && media(a.kind) && !fits.some(p => p.id === a.profile)) { choose(a, fits, send); return; }
      button.disabled = true;
      button.textContent = 'Bringing it back…';
      send(null, why => {
        if (!row.isConnected) return;
        $('[role="alert"]', row).textContent = why;
        button.disabled = false;
        button.textContent = 'Bring back';
      });
    });
  }

  /** Its quality profile is gone: it needs another before it can come back. */
  function choose(a, fits, send) {
    const dialog = MQ.dialog({
      title: `Bring back ${a.name}`,
      body: html`<form id="ls-back" class="mq-stack"><p>The quality profile it used is gone. Choose the one it uses from now on.</p>
        ${fits.length ? html`<label class="mq-field"><span>Quality profile</span><select class="mq-select" name="profile">${fits.map(p => html`<option value="${p.id}">${p.label}</option>`)}</select></label>`
          : html`<p>There is no profile for ${a.kind === 'movie' ? 'movies' : 'shows'} yet. <a class="mq-link" href="${MQ.to('rules', null, { tab: 'profiles' })}">Add a quality profile</a></p>`}
        <div role="alert"></div></form>`,
      foot: html`${cancel}<button type="submit" form="ls-back" class="mq-btn mq-btn--primary"${MQ.raw(fits.length ? '' : ' disabled')}>Bring back</button>`,
    });
    const form = $('#ls-back', dialog.el);
    const button = $('[type="submit"]', dialog.el);
    form.addEventListener('submit', event => {
      event.preventDefault();
      if (button.disabled) return;
      button.disabled = true;
      send(form.elements.profile.value, why => {
        if (!dialog.el.isConnected) return;
        $('[role="alert"]', form).textContent = why;
        button.disabled = false;
      });
    });
  }

  /** The sidebar's libraries: which show, and in what order, for every browser. */
  function arrange(libs, labels) {
    const rows = libs.map(l => ({ id: l.id, kind: l.kind, name: labels.get(l.id)?.label || l.name, hidden: !!l.sidebarHidden }));
    const was = JSON.stringify(rows);
    const dialog = MQ.dialog({
      title: 'Arrange sidebar',
      body: html`<p class="ls-hint">The order and what shows are the same in every browser. A hidden library keeps working.</p>
        <ol class="ls-order"></ol><div role="alert"></div>`,
      foot: html`${cancel}<button type="button" class="mq-btn mq-btn--primary" data-save-sidebar disabled>Save</button>`,
    });
    const box = $('.ls-order', dialog.el);
    const save = $('[data-save-sidebar]', dialog.el);
    const draw = () => {
      box.innerHTML = String(html`${rows.map((l, i) => html`<li data-entry="${l.id}"${MQ.raw(l.hidden ? ' data-hidden' : '')}>
        <span class="st-kind">${icon(l.kind)}</span><b>${l.name}</b>
        <label><input type="checkbox" class="mq-switch" role="switch" aria-label="Show ${l.name} in the sidebar"${MQ.raw(l.hidden ? '' : ' checked')}><span>${l.hidden ? 'Hidden' : 'Shown'}</span></label>
        <button type="button" class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-step="-1" aria-label="Move ${l.name} up"${MQ.raw(i ? '' : ' disabled')}>${icon('up', 'mq-icon--sm')}</button>
        <button type="button" class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-step="1" aria-label="Move ${l.name} down"${MQ.raw(i < rows.length - 1 ? '' : ' disabled')}>${icon('down', 'mq-icon--sm')}</button></li>`)}`);
      save.disabled = JSON.stringify(rows) === was;
    };
    draw();
    box.addEventListener('change', e => {
      const id = e.target.closest('[data-entry]').dataset.entry;
      rows.find(r => r.id === id).hidden = !e.target.checked;
      draw();
      $(`[data-entry="${CSS.escape(id)}"] input`, box).focus();
    });
    box.addEventListener('click', e => {
      const button = e.target.closest('[data-step]');
      if (!button) return;
      const id = button.closest('[data-entry]').dataset.entry;
      const from = rows.findIndex(r => r.id === id);
      const before = new Map($$('[data-entry]', box).map(li => [li.dataset.entry, li.getBoundingClientRect().top]));
      rows.splice(from + Number(button.dataset.step), 0, rows.splice(from, 1)[0]);
      draw();
      /* Each row slides from where it was, so the eye can follow the one that moved. */
      if (!matchMedia('(prefers-reduced-motion: reduce)').matches) for (const li of $$('[data-entry]', box)) {
        const gone = before.get(li.dataset.entry) - li.getBoundingClientRect().top;
        if (gone) li.animate([{ transform: `translateY(${gone}px)` }, { transform: 'none' }], { duration: 140, easing: 'ease-out' });
      }
      const row = $(`[data-entry="${CSS.escape(id)}"]`, box);
      ($(`[data-step="${button.dataset.step}"]:not(:disabled)`, row) || $('[data-step]:not(:disabled)', row)).focus();
    });
    save.addEventListener('click', async () => {
      save.disabled = true;
      const r = await MQ.send('PUT', '/libraries/sidebar', { libraries: rows.map(l => ({ id: l.id, hidden: l.hidden })) });
      if (!dialog.el.isConnected) return;
      if (r.ok) { location.reload(); return; }
      $('[role="alert"]', dialog.el).textContent = r.data?.detail || 'The sidebar was not saved. Try again.';
      save.disabled = false;
    });
  }

  MQ.libraryShelf = { archive, list, arrange };
})();
