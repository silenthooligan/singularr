/* Videos imported from any folder Singularr is given, whatever brought them there. The page walks the folders and shows
   their videos by the title their names say. A group goes in by those names, or through the match of its files
   (`MQ.manualImport`). Imports from a folder that are under way are above: no download's row has them. The owner's. */
(() => {
  'use strict';
  const { $, $$, html, raw, icon, fmt } = MQ;
  const libraries = () => (MQ.workspace?.libraries || []).filter(l => ['movie', 'show'].includes(l.kind) && l.management === 'native' && l.ownerDefined);
  const available = () => !!MQ.live && MQ.caller?.kind === 'owner' && libraries().length > 0;
  const season = n => (n === 0 ? 'Specials' : `Season ${n}`);
  const option = (value, now, label, off = false) => html`<option value="${value}"${raw(value === now ? ' selected' : '')}${raw(off ? ' disabled' : '')}>${label}</option>`;
  const METHOD = {
    copy: ['Copy', 'A second file. The folder keeps its own.'],
    hardlink: ['Hard link', 'One file with two names. It takes no extra space.'],
    symlink: ['Symbolic link', 'The library holds a link. The files must stay where they are.'],
    move: ['Move', 'Takes the files out of the folder.'],
  };
  const ORIGIN = [['', 'As the folder names say'], ['bluray', 'Blu-ray'], ['dvd', 'DVD'], ['web', 'Web'], ['tv', 'TV']];
  const TONE = { Waiting: 'warn', Failed: 'bad', Refused: 'bad', Importing: 'info' };
  const link = folder => MQ.to('activity', null, { tab: 'import', folder });
  const inside = (path, root) => path === root || path.startsWith(root.replace(/\/$/, '') + '/');

  function mount(host, { review } = {}) {
    const panel = MQ.el(html`<section class="fi" aria-label="Import files">
      <div data-running aria-live="polite"></div>
      <nav class="fi-path" aria-label="Folder" data-path></nav>
      <div class="fi-main"><div class="fi-folders" data-folders></div><div class="fi-found" data-found></div></div>
      <div class="fi-foot" data-foot hidden></div></section>`);
    host.replaceChildren(panel);
    const found = $('[data-found]', panel), foot = $('[data-foot]', panel);
    /* `picks`: what is chosen of each group, by its first file; `said`: what became of one sent. */
    const st = { roots: null, look: null, picks: new Map(), said: new Map(), method: '', origin: '', ways: new Map(), sending: false };
    let shown = null, reading = null, timer = 0, running = '';

    const keyOf = g => g.files[0].path;
    const of = kind => libraries().filter(l => l.kind === kind);
    const pickOf = g => st.picks.get(keyOf(g));
    const chosen = g => g.files.filter(f => pickOf(g).files.has(f.path));
    /* Why a group cannot go in by its names; '' when it can. */
    function open(g) {
      if (!pickOf(g).library) return g.kind === 'show' ? 'No show library' : 'No movie library';
      if (!g.tmdbId) return g.problem || 'Title not known';
      if (g.files.every(f => f.note)) return g.files[0].note;
      if (g.kind !== 'show') return '';
      if (g.season == null) return 'Season not in the names';
      return chosen(g).some(f => !f.episodes.length) ? 'Episode not in the names' : '';
    }
    const ready = g => !open(g) && !st.said.has(keyOf(g)) && chosen(g).length > 0;
    const going = () => (st.look?.groups || []).filter(g => pickOf(g).on && ready(g));

    /* ---------------------------------------------------------- where we are */
    function path() {
      const at = st.look?.path, box = $('[data-path]', panel);
      const many = (st.roots || []).length > 1;
      const root = (st.roots || []).filter(r => at && inside(at, r)).sort((a, b) => b.length - a.length)[0];
      const steps = [];
      if (many) steps.push([null, 'All folders']);
      if (root) {
        steps.push([root, root]);
        let up = root.replace(/\/$/, '');
        for (const part of at.slice(up.length).split('/').filter(Boolean)) steps.push([(up += '/' + part), part]);
      }
      box.hidden = steps.length < 2 && !at;
      box.innerHTML = String(MQ.join(steps.map(([to, name], i) => (i === steps.length - 1 ? html`<b aria-current="page">${name}</b>` : html`<a href="${link(to)}">${name}</a>`)), raw('<span aria-hidden="true">/</span>')));
    }
    function folders() {
      const list = st.look.folders;
      $('[data-folders]', panel).innerHTML = String(list.length ? html`<h2>Folders</h2><ul>${list.map(f => html`<li><a href="${link(f.path)}">${icon('folder', 'mq-icon--sm')}<span>${f.name}</span></a></li>`)}</ul>` : '');
      $('.fi-main', panel).toggleAttribute('data-alone', !list.length);
      $('.fi-main', panel).toggleAttribute('data-top', !st.look.path);
    }

    /* --------------------------------------------------------- what is in it */
    const episodes = f => f.episodes.map(n => `E${String(n).padStart(2, '0')}`).join(' ');
    function files(g) {
      const p = pickOf(g);
      return html`<ul class="fi-files">${g.files.map(f => html`<li><label><input type="checkbox" class="mq-check" data-file="${f.path}"${raw(p.files.has(f.path) ? ' checked' : '')}${raw(f.note || st.said.has(keyOf(g)) ? ' disabled' : '')}>
        <span>${f.name}</span></label><small>${[episodes(f), f.edition, fmt.size(f.size), f.note].filter(Boolean).join(' · ')}</small></li>`)}</ul>`;
    }
    function result(g) {
      const said = st.said.get(keyOf(g));
      if (said) return html`<span class="mq-state" data-tone="${said.tone}"><span class="mq-dot"></span>${said.text}</span>`;
      const why = open(g);
      if (!g.files.some(f => !f.note) || !pickOf(g).library) return html`<small>${why}</small>`;
      return html`${why ? html`<small>${why}</small>` : ''}<button type="button" class="mq-btn mq-btn--sm${why ? '' : ' mq-btn--ghost'}" data-match>${!g.tmdbId || (g.kind === 'show' && g.season == null) ? 'Choose title' : 'Match files'}</button>`;
    }
    function row(g, i) {
      const p = pickOf(g), libs = of(g.kind), n = chosen(g).length;
      const size = chosen(g).reduce((sum, f) => sum + f.size, 0);
      const name = `${g.title}${g.year ? ` (${g.year})` : ''}`;
      return html`<li class="fi-row" data-group="${i}"><input type="checkbox" class="mq-check" data-on aria-label="Import ${name}${g.season == null ? '' : ', ' + season(g.season)}"${raw(p.on && ready(g) ? ' checked' : '')}${raw(ready(g) ? '' : ' disabled')}>
        <div class="fi-title"><b>${name}</b><small>${[g.kind === 'show' ? (g.season == null ? 'Show' : season(g.season)) : 'Movie', g.folder].filter(Boolean).join(' · ')}</small></div>
        <button type="button" class="fi-count" data-open aria-expanded="${p.open}">${icon('right', 'mq-icon--sm')}<span>${n === g.files.length ? MQ.plural(n, 'file') : `${fmt.num(n)} of ${MQ.plural(g.files.length, 'file')}`}</span><small>${size ? fmt.size(size) : ''}</small></button>
        <div class="fi-library">${libs.length > 1 ? html`<select class="mq-select" data-library aria-label="Library for ${name}">${libs.map(l => option(l.id, p.library, MQ.choiceName(l, libs)))}</select>` : html`<span>${libs[0]?.name || ''}</span>`}</div>
        <div class="fi-result">${result(g)}</div>${p.open ? files(g) : ''}</li>`;
    }
    function groups() {
      const { groups: list, more, path: at } = st.look;
      if (!at) {
        found.innerHTML = st.look.folders.length ? '' : String(MQ.empty('No folder to import from', 'Name one in SINGULARR_NATIVE_IMPORT_ROOT, for Singularr and its placement worker.', 'folder'));
        return;
      }
      const able = list.filter(ready);
      found.innerHTML = String(html`${list.length ? html`<div class="fi-bar"><label><input type="checkbox" class="mq-check" data-all${raw(able.length ? '' : ' disabled')}><span>${MQ.plural(list.length, 'title')}</span></label></div>
        <ul class="fi-list">${list.map(row)}</ul>` : more ? '' : MQ.empty('No videos here', '', 'folder')}${more ? html`<p class="fi-more">Open a folder to see the rest.</p>` : ''}`);
      all();
      bar();
    }
    function redraw(i) {
      const at = $(`[data-group="${i}"]`, found), focus = document.activeElement?.closest('[data-group]') === at ? [...(document.activeElement.attributes)].find(a => a.name.startsWith('data-')) : null;
      const next = MQ.el(row(st.look.groups[i], i));
      at.replaceWith(next);
      if (focus) $$(`[${focus.name}]`, next).find(e => e.getAttribute(focus.name) === focus.value)?.focus({ preventScroll: true });
      all();
      bar();
    }
    function all() {
      const box = $('[data-all]', found), able = st.look.groups.filter(ready), on = able.filter(g => pickOf(g).on).length;
      if (!box) return;
      box.checked = able.length > 0 && on === able.length;
      box.indeterminate = on > 0 && on < able.length;
      box.setAttribute('aria-label', 'Import all titles that are ready');
    }

    /* ------------------------------------------------------------- how it goes */
    /* What the worker found possible from this folder into the libraries chosen: only what all of them allow. */
    function ways() {
      const ids = new Set(going().map(g => pickOf(g).library));
      const answers = [...ids].map(id => st.ways.get(id)?.find(w => inside(st.look.path, w.source))).filter(Boolean);
      return { can: m => answers.every(w => w[m]), problem: answers.find(w => w.problem)?.problem || '' };
    }
    async function askWays() {
      for (const id of new Set((st.look?.groups || []).map(g => pickOf(g).library).filter(Boolean))) {
        if (st.ways.has(id)) continue;
        st.ways.set(id, null);
        const r = await MQ.send('GET', '/imports/methods?library=' + encodeURIComponent(id));
        if (r.ok && Array.isArray(r.data)) st.ways.set(id, r.data); else st.ways.delete(id);
        if (panel.isConnected) bar();
      }
    }
    function bar() {
      const go = going(), w = ways();
      foot.hidden = !st.look?.groups.length;
      if (foot.hidden) return;
      if (st.method && !w.can(st.method)) st.method = '';
      const focus = document.activeElement?.closest('.fi-foot') ? document.activeElement.name : '';
      foot.innerHTML = String(html`<label class="mq-field"><span class="mq-label">How files get in</span><select class="mq-select" name="method" aria-describedby="fi-how">${option('', st.method, 'As each library is set')}${Object.entries(METHOD).map(([m, [name]]) => option(m, st.method, w.can(m) ? name : `${name} (not possible here)`, !w.can(m)))}</select></label>
        <label class="mq-field"><span class="mq-label">Source, if no name says it</span><select class="mq-select" name="origin">${ORIGIN.map(([v, l]) => option(v, st.origin, l))}</select></label>
        <p id="fi-how" role="status">${w.problem || METHOD[st.method]?.[1] || ''}</p>
        <button type="button" class="mq-btn mq-btn--primary" data-go${raw(st.sending ? ' aria-busy="true"' : '')}${raw(!go.length || st.sending ? ' disabled' : '')}>${go.length ? `${st.method === 'move' ? 'Move' : 'Import'} ${MQ.plural(go.length, 'title')}` : 'Import'}</button>`);
      if (focus) $(`[name="${focus}"]`, foot)?.focus({ preventScroll: true });
    }
    const chosenWay = () => ({ ...(st.method ? { method: st.method } : {}), ...(st.origin ? { origin: st.origin } : {}) });
    async function send() {
      const list = going();
      st.sending = true;
      bar();
      let begun = 0;
      for (const g of list) {
        const p = pickOf(g);
        const r = await MQ.send('POST', '/imports/folder', { files: chosen(g).map(f => f.path), library: p.library, tmdbId: g.tmdbId, ...(g.kind === 'show' ? { season: g.season } : {}), byNames: true, ...chosenWay() });
        if (!panel.isConnected) return;
        begun += r.ok ? 1 : 0;
        st.said.set(keyOf(g), r.ok ? { text: 'Import started', tone: 'info' } : { text: r.data?.detail || r.data?.title || "Couldn't start the import", tone: 'bad' });
        const i = st.look.groups.indexOf(g);
        if (i >= 0) redraw(i);
      }
      st.sending = false;
      bar();
      if (begun) MQ.toast(`Importing ${MQ.plural(begun, 'title')}`, 'ok');
      follow();
    }
    function match(g) {
      const p = pickOf(g), list = chosen(g).length ? chosen(g) : g.files.filter(f => !f.note);
      MQ.manualImport.open({
        folder: { files: list.map(f => f.path), name: list.length === 1 ? list[0].name : g.folder || g.title, size: list.reduce((sum, f) => sum + f.size, 0),
          kind: g.kind, title: g.title, tmdbId: g.tmdbId, season: g.season, library: p.library, ...chosenWay() },
        done: () => { follow(); again(); },
      });
    }

    /* --------------------------------------------------------- what is under way */
    async function follow() {
      clearTimeout(timer);
      let list;
      try { list = (await MQ.fetchJson('/imports?open=true&client=folder&per_page=50', { tries: 1 })).items || []; } catch { list = null; }
      if (!panel.isConnected) return;
      if (list) {
        const ids = list.map(i => i.id).join();
        draw(list);
        /* One that ended has put its files in a library: what the folder says of them is asked again. */
        if (running && running.split(',').some(id => !ids.split(',').includes(id))) again();
        running = ids;
      }
      if (running || !list) timer = setTimeout(follow, document.hidden ? 20000 : 4000);
    }
    function draw(list) {
      const box = $('[data-running]', panel);
      const now = String(list.length ? html`<h2>Under way</h2><ul class="fi-running">${list.map(i => {
        const held = i.wait === 'upgrade_held' ? i.files.find(f => f.reason === 'Upgrade held' && f.decision?.replaced) : null;
        return html`<li data-import="${i.id}" data-revision="${i.revision}"><div class="fi-title"><b>${i.title}${i.year ? ` (${i.year})` : ''}</b><small>${[i.season == null ? '' : season(i.season), i.library.name].filter(Boolean).join(' · ')}</small></div>
          <span class="mq-state" data-tone="${i.expected ? 'mute' : TONE[i.status] || 'mute'}"><span class="mq-dot"></span>${i.reason || i.status}</span>
          <span class="mq-row">${i.actions.includes('match') ? html`<button type="button" class="mq-btn mq-btn--sm mq-btn--primary" data-do="match">Match files</button>` : ''}
            ${held && review ? html`<button type="button" class="mq-btn mq-btn--sm" data-do="review" data-review-upgrade="${held.ordinal}">Review replacement</button>` : ''}
            ${i.actions.includes('retry') && i.reason && !i.expected && !i.actions.includes('match') ? html`<button type="button" class="mq-btn mq-btn--sm" data-do="retry">Retry</button>` : ''}
            ${i.actions.includes('cancel') ? html`<button type="button" class="mq-btn mq-btn--sm mq-btn--ghost" data-do="cancel">Cancel import</button>` : ''}</span></li>`;
      })}</ul>` : '');
      if (box._now !== now) { box._now = now; box.innerHTML = now; }
      box._list = list;
    }
    async function act(button) {
      const li = button.closest('[data-import]'), id = Number(li.dataset.import), what = button.dataset.do;
      if (what === 'match') { MQ.manualImport.open({ importId: id, done: follow }); return; }
      if (what === 'review') { review($('[data-running]', panel)._list.find(i => i.id === id), button, follow); return; }
      button.disabled = true;
      const r = await MQ.send('POST', `/imports/${id}/${what}?revision=${li.dataset.revision}`);
      if (!r.ok) MQ.toast(r.data?.detail || r.data?.title || "Couldn't change the import", 'bad');
      follow();
    }

    /* ----------------------------------------------------------------- reading */
    async function read(folder, quiet = false) {
      reading?.abort();
      const mine = reading = new AbortController();
      if (!quiet) { panel.setAttribute('aria-busy', 'true'); if (!st.look) found.innerHTML = '<div class="mq-loading" role="status">Reading folders</div>'; }
      try {
        const get = p => MQ.fetchJson('/imports/folder' + (p ? '?path=' + encodeURIComponent(p) : ''), { tries: 1, signal: mine.signal, timeout: 60000 });
        if (!st.roots) {
          const top = await get(null);
          st.roots = top.folders.map(f => f.path);
          if (!folder && st.roots.length !== 1) st.look = top;
        }
        if (mine !== reading) return;
        const at = folder || (st.roots.length === 1 ? st.roots[0] : null);
        const look = at ? await get(at) : st.look?.path == null && st.look ? st.look : await get(null);
        if (mine !== reading || !panel.isConnected) return;
        if (!quiet) st.said.clear();
        const before = quiet ? st.picks : new Map();
        st.look = look;
        st.picks = new Map(look.groups.map(g => {
          const had = before.get(keyOf(g)), libs = of(g.kind);
          return [keyOf(g), { on: had?.on ?? false, open: had?.open ?? false, library: had?.library ?? libs[0]?.id ?? null, files: new Set(g.files.filter(f => !f.note && (had ? had.files.has(f.path) : f.chosen)).map(f => f.path)) }];
        }));
        path();
        folders();
        groups();
        askWays();
      } catch (e) {
        if (mine !== reading || !panel.isConnected || quiet) return;
        foot.hidden = true;
        $('[data-folders]', panel).innerHTML = '';
        st.look = null;
        found.innerHTML = String(MQ.failed(e, 'this folder'));
      } finally { if (mine === reading) panel.removeAttribute('aria-busy'); }
    }
    const again = () => { if (st.look?.path && !st.sending) read(st.look.path, true); };
    function hash() {
      if (!panel.isConnected) { removeEventListener('mq:hash', hash); clearTimeout(timer); reading?.abort(); return; }
      if (MQ.hash.get('tab') !== 'import') return;
      const at = MQ.hash.get('folder') || '';
      if (at === shown) return;
      shown = at;
      read(at || null);
    }

    panel.addEventListener('click', e => {
      if (e.target.closest('[data-retry]:not([data-signin])')) { read(shown || null); return; }
      if (e.target.closest('[data-go]')) { send(); return; }
      const does = e.target.closest('[data-do]');
      if (does) { act(does); return; }
      const li = e.target.closest('[data-group]');
      if (!li) return;
      const i = Number(li.dataset.group), g = st.look.groups[i];
      if (e.target.closest('[data-open]')) { pickOf(g).open = !pickOf(g).open; redraw(i); } else if (e.target.closest('[data-match]')) match(g);
    });
    panel.addEventListener('change', e => {
      const x = e.target;
      if (x.matches('[data-all]')) { for (const g of st.look.groups) pickOf(g).on = x.checked && ready(g); groups(); $('[data-all]', found)?.focus({ preventScroll: true }); return; }
      if (x.name === 'method' || x.name === 'origin') { st[x.name] = x.value; bar(); return; }
      const li = x.closest('[data-group]');
      if (!li) return;
      const i = Number(li.dataset.group), p = pickOf(st.look.groups[i]);
      if (x.matches('[data-on]')) p.on = x.checked;
      else if (x.matches('[data-library]')) { p.library = x.value; askWays(); }
      else if (x.matches('[data-file]')) { if (x.checked) p.files.add(x.dataset.file); else p.files.delete(x.dataset.file); }
      redraw(i);
    });
    addEventListener('mq:hash', hash);
    hash();
    follow();
    return { reload: () => { follow(); again(); } };
  }
  MQ.folderImport = { mount, available };
})();
