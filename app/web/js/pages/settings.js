/* Settings. The desktop sidebar carries the sections (#tab=<id>) inline or beside the compact rail.
   At smaller widths a section switch sits at the top. Sections, groups and fields come
   from GET /api/v1/settings and are drawn by the kit (settings-kit.js). Collections are panels with routes
   of their own: integrations, libraries, people and roles, channels, jobs and cache, keys with their grants and webhooks,
   services and the about box. A drawer is addressable too: #tab=integrations&open=<id>. */
(() => {
  'use strict';
  const { html, raw, icon, fmt, $, $$ } = MQ;
  const { group, wire, save, demo, dur, took, display } = MQ.cfg;

  /* Words for ids the API uses. Anything not listed reads as the API names it. */
  const COUNT = {
    titles: 'titles', files: 'files', queue: 'in queue', shows: 'shows', episodes: 'episodes', torrents: 'torrents', downloads: 'downloads', active: 'active',
    indexers: 'indexers', failing: 'failing', flows: 'flows', running: 'running', requests: 'requests', pending: 'pending', cached: 'cached',
    libraries: 'libraries', playing: 'playing', people: 'people',
  };
  const KIND = { movie: 'Movies', show: 'Shows', music: 'Music', homevideo: 'Home videos', video: 'Other videos' };
  const SIGNIN = { plex: 'Plex account', proxy: 'Proxy header', key: 'API key', email: 'Email link' };
  /* The areas a key may be granted, as the API names them. */
  const AREAS = { full: 'Full control', all: 'All', acquire: 'Acquire', processing: 'Processing', library: 'Library', settings: 'Settings', stats: 'Statistics', files: 'Library files', requests: 'Requests' };
  const humanize = k => (k == null || k === '' ? '' : fmt.cap(String(k).replace(/[._-]+/g, ' ')));
  const plural = (n, word) => `${fmt.num(n)} ${word}`;
  const ago = v => (v ? html`<span data-tip="${fmt.datetime(v)}">${fmt.rel(v)}</span>` : html`<span class="faint">Never</span>`);
  const mono = (label, kind) => html`<span class="st-mono" data-kind="${kind || ''}">${fmt.initials(label).slice(0, 2)}</span>`;
  const download = (name, data) => {
    const url = URL.createObjectURL(new Blob([JSON.stringify(data, null, 2) + '\n'], { type: 'application/json' }));
    const a = Object.assign(document.createElement('a'), { href: url, download: name });
    document.body.append(a); a.click(); a.remove(); setTimeout(() => URL.revokeObjectURL(url), 2000);
  };

  /** A small line of the last checks: the de-emphasized line, the latest point in the accent. */
  function spark(values) {
    const v = (values || []).filter(x => typeof x === 'number');
    if (v.length < 2) return '';
    const w = 64; const h = 18; const lo = Math.min(...v); const hi = Math.max(...v); const span = hi - lo || 1;
    const pts = v.map((x, i) => [(i / (v.length - 1)) * (w - 4) + 2, h - 3 - ((x - lo) / span) * (h - 6)]);
    const sorted = [...v].sort((a, b) => a - b); const mid = sorted[Math.floor(sorted.length / 2)];
    const [lx, ly] = pts[pts.length - 1];
    return html`<svg class="st-spark" viewBox="0 0 ${w} ${h}" width="${w}" height="${h}" role="img" aria-label="Last ${v.length} checks, ${fmt.num(lo)} to ${fmt.num(hi)} ms" data-tip="Last ${v.length} checks: ${fmt.num(lo)} to ${fmt.num(hi)} ms, median ${fmt.num(mid)} ms"><polyline points="${pts.map(p => p.map(n => n.toFixed(1)).join(',')).join(' ')}"/><circle cx="${lx.toFixed(1)}" cy="${ly.toFixed(1)}" r="2.5"/></svg>`;
  }

  MQ.page({
    id: 'settings', title: 'Settings',
    async render(root, ws) {
      /* The request site has one home, under Requests. */
      const requestSite = () => {
        if (MQ.hash.get('tab') !== 'portal' || !MQ.requestSiteHome()) return false;
        location.replace(MQ.to('requests', null, { tab: 'portal' }));
        return true;
      };
      if (requestSite()) return;
      const st = await MQ.data('settings.json');
      const sections = (st.sections || []).filter(s => s && s.id && (s.id !== 'portal' || !MQ.requestSiteHome()));
      /* The color scheme is this browser's own choice (Dark, Light or System, drawn on Appearance). The themes are
         retired, so a server that still sends its theme field has it left off the page, and a group it leaves empty goes. */
      for (const s of sections) {
        s.groups = (s.groups || []).flatMap(g => {
          const fields = (g.fields || []).filter(f => f.key !== 'appearance.theme');
          return fields.length || !(g.fields || []).length ? [{ ...g, fields }] : [];
        });
      }
      /* Live, but the server does not answer /settings yet: the values are the sample's and nothing can be saved. */
      const sampledSettings = MQ.live && MQ.sampled.has('settings.json');
      const allFields = () => sections.flatMap(s => (s.groups || []).flatMap(g => g.fields || []));
      MQ.cfg.applyDemo(allFields());
      /* The processing setup a file pins is set in the flows folder's controller file or its library template. */
      for (const f of allFields()) if (f.source === 'file' && f.key.startsWith('integrations.processing.')) f.fileLabel = 'the flows folder';
      const order = (MQ.SETTINGS || []).map(x => x[0]);
      sections.sort((a, b) => (order.indexOf(a.id) + 1 || 99) - (order.indexOf(b.id) + 1 || 99));
      if (MQ.librarySetup.desktop() && MQ.permits('settings') && !sampledSettings && !sections.some(s => s.id === 'indexers')) {
        sections.push({id:'indexers', label:'Indexers', groups:[], panels:['native-indexers']});
      }
      MQ.setSettingsSections(sections);
      if (MQ.librarySetup.desktop() && MQ.folderRoutes()) {
        sections.push({id:'folders', label:'Folder checks', groups:[], panels:['folders']});
      }
      const iconOf = id => (MQ.SETTINGS || []).find(x => x[0] === id)?.[2] || 'settings';
      const current = () => (sections.some(s => s.id === MQ.hash.get('tab')) ? MQ.hash.get('tab') : sections[0]?.id);

      /* Panel data, asked for once each. */
      const cache = new Map();
      const get = name => {
        if (!cache.has(name)) {
          const livePath = { 'integrations.json': '/integrations', 'libraries.json': '/libraries' }[name];
          const data = MQ.live && livePath ? MQ.fetchJson(livePath).catch(() => name === 'integrations.json' || MQ.librarySetup.desktop() ? null : MQ.maybe(name)) : MQ.maybe(name);
          cache.set(name, data);
        }
        return cache.get(name);
      };
      const integrationsData = async () => normalizeIntegrations(await get('integrations.json'));

      root.innerHTML = String(html`<div class="mq-wrap st">
        <div class="st-switch" id="st-switch"></div>
        <div id="st-section"></div></div>`);
      let ctl = null; let drawn = null; let openers = {}; let plexEditor = null; let renderRole = null; let releaseView = null;
      const testing = new Set();
      const latestResult = new WeakMap();
      let detailRead = 0, testResult = null;
      const dirty = () => (ctl?.dirty() || 0) + Number(!!plexEditor?.dirty());

      /* ------------------------------------------------------------ section */
      async function draw() {
        const id = current();
        const s = sections.find(x => x.id === id);
        if (!s) { $('#st-section', root).innerHTML = String(MQ.empty('No settings', '', 'settings')); return; }
        releaseView?.(); releaseView = null; testResult = null; detailRead++;
        drawn = id; openers = {}; plexEditor = null; renderRole = null;
        MQ.drawer.current?.close();
        const restoreSwitch = document.activeElement === $('.st-switch-btn', root);
        $('#st-switch', root).innerHTML = String(html`<button type="button" class="mq-btn st-switch-btn" aria-haspopup="menu">${icon(iconOf(s.id), 'mq-icon--sm')}<span>${s.label}</span><small>${sections.findIndex(x => x.id === s.id) + 1} of ${sections.length}</small>${icon('down', 'mq-icon--sm')}</button>`);
        if (restoreSwitch) $('.st-switch-btn', root).focus({ preventScroll: true });
        const host = MQ.el('<div class="st-body"></div>');
        const groups = s.groups || [];
        const panels = s.panels || [];
        const restricted = s.id === 'integrations' && MQ.live && !MQ.permits('settings', 'singularr', 'settings');
        const locked = sampledSettings || restricted;
        host.innerHTML = String(html`${MQ.head({ title: s.label, crumbs: [{ label: 'Settings', href: MQ.to('settings') }, { label: s.label }], actions: actionsFor(s) })}
          ${sampledSettings ? MQ.callout('Sample values', 'Settings cannot be saved on this server', 'warn') : ''}
          ${restricted && groups.length ? html`<p class="st-fine">Integration settings are read-only for this account. Saving requires settings access.</p>` : ''}
          <div data-panels="top"></div>
          ${s.id === 'appearance' ? schemeChoice() : ''}
          ${groups.map(g => group(g, { locked, userSection: s.id === 'appearance' }))}
          ${s.id === 'appearance' ? html`<fieldset class="mq-rating-prefs"><legend>Ratings on posters</legend><p>Choose which sources appear on posters in this browser. Title pages show every available source.</p>
            <div>${Object.entries(MQ.ratingDisplay.sources).map(([id, source]) => html`<label><input type="checkbox" data-card-source="${id}" ${MQ.ratingDisplay.selected().includes(id) ? 'checked' : ''}>${source.label}</label>`)}</div></fieldset>` : ''}
          <div data-panels="bottom"></div>`);
        $('#st-section', root).replaceChildren(host);
        ctl = wire(host, groups, { locked, userSection: s.id === 'appearance', confirm: confirmSave,
          onChange: (f, v) => { if (f.key === PATH) pathNeed(v); },
          onDiscard: () => { pathNeed(); },
          onSaved: (...saved) => { applySaved(...saved); pathNeed(); } });
        pathNeed();
        host.querySelector('.mq-rating-prefs')?.addEventListener('change', () => {
          MQ.ratingDisplay.save($$('[data-card-source]:checked', host).map(input => input.dataset.cardSource));
        });
        for (const p of panels) {
          const fn = PANELS[p]; if (!fn) continue;
          const slot = MQ.el(`<div class="st-panel" data-panel="${p}"></div>`);
          $(`[data-panels="${fn.place || 'bottom'}"]`, host).append(slot);
          try { await fn(slot, s); } catch (e) { console.error(e); slot.innerHTML = String(MQ.callout(`Couldn't load ${humanize(p)}`, String(e.message || e), 'bad')); }
        }
        if (s.id === 'integrations' && MQ.hash.get('panel') === 'movieImports' && matchMedia('(min-width: 721px)').matches) {
          $('#group-movieImports', host)?.scrollIntoView({ block: 'center' });
        }
        if (!groups.length && !panels.length) host.append(MQ.el(String(MQ.empty('No settings', '', 'settings'))));
        openFromHash();
      }
      function actionsFor(s) {
        const portal = MQ.live ? ws.portal?.url : MQ.root + 'portal/index.html';
        return {
          general: html`<a class="mq-btn mq-btn--ghost" href="${MQ.to('setup')}">${icon('bolt', 'mq-icon--sm')}Management setup</a>`,
          integrations: html`<button type="button" class="mq-btn mq-btn--primary" data-add-integration>${icon('plus', 'mq-icon--sm')}Add integration</button>`,
          indexers: html`<a class="mq-btn" href="/docs/indexers" target="_blank" rel="noopener noreferrer">Indexer guide</a>`,
          libraries: html`<button type="button" class="mq-btn" data-sync-plex${MQ.live ? '' : MQ.off()}>${icon('refresh', 'mq-icon--sm')}Sync libraries</button>`,
          portal: portal ? html`<a class="mq-btn" href="${portal}">${icon('external', 'mq-icon--sm')}Open the site</a>` : '',
          notifications: html`<button type="button" class="mq-btn mq-btn--primary" data-add-channel>${icon('plus', 'mq-icon--sm')}Add channel</button>`,
          api: html`<a class="mq-btn" href="/api/docs"${MQ.live ? raw(' target="_blank" rel="noopener"') : MQ.off()}>${icon('external', 'mq-icon--sm')}API reference</a>`,
          system: html`<button type="button" class="mq-btn" data-export>${icon('download', 'mq-icon--sm')}Export configuration</button>`,
        }[s.id] || '';
      }

      /* ------------------------------------------------- appearance: the color scheme */
      /* Dark, Light and System as cards that preview each with its own colors, read from the stylesheet. The choice
         applies at once and is kept in this browser (MQ.setScheme), like the ratings on posters; System shows the
         scheme the device asks for now. */
      function schemeTokens() {
        const out = { dark: {}, light: {} };
        const walk = list => {
          for (const r of list) {
            if (typeof CSSMediaRule !== 'undefined' && r instanceof CSSMediaRule) continue;
            if (r.cssRules && !r.selectorText) { walk(r.cssRules); continue; }
            const into = r.selectorText === ':root' ? out.dark : r.selectorText === ':root[data-scheme="light"]' ? out.light : null;
            if (into) for (const p of r.style) if (p.startsWith('--')) into[p] = r.style.getPropertyValue(p).trim();
          }
        };
        for (const sh of document.styleSheets) { try { walk(sh.cssRules); } catch { /* another origin */ } }
        out.light = { ...out.dark, ...out.light };
        return out;
      }
      function schemeChoice() {
        const tokens = schemeTokens(); const now = MQ.scheme();
        const device = matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark';
        const card = ([v, label]) => {
          const k = tokens[v === 'system' ? device : v]; const c = n => k['--' + n] || '';
          return html`<button type="button" class="st-theme" data-scheme-pick="${v}" role="radio" aria-checked="${String(v === now)}">
            <span class="st-preview" style="--p-bg:${c('bg')};--p-sunk:${c('sunk')};--p-raised:${c('raised')};--p-line:${c('line')};--p-text:${c('text')};--p-text2:${c('text-2')};--p-accent:${c('accent')};--p-ok:${c('ok')};--p-warn:${c('warn')};--p-bad:${c('bad')};--p-proc:${c('proc')}">
              <span class="st-p-side"><i></i><i></i><i></i><i></i></span><span class="st-p-main"><span class="st-p-title"></span><span class="st-p-line"></span><span class="st-p-line st-p-line--short"></span><span class="st-p-row"><i data-c="ok"></i><i data-c="warn"></i><i data-c="bad"></i><i data-c="proc"></i></span><span class="st-p-btn"></span></span></span>
            <span class="st-theme-name"><b>${label}</b>${v === 'system' ? html`<small>${device === 'light' ? 'Light now' : 'Dark now'}</small>` : ''}<span class="st-theme-check">${icon('check', 'mq-icon--sm')}</span></span>
            <span class="st-swatches">${[['bg', 'Page'], ['raised', 'Controls'], ['text', 'Text'], ['accent', 'Accent'], ['ok', 'Healthy'], ['warn', 'Waiting'], ['bad', 'Problem'], ['proc', 'Processing']].map(([n, w]) => html`<i style="--c:${c(n)}" data-tip="${w}"></i>`)}</span></button>`;
        };
        return html`<section class="mq-panel st-group" data-group="scheme" id="group-scheme"><header class="st-ghead"><div><h3>Color scheme</h3><p>Kept in this browser. System follows the device's light or dark setting.</p></div></header>
          <div class="st-rows"><div class="st-row st-row--solo" data-key="scheme"><div class="st-row-label"><span class="sr">Color scheme</span></div>
            <div class="st-row-control"><div class="st-themes" role="radiogroup" aria-label="Color scheme">${MQ.SCHEMES.map(card)}</div></div></div></div></section>`;
      }
      root.addEventListener('click', e => {
        const b = e.target.closest('[data-scheme-pick]'); if (!b) return;
        MQ.setScheme(b.dataset.schemePick);
        $$('[data-scheme-pick]', b.parentElement).forEach(x => x.setAttribute('aria-checked', String(x === b)));
      });
      /* The management path. The integrations answer it is judged by: live, a fresh read (null when it fails, never the
         sample); in the demo, the sample. */
      const PATH = 'general.managementPath';
      const pathFacts = () => (MQ.live ? MQ.fetchJson('/integrations').catch(() => null) : MQ.maybe('integrations.json'));
      /* A change of path before it is saved: refused for the Connected stack without a configured manager, as the server
         refuses it, and asked about first. */
      async function confirmSave(values, g) {
        if (g.id === 'movieImports' && MQ.live && matchMedia('(min-width: 901px)').matches) {
          const denied = { message: 'Saving requires settings access.' };
          if (!MQ.permits('settings', 'singularr', 'settings')) return denied;
          if (!await MQ.reviewIntegration(null, g.fields, values)) return false;
          return MQ.permits('settings', 'singularr', 'settings') || denied;
        }
        const to = values[PATH];
        if (to === undefined) return true;
        const d = await pathFacts();
        if (!d) return { message: "Couldn't load Integrations" };
        if (to === 'connected' && !MQ.stack.managersOf(d).length) return { errors: { [PATH]: MQ.stack.NEEDS_MANAGER }, message: "Couldn't save" };
        return MQ.stack.confirmPath(to, MQ.stack.places(d));
      }
      /* The Connected stack, saved or picked, with no manager configured: the need line under the path, with the managers
         to add. Drawn again after a save or a discard draws the group again. value: the value picked. */
      let pathRead = null;
      async function pathNeed(value) {
        const row = () => $(`.st-row[data-key="${PATH}"]`, root);
        if (!row()) return;
        pathRead ??= pathFacts();
        const d = await pathRead;
        const r = row();
        if (!r || !d || MQ.stack.managersOf(d).length) return;
        let need = $('[data-path-need]', r);
        if (!need) {
          $('.st-row-foot', r).insertAdjacentHTML('afterend', String(html`<p class="st-need" data-path-need><span class="st-need-text">${MQ.stack.NEEDS_MANAGER}</span><span class="st-need-links">${MQ.stack.managerLinks(d.types)}</span></p>`));
          need = $('[data-path-need]', r);
        }
        need.hidden = (value ?? $('select', r)?.value ?? allFields().find(f => f.key === PATH)?.value) !== 'connected';
      }
      /* What the browser applies at once after a save of an appearance value. */
      function applySaved(g, keys, res, values) {
        const put = (k, v) => { try { localStorage.setItem(k, v); } catch { /* private mode */ } };
        for (const k of keys) {
          const v = values[k];
          if (k === PATH) { cache.delete('integrations.json'); cache.delete('libraries.json'); pathRead = null; }
          if (k === 'appearance.density') { put('mq:density', v); document.documentElement.dataset.density = v; }
          if (k === 'appearance.startPage') put('mq:start', v);
          if (k === 'appearance.sidebar') {
            put('mq:rail', v === 'rail' ? '1' : '0');
            const app = $('.mq-app');
            if (app && v === 'rail') app.dataset.rail = '1';
            else if (app) delete app.dataset.rail;
          }
        }
      }

      /* ====================================================== panels */
      const PANELS = {};
      PANELS['native-indexers'] = slot => MQ.live ? MQ.nativeIndexers.mount(slot) : (slot.innerHTML = String(MQ.empty('Connect a workspace to manage indexers', '', 'search')));

      /* ------------------------------------------- general: the media server */
      PANELS.server = async slot => {
        let view;
        try { view = await MQ.plexConnection.read(); }
        catch { MQ.plexConnection.failed(slot, () => PANELS.server(slot)); return; }
        const d = await integrationsData();
        if (view) {
          const info = d.integrations.find(i => i.type === 'plex' && i.id === view.integrationId);
          const detail = view.source === 'deployment' ? await integrationDetail(view.integrationId) : null;
          if (!slot.isConnected) return;
          plexEditor = MQ.plexConnection.editor(slot, view, {
            name: info?.name || 'Plex', pins: (detail?.settings || []).filter(f => (f.part || 'connection') === 'connection' && (f.env || f.file)),
            onChange: () => { cache.delete('integrations.json'); cache.delete('libraries.json'); },
          });
          if (MQ.hash.get('panel') === 'plex') $('h2', slot).focus();
          return;
        }
        const plex = MQ.mediaServer(d.integrations);
        if (!plex) { slot.innerHTML = String(MQ.callout('No media server', '', 'warn', html`<a class="mq-btn mq-btn--sm" href="#tab=integrations&role=server">Integrations</a>`)); return; }
        const libs = (await get('libraries.json'))?.libraries || ws.libraries || [];
        slot.innerHTML = String(html`<section class="mq-panel st-group"><header class="st-ghead"><div><h3>Media server</h3></div><a class="mq-btn mq-btn--sm" href="#tab=integrations&open=${encodeURIComponent(plex.id)}">${icon('plug', 'mq-icon--sm')}Connection</a></header>
          ${MQ.facts([
            ['Status', html`${MQ.stateDot(plex.state)}<span class="muted st-gap">${plex.detail || ''}</span>`],
            ['Version', plex.version], ['Address', plex.address ? html`<span class="mono">${plex.address}</span>` : ''],
            ['Libraries', html`<a class="mq-link" href="#tab=libraries">${MQ.plural(libs.length, 'library', 'libraries')}</a>`],
            ['Last synced', plex.lastSync ? ago(plex.lastSync) : ''],
          ], 'mq-facts--wide')}</section>`);
      };

      /* ------------------------------------------------------ integrations */
      function normalizeIntegrations(d) {
        const unavailable = MQ.live && !MQ.stack.valid(d);
        const out = !unavailable && Array.isArray(d?.integrations) ? d : { integrations: [] };
        const types = new Map((out.types || []).map(t => [t.type, t]));
        out.groups = out.groups?.length ? out.groups : [{ id: 'other', label: 'Integrations' }];
        const list = out.integrations.map(i => ({ ...i, group: i.group || types.get(i.type)?.group || 'other', typeLabel: types.get(i.type)?.label || humanize(i.type) }));
        /* The demo adds what this browser saved: an integration added here lives in the saved values. */
        if (!MQ.live) {
          const saved = demo.all();
          for (const k of Object.keys(saved)) {
            const m = /^integrations\.([^.]+)\.type$/.exec(k); if (!m || list.some(i => i.id === m[1])) continue;
            const t = types.get(saved[k]) || {};
            list.push({ id: m[1], type: saved[k], typeLabel: t.label || humanize(saved[k]), group: t.group || 'other', name: saved[`integrations.${m[1]}.name`] || t.label,
              role: t.description || '', state: 'warn', detail: 'Saved in this browser', address: saved[`integrations.${m[1]}.address`] || '',
              source: 'saved', editable: true, reads: t.reads || [], writes: t.writes || [], counts: {}, latency: [], demo: true });
          }
        }
        if (!out.groups.some(g => g.id === 'other') && list.some(i => !out.groups.some(g => g.id === i.group))) out.groups = [...out.groups, { id: 'other', label: 'Other' }];
        return { ...out, unavailable, integrations: list, typeMap: types };
      }
      const subOf = i => MQ.join([i.name === i.typeLabel ? '' : i.typeLabel, i.role], ' · ');
      const countLabel = k => COUNT[k] || humanize(k).toLowerCase();
      const countsText = i => MQ.join(Object.entries(i.counts || {}).map(([k, v]) => `${fmt.num(v)} ${countLabel(k)}`), ' · ');
      /* What Singularr may do with an integration: read it, or read and act on it. The server says what acting means
         for the type and where the value comes from; a value fixed outside the interface is shown, not changed. */
      const accessOf = i => {
        if (!i.access) return null;
        /* The source is a word on the integration; the variable or the file that fixes it is on the access field
           of its own record (settings, part "access"). */
        const field = (i.settings || []).find(f => f.part === 'access') || {};
        const src = typeof i.accessSource === 'string' ? { source: i.accessSource, env: field.env || i.accessEnv, file: field.file || i.accessFile, editable: field.editable } : i.accessSource || {};
        const kind = src.source || src.kind || src.from || 'default';
        return { value: i.access === 'act' ? 'act' : 'read', actions: i.actions || [], kind, env: src.env, file: src.file, fixed: kind === 'environment' || kind === 'file' || src.editable === false };
      };
      const accessBlock = i => {
        const a = accessOf(i); if (!a) return '';
        const where = a.kind === 'environment' ? html`Set in the environment${a.env ? html` (<code>${a.env}</code>)` : ''}.` : a.kind === 'file' ? html`Set in the instance file${a.file ? html` (<code>${a.file}</code>)` : ''}.` : a.kind === 'saved' ? 'Saved in Singularr.' : '';
        const fine = a.actions.length ? where : 'No write actions';
        /* One switch per action: each act passes only while its own action has write access. */
        return html`<section class="st-access"><h4>Access</h4>${a.actions.length ? html`<div class="st-access-list">${a.actions.map(x => html`<div class="st-access-row"><span>${x.label || x.id}</span><div data-access-seg="${x.id}"></div></div>`)}</div>` : ''}
          ${fine ? html`<p class="st-fine">${fine}</p>` : ''}<div data-access-result></div></section>`;
      };
      /* Write access while every action acts, partial while some do. */
      const accessWord = i => {
        const all = i.actions || [];
        if (!all.length) return i.access === 'act' ? 'act' : 'read';
        const acting = all.filter(x => x.access === 'act').length;
        return !acting ? 'read' : acting === all.length ? 'act' : 'partial';
      };
      const roleHref = id => '#tab=integrations' + (id ? '&role=' + encodeURIComponent(id) : '&view=roles');
      /* Access of a role or an integration in the glossary's words: Write access while every action acts, Partial
         write access while some do, Read-only while none does. How many act is the tooltip's (accessCell). */
      const actionsOf = list => list.flatMap(i => (i.actions || []).map(a =>
        MQ.live && ['radarr', 'sonarr'].includes(i.type) && !MQ.managerAction(i, a.id) ? { ...a, access: 'read' } : a));
      function accessSummary(list) {
        const actions = actionsOf(list);
        const on = actions.filter(a => a.access === 'act').length;
        if (!actions.length) return list.some(i => accessWord(i) === 'act') ? 'Write access' : 'Read-only';
        return !on ? 'Read-only' : on === actions.length ? 'Write access' : 'Partial write access';
      }
      const accessCell = list => {
        const actions = actionsOf(list);
        if (!actions.length) return accessSummary(list);
        return html`<span data-tip="${actions.filter(a => a.access === 'act').length} of ${MQ.plural(actions.length, 'action')} on">${accessSummary(list)}</span>`;
      };
      function addressHost(i) {
        if (!i.address) return '';
        try { return new URL(i.address).host; } catch { return ''; }
      }
      /* An integration type to add: its monogram, name, what it reads, and how many are added. */
      function typeButton(d, t) {
        const count = d.integrations.filter(i => i.type === t.type && i.configured !== false).length;
        const full = t.max && count >= t.max;
        const off = t.available === false || full;
        return html`<button type="button" class="st-cat" data-type="${t.type}"${raw(off ? ' disabled' : '')}>${mono(t.label, t.group)}<span><b>${t.label}</b><small>${t.description || ''}</small></span>${t.available === false ? html`<span class="mq-badge mq-badge--line">Not available</span>` : full ? html`<span class="mq-badge mq-badge--plain">Added</span>` : count ? html`<span class="st-cat-n">${count} added</span>` : ''}</button>`;
      }
      function clientChoices(d, types) {
        if (!types.length) return html`<p>No download clients are available in this build.</p>`;
        return html`<div class="st-addable ar-clients" aria-label="Download client choices">${types.map(t => {
          const added = d.integrations.filter(i => i.type === t.type && i.configured !== false).length;
          const full = t.max && added >= t.max;
          const disabled = t.available === false || full;
          const kind = ['sabnzbd','nzbget'].includes(t.type) ? 'Usenet' : 'Torrents';
          const status = t.available === false ? 'Unavailable' : full ? 'Already connected' :
            added ? 'Add another' : d.editable === false ? 'Setup instructions' : 'Connect';
          return html`<button type="button" class="ar-client" data-type="${t.type}"${raw(disabled ? ' disabled' : '')}>
            <b>${t.label}</b><small>${kind} · ${t.writes?.length ? 'Supports sending' : 'Queue only'}</small>
            <span>${status}${disabled ? '' : icon('right','mq-icon--sm')}</span></button>`;
        })}</div>`;
      }
      /* The types of integration a role takes, in the server's order. */
      const typesOf = (d, r) => (d.types || []).filter(t => r.groups.includes(t.group) && (!r.types || r.types.includes(t.type)));
      const integrationGroups = () => sections.find(s => s.id === 'integrations')?.groups || [];
      const configHref = id => '#tab=integrations&view=config&panel=' + encodeURIComponent(id);
      PANELS.integrations = async slot => {
        /* Live, the libraries are the server's or unknown: a sample's count is never shown as this installation's. */
        const [d, sources, inventory] = await Promise.all([integrationsData(), MQ.live ? MQ.send('GET', '/indexers') : null, MQ.live ? MQ.api('/libraries') : MQ.maybe('libraries.json')]);
        if (!slot.isConnected) return;
        if (d.unavailable) {
          MQ.servicesLine?.(ws, { unavailable: true, services: [], issues: [], gaps: [] });
          const add = slot.closest('.st-body')?.querySelector('[data-add-integration]');
          if (add) { add.disabled = true; add.title = 'Load integrations first'; }
          slot.innerHTML = String(html`<div role="alert">Couldn't load integrations</div><button type="button" class="mq-btn">Retry</button>`);
          $('button', slot).onclick = async e => {
            const retry = e.currentTarget;
            retry.disabled = true;
            cache.delete('integrations.json');
            try {
              await PANELS.integrations(slot);
              if (!slot.isConnected || !openers.integration) return;
              if (add) { add.disabled = false; add.removeAttribute('title'); }
              openFromHash();
            } finally {
              retry.disabled = false;
            }
          };
          return;
        }
        /* The direct indexers; unknown (null) when the server does not list them. The demo has none. */
        let feeds = !MQ.live ? [] : sources?.ok && Array.isArray(sources.data) ? sources.data : null;
        /* path: the default a new library starts with. rolePath: who manages the libraries there are, which the
           roles are read by. */
        const path = MQ.stack.pathOf(d);
        const rolePath = MQ.stack.pathIn(d, inventory?.libraries);
        const nativeLibraries = Array.isArray(inventory?.libraries) ? inventory.libraries.filter(l => l.management === 'native').length : null;
        let roles = [];
        /* The sidebar's Services line counts the required roles that need attention, as Home does. */
        const build = () => {
          roles = MQ.stack.build({ path: rolePath, integrations: d.integrations, types: d.types, feeds, placementWorker: d.placementWorker, nativeImport: d.nativeImport, portal: ws.portal });
          MQ.servicesLine?.(ws, MQ.stack.inventory(roles));
        };
        build();
        /* A role's count; none where what fills it could not be read. */
        const roleLabel = r => html`<span>${r.label}</span><small>${r.state === 'unknown' ? '' : r.count}</small>${r.attention ? html`<span class="st-role-alert" aria-label="Needs attention">!</span>` : ''}`;
        const navItem = r => html`<a href="${roleHref(r.id)}" data-role-nav="${r.id}">${roleLabel(r)}</a>`;
        const updateSidebar = () => {
          for (const a of $$('.mq-nav-nested[data-role-nav]')) {
            const r = roles.find(r => r.id === a.dataset.roleNav);
            if (r) a.innerHTML = String(roleLabel(r));
          }
        };
        slot.innerHTML = String(html`<div class="st-role-layout"><nav class="st-role-nav" aria-label="Integration roles"><a href="${roleHref('')}" data-role-nav=""><span>Overview</span></a>${roles.map(navItem)}</nav><section class="st-role-main" data-role-main></section></div>`);
        const extra = MQ.el('<div hidden></div>');
        slot.append(extra);
        const onCheck = i => {
          const source = d.integrations.find(x => x.id === i.id);
          if (!source || !slot.isConnected) return;
          Object.assign(source, { state: i.state, detail: i.detail, lastCheck: i.lastCheck });
          build();
          repaintNav();
          jobsView?.repaint(d.integrations);
        };
        const services = MQ.serviceList(slot, { path: rolePath, roleHref, runCheck, mono, accessSummary, countLabel, onCheck, testing });
        testResult = services.tested;
        let shown = null, jobsView = null;
        /* Who does each job: read once for this page, drawn as the Who does what view and counted in the header. */
        const jobsKept = {};
        const jobsKnown = () => ({ d, libraries: inventory?.libraries, feeds, portal: ws.portal });
        MQ.jobs.line($('[data-jobs-line]', slot), jobsKnown(), jobsKept);
        MQ.jobs.follow('parts', services.parts, jobsKnown(), jobsKept);
        if (MQ.takeover.may()) MQ.jobs.follow('offer', model => { const el = $('[data-takeover-offer]', slot); if (el) MQ.takeover.notice(el, model); }, jobsKnown(), jobsKept);
        /* A job taken over or given back changes libraries and permissions: what this page holds of them is read again. */
        const taken = async e => {
          if (MQ.takeover.running(e.detail)) return;
          if (!slot.isConnected) { removeEventListener('mq:takeover', taken); return; }
          cache.delete('integrations.json');
          cache.delete('libraries.json');
          const [now, libs] = await Promise.all([integrationsData(), MQ.api('/libraries')]);
          if (!slot.isConnected || !now || !libs) return;
          for (const i of d.integrations) Object.assign(i, now.integrations.find(x => x.id === i.id));
          if (inventory) Object.assign(inventory, libs);
          MQ.jobs.line($('[data-jobs-line]', slot), jobsKnown(), jobsKept);
        };
        addEventListener('mq:takeover', taken);
        const section = $('[data-role-main]', slot);
        const add = slot.closest('.st-body')?.querySelector('[data-add-integration]');
        const pageActions = add?.parentElement;
        const syncJobs = async id => {
          const jobs = (await get('jobs.json'))?.jobs || [];
          if (!slot.isConnected || shown !== id) return;
          $$('[data-next-sync]', section).forEach(cell => {
            const next = jobs.filter(j => j.integration === cell.dataset.nextSync && j.nextRun).map(j => j.nextRun).sort()[0];
            cell.textContent = next ? `Next ${fmt.time(next)}` : '';
            if (next) cell.title = fmt.datetime(next);
          });
        };
        /* Who fills a role: Singularr where it is built in, each service with its state (MQ.stack.stateOf, as Home
           shows it), the direct indexers; under them the line of what the role does here. None only where the role is
           known to be empty. */
        const fillCell = r => html`<div class="mq-cell-two st-fill"><span class="st-role-services">${r.builtIn ? MQ.stateDot('builtin', 'Singularr') : ''}${r.feeds.length ? html`<span>${MQ.plural(r.feeds.length, 'direct indexer')}</span>` : ''}${r.services.map(i => MQ.stateDot(MQ.stack.stateOf(r, i), i.name))}${!r.builtIn && !r.services.length && !r.feeds.length && r.state !== 'unknown' ? html`<span class="faint">${r.state === 'managed' ? 'Managers' : 'None'}</span>` : ''}</span>${r.line ? html`<small>${r.line}</small>` : ''}</div>`;
        const fillWords = r => [r.builtIn ? 'Singularr' : '', r.feeds.length ? MQ.plural(r.feeds.length, 'direct indexer') : '', ...r.services.map(i => i.name)].filter(Boolean).join(', ');
        /* What Singularr does in a built-in role, with the facts behind it. */
        const selfFacts = r => {
          const server = MQ.mediaServer(d.integrations.filter(i => i.configured !== false));
          const enabled = (feeds || []).filter(f => f.enabled !== false).length;
          const pairs = {
            catalog: [['Singularr libraries', nativeLibraries == null ? '' : html`<a class="mq-link" href="#tab=libraries">${MQ.plural(nativeLibraries, 'library', 'libraries')}</a>`]],
            search: [['Direct indexers', feeds ? html`<a class="mq-link" href="${roleHref('indexers')}">${fmt.num(enabled)} enabled</a>` : ''], ['Indexer managers', r.services.length ? '' : MQ.stack.listWords(d.integrations.filter(i => i.group === 'indexers' && i.configured !== false).map(i => i.name))]],
            import: [['Placement worker', d.placementWorker ? 'Configured' : 'Not configured'], ['Singularr libraries', nativeLibraries == null ? '' : fmt.num(nativeLibraries)]],
            requests: [['Request site', ws.portal?.url ? html`<a class="mq-link" href="${ws.portal.url}">${addressHost({ address: ws.portal.url }) || ws.portal.url}</a>` : html`<a class="mq-link" href="${MQ.requestSiteHome() ? MQ.to('requests', null, { tab: 'portal' }) : '#tab=portal'}">Not set</a>`]],
            playback: [['Media server', server ? server.name : 'Not configured'], ['Plays', html`<a class="mq-link" href="${MQ.to('stats')}">${width.matches ? 'Playback' : 'Statistics'}</a>`]],
          }[r.id] || [];
          return pairs.length ? MQ.facts(pairs, 'mq-facts--wide') : '';
        };
        const selfBlock = r => html`<section class="mq-panel st-group st-self" aria-label="Singularr"><header class="st-ghead"><div><h3>Singularr</h3>${r.line ? html`<p>${r.line}</p>` : ''}</div><span class="st-ghead-lock">Built in</span></header>${selfFacts(r)}</section>`;
        /* The integrations a role takes, with what adding one changes: optional where Singularr fills the role or
           where it is not required. */
        const addBlock = r => {
          const kinds = typesOf(d, r);
          if (!r.adds || !kinds.length) return '';
          const optional = r.builtIn || !r.required || r.id === 'indexers';
          /* The server says per type whether configuring one selects the Connected stack. */
          const switches = path === 'native' && kinds.some(t => t.selectsConnected);
          return html`<section class="st-addable" aria-labelledby="st-addable-h"><h3 id="st-addable-h">${optional ? 'Optional integrations' : 'Available integrations'}</h3><p class="mq-section-note">${r.adds}${switches ? html`<br>Adds an external manager` : ''}</p><div class="st-catalog">${kinds.map(t => typeButton(d, t))}</div></section>`;
        };
        const repaintNav = () => {
          updateSidebar();
          const nav = $('.st-role-nav', slot);
          for (const r of roles) {
            const a = $(`[data-role-nav="${r.id}"]`, nav);
            if (a) a.outerHTML = String(navItem(r));
          }
          $$('[data-role-nav]', slot).forEach(a => { if (a.dataset.roleNav === shown) a.setAttribute('aria-current', 'page'); });
        };
        renderRole = (refresh = false) => {
          const r = roles.find(x => x.id === MQ.stack.role(MQ.hash.get('role'))?.id);
          const id = r?.id || '';
          const desktop = width.matches;
          const panel = MQ.hash.get('panel');
          const guide = desktop && !r && MQ.hash.get('view') === 'takeover' && MQ.takeover.may() && MQ.hash.get('from');
          const mode = !desktop || r ? 'roles' : guide ? 'takeover' : MQ.integrationDestination({ view: MQ.hash.get('view'), panel });
          services(roles, mode, refresh);
          const key = mode === 'roles' ? id : mode === 'config' ? 'config:' + (panel || '') : mode === 'paths' ? 'paths:' + (MQ.hash.get('check') || '') : mode === 'takeover' ? 'takeover:' + guide : mode;
          // The guide reads for itself what it shows: a fresh list of services does not start it again.
          if (key === shown && mode === 'takeover') return;
          if (key === shown && !refresh) return;
          shown = key;
          const body = slot.closest('.st-body');
          if (body) $$(':scope > [data-group]', body).forEach(el => {
            el.hidden = (desktop ? mode !== 'config' : !!r) && !dirty() && !(r?.id === 'metadata' && el.dataset.group === 'metadata');
          });
          extra.hidden = !['config', 'paths', 'takeover'].includes(mode);
          if (mode === 'config') {
            const groups = integrationGroups();
            extra.innerHTML = String(html`<div class="sv-config"><h2>Configuration</h2>
              <p>For one connection or its permissions, choose Manage in <a class="mq-link" href="#tab=integrations">Services</a>.</p>
              ${groups.length ? html`<nav class="sv-steps" aria-label="Configuration sections">${groups.map(g => html`<a class="mq-btn mq-btn--sm" href="${configHref(g.id)}">${g.label}</a>`)}</nav>` : html`<p>No shared settings available.</p>`}</div>`);
            const target = $$(':scope > [data-group]', body).find(el => el.dataset.group === panel);
            if (target) {
              target.tabIndex = -1;
              target.focus({ preventScroll: true });
              target.scrollIntoView({ block: 'start' });
            }
          } else if (mode === 'paths') {
            extra.innerHTML = String(MQ.pathGuide(path, sections));
            jobsView = MQ.jobs.mount($('[data-jobs-slot]', extra), jobsKnown(), jobsKept);
            MQ.pathImpact?.mount(extra);
            const check = $('[data-library-check]', extra);
            if (MQ.live) MQ.libraryCheck(check, { inventory, d, roles, feeds, ws, roleHref });
            else check.remove();
          } else if (mode === 'takeover') {
            const host = document.createElement('div');
            extra.replaceChildren(host);
            MQ.takeover.mount(host, guide);
          } else extra.replaceChildren();
          // Keep one keyboard target. Return it to the heading before replacing a role.
          if (add) {
            if (add.parentElement !== pageActions) pageActions.append(add);
            add.dataset.addIntegration = id;
            add.classList.toggle('mq-btn--primary', !r?.builtIn && !r?.leavesNative);
            const clients = desktop && id === 'downloads';
            add.innerHTML = String(html`${icon('plus', 'mq-icon--sm')}${clients ? 'Add download client' : 'Add integration'}`);
            add.disabled = !!clients && !typesOf(d, r).some(t => t.available !== false &&
              (!t.max || d.integrations.filter(i => i.type === t.type && i.configured !== false).length < t.max));
          }
          $$('[data-role-nav]', slot).forEach(a => {
            if (mode === 'roles' && a.dataset.roleNav === id) a.setAttribute('aria-current', 'page'); else a.removeAttribute('aria-current');
          });
          if (mode !== 'roles') return;
          /* A role Singularr does not fill says here what happens in it (its status and line), as its row does. */
          const lineOf = x => (!x.builtIn && x.line ? html`<p class="st-role-line">${MQ.stack.status(x)}<span>${x.line}</span></p>` : '');
          section.innerHTML = String(html`<div class="mq-section-head"><h2 tabindex="-1">${r?.label || 'Overview'}</h2>${r?.required ? html`<span class="mq-badge mq-badge--line">Required</span>` : ''}</div>
            <p class="mq-section-note">${desktop && id === 'downloads' ? 'Use a separate torrent or Usenet client. Browsing and playback work without one.' : r ? r.note : desktop ? `New libraries start with ${path === 'native' ? 'Singularr' : 'Radarr or Sonarr'}` : `Workspace default · ${path === 'native' ? 'Singularr' : 'External managers'}`}</p>${r ? lineOf(r) : ''}<div data-result aria-live="polite"></div>
            ${desktop && id === 'processing' ? html`<div class="mq-row">
              ${MQ.permits('processing') ? html`<a class="mq-btn" href="${MQ.to('processing')}">Open Processing</a>` : ''}
              ${integrationGroups().some(g => g.id === 'processing') ? html`<a class="mq-btn" href="${configHref('processing')}">Processing settings</a>` : ''}
            </div>` : ''}
            ${r?.builtIn ? selfBlock(r) : ''}<div data-role-table></div>${r ? addBlock(r) : ''}`);
          if (desktop && r && add) $('.mq-section-head',section).append(add);
          const host = $('[data-role-table]', section);
          if (desktop && id === 'requests' && MQ.live && MQ.caller?.kind === 'owner') {
            host.before(MQ.el(html`<div class="st-viewer-setup"><div class="mq-row"><a class="mq-btn" href="${MQ.to('requests',null,{tab:'portal'})}">Request site</a>
              ${MQ.takeover.may() ? d.integrations.filter(i => i.type === 'seerr' && MQ.takeover.takes(i)).map(i => html`<a class="mq-btn" href="${MQ.takeover.href(i.id)}">Take requests over from ${i.name}</a>`) : ''}</div>
              <p>People can ask in Singularr, with nothing else to run, or keep asking in Seerr.</p></div>`));
          }
          if (desktop && MQ.live && id === 'downloads') {
            const overview = document.createElement('div');
            host.before(overview);
            MQ.acquisitionRoutes(overview, 'clients', d, clientChoices(d, typesOf(d,r)));
          }
          if (!r) {
            MQ.table(host, { id: 'integration-roles', rows: roles, noun: 'role', pageSize: 0, api: 'GET /api/v1/integrations',
              searchPlaceholder: 'Filter roles or services', search: x => [x.label, x.line, fillWords(x)].join(' '),
              views: [{ id: 'all', label: 'All' }, { id: 'attention', label: 'Affected roles', filter: x => x.attention }, { id: 'builtin', label: 'Built in', filter: x => x.builtIn },
                { id: 'read', label: 'Read-only', filter: x => x.working.length && accessSummary(x.working) === 'Read-only' }, { id: 'off', label: 'Off', filter: x => x.state === 'off' }],
              columns: [
                { key: 'label', label: 'Role', always: true, m: 'main', render: x => html`<div class="mq-cell-two"><a class="mq-link" href="${roleHref(x.id)}">${x.label}</a>${x.required ? html`<small>Required</small>` : ''}</div>` },
                { key: 'fill', label: 'Filled by', m: 'sub', value: fillWords, render: fillCell },
                { key: 'state', label: 'Status', m: 'side', value: x => x.word, render: x => MQ.stack.status(x) },
                { key: 'access', label: 'Access', m: 'sub', value: x => (x.working.length ? accessSummary(x.working) : ''), render: x => (x.working.length ? accessCell(x.working) : '') },
                { key: 'checked', label: 'Last checked', type: 'rel', m: 'hide' },
              ], onRow: x => { location.hash = roleHref(x.id); } });
            return;
          }
          if (id === 'indexers' && MQ.live) {
            const direct = document.createElement('section');
            host.before(direct);
            MQ.nativeIndexers.mount(direct, rows => {
              feeds = rows;
              build();
              repaintNav();
              services.gaps(roles);
            });
            if (!r.services.some(i => i.configured !== false)) return;
            const heading = document.createElement('h3'); heading.textContent = 'Indexer managers'; host.before(heading);
          }
          if (!r.services.length) {
            if (desktop && MQ.live && id === 'downloads') return;
            if (r.required && !r.builtIn) host.innerHTML = String(MQ.empty({ server: 'No media server', downloads: 'No download client', catalog: 'No manager', search: 'No manager', import: 'No manager' }[id] || 'Not configured', '', 'plug'));
            return;
          }
          if (r.builtIn) { const heading = document.createElement('h3'); heading.textContent = 'Integrations'; host.before(heading); }
          MQ.table(host, { id: 'int-' + id, rows: r.services, pageSize: 0, noun: 'integration', api: 'GET /api/v1/integrations', searchPlaceholder: 'Filter services',
            columns: [
              { key: 'name', label: 'Integration', always: true, render: i => html`<span class="st-int">${mono(i.typeLabel || i.type, i.group)}<span class="mq-cell-two"><a href="${roleHref(id)}&open=${encodeURIComponent(i.id)}">${i.name}</a><small>${MQ.join([i.typeLabel, i.version], ' · ')}</small></span></span>` },
              { key: 'state', label: 'Status', m: 'side', value: i => MQ.state(MQ.stack.stateOf(r, i)).label, render: i => { const s = MQ.stack.stateOf(r, i); return html`<div class="mq-cell-two"><span data-state-of="${i.id}">${MQ.stateDot(s)}</span><small>${s === 'ok' ? (i.lastCheck ? ago(i.lastCheck) : '') : i.detail}</small></div>`; } },
              { key: 'access', label: 'Access', m: 'sub', value: i => accessSummary([i]), render: i => accessCell([i]) },
              { key: 'lastSync', label: 'Sync', render: i => html`<div class="mq-cell-two"><span>${ago(i.lastSync)}</span><small data-next-sync="${i.id}"></small></div>` },
              { key: 'address', label: 'Host', value: addressHost, cls: 'c-dim' },
              { key: 'actions', label: 'Actions', m: 'sub', sort: false, render: i => html`<div class="mq-row">${desktop ? html`<a class="mq-link" href="${roleHref(id)}&open=${encodeURIComponent(i.id)}" aria-label="Manage ${i.name}">Manage</a>` : ''}${(['prowlarr', 'jackett', 'placement'].includes(i.type) ? ['test'] : ['test', 'sync']).map(action => html`<button type="button" class="mq-btn mq-btn--sm" data-run-check="${action}" data-service="${i.id}" aria-label="${action === 'test' ? 'Test' : 'Sync'} ${i.name}"${raw(action === 'sync' && !MQ.permits('library', 'singularr', 'jobs') ? ' disabled title="Sync requires permission to run jobs"' : !MQ.live || i.configured === false ? ' disabled' : '')}>${action === 'test' ? 'Test' : 'Sync'}</button>`)}</div>` },
            ], onRow: i => openIntegration(i.id), onShow: () => { syncJobs(id); } });
        };
        section.addEventListener('click', e => {
          const button = e.target.closest('[data-run-check]');
          if (button) {
            const i = d.integrations.find(i => i.id === button.dataset.service);
            if (i) runCheck(button, i, button.dataset.runCheck, section);
            return;
          }
          const kind = e.target.closest('.st-addable [data-type]');
          if (kind && !kind.disabled) integrationForm(d, d.typeMap.get(kind.dataset.type));
        });
        openers.integration = openIntegration;
        const width = matchMedia('(min-width: 901px)');
        const update = () => {
          if (slot.isConnected) { updateSidebar(); renderRole?.(true); }
          else width.removeEventListener('change', update);
        };
        width.addEventListener('change', update);
        releaseView = () => width.removeEventListener('change', update);
        updateSidebar();
        renderRole();
      };
      PANELS.integrations.place = 'top';
      async function showIndexers(host, id, manager) {
        const list = host.querySelector('[data-indexer-list]');
        const refresh = host.querySelector('button');
        refresh.disabled = true;
        list.setAttribute('aria-busy', 'true');
        list.textContent = 'Checking indexers…';
        const base = '/integrations/' + encodeURIComponent(id);
        const [result, collected] = await Promise.all([base + '/indexers', base + '/collection'].map(path => MQ.send('GET', path, undefined, undefined, { cache: 'no-store' })));
        if (!host.isConnected) return;
        refresh.disabled = false;
        list.removeAttribute('aria-busy');
        if (!result.ok || !Array.isArray(result.data?.indexers)) {
          list.innerHTML = String(MQ.callout('Couldn’t load indexers', result.data?.detail || 'Check the connection and try again.', 'warn'));
          return;
        }
        const inventory = result.data;
        const pair = (first, a, second, b) => {
          if (first === null || second === null) {
            return [first === true ? a : first == null ? a + ' unknown' : '', second === true ? b : second == null ? b + ' unknown' : ''].filter(Boolean).join(' · ') || 'None';
          }
          return [first && a, second && b].filter(Boolean).join(' · ') || 'None';
        };
        if (!inventory.indexers.length) {
          list.textContent = `No indexers configured in ${manager}.`;
          return;
        }
        /* The indexers whose newest releases are collected: chosen here, saved together. One no longer in the manager
           stays listed until it is left out. */
        const collection = collected.ok && Array.isArray(collected.data?.indexers) ? collected.data : null;
        const reads = new Map((collection?.indexers || []).map(s => [s.indexer, s]));
        const gone = [...reads.values()].filter(s => !inventory.indexers.some(row => row.id === s.indexer))
          .map(s => ({ id: s.indexer, name: s.name, gone: true, enabled: false, profileKnown: true, movies: null, shows: null, interactive: null, automatic: null }));
        const rows = [...inventory.indexers, ...gone].map(row => ({
          ...row,
          media: pair(row.movies, 'Movies', row.shows, 'TV'),
          episodeDetail: row.shows ? row.episodes === true ? 'Season and episode search' : row.episodes === false ? 'No episode parameters' : 'Episode parameters unknown' : '',
          modes: pair(row.interactive, 'Interactive', row.automatic, 'Automatic'),
          availability: row.gone ? `Not in ${manager}` : !row.enabled ? 'Disabled' : row.unavailableUntil ? 'Paused until ' + new Date(row.unavailableUntil).toLocaleString() : !inventory.statusAvailable ? 'Availability unknown' : !row.profileKnown ? 'Sync profile unknown' : 'Enabled',
        }));
        list.replaceChildren();
        const chosen = new Set(reads.keys());
        const mayCollect = MQ.permits('settings', 'singularr', 'indexers');
        const table = document.createElement('div');
        if (collection) list.append(collectBar(chosen));
        list.append(table);
        function collectBar(chosen) {
          const every = [...new Set([10, 15, 30, 60, 120, 360, collection.intervalMinutes])].sort((a, b) => a - b);
          const bar = MQ.el(html`<div class="st-collect" data-collection><div class="mq-row">
            <label class="mq-field"><span>Read new releases</span><select class="mq-select" data-every${raw(mayCollect ? '' : ' disabled')}>${every.map(n => html`<option value="${n}"${raw(n === collection.intervalMinutes ? ' selected' : '')}>${n < 60 ? `Every ${n} minutes` : n === 60 ? 'Every hour' : `Every ${n / 60} hours`}</option>`)}</select></label>
            ${mayCollect ? html`<button type="button" class="mq-btn mq-btn--sm" data-all>Choose all</button><button type="button" class="mq-btn mq-btn--sm mq-btn--primary" data-save-collection disabled>Save</button>` : ''}</div>
            <small data-collection-note role="status"></small></div>`);
          const note = $('[data-collection-note]', bar), save = $('[data-save-collection]', bar), all = $('[data-all]', bar), select = $('[data-every]', bar);
          const usable = rows.filter(row => row.enabled && !row.gone);
          const say = () => {
            const changed = chosen.size !== reads.size || [...chosen].some(n => !reads.has(n)) || (chosen.size && Number(select.value) !== collection.intervalMinutes);
            if (save) save.disabled = !changed;
            if (all) all.textContent = usable.every(row => chosen.has(row.id)) ? 'Choose none' : 'Choose all';
            const day = Math.ceil(1440 / Number(select.value));
            note.textContent = chosen.size ? `${MQ.plural(chosen.size, 'indexer')}, ${day} reads a day each` : 'New releases are found by searching only';
          };
          bar.say = say;
          select.addEventListener('change', say);
          all?.addEventListener('click', () => {
            const none = usable.every(row => chosen.has(row.id));
            for (const row of usable) none ? chosen.delete(row.id) : chosen.add(row.id);
            for (const box of table.querySelectorAll('[data-collect]')) box.checked = chosen.has(Number(box.dataset.collect));
            say();
          });
          save?.addEventListener('click', async () => {
            save.disabled = true;
            const body = { indexers: [...chosen], known: [...reads.keys()], intervalMinutes: Number(select.value) };
            const reply = await MQ.send('PUT', base + '/collection', body);
            if (!host.isConnected) return;
            if (!reply.ok) { note.textContent = reply.data?.detail || 'Couldn’t save the choice.'; save.disabled = false; return; }
            MQ.toast('New releases saved', 'ok');
            showIndexers(host, id, manager);
          });
          table.addEventListener('change', e => {
            const box = e.target.closest('[data-collect]');
            if (!box) return;
            chosen[box.checked ? 'add' : 'delete'](Number(box.dataset.collect));
            say();
          });
          say();
          return bar;
        }
        const READ = { 'Awaiting first collection': 'Not read yet', 'Initial snapshot': 'Read', 'Overlap observed': 'Read', 'Coverage gap': 'Some releases missed' };
        const readOf = row => {
          const s = reads.get(row.id);
          if (!s) return '';
          if (s.quietSince) return 'Nothing new since ' + fmt.datetime(s.quietSince);
          return MQ.join([READ[s.coverage] || s.coverage, s.lastSuccess ? fmt.time(s.lastSuccess) : ''], ' · ');
        };
        MQ.table(table, {
          id: 'indexers-' + id, rows, toolbar: rows.length > 5, sticky: false, pageSize: 0,
          sort: { key: 'name', dir: 'asc' }, searchPlaceholder: 'Filter indexers',
          search: row => [row.name, row.protocol, row.media, row.episodeDetail, row.modes, row.availability].join(' '),
          empty: { title: 'No matching indexers', text: '', icon: 'search' },
          columns: [
            { key: 'name', label: 'Indexer', m: 'main', render: row => html`<strong>${row.name}</strong><small>${row.protocol || 'Protocol unknown'}</small>` },
            { key: 'media', label: 'Media', m: 'sub', render: row => html`<span>${row.media}</span>${row.episodeDetail ? html`<small>${row.episodeDetail}</small>` : ''}` },
            { key: 'modes', label: 'Search modes', m: 'side', render: row => html`<span>${row.modes}</span><small>${row.availability}</small>` },
            ...(collection ? [{ key: 'collect', label: 'New releases', m: 'sub', sort: false, render: row => html`<label class="st-collect-pick"><input type="checkbox" data-collect="${row.id}" aria-label="New releases from ${row.name}"${raw(chosen.has(row.id) ? ' checked' : '')}${raw(mayCollect ? '' : ' disabled')}><small${raw(reads.get(row.id)?.quietSince ? ' class="tone-warn"' : '')}>${readOf(row)}</small></label>` }] : []),
          ],
        });
      }
      async function integrationDetail(id) {
        if (MQ.live) { const j = await MQ.api('/integrations/' + encodeURIComponent(id)); return j && Array.isArray(j.settings) ? j : null; }
        return MQ.maybe(`integrations/${id}.json`);
      }
      function connectionHelp(i, fields, plexManage, locked) {
        const editable = fields.some(f => f.editable && !f.withheld);
        const file = i.source === 'file';
        const external = file || i.source === 'environment';
        const related = integrationGroups().filter(g => (i.group === 'metadata' && g.id === 'metadata')
          || (i.type === 'radarr' && g.id === 'movieImports') || (i.type === 'qbittorrent' && g.id === 'downloads') || (i.group === 'processing' && g.id === 'processing')
          || (g.id === 'connections' && i.group !== 'metadata'));
        const manager = MQ.live && MQ.caller?.kind === 'owner' && ['radarr', 'sonarr'].includes(i.type);
        const workspaceKey = manager && MQ.managerConnection.local(fields);
        const note = workspaceKey ? 'Edit the workspace key for this instance. The installation fixes its address and read-only access.'
          : manager ? (file ? 'The instance file fixes this address. The application environment supplies the key.' : 'The application environment controls this connection.') + ' Open Edit connection for the exact settings and recovery steps.'
          : plexManage ? 'Use Manage Plex connection to review the server and sign-in.'
          : editable ? (locked ? 'Your account can view this connection.' : 'Edit available fields in Connection below. Save applies them to this workspace.')
          : external ? (file ? 'Edit the service address in the instance file. Update its credential in the application environment.'
            : 'Edit the connection in the application environment.') + ' Restart Singularr with the updated configuration, then select Test.'
          : 'This connection is read-only here.';
        return html`<section class="sv-edit"><h3>Connection settings</h3><p>${note}</p>
          ${i.actions?.length ? html`<p>Access controls individual actions. Changing access leaves the connection and service settings unchanged.</p>` : ''}
          <div class="sv-steps">${manager ? html`<button class="mq-btn mq-btn--sm" type="button" data-maintain-manager>Edit connection</button>` : ''}${fields.length ? html`<button class="mq-link" type="button" data-connection-fields>${editable && !locked ? 'Edit connection' : 'View connection'} ${icon('down', 'mq-icon--sm')}</button>` : ''}
            ${related.map(g => html`<a class="mq-link" href="${configHref(g.id)}">${g.label} ${icon('right', 'mq-icon--sm')}</a>`)}</div></section>`;
      }
      async function openIntegration(id) {
        const read = ++detailRead;
        const linked = MQ.hash.get('open') === id;
        const stale = () => read !== detailRead || drawn !== 'integrations' || (linked && MQ.hash.get('open') !== id);
        let d = await integrationsData();
        if (stale()) return;
        // A route recheck can discover a service added since Settings opened.
        if (MQ.live && matchMedia('(min-width: 901px)').matches && !d.integrations.some(i => i.id === id)) {
          cache.delete('integrations.json');
          d = await integrationsData();
          if (stale()) return;
        }
        if (d.unavailable) return;
        const base = d.integrations.find(i => i.id === id);
        if (!base) { MQ.toast(`Integration ${id} not found`, 'warn'); MQ.hash.set({ open: null }); return; }
        const det = (await integrationDetail(id)) || {};
        const desktop = matchMedia('(min-width: 901px)').matches;
        if (stale()) return;
        const onClose = () => { MQ.table.unmark(); if (MQ.hash.get('open') === id) MQ.hash.set({ open: null }); };
        if (desktop && MQ.live && (!Array.isArray(det.settings) || det.id !== id || det.type !== base.type)) {
          const failed = MQ.drawer({
            title: `Manage ${base.name}`, cls: 'st-drawer', onClose,
            body: MQ.callout('Connection settings unavailable', 'Could not verify the settings for this service. Try again.', 'warn'),
            foot: html`<button type="button" class="mq-btn" data-retry>Retry</button>`,
          });
          failed.el.dataset.integration = id;
          if (!linked) MQ.hash.set({ open: id });
          $('[data-retry]', failed.el).onclick = () => { failed.close(); MQ.hash.set({ open: id }); };
          return;
        }
        const i = { ...base, ...det, typeLabel: base.typeLabel, group: base.group };
        const t = d.typeMap.get(i.type) || {};
        const plexManage = i.type === 'plex' && MQ.plexConnection.available() && await MQ.plexConnection.read().then(Boolean, () => true);
        let fields = (det.settings || []).map(f => ({ ...f }));
        if (!fields.length && base.demo) fields = (t.fields || []).map(f => ({ ...f, key: `integrations.${id}.${f.key}`, value: demo.all()[`integrations.${id}.${f.key}`] ?? null, set: !!demo.all()[`integrations.${id}.${f.key}`], source: 'saved', editable: true }));
        MQ.cfg.applyDemo(fields);
        /* What is saved for one of these is changed in the dialog of its own. */
        const service = MQ.serviceConnection.owns(i);
        if (service && i.source !== 'environment') fields = [];
        const conn = { id: `int-${id}-connection`, label: 'Connection', help: i.source === 'environment' ? 'Set in the environment' : i.source === 'file' ? 'Set in the instance file' : '', fields: fields.filter(f => (f.part || 'connection') === 'connection') };
        const sched = { id: `int-${id}-schedule`, label: 'Sync schedule', fields: fields.filter(f => f.part === 'schedule') };
        const local = action => !MQ.live || MQ.permits('settings', 'singularr', action);
        const editor = desktop && conn.fields.length && sched.fields.length
          ? [{ ...conn, label: 'Connection and schedule', fields: [...conn.fields, ...sched.fields] }]
          : [conn, sched].filter(g => g.fields.length);
        const locked = !local('settings');
        const canSync = MQ.permits('library', 'singularr', 'jobs');
        const readOnly = i.actions?.length ? accessSummary([i]) === 'Read-only' : i.access ? i.access !== 'act' : (ws.mode || 'observe') === 'observe';
        const writes = i.writes || [];
        const checkAvailability = i.configured === false ? raw(' disabled title="Complete the connection settings first"') : MQ.live ? '' : MQ.off();
        if (stale()) return;
        const dr = MQ.drawer({
          title: desktop ? `Manage ${i.name}` : i.name, sub: String(subOf(i)), wide: true, cls: 'st-drawer',
          art: mono(i.typeLabel || i.type, i.group),
          head: html`<div class="mq-row st-dhead">${MQ.badge(MQ.stack.stateOf(null, i))}<span class="muted">${i.configured === false ? 'Not configured' : i.detail || ''}</span>${opensAt(i)}</div>`,
          body: html`<div data-result></div>
            ${i.error ? html`<div>${MQ.callout(i.state === 'down' ? 'Not responding' : 'Responding with errors', i.detail || '', i.state === 'down' ? 'bad' : 'warn')}<details class="mq-why"><summary>Details</summary><code>${i.error}</code></details></div>` : ''}
            ${service ? MQ.serviceConnection.section(i, MQ.live && MQ.caller?.kind === 'owner') : desktop ? connectionHelp(i, conn.fields, plexManage, locked) : ''}
            ${plexManage ? html`<a class="mq-btn" href="#tab=general&panel=plex" data-pc-manage>Manage Plex connection</a>` : ''}
            ${MQ.INDEXER_MANAGERS[i.type] && MQ.live && i.configured ? html`<section class="st-indexers" aria-label="${MQ.INDEXER_MANAGERS[i.type]} indexers" data-indexers><header><h4>Indexers</h4><button type="button" class="mq-btn mq-btn--ghost">Refresh indexers</button></header><div data-indexer-list aria-live="polite"></div></section>` : ''}
            ${!local('access') && i.actions?.length ? html`<p class="st-fine">Your account cannot change action permissions.</p>` : ''}
            ${accessBlock(i)}
            ${locked && editor.length ? html`<p class="st-fine">Your account can view connection settings. Saving requires settings access.</p>` : ''}
            <div class="st-dgroups">${editor.map(g => group(g, { flush: true, locked }))}</div>
            ${i.type !== 'placement' && !service && !conn.fields.length && !sched.fields.length ? html`<p class="st-fine mt-3">${MQ.live ? 'No connection fields' : ''}</p>` : ''}
            ${i.type === 'placement' && i.actions?.length ? '' : html`<div class="st-dgrid">
              <div><h4>Reads</h4>${(i.reads || []).length ? html`<ul class="st-ticks">${i.reads.map(r => html`<li>${icon('eye', 'mq-icon--sm')}${r}</li>`)}</ul>` : html`<p class="muted">None</p>`}</div>
              <div><h4>Writes</h4>${writes.length ? html`<ul class="st-ticks st-ticks--off">${writes.map(r => html`<li>${icon('lock', 'mq-icon--sm')}${r}</li>`)}</ul>${readOnly ? html`<p class="st-fine">Read-only</p>` : ''}` : html`<p class="muted">None</p>`}</div>
            </div>`}
            <h4>Recent checks</h4><div data-log></div>
            <h4>Details</h4>${MQ.facts([['Type', i.typeLabel], ['ID', html`<code>${i.id}</code>`], ['Version', i.version], ['Items', countsText(i)], ['Last synced', i.lastSync ? ago(i.lastSync) : ''], ['Last checked', i.lastCheck ? ago(i.lastCheck) : ''], ['Latency', i.latencyMs != null ? html`<span class="st-lat">${spark(i.latency)}<span class="num">${fmt.num(i.latencyMs)} ms</span></span>` : '']], 'st-dfacts')}`,
          foot: html`<button type="button" class="mq-btn" data-test="${i.id}"${checkAvailability}>${icon('bolt', 'mq-icon--sm')}Test</button>${service || ['prowlarr', 'jackett', 'placement'].includes(i.type) ? '' : html`<button type="button" class="mq-btn" data-sync="${i.id}"${canSync ? checkAvailability : raw(' disabled title="Sync requires permission to run jobs"')}>${icon('refresh', 'mq-icon--sm')}Sync now</button>`}<span class="mq-spacer"></span><button type="button" class="mq-btn mq-btn--ghost" data-close>Close</button>`,
          onClose,
        });
        dr.el.dataset.integration = id;
        $('[data-service-connect]', dr.el)?.addEventListener('click', () => MQ.serviceConnection.open(i.type, {
          onSaved: view => { dr.close(); connectionChanged(i.type, view); },
        }));
        $('[data-maintain-manager]', dr.el)?.addEventListener('click', () => MQ.managerConnection.open(i, conn.fields, dr.el));
        $('[data-connection-fields]', dr.el)?.addEventListener('click', () => {
          const group = $('.st-dgroups .st-group', dr.el);
          group.tabIndex = -1;
          group.focus({ preventScroll: true });
          group.scrollIntoView({ block: 'start' });
        });
        if (MQ.hash.get('open') !== id) MQ.hash.set({ open: id });
        $('[data-pc-manage]', dr.el)?.addEventListener('click', e => {
          e.preventDefault(); dr.close(); MQ.hash.set({ tab: 'general', open: null, panel: 'plex' });
        });
        const indexers = dr.el.querySelector('[data-indexers]');
        if (indexers) {
          const refresh = () => showIndexers(indexers, i.id, MQ.INDEXER_MANAGERS[i.type]);
          indexers.querySelector('button').addEventListener('click', refresh);
          refresh();
        }
        wire(dr.el, editor, {
          flush: true, locked,
          confirm: async (values, g) => {
            if (desktop && MQ.live && !await MQ.reviewIntegration(i, g.fields, values)) return false;
            if (!dr.el.isConnected) return false;
            return local('settings') || { message: 'Settings access changed. Reload to review your permissions.' };
          },
        });
        const acc = accessOf(i);
        if (acc) {
          const needsOwner = id => ['manage-folders', 'request', 'import-edit', 'delete-file', 'mark-failed', 'export-recording', 'replace-recording', 'replace-import', 'replace-processed', 'rename-files', 'delete-files', 'move-folders', 'write-subtitles', 'download-subtitles', 'make-subtitles', 'translate-subtitles', 'remove-download', 'place'].includes(id);
          const ownerOnly = id => MQ.live && needsOwner(id) && MQ.caller?.kind !== 'owner';
          const set = async (action, v) => {
            if (!MQ.live || !local('access') || acc.fixed || (v === 'act' && ownerOnly(action.id))) return false;
            $('[data-access-result]', dr.el).textContent = '';
            const r = await MQ.send('PATCH', '/integrations/' + encodeURIComponent(i.id), { actions: { [action.id]: v } });
            if (!r.ok) { $('[data-access-result]', dr.el).innerHTML = String(MQ.callout("Couldn't change access", r.data?.detail || r.data?.title || '', 'bad')); return false; }
            /* The frame's mark and every page's words follow the workspace record: read it again. */
            try { localStorage.removeItem('mq:ws'); } catch { /* private mode */ }
            MQ.toast(v === 'act' ? `${action.label || action.id}: write access` : `${action.label || action.id}: read-only`, 'ok');
            setTimeout(() => location.reload(), 700);
            return true;
          };
          const lcFirst = t => t.charAt(0).toLowerCase() + t.slice(1);
          acc.actions.forEach(action => {
            const segHost = $(`[data-access-seg="${action.id}"]`, dr.el);
            if (!segHost) return;
            let value = action.access === 'act' ? 'act' : 'read';
            let busy = false;
            if (ownerOnly(action.id)) {
              const note = document.createElement('small');
              note.className = 'st-fine';
              note.textContent = 'Only the owner can enable this action.';
              segHost.previousElementSibling.append(document.createElement('br'), note);
            }
            const draw = () => {
              segHost.replaceChildren(MQ.seg([{ id: 'read', label: 'Read-only', icon: 'eye' }, { id: 'act', label: 'Write access', icon: 'bolt' }], value, pick, action.label || action.id));
              if (busy || acc.fixed || !local('access')) $$('button', segHost).forEach(b => { b.disabled = true; });
              else if (ownerOnly(action.id)) $('button[data-v="act"]', segHost).disabled = true;
              else if (!MQ.live) $$('button', segHost).forEach(b => { b.setAttribute('aria-disabled', 'true'); b.dataset.tip = MQ.needTip(); });
            };
            const commit = async v => {
              busy = true;
              draw();
              try { if (await set(action, v)) value = v; }
              finally { busy = false; draw(); }
            };
            const pick = v => {
              // A segmented control selects on click. Keep the last confirmed grant until the server accepts it.
              draw();
              if (busy || v === value || !MQ.live || !local('access') || (v === 'act' && ownerOnly(action.id))) return;
              if (v !== 'act') { commit(v); return; }
              const dlg = MQ.dialog({
                title: `Allow Singularr to ${lcFirst(action.label || action.id)} on ${i.name}?`,
                body: html`<p>Changes this permission in Singularr. Saving it sends no command to ${i.name}.</p>
                  ${i.type === 'radarr' && ['import-edit', 'edit', 'delete-file', 'mark-failed'].includes(action.id)
                    ? html`<p>${({ 'delete-file': 'A later import rule can send a movie file to the Radarr recycle bin.', 'mark-failed': 'A later rule can mark a grab as failed in Radarr.', 'import-edit': 'A later import rule can change the movie folder or assigned profile when movie editing is also allowed.', edit: 'A later processing action can change the movie folder or assign an existing Radarr profile.' })[action.id]}</p>` : ''}`,
                foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-allow>Allow</button>`,
              });
              $('[data-allow]', dlg.el).addEventListener('click', () => { dlg.close(); commit('act'); });
            };
            draw();
          });
        }
        const log = (det.log || []).map((x, n) => ({ ...x, id: n }));
        MQ.table($('[data-log]', dr.el), {
          id: 'intlog', rows: log, toolbar: false, pageSize: 0, sticky: false, sort: { key: 'at', dir: 'desc' },
          empty: { title: 'No checks', text: '', icon: 'clock' },
          columns: [
            { key: 'at', label: 'Checked', type: 'rel', width: '96px', m: 'side' },
            { key: 'state', label: 'Result', width: '120px', m: 'hide', render: x => MQ.stateDot(x.state) },
            { key: 'ms', label: 'Latency', align: 'end', width: '72px', m: 'hide', render: x => (x.ms != null ? `${fmt.num(x.ms)} ms` : '') },
            { key: 'detail', label: 'Response', m: 'main', cls: 'c-dim' },
          ],
        });
        if (testing.has(i.id)) busyCheck($('[data-test]', dr.el), true);
        $('[data-test]', dr.el).addEventListener('click', e => runCheck(e.currentTarget, i, 'test', dr.el));
        $('[data-sync]', dr.el)?.addEventListener('click', e => runCheck(e.currentTarget, i, 'sync', dr.el));
      }
      /* The service's own screen, where its address is one a browser can open: a name without a dot (http://radarr:7878)
         is known to the server alone, and Tdarr's address is that of its API. */
      function opensAt(i) {
        if (i.configured === false || !['radarr', 'sonarr', 'seerr', 'bazarr', 'maintainerr', 'cleanuparr', 'tautulli', 'prowlarr', 'jackett', 'jellyfin', 'emby',
          'qbittorrent', 'transmission', 'deluge', 'sabnzbd', 'nzbget'].includes(i.type)) return '';
        let at;
        try { at = new URL(i.address); } catch { return ''; }
        if (!/^https?:$/.test(at.protocol) || !/[.:]/.test(at.hostname) || /^127\.|\.internal$/.test(at.hostname)) return '';
        at.username = at.password = at.search = at.hash = '';
        return html`<a class="mq-link st-opens" href="${at.href}" target="_blank" rel="noopener noreferrer">Open ${i.name || i.typeLabel}${icon('external', 'mq-icon--sm')}</a>`;
      }
      /* Test and Sync now: real calls when live; in the demo both buttons are drawn as controls that cannot act. */
      const busyCheck = (btn, busy) => {
        if (busy && !btn.disabled) {
          btn.dataset.ready = btn.innerHTML;
          btn.disabled = true;
          btn.textContent = 'Testing';
        } else if (!busy && btn.dataset.ready) {
          btn.innerHTML = btn.dataset.ready;
          delete btn.dataset.ready;
          btn.disabled = false;
        }
      };
      async function runCheck(btn, i, what, el, overview = false) {
        if (!MQ.live || (what === 'test' && testing.has(i.id))) return;
        const destination = $('[data-result]', el);
        if (what !== 'test') {
          if (!MQ.permits('library', 'singularr', 'jobs')) { MQ.toast('Sync requires permission to run jobs.', 'warn'); return; }
          const owner = {};
          latestResult.set(destination, owner);
          const output = document.createElement('div');
          output.innerHTML = '<div data-result></div>';
          await performCheck(btn, i, what, output, false);
          if (destination?.isConnected && latestResult.get(destination) === owner) destination.replaceChildren(...output.firstChild.childNodes);
          return;
        }
        testing.add(i.id);
        const owner = {};
        latestResult.set(destination, owner);
        const controls = busy => $$('[data-run-check="test"], [data-test], [data-check]').forEach(b => {
          if ((b.dataset.service || b.dataset.test || b.dataset.check) === i.id) busyCheck(b, busy);
        });
        controls(true);
        // Only the originating editor may show server details. The overview gets a short outcome.
        const output = document.createElement('div');
        output.innerHTML = '<div data-result></div>';
        let status;
        try {
          status = await performCheck(btn.cloneNode(true), i, what, output, overview);
          if (!overview && destination.isConnected && latestResult.get(destination) === owner) destination.replaceChildren(...output.firstChild.childNodes);
        } finally {
          testing.delete(i.id);
          controls(false);
          if (status) {
            const rawData = await cache.get('integrations.json');
            const item = rawData?.integrations?.find(x => x.id === i.id);
            if (item) Object.assign(item, { state: status, lastCheck: new Date().toISOString(), detail: '' });
          }
          testResult?.(i.id, status);
        }
      }
      async function performCheck(btn, i, what, el, overview) {
        const out = $('[data-result]', el);
        if (!MQ.live) return;
        const label = btn.innerHTML; btn.disabled = true; btn.innerHTML = String(html`${icon('refresh', 'mq-icon--sm')}${what === 'test' ? 'Testing' : 'Starting'}`);
        if (what === 'test' && i.type === 'plex' && MQ.plexConnection.available()) {
          try {
            const view = await MQ.plexConnection.read();
            if (view?.integrationId === i.id) {
              const result = view.configured ? await MQ.plexConnection.verify(view) : { message: 'Configure Plex before testing this connection.' };
              btn.disabled = false; btn.innerHTML = label;
              out.innerHTML = String(MQ.callout(result.ok === true ? 'Connection verified' : result.ok === false ? 'Connection test failed' : 'Verification unavailable', overview ? '' : result.message, result.ok === true ? 'ok' : 'warn'));
              return result.ok === true ? 'ok' : result.ok === false ? 'down' : null;
            }
          } catch {
            btn.disabled = false; btn.innerHTML = label;
            out.innerHTML = String(MQ.callout('Verification unavailable', 'Could not load the current Plex connection.', 'warn')); return;
          }
        }
        const r = await MQ.send('POST', `/integrations/${encodeURIComponent(i.id)}/${what}`);
        btn.disabled = false; btn.innerHTML = label;
        const at = fmt.time(new Date());
        if (what === 'test') {
          const ok = r.ok && r.data?.ok === true;
          out.innerHTML = String(MQ.callout(ok ? `Test passed at ${at}` : `Test failed at ${at}`, overview ? '' : ok ? MQ.join([r.data?.ms != null ? `${fmt.num(r.data.ms)} ms` : '', r.data?.version ? `Version ${r.data.version}` : '', r.data?.detail], ' · ') : r.data?.detail || r.data?.title || '', ok ? 'ok' : 'bad'));
          const cell = $(`[data-state-of="${CSS.escape(i.id)}"]`); if (cell && r.ok) cell.innerHTML = String(MQ.stateDot(ok ? 'ok' : 'down'));
          return r.ok && typeof r.data?.ok === 'boolean' ? (ok ? 'ok' : 'down') : null;
        } else {
          out.innerHTML = String(MQ.callout(r.ok ? `Sync started at ${at}` : "Couldn't start sync", r.ok ? '' : r.data?.detail || r.data?.title || '', r.ok ? 'ok' : 'bad'));
        }
      }
      /* Add an integration: the types come from the server, each with its own fields, in the order of the stack. A
         group says whether its role is required, or that it is optional and what adding one changes. */
      async function addIntegration(roleId) {
        const d = await integrationsData();
        const role = roleId ? MQ.stack.role(roleId) : null;
        const types = role ? typesOf(d, role) : d.types || [];
        const path = MQ.stack.pathOf(d);
        const roles = MQ.stack.build({ path, integrations: d.integrations, types: d.types, feeds: [], placementWorker: d.placementWorker, nativeImport: d.nativeImport });
        const order = Object.keys(MQ.stack.PRIMARY);
        const groups = [...d.groups].sort((a, b) => (order.indexOf(a.id) + 1 || 99) - (order.indexOf(b.id) + 1 || 99)).filter(g => types.some(t => t.group === g.id));
        const need = g => {
          const r = roles.find(x => x.id === MQ.stack.PRIMARY[g.id]);
          if (r?.required) return html`<p class="st-cat-note">Required</p>`;
          const switches = path === 'native' && types.some(t => t.group === g.id && t.selectsConnected);
          return r?.adds ? html`<p class="st-cat-note">Optional · ${r.adds}${switches ? html`<br>Adds an external manager` : ''}</p>` : '';
        };
        const pinnedNote = d.editable === false
          ? MQ.callout('Connect a service', 'Choose a connector for its configuration and restart instructions.', 'info') : '';
        const dlg = MQ.dialog({
          title: MQ.librarySetup.desktop() && role?.id === 'downloads' ? 'Add download client' : 'Add integration', wide: true,
          body: html`${pinnedNote}<div class="st-catalog">${groups.map(g => html`<div class="st-cat-group"><h4>${g.label}</h4>${need(g)}${MQ.live && g.id === 'indexers' && (!MQ.librarySetup.desktop() || MQ.permits('settings','singularr','indexers')) ? html`<button type="button" class="st-cat" data-direct-indexer><span class="st-mono">${icon('search', 'mq-icon--sm')}</span><span><b>Direct indexer</b><small>Choose a provider or enter a Newznab or Torznab endpoint</small></span></button>` : ''}${types.filter(t => t.group === g.id).map(t => typeButton(d, t))}</div>`)}</div>`,
          foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button>`,
        });
        dlg.el.querySelector('[data-direct-indexer]')?.addEventListener('click', () => {
          dlg.close();
          MQ.nativeIndexers.add(() => {
            if (MQ.hash.get('role') === 'indexers') renderRole?.(true);
            else MQ.hash.set({role:'indexers', open:null});
          });
        });
        dlg.el.addEventListener('click', e => { const b = e.target.closest('[data-type]'); if (!b || b.disabled) return; dlg.close(); integrationForm(d, d.typeMap.get(b.dataset.type)); });
      }
      function serverSetup(d, t, config, variable, secret, username) {
        const custom = d.file && d.file !== '/etc/singularr/instance.toml';
        const path = allFields().find(f => f.key === PATH);
        const pinned = path?.value === 'native' && path.source === 'environment';
        const manager = ['radarr', 'sonarr'].includes(t.type);
        const launch = 'docker compose -f docker-compose.yml -f examples/compose.instance.yml up -d --force-recreate singularr';
        const dlg = MQ.dialog({
          title: 'Add ' + t.label, wide: true,
          body: html`<div class="st-install">
            <p>Configure ${t.label} on the server running Singularr. This template fixes access to read-only.</p>
            ${manager ? MQ.callout(pinned ? 'Resolve the server setting before adding ' + t.label : 'Check the server setting first',
              (pinned ? 'This server sets ' : 'If the server sets ') + 'SINGULARR_MANAGEMENT_PATH=native' +
              (pinned ? '. Remove' : ', remove') + ' that setting or change it to connected before adding a manager. Otherwise Singularr cannot start. A default saved in the workspace can stay in place.', pinned ? 'warn' : 'info') : ''}
            <ol>
              <li><h3>Set the service address</h3>
                <p>${custom ? html`Append this entry to the mounted file <code>${d.file}</code>.` :
                  html`Add this entry to <code>singularr.toml</code> beside <code>docker-compose.yml</code>.`}
                Use a fresh ID for a new service. Replace the example URL with the address reachable from Singularr.${username ? ' If a login is required, remove the # and enter your username.' : ''}</p>
                <pre class="mq-code">${config}</pre>
                <button type="button" class="mq-btn mq-btn--sm" data-template>${icon('copy','mq-icon--sm')}Copy configuration</button>
              </li>
              <li><h3>Keep the credential separate</h3>
                <p>Set <code>${variable}</code> to the ${t.label} ${secret.label || 'credential'} in the workspace environment${custom ? '.' : html` (the Compose <code>.env</code> file).`} Only the variable name belongs in the configuration above.</p>
              </li>
              <li><h3>Apply and test</h3>
                ${custom ? html`<p>Recreate the workspace with its existing deployment settings.</p>` :
                  html`<p>For the standard Compose installation, include <code>examples/compose.instance.yml</code> to mount the file. Keep any storage and worker files in your usual command.</p>
                  <pre class="mq-code">${launch}</pre>`}
                <p>Return to Integrations, open the entry for your ID and run <b>Test</b>. Review saved permissions before changing <code>access = "read"</code>. Reusing an old ID can restore its previous permissions.${t.group === 'downloads' ? ' A successful test checks the connection. Review send access and library folders separately.' : ''}</p>
              </li>
            </ol></div>`,
          foot: html`<button type="button" class="mq-btn" data-close>Close</button>`,
        });
        $('[data-template]', dlg.el).onclick = () => MQ.copy(config, 'Configuration');
      }
      /* A service connected or disconnected: the frame, the list and its page read it again. */
      async function connectionChanged(type, view) {
        try { localStorage.removeItem('mq:ws'); } catch { /* private mode */ }
        cache.delete('integrations.json');
        await draw();
        if (view.connected) openIntegration(type);
      }
      async function integrationForm(d, t) {
        if (MQ.live && MQ.serviceConnection.adds(t.type, d.integrations)) {
          MQ.serviceConnection.open(t.type, { onSaved: view => connectionChanged(t.type, view) });
          return;
        }
        if (t.type === 'plex' && MQ.plexConnection.available()) {
          try { if (await MQ.plexConnection.read()) { MQ.hash.set({ tab: 'general', panel: 'plex', open: null, configure: null }); return; } }
          catch { MQ.hash.set({ tab: 'general', panel: 'plex', open: null, configure: null }); return; }
        }
        const slug = s => String(s).toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || t.type;
        const taken = new Set(d.integrations.map(i => i.id));
        let id = t.type; for (let n = 2; taken.has(id); n++) id = `${t.type}-${n}`;
        if (d.editable === false) {
          const providerKey = { tmdb: 'SINGULARR_TMDB_TOKEN', tvdb: 'SINGULARR_TVDB_KEY' }[t.type];
          const partial = t.max === 1 && d.integrations.find(i => i.type === t.type && i.configured === false);
          if (partial && !providerKey) return openIntegration(partial.id);
          let instructions, config;
          if (providerKey) {
            instructions = html`Set this variable in the application environment. With Compose, update <code>.env</code> and recreate the workspace using the same Compose files as your installation.`;
            config = `${providerKey}=CHANGEME`;
          } else {
            const address = new URL(t.fields.find(f => f.key === 'address').placeholder);
            if (id !== t.type && address.hostname === t.type) address.hostname = id;
            const secret = t.fields.find(f => f.type === 'secret');
            const suffix = { apiKey: 'API_KEY', token: 'TOKEN', password: 'PASS' }[secret.key] || 'CREDENTIAL';
            const variable = `${id.toUpperCase().replaceAll('-', '_')}_${suffix}`;
            const lines = ['[[integration]]', `id = "${id}"`, `type = "${t.type}"`, `url = "${address.href.replace(/\/$/, '')}"`, `secret = "${variable}"`];
            if (t.fields.some(f => f.key === 'username')) lines.push('# user = "username"');
            instructions = d.file && d.file !== '/etc/singularr/instance.toml'
              ? html`Add this to the mounted instance file <code>${d.file}</code>. Check the address and set <code>${variable}</code> in the application environment. With Compose, recreate the workspace using your active files.`
              : html`Save this in <code>singularr.toml</code> beside <code>docker-compose.yml</code>. Check the address and set <code>${variable}</code> in <code>.env</code>. The optional Compose file mounts it read-only and sets <code>SINGULARR_INSTANCE=/etc/singularr/instance.toml</code>. Apply both files with <code>docker compose -f docker-compose.yml -f examples/compose.instance.yml up -d --force-recreate singularr</code>.`;
            config = lines.join('\n');
            if (MQ.live && MQ.librarySetup.desktop()) {
              return serverSetup(d, t, config + '\naccess = "read"', variable, secret, t.fields.some(f => f.key === 'username'));
            }
          }
          MQ.dialog({ title: `Add ${t.label}`, body: html`<p class="muted mb-3">${instructions}</p><pre class="mq-code">${config}</pre>`, foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-copy>${icon('copy', 'mq-icon--sm')}Copy</button><button type="button" class="mq-btn mq-btn--primary" data-close>Close</button>` })
            .el.querySelector('[data-copy]').addEventListener('click', () => MQ.copy(config, 'Configuration'));
          return;
        }
        const base = [
          { key: 'name', label: 'Name', type: 'text', value: id === t.type ? t.label : `${t.label} ${id.split('-').pop()}`, required: true },
          { key: 'id', label: 'ID', type: 'text', value: id, help: 'Lowercase letters, digits and dashes', pattern: '^[a-z0-9][a-z0-9-]*$', patternHelp: 'Lowercase letters, digits and dashes only' },
        ];
        const fields = [...base, ...(t.fields || [])].map(f => ({ ...f, editable: true, source: 'default', value: f.value ?? (f.type === 'duration' ? 900 : f.type === 'bool' ? false : '') }));
        const g = { id: 'new-integration', label: '', fields };
        const dlg = MQ.dialog({
          title: `Add ${t.label}`, wide: true,
          body: html`<p class="muted mb-3">${t.description || ''}</p>${group(g, { flush: true, bar: false })}<div data-result></div>`,
          foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-create>${icon('plus', 'mq-icon--sm')}Add ${t.label}</button>`,
        });
        wire(dlg.el, [g], { flush: true, bar: false });
        const read = () => Object.fromEntries($$('.st-row', dlg.el).map(r => { const f = fields.find(x => x.key === r.dataset.key); r._f = f; return [f.key, MQ.cfg.TYPES[f.type]?.read(r) ?? '']; }));
        dlg.el.addEventListener('input', e => { if (e.target.closest('[data-key="name"]')) { const idIn = $('[data-key="id"] input', dlg.el); if (!idIn.dataset.touched) idIn.value = slug(e.target.value); } if (e.target.closest('[data-key="id"]')) e.target.dataset.touched = '1'; });
        $('[data-create]', dlg.el).addEventListener('click', async e => {
          const v = read(); let bad = 0;
          for (const r of $$('.st-row', dlg.el)) {
            const f = r._f; const why = MQ.cfg.check(f, v[f.key]) || (f.key === 'id' && taken.has(v.id) ? 'ID already in use' : '') || (f.key === 'address' && !v.address ? 'Address required' : '');
            $('.st-err', r).textContent = why; r.toggleAttribute('data-invalid', !!why); if (why) bad++;
          }
          if (bad) return;
          const values = { [`integrations.${v.id}.type`]: t.type, [`integrations.${v.id}.name`]: v.name };
          for (const f of t.fields || []) if (v[f.key] !== '' && v[f.key] != null) values[`integrations.${v.id}.${f.key}`] = v[f.key];
          const button = e.currentTarget;
          button.disabled = true;
          const res = await save(values);
          button.disabled = false;
          if (!res.ok) { $('[data-result]', dlg.el).innerHTML = String(MQ.callout("Couldn't add integration", res.message || '', 'bad')); for (const [k, why] of Object.entries(res.errors || {})) { const r = $(`.st-row[data-key="${CSS.escape(k.split('.').pop())}"]`, dlg.el); if (r) $('.st-err', r).textContent = why; } return; }
          dlg.close();
          MQ.toast(res.demo ? html`<b>${v.name}</b> saved in this browser` : html`<b>${v.name}</b> added`, 'ok');
          cache.delete('integrations.json');
          await draw();
          openIntegration(v.id);
        });
      }

      /* --------------------------------------------------------- libraries */
      PANELS.folders = slot => {
        const view = MQ.libraryRoutes(slot, ws);
        openers.folders = view.select;
        releaseView = view.release;
      };
      PANELS.libraries = async slot => {
        const inventory = await get('libraries.json');
        if (MQ.librarySetup.desktop() && !Array.isArray(inventory?.libraries)) {
          slot.innerHTML = String(MQ.empty('Library list unavailable','Check access and reload Libraries.'));
          return;
        }
        const libs = inventory?.libraries || [];
        const intName = id => (ws.integrations || []).find(i => i.id === id)?.name || id;
        const profName = id => (ws.profiles || []).find(p => p.id === id)?.label || id;
        /* Music, home videos and other videos are catalogs of their own folders; what each type does today, in one line. */
        const FOLDER_KINDS = ['music', 'homevideo', 'video'];
        /* How a download gets into a library: the name, and what it means for the files. */
        const IMPORT_MODES = {
          copy: ['Copy', 'A file of its own beside the download'],
          hardlink: ['Hard link', 'No extra space while seeding. Downloads and library need one mount'],
          symlink: ['Symbolic link', 'The library holds a link. The download must stay where it is'],
          move: ['Move', 'Takes the file out of the download, once it no longer seeds'],
        };
        const TYPE_NOTE = {
          movie: 'Movies from the media server, with search and grabs by quality profile',
          show: 'Series and episodes, with search and grabs by quality profile',
          music: 'Artists, albums and tracks read from its folders; catalog only',
          homevideo: 'Personal recordings read from its folders, with notes on each',
          video: 'Video files read from its folders; no metadata source',
        };
        const HELD = { show: 'episodes', music: 'tracks', homevideo: 'recordings', video: 'videos' };
        /* Home videos and other videos both stand for a media server section of personal media. */
        const sectionKind = k => (k === 'video' ? 'homevideo' : k);
        const setup = MQ.librarySetup;
        const labels = setup.desktop() ? MQ.libraryLabels(libs, intName) : new Map();
        const canGuide = l => setup.canGuide(l, inventory);
        const foldersLink = l => setup.media(l) && MQ.folderRoutes() ? html`<a class="mq-btn mq-btn--sm" data-library-route href="#tab=folders&library=${encodeURIComponent(l.id)}">Check paths</a>` : '';
        const guideButton = l => canGuide(l) ? html`<button type="button" class="mq-btn mq-btn--sm" data-native-library="${l.id}">${setup.label(l)}</button>` : '';
        const mounts = inventory?.mounts || [];
        const mountOf = (kind, purpose = 'library') => mounts.find(m => m.kind === kind && m.purpose === purpose);
        const sourceOf = m => (!m ? '' : m.source === 'environment' ? html`<span class="st-src" data-src="environment">${icon('code', 'mq-icon--sm')}<span>Environment: </span><code>${m.variable}</code></span>` : m.source === 'default' ? html`<span class="st-src" data-src="default"><span>Default</span></span>` : '');
        const overview = setup.desktop() && MQ.folderRoutes();
        slot.innerHTML = String(html`${overview ? html`<div data-overview></div>` : ''}${MQ.live && inventory?.canCreate ? html`<div class="st-folder-actions"><button class="mq-btn ${overview && libs.some(setup.media) ? '' : 'mq-btn--primary'}" type="button" data-add-library>Add library</button></div>` : ''}<div data-libs></div>`);
        if (overview) {
          releaseView = MQ.libraryOverview($('[data-overview]',slot),inventory,intName,profName);
          const report = $('[data-overview]',slot);
          const add = $('[data-add-library]',slot);
          const table = $('[data-libs]',slot);
          const actions = document.createElement('div');
          actions.className = 'lc-controls';
          actions.innerHTML = String(html`<p>Singularr is built in. Movies can also use Radarr, and shows can use Sonarr.</p>`);
          if (add) {
            add.classList.add('mq-btn--primary');
            actions.append(add.parentElement);
          }
          table.before(actions);
          // Move focus only as the destination becomes visible. A later frame can
          // otherwise steal focus from an Edit button the user already reached.
          let pending;
          slot.addEventListener('click', e => {
            const from = e.target.closest('[data-all-libraries], [data-select-library]');
            if (!from || e.defaultPrevented || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;
            pending = {from, backTo: MQ.hash.get('library')};
          });
          const choose = () => {
            const selected = !!MQ.hash.get('library') && libs.some(setup.media);
            const target = pending;
            pending = null;
            actions.hidden = table.hidden = selected;
            report.hidden = !selected;
            // The table replaces its links in its own handler for this same event.
            if (target) queueMicrotask(() => {
              const focused = document.activeElement;
              if (!slot.isConnected || (focused !== target.from && focused !== document.body)) return;
              if (selected) $('[data-overview-pick]', slot)?.focus();
              else [...table.querySelectorAll('[data-select-library]')].find(a =>
                new URLSearchParams(new URL(a.href).hash.slice(1)).get('library') === target.backTo)?.focus();
            });
          };
          choose();
          const close = releaseView;
          addEventListener('mq:hash', choose);
          releaseView = () => { removeEventListener('mq:hash', choose); close?.(); };
        }
        $('[data-add-library]',slot)?.addEventListener('click',()=>configure(null));
        MQ.table($('[data-libs]', slot), {
          id: 'libs', rows: libs, toolbar: 'mini', title: overview ? 'All libraries' : 'Libraries', pageSize: 0, sticky: false, api: 'GET /api/v1/libraries',
          empty: { title: 'No libraries', text: '', icon: 'layers' },
          columns: [
            { key: 'name', label: 'Library', always: true, m: 'main', width: '20%', td: 'c-wrap', render: l => html`<span class="st-int"><span class="st-kind">${icon(l.kind)}</span><span class="mq-cell-two"><b>${overview && setup.media(l) ? html`<a class="mq-link" href="#tab=libraries&library=${encodeURIComponent(l.id)}" data-select-library>${l.name}</a>` : l.name}</b><small>${KIND[l.kind] || humanize(l.kind)}${l.ownerDefined ? (l.plexKey ? ` · Linked to ${MQ.sectionName(l.plexKey).replace('Media', 'media')}` : setup.media(l) ? '' : ' · Singularr library') : l.plexKey ? ` · ${MQ.sectionName(l.plexKey)}` : ''}${l.sidebarHidden ? ' · Hidden from sidebar' : ''}</small></span></span>` },
            ...(setup.desktop() ? [
              { key:'owner', label:'Managed by', always:true, width:'25%', td:'c-wrap', render:l => html`<span class="mq-cell-two"><b>${labels.get(l.id)?.detail || setup.owner(l, intName)}</b>
                <small>${l.profile ? profName(l.profile) : setup.media(l) ? 'No profile' : ''}</small>
                <small>${l.canConfigure ? '' : l.manager && !l.plexKey ? 'External catalog' : 'Read-only'}</small>${MQ.librarySwitch.button(l,inventory)}</span>` },
              { key:'destination', label:'Library folder', sort:false, td:'c-wrap', render:l => html`<span class="st-paths">
                ${l.manager && l.management !== 'native' ? html`<small>${!l.ownerDefined && l.roots?.length ? 'Manager roots' : 'Managed in ' + setup.owner(l,intName)}</small>` :
                  html`<small>${l.ownerDefined ? (setup.media(l) ? 'Import destination' : 'Read from') : 'Media server catalog'}</small>`}
                ${(l.manager && l.management !== 'native' ? (!l.ownerDefined && l.roots || []) : l.ownerDefined ? l.roots || [] : l.locations || []).map(p=>html`<code>${p}</code>`)}
                ${!l.ownerDefined && !l.manager && setup.media(l) ? 'No destination assigned' : ''}</span>` },
              {key:'setup',label:'',always:true,sort:false,render:l=>html`<div class="st-folder-actions">
                ${canGuide(l) && l.ownerDefined && l.management === 'native' ? guideButton(l) :
                  l.canConfigure ? html`<button class="mq-btn mq-btn--sm" data-configure-library="${l.id}">${l.manager ? 'Edit assignment' : 'Edit library'}</button>` : ''}
                ${l.manager && l.management !== 'native' && setup.media(l) && MQ.caller?.kind === 'owner' ?
                  html`<button type="button" class="mq-btn mq-btn--sm" data-manager-folders-open="${l.id}">${l.kind==='movie'?'Radarr':'Sonarr'} folders</button>` : ''}
                <button type="button" class="mq-btn mq-btn--ghost mq-btn--sm" data-folders-library="${l.id}">Details</button></div>` },
            ] : [
            { key: 'manager', label: 'Management', m: 'sub', value: l => l.manager ? intName(l.manager) : l.management || '', render: l => l.manager ? html`<a class="mq-link" href="#tab=integrations&open=${encodeURIComponent(l.manager)}">${intName(l.manager)}</a>` : l.management === 'native' ? 'Singularr Native' : l.management === 'catalog' ? 'Catalog only' : html`<span class="muted">Unassigned</span>` },
            { key: 'profile', label: 'Quality profile', m: 'hide', cls: 'hide-lg', value: l => (l.profile ? profName(l.profile) : ''), render: l => (l.profile ? profName(l.profile) : l.management === 'catalog' ? '' : html`<span class="faint">None</span>`) },
            { key: 'locations', label: 'Folders', m: 'hide', sort: false, td: 'c-wrap', cls: 'hide-md', render: l => html`<span class="st-paths">${((l.ownerDefined ? l.roots : l.locations) || []).map(p => html`<code>${p}</code>`)}</span>` },
            { key: 'titles', label: 'Titles', type: 'num', m: 'hide', render: l => fmt.num(l.titles) },
            { key: 'have', label: 'In the library', type: 'num', m: 'side', render: l => l.have == null && l.tracks == null ? html`<span class="faint">—</span>` : html`<span class="mq-cell-two st-num"><b>${fmt.num(l.kind === 'music' ? l.tracks ?? l.have : l.have)}</b><small>${l.unnamed ? html`<span class="tone-warn">${MQ.plural(l.unnamed, 'folder')} without a title</span>` : l.ownerDefined && l.management === 'native' ? 'files' : HELD[l.kind] || 'files'}</small></span>` },
            { key: 'size', label: 'Size', type: 'size', m: 'hide' },
            ]),
            ...(setup.desktop() ? [] : [{ key: 'configure', label: '', sort: false, render: l => MQ.live && l.canConfigure ? html`<button type="button" class="mq-btn mq-btn--sm" data-configure-library="${l.id}" aria-label="${l.configured ? 'Edit' : 'Configure'} ${l.name}">${l.configured ? 'Edit' : 'Configure'}</button>` : '' }]),
          ],
          onRow: l => {
            if (overview && setup.media(l)) MQ.hash.set({library:l.id});
            else openLibrary(l.id);
          },
        });
        slot.addEventListener('click', e => { const b = e.target.closest('[data-configure-library]'); if (b) configure(libs.find(l => l.id === b.dataset.configureLibrary)); });
        slot.addEventListener('click', e => {
          const b = e.target.closest('[data-native-library], [data-folders-library], [data-switch-library], [data-move-monitoring]');
          if (b?.dataset.switchLibrary) switchManager(b.dataset.switchLibrary);
          if (b?.dataset.moveMonitoring) MQ.transferMonitoring(libs.find(l=>l.id===b.dataset.moveMonitoring),intName);
          if (b?.dataset.nativeLibrary) startNative(b.dataset.nativeLibrary);
          if (b?.dataset.foldersLibrary) openLibrary(b.dataset.foldersLibrary);
        });
        slot.addEventListener('click', e => {
          const b = e.target.closest('[data-manager-folders-open]');
          if (b) {
            const item = libs.find(l=>l.id === b.dataset.managerFoldersOpen);
            if (item?.manager) MQ.managerFolders(item.manager,item.kind);
          }
        });
        openers.library = openLibrary;
        openers.native = startNative;
        openers.switchManager = switchManager;
        openers.addLibrary = () => {
          const add = $('[data-add-library]', slot);
          if (add) { add.focus(); add.click(); }
          else MQ.toast('Ask the owner to add this library.', 'warn');
        };
        let opening = 0;
        function switchManager(id) {
          const item = libs.find(x => x.id === id);
          if (!item) return;
          ++opening;
          if (document.activeElement === document.body || document.activeElement === document.documentElement) {
            [...slot.querySelectorAll('[data-switch-library]')].find(b => b.dataset.switchLibrary === id && b.getClientRects().length)?.focus();
          }
          MQ.librarySwitch.choose(item, inventory, intName, target => {
            if (target === 'create') configure(null, null, item);
            else startNative(id, target);
          });
        }
        async function startNative(id, target = 'native') {
          const l = libs.find(x => x.id === id);
          if (!l || !canGuide(l)) {
            MQ.toast(l ? 'Ask the owner to set up this library.' : 'Library unavailable. Reload Libraries.', 'warn');
            return;
          }
          const ticket = ++opening;
          const origin = MQ.drawer.current;
          if (document.activeElement === document.body || document.activeElement === document.documentElement) {
            ([...slot.querySelectorAll('[data-native-library]')].find(b => b.dataset.nativeLibrary === id) ||
              [...slot.querySelectorAll('[data-configure-library]')].find(b => b.dataset.configureLibrary === id))?.focus();
          }
          const guide = await setup.load(l, inventory);
          if (!slot.isConnected || opening !== ticket || MQ.drawer.current !== origin) return;
          if (!guide || guide.error) {
            const dialog = setup.conflict(guide?.error);
            $('[data-reload-libraries]', dialog.el).onclick = () => location.reload();
            return;
          }
          if (target === 'connected' && !guide.target) {
            await configure(l, null, null, guide.section);
          } else {
            await configure(guide.target || null, {...guide, source:l, mode:target === 'connected' ? 'connected' : 'native'});
          }
        }

        async function configure(l, guide = null, separate = null, section = null) {
          const ticket = ++opening;
          const origin = MQ.drawer.current;
          // Resizing or zooming an open dialog must never change the save contract.
          const desktop = !!(guide || section || separate) || setup.desktop();
          const mediaEditor = desktop && ['movie','show'].includes((guide?.source || l)?.kind);
          const creating = !l;
          const owned = creating || l.ownerDefined;
          const route = creating ? '/libraries' : '/libraries/' + encodeURIComponent(l.id) + (owned ? '' : '/configuration');
          const getFresh = path => MQ.send('GET', path, undefined, undefined, {cache: 'no-store'});
          const [result, options] = guide ? [guide.result, guide.options] : section ? [{ok:true,data:section}, null] :
            await Promise.all([creating ? null : getFresh(route), owned ? getFresh('/libraries/options') : null]);
          if (!slot.isConnected || opening !== ticket || MQ.drawer.current !== origin) return;
          if ((result && !result.ok) || (options && !options.ok)) { MQ.toast('Could not open the library editor.', 'bad'); return; }
          const current = result?.data || {};
          if (current.archived) { MQ.toast('This library was archived.', 'bad'); return; }
          // Capture the source now, including for ordinary Edit assignment. A
          // later change to the media server section does not bump the definition revision.
          let assignmentCheck = guide;
          if (!guide && mediaEditor && owned && current.definition?.plexSource) {
            const linked = await setup.load(l, inventory, {result, options});
            if (!slot.isConnected || opening !== ticket || MQ.drawer.current !== origin) return;
            if (linked?.section) assignmentCheck = {...linked, source:l};
          }
          let kind = guide?.source.kind || l?.kind || separate?.kind || 'movie';
          const NONE = {managers: [], nativeProfiles: []};
          let available = owned ? options.data[kind] || NONE : current;
          const defaultMode = allFields().find(f => f.key === 'general.managementPath')?.value || 'native';
          const initialMode = defaultMode === 'native' && available.nativeProfiles.length ? 'native'
            : defaultMode === 'connected' && available.managers.some(m => m.profiles.length) ? 'connected' : 'catalog';
          const source = guide?.source || l;
          const original = guide?.choices || current.definition?.choices || current.choices;
          const forced = guide?.mode || (section ? 'connected' : separate ? 'native' : '');
          const c = forced ? {...(original || {visible:true}), mode:forced,
            profile:original?.mode === forced && forced === 'native' ? original.profile : null, manager:null} :
            original || {mode: initialMode, visible: true};
          const external = kind === 'movie' ? 'Radarr' : 'Sonarr';
          const switching = forced && source && (original.mode !== forced || forced === 'connected' || !l);
          const switchTitle = switching ? 'Switch to ' + (forced === 'native' ? 'Singularr' : external) + ' · ' + MQ.choiceName(source,libs) : '';
          const requestKey = creating ? MQ.newRequestKey() : null;
          /* One music library at most: Add library names the one there is. */
          const musicLibrary = creating ? libs.find(x => x.ownerDefined && x.kind === 'music') : null;
          /* A folder that is read is read once: the folders of the other libraries of a read kind. */
          const others = libs.filter(x => x.ownerDefined && FOLDER_KINDS.includes(x.kind) && x.id !== l?.id).map(x => ({name: x.name, folders: x.roots || []}));
          let writing = false;
          const dlg = MQ.dialog({
            canClose: () => !writing,
            wide: !!guide || desktop, title: switchTitle || (separate ? 'Create separate Singularr library' : guide ? setup.label(guide.source) + ' · ' + MQ.choiceName(guide.source,libs) : creating ? 'Add library' : 'Configure ' + MQ.choiceName(l, libs)), sub: owned ? (creating ? '' : mediaEditor ? KIND[kind] : KIND[kind] + ' · Singularr library') : (KIND[kind] || kind) + ' · ' + MQ.sectionName(l.plexKey),
            body: html`<form class="mq-stack${guide ? ' st-native-form' : ''}" id="library-configuration">
              ${separate ? html`<p>New ${KIND[kind]} library · ${external} keeps its catalog and monitoring.</p>` : ''}
              ${forced && source ? html`<div class="lc-from"><span>Current manager · ${setup.owner(source,intName)}</span>
                <button type="button" class="mq-link" data-change-choice>Switch manager</button></div>` : ''}
              ${creating && !forced ? html`<label class="mq-field"><span id="lc-kind-label">Media type</span><select name="kind" class="mq-input" aria-labelledby="lc-kind-label" aria-describedby="lc-kind-note">${Object.entries(TYPE_NOTE).map(([k]) => html`<option value="${k}">${KIND[k]}</option>`)}</select><small id="lc-kind-note" data-kind-note>${TYPE_NOTE[kind]}</small></label>` : ''}
              <label class="mq-field">Display name<input class="mq-input" name="displayName" maxlength="160" value="${c.displayName || ''}" placeholder="${current.observedName || ''}">${owned ? '' : html`<small>Leave empty to use the media server section name.</small>`}</label>
              ${owned ? html`<label class="mq-field"><span id="lc-source-label">Media server section</span><select class="mq-input" name="plexSource" aria-labelledby="lc-source-label" aria-describedby="lc-source-help"></select>
                <small id="lc-source-help">The media server section this library stands for</small></label>` : ''}
              <label class="mq-field"${raw(forced ? ' hidden' : '')}><span id="lc-mode-label">Managed by</span><select class="mq-input" aria-labelledby="lc-mode-label" name="mode">${owned ? '' : html`<option value="discovery">Follow discovery</option>`}<option value="native">Singularr</option><option value="connected">${kind === 'movie' ? 'Radarr' : 'Sonarr'}</option><option value="catalog">Catalog only</option></select></label>
              <p class="st-fine" data-management-note></p>
              ${!owned && !forced && canGuide(l) ? html`<div class="st-folder-actions">${guideButton(l)}<small>Choose a profile and destination for this section.</small></div>` : ''}
              <label class="mq-field" data-manager-field><span id="lc-manager-label">Manager</span><select class="mq-input" aria-labelledby="lc-manager-label" name="manager"></select></label>
              <label class="mq-field" data-profile-field><span id="lc-profile-label">Default quality profile</span><select class="mq-input" aria-labelledby="lc-profile-label" name="profile"></select></label>
              ${owned ? html`<label class="mq-field" data-category-field>Download category<input class="mq-input" name="downloadCategory" maxlength="64" list="lc-categories" autocomplete="off" value="${current.definition?.downloadCategory || ''}" aria-describedby="lc-category-note"><datalist id="lc-categories"></datalist><small id="lc-category-note" data-category-note></small></label>
              <label class="mq-field" data-import-field><span id="lc-import-label">Imported files</span><select class="mq-input" name="importMode" aria-labelledby="lc-import-label" aria-describedby="lc-import-note">${Object.entries(IMPORT_MODES).map(([m, [name]]) => html`<option value="${m}">${name}</option>`)}</select><small id="lc-import-note" data-import-note></small></label>` : ''}
              ${owned ? html`<div data-library-folders></div>` : ''}
              <label><input type="checkbox" class="mq-check" name="visible"> Show in the workspace sidebar</label>
              ${!owned && !forced && current.revision ? html`<button type="button" class="mq-btn mq-btn--ghost" data-library-defaults>Use discovery defaults</button>` : ''}
              <div data-library-result role="alert"></div></form>`,
            foot: html`<button type="button" class="mq-btn" data-close>Cancel</button><span class="mq-spacer"></span><button type="submit" form="library-configuration" class="mq-btn mq-btn--primary" data-save-library>${desktop ? 'Save in Singularr' : creating ? 'Create library' : 'Save library'}</button>`,
          });
          const form = $('#library-configuration', dlg.el);
          const {mode, manager, profile, visible, displayName} = form.elements;
          displayName.required = owned;
          $('[data-change-choice]',form)?.addEventListener('click', () => { dlg.close(); switchManager(source.id); });
          if (switching) {
            displayName.closest('label').hidden = !creating;
            visible.closest('label').hidden = !creating;
            if (owned) form.elements.plexSource.closest('label').hidden = true;
          }
          $('[data-native-library]', form)?.addEventListener('click', () => { dlg.close(); startNative(l.id); });
          if (guide) {
            const duplicate = document.createElement('small');
            duplicate.className = 'tone-warn';
            displayName.after(duplicate);
            const check = () => {
              duplicate.textContent = libs.some(x => x.id !== l?.id && x.id !== guide.source.id && x.name.toLowerCase() === displayName.value.trim().toLowerCase())
                ? 'Another library has this name. Use a distinct name to tell them apart.' : '';
            };
            displayName.addEventListener('input', check);
            check();
          }
          const folderPicker = owned ? MQ.libraryFolders($('[data-library-folders]', form), kind, current.definition?.destinations || [], others, forced === 'native') : null;
          const kindNote = () => {
            const refused = kind === 'music' && musicLibrary;
            const line = $('[data-kind-note]', form);
            if (line) { line.textContent = refused ? `One music library at most. Add the folders to ${musicLibrary.name}.` : TYPE_NOTE[kind]; line.classList.toggle('tone-warn', !!refused); }
            $('[data-save-library]', dlg.el).disabled = !!refused;
          };
          mode.value = c.mode;
          visible.checked = c.visible;
          const populate = (select, items, chosen, placeholder) => {
            select.replaceChildren(new Option(placeholder, ''), ...items.map(o => new Option(o.label, o.id)));
            if (items.some(o => o.id === chosen)) select.value = chosen;
          };
          const savedSource = guide?.row.observed || current.definition?.plexSource;
          const sources = options?.data?.plexSources || [];
          const sourceKey = setup.key;
          const sourceSelect = form.elements.plexSource;
          const sectionOf = b => (MQ.sectionNumber(b.section) ? ` · Section ${b.section}` : '');
          const populateSources = saved => {
            if (!sourceSelect) return;
            sourceSelect.replaceChildren(new Option('No linked section', ''));
            for (const {name, binding, linkedLibrary} of sources.filter(o => o.binding.kind === sectionKind(kind))) {
              const claimed = linkedLibrary && linkedLibrary !== l?.id;
              const option = new Option(`${name} · ${intName(binding.source)}${sectionOf(binding)}${claimed ? ' (already linked)' : ''}`, sourceKey(binding));
              option.disabled = !!claimed;
              sourceSelect.add(option);
            }
            if (saved) {
              const key = sourceKey(saved);
              if (![...sourceSelect.options].some(o => o.value === key))
                sourceSelect.add(new Option(`Unavailable · ${intName(saved.source)}${sectionOf(saved)}`, key));
              sourceSelect.value = key;
            }
          };
          populateSources(savedSource);
          if (guide) {
            sourceSelect.disabled = true;
            $('#lc-source-help', form).textContent = savedSource ? 'Catalog only. Choose the import destination below.' : 'Use Edit configuration to link a media server section.';
          }
          /* The linked section's folders as Plex sees them: each destination names its server folder among them. */
          const plexLocations = () => sources.find(o => sourceKey(o.binding) === sourceSelect?.value)?.locations || [];
          folderPicker?.setLocations(plexLocations());
          sourceSelect?.addEventListener('change', () => folderPicker?.setLocations(plexLocations()));
          const managers = chosen => populate(manager, available.managers.map(m => ({id:m.id,label:MQ.choiceName(m, available.managers)})), chosen, 'Choose a manager');
          managers(forced === 'connected' ? (available.managers.length === 1 ? available.managers[0].id : null) :
            c.manager || current.discoveredManager || (creating && available.managers.length === 1 ? available.managers[0].id : null));
          const note = $('[data-management-note]', form);
          /* A folder type is a catalog: the only management it offers is Catalog only. */
          const modes = () => {
            const catalogOnly = FOLDER_KINDS.includes(kind);
            mode.querySelector('[value="connected"]').textContent = kind === 'movie' ? 'Radarr' : 'Sonarr';
            for (const o of mode.options) o.hidden = o.disabled = catalogOnly && o.value !== 'catalog';
            if (catalogOnly) mode.value = 'catalog';
            mode.disabled = catalogOnly || !!forced;
            if (!owned && mediaEditor && c.mode !== 'native') mode.querySelector('[value="native"]').disabled = true;
          };
          modes();
          const fields = preferred => {
            const connected = mode.value === 'connected';
            const usesProfile = connected || mode.value === 'native';
            $('[data-manager-field]', form).hidden = !connected;
            $('[data-profile-field]', form).hidden = !usesProfile;
            manager.disabled = !connected; manager.required = connected;
            profile.disabled = !usesProfile; profile.required = usesProfile;
            if (desktop) $('#lc-profile-label',form).textContent = connected ? 'Mapped quality profile' : 'Default quality profile';
            const profiles = connected ? available.managers.find(m => m.id === manager.value)?.profiles || [] : available.nativeProfiles;
            populate(profile, profiles.map(id => ({id, label: profName(id)})), preferred, 'Choose a profile');
            folderPicker?.setProfiles(mode.value === 'native' ? available.nativeProfiles.map(id => ({id, label: profName(id)})) : []);
            const description = {
              discovery: current.discoveredManager ? 'Discovery currently matches ' + intName(current.discoveredManager) + '.' : 'Discovery has no matching manager for this section.',
              catalog: FOLDER_KINDS.includes(kind) ? '' : 'Organize this library without assigning a manager.',
              native: 'Singularr scores releases, sends downloads to your client and imports files into the selected folder.',
              connected: available.managers.length ? (kind === 'movie' ? 'Radarr' : 'Sonarr') + ' handles search, downloads and import. This saves the assignment in Singularr. Manager settings stay unchanged.' : 'Configure a compatible manager in Settings → Integrations first.',
            };
            if (desktop && connected && manager.value && !profiles.length) {
              note.innerHTML = String(MQ.librarySwitch.mapping());
              return;
            }
            note.textContent = usesProfile && !profiles.length && (!connected || manager.value) ? 'No compatible quality profiles are available. Configure a quality profile or choose another management mode.' : description[mode.value];
          };
          /* The download category: the categories the clients list are offered, and a name a client that lists its
             categories does not hold is named under the field. */
          const category = form.elements.downloadCategory;
          const clients = options?.data?.downloadClients || [];
          if (category) {
            const listed = [...new Set(clients.flatMap(cl => cl.categories || []))].sort();
            $('#lc-categories', form).replaceChildren(...listed.map(name => new Option(name)));
            const check = () => {
              const typed = category.value.trim();
              const without = typed ? clients.filter(cl => Array.isArray(cl.categories) && !cl.categories.includes(typed)) : [];
              const missing = without.filter(cl => !cl.makes).map(cl => cl.name), made = without.filter(cl => cl.makes).map(cl => cl.name);
              $('[data-category-note]', form).textContent = missing.length ? `Not a category of ${missing.join(' or ')}. Add it there first`
                : made.length ? `New: ${made.join(' and ')} makes it with the first download` : '';
            };
            category.addEventListener('input', check);
            check();
          }
          /* What each way means, and where the worker cannot do it: from which folder into the ones chosen here. */
          const imports = form.elements.importMode;
          if (imports) {
            const ways = new Map();
            let into = (current.definition?.destinations || []).map(d => d.relative ? d.root.replace(/\/$/, '') + '/' + d.relative : d.root);
            const says = () => {
              const found = into.flatMap(f => ways.get(f) || []);
              const not = [...new Set(found.filter(w => !w[imports.value]).map(w => w.source))];
              const why = found.find(w => w.problem)?.problem;
              const note = $('[data-import-note]', form);
              note.textContent = IMPORT_MODES[imports.value][1];
              if (not.length) note.append(MQ.el(html`<span class="tone-warn"> ${why || `Not possible from ${not.join(' or ')}`}</span>`));
            };
            const ask = async () => {
              if (!MQ.live || MQ.caller?.kind !== 'owner' || mode.value !== 'native') return;
              for (const f of into.filter(f => !ways.has(f))) {
                ways.set(f, null);
                const r = await MQ.send('GET', '/imports/methods?folder=' + encodeURIComponent(f));
                if (r.ok && Array.isArray(r.data)) ways.set(f, r.data); else ways.delete(f);
              }
              if (form.isConnected) says();
            };
            imports.value = current.definition?.importMode || 'copy';
            imports.addEventListener('change', says);
            form.addEventListener('mq:folders', e => { into = e.detail; says(); ask(); });
            mode.addEventListener('change', ask);
            says();
            ask();
          }
          const nativeFields = () => { $$('[data-category-field], [data-import-field]', form).forEach(f => { f.hidden = mode.value !== 'native'; });
            const folders = $('[data-library-folders]',form);
            if (folders && desktop) folders.hidden = mode.value === 'connected'; };
          fields(forced ? c.profile : c.profile || l?.profile);
          if (forced === 'native' && !available.nativeProfiles.length) {
            note.innerHTML = String(html`No compatible quality profiles. ${MQ.permits('rules') ? html`<a class="mq-link" href="${MQ.to('rules', null, {tab:'profiles'})}">Review quality profiles</a>` : 'Ask the owner to configure a quality profile.'}`);
          }
          nativeFields();
          form.elements.kind?.addEventListener('change', e => {
            kind = e.target.value;
            available = options.data[kind] || NONE;
            kindNote();
            populateSources(null);
            folderPicker?.setLocations(plexLocations());
            modes();
            managers(available.managers.length === 1 ? available.managers[0].id : null); fields(null); nativeFields(); folderPicker.setKind(kind);
          });
          $('[data-library-defaults]', form)?.addEventListener('click', () => {
            displayName.value = '';
            mode.value = 'discovery';
            manager.value = current.discoveredManager || '';
            visible.checked = true;
            fields(null);
            caption();
          });
          mode.addEventListener('change', () => { fields(null); nativeFields(); });
          manager.addEventListener('change', () => fields(null));
          const changesManager = () => source && mediaEditor && original && (original.mode !== mode.value ||
            (mode.value === 'connected' && (original.manager || '') !== manager.value) ||
            (creating && mode.value === 'native'));
          const caption = () => {
            if (desktop) $('[data-save-library]',dlg.el).textContent = changesManager() ? 'Review switch' : 'Save in Singularr';
          };
          caption();
          form.addEventListener('change',caption);
          const box = $('[data-library-result]', form);
          const reloadAction = () => {
            const reload = MQ.el(html`<button type="button" class="mq-btn mq-btn--sm">Reload configuration</button>`);
            box.append(' ', reload);
            reload.addEventListener('click', () => { dlg.close(); if (creating || section || assignmentCheck || savedSource) location.reload(); else configure(l); });
            reload.focus();
          };
          form.addEventListener('submit', async e => {
            e.preventDefault();
            const save = $('[data-save-library]', dlg.el);
            if (save.disabled || !form.reportValidity()) return;
            save.disabled = true;
            const choices = {displayName: displayName.value.trim() || null, mode: mode.value, manager: mode.value === 'connected' ? manager.value : null, profile: profile.disabled ? null : profile.value, visible: visible.checked};
            const retained = owned && mode.value === 'connected' && desktop;
            const prior = current.definition;
            const relinked = (sourceKey(savedSource) || '') !== (sourceSelect?.value || '');
            const destinations = retained ? (prior?.destinations || []) : folderPicker?.value();
            if (retained && relinked && destinations.some(d=>d.plexFolder)) {
              box.textContent = 'Changing the media server section would invalidate saved Singularr folder links. Keep the section or clear those links before switching managers.';
              save.disabled = false;
              return;
            }
            const definition = owned ? {kind, choices, destinations, downloadCategory: retained ? prior?.downloadCategory || '' : category && !FOLDER_KINDS.includes(kind) ? category.value.trim() : '',
              ...(imports && !FOLDER_KINDS.includes(kind) ? {importMode: retained ? prior?.importMode || 'copy' : imports.value} : {})} : null;
            if (sourceSelect?.value) {
              definition.plexSource = sources.find(o => sourceKey(o.binding) === sourceSelect.value)?.binding || savedSource;
            }
            const change = changesManager();
            if (change && savedSource && !assignmentCheck) {
              box.textContent = 'The linked section could not be verified. Reload libraries.';
              reloadAction();
              return;
            }
            if (change && relinked) {
              box.textContent = 'Keep the same media server section while switching managers.';
              save.disabled = false;
              return;
            }
            const guard = change ? assignmentCheck : guide;
            if (guard || separate || (change && choices.mode === 'native')) {
              form.inert = true;
              const problem = choices.mode === 'native' && !definition?.destinations.length ? 'Choose a destination folder for imports.' :
                guard ? await setup.verify(guard) : '';
              if (!dlg.el.isConnected) return;
              if (problem) {
                form.inert = false;
                box.textContent = problem;
                if (definition?.destinations.length || choices.mode !== 'native') reloadAction();
                else {
                  save.disabled = false;
                  box.tabIndex = -1;
                  box.focus();
                }
                return;
              }
            }
            if (!dlg.el.isConnected) return;
            const body = creating ? definition : owned ? {revision:current.revision,definition} : {revision:current.revision,binding:current.binding,choices};
            if (!creating && savedSource && !sourceSelect.value) body.unlinkPlexSource = true;
            if (change) {
              form.inert = true;
              const ok = await MQ.librarySwitch.review({l:source, name:intName, title:MQ.choiceName(source,libs),
                from:original, to:choices, discovered:current.discoveredManager, target:available.managers.find(m => m.id === choices.manager),
                definition, profile:profName(choices.profile), alive:() => dlg.el.isConnected});
              if (!dlg.el.isConnected) return;
              if (ok !== true) {
                form.inert = false;
                if (ok) { box.textContent = ok; reloadAction(); }
                else { save.disabled = false; save.focus(); }
                return;
              }
            }
            const guarded = guide || change || separate;
            if (guarded) {
              writing = true;
              for (const button of dlg.el.querySelectorAll('[data-close]')) button.disabled = true;
            }
            const r = await MQ.send(creating ? 'POST' : 'PATCH', route + setup.expectation(guard), body,
              guarded ? AbortSignal.timeout(30000) : undefined, creating ? {headers:{'Idempotency-Key':requestKey}} : {});
            if (guarded) {
              form.inert = writing = false;
              for (const button of dlg.el.querySelectorAll('[data-close]')) button.disabled = false;
            }
            if (!dlg.el.isConnected) return;
            if (r.ok) {
              dlg.close();
              if (change && overview && (creating || MQ.hash.get('library'))) {
                MQ.hash.set({library:creating ? r.data?.id : source.id,open:null,native:null});
              } else if (creating && r.data?.id) {
                MQ.hash.set({open:r.data.id,...(overview ? {library:setup.media({kind}) ? r.data.id : null} : {})});
              }
              location.reload();
              return;
            }
            box.textContent = r.status === 0 && guarded ? 'Save could not be confirmed. Reload to check the current assignment.' : r.data?.detail || 'Could not save this library.';
            if ((r.status === 409 && (desktop || !creating)) || (guarded && !r.status)) reloadAction();
            else save.disabled = false;
            box.scrollIntoView({block:'nearest'});
          });
        }

        async function archiveLibrary(l) {
          const route = '/libraries/' + encodeURIComponent(l.id);
          const response = await MQ.send('GET', route);
          if (!response.ok || response.data.archived) { MQ.toast('This library is unavailable. Reload Settings.', 'bad'); return; }
          const kept = ['homevideo', 'video'].includes(response.data.definition.kind) ? 'Its files, folders and notes stay in place.' : 'Its media files and media server sections stay in place.';
          const dialog = MQ.dialog({title: 'Archive ' + response.data.definition.choices.displayName + '?',
            body: html`<p>Remove this library from Settings and the sidebar. ${kept}</p><div role="alert"></div>`,
            foot: html`<button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-confirm-archive>Archive library</button>`});
          const confirm = $('[data-confirm-archive]', dialog.el);
          confirm.addEventListener('click', async () => {
            confirm.disabled = true;
            const result = await MQ.send('DELETE', route + '?revision=' + response.data.revision);
            if (result.ok) { MQ.hash.set({open:null}); location.reload(); return; }
            $('[role="alert"]',dialog.el).textContent = result.data?.detail || 'Archive failed. Try again.';
            confirm.disabled = result.status === 409;
          });
        }

        /* Apply the short listing a scan refused: that library's scan runs once without the guard for that folder, as
           far as the count the dialog states. A folder that would lose more is refused again (409), and so is a
           refusal that is gone: the button then reloads, to show the scan as it stands. */
        function applyScan(l) {
          const n = l.scanRefused.gone;
          const line = l.kind === 'music'
            ? (n === 1 ? '1 album is removed.' : `${fmt.num(n)} albums are removed.`)
            : ['movie', 'show'].includes(l.kind) ? (n === 1 ? '1 file is removed from the library. The disk stays as it is.' : `${fmt.num(n)} files are removed from the library. The disk stays as it is.`)
            : (n === 1 ? '1 recording is marked missing; its notes are kept.' : `${fmt.num(n)} recordings are marked missing; their notes are kept.`);
          const dialog = MQ.dialog({title: 'Apply scan?', body: html`<p>${line}</p><div role="alert"></div>`,
            foot: html`<button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-confirm-apply>Apply scan</button>`});
          const confirm = $('[data-confirm-apply]', dialog.el);
          let stale = false;
          confirm.addEventListener('click', async () => {
            if (stale) { location.reload(); return; }
            confirm.disabled = true;
            const result = await MQ.send('POST', '/libraries/' + encodeURIComponent(l.id) + '/apply-scan', { gone: n });
            if (!dialog.el.isConnected) return;
            if (result.ok) { location.reload(); return; }
            stale = result.status === 409;
            $('[role="alert"]', dialog.el).innerHTML = String(html`<p>${stale ? result.data?.title || 'Nothing to apply' : "Couldn't apply the scan"}</p>${result.data?.detail ? html`<details class="mq-why"><summary>Details</summary><code>${result.data.detail}</code></details>` : ''}`);
            if (stale) confirm.textContent = 'Reload';
            confirm.disabled = false;
          });
        }

        async function openLibrary(id) {
          opening++;
          const l = libs.find(x => x.id === id);
          if (!l) { MQ.toast('Library unavailable. Reload Libraries.', 'warn'); return; }
          const roots = l.roots || [];
          const reads = l.ownerDefined && FOLDER_KINDS.includes(l.kind);
          const own = l.ownerDefined && l.management === 'native' && ['movie', 'show'].includes(l.kind);
          const mount = l.ownerDefined ? mountOf(l.kind) : null;
          const scanMount = mountOf('movie', 'scan');
          const page = { movie: ['movies', { library: l.id }], show: ['shows', { library: l.id }], music: ['music'] }[l.kind] || ['library', { id: l.id }];
          const paths = list => html`<div class="st-paths">${list.map(p => html`<code>${p}</code>`)}</div>`;
          const held = n => own ? MQ.plural(n, 'file') : fmt.num(n) + ' ' + (l.kind === 'music' ? (n === 1 ? 'album' : 'albums') : (n === 1 ? 'recording' : 'recordings'));
          const refusedScan = () => {
            const r = l.scanRefused;
            const action = MQ.live && l.canConfigure ? html`<button type="button" class="mq-btn mq-btn--sm" data-apply-scan>Apply scan</button>` : '';
            return html`<div class="st-scan">${MQ.callout('Scan not applied', '', 'warn', action)}<details class="mq-why"><summary>Details</summary>${MQ.facts([['Folder', html`<code>${r.folder}</code>`], ['Known', held(r.known)], ['Found', held(r.found)], ['Not found', held(r.gone)]])}</details></div>`;
          };
          const facts = reads
            ? [['Type', KIND[l.kind] || l.kind], ['Management', 'Catalog only'], ...(l.kind === 'music' ? [['Albums', fmt.num(l.albums)], ['Tracks', fmt.num(l.tracks)]] : [[fmt.cap(HELD[l.kind]), fmt.num(l.have)]]), ['Size', fmt.size(l.size)], ['Last scanned', l.scanned ? ago(l.scanned) : '']]
            : [['Type', KIND[l.kind] || l.kind], ['Manager', setup.media(l) && !l.manager ? setup.owner(l, intName) : l.manager ? html`<a class="mq-link" href="#tab=integrations&open=${encodeURIComponent(l.manager)}">${intName(l.manager)}</a>` : 'None'], ['Quality profile', l.profile ? profName(l.profile) : ''], ['Allowed profiles', (l.profiles || []).map(profName).join(', ')], ['Titles', fmt.num(l.titles)], [own ? 'Files' : fmt.cap(HELD[l.kind] || 'files'), fmt.num(l.kind === 'music' ? l.tracks ?? l.have : l.have)], ['Size', fmt.size(l.size)], ['Last scanned', l.scanned ? ago(l.scanned) : '']];
          const drawer = MQ.drawer({
            title: l.name, sub: `${KIND[l.kind] || humanize(l.kind)}${MQ.sectionNumber(l.plexKey) ? ` · Section ${l.plexKey}` : ''}`, wide: true, cls: 'st-drawer',
            art: html`<span class="st-mono st-mono--lg">${icon(l.kind)}</span>`,
            body: html`${setup.media(l) ? html`<div class="st-folder-actions"><b>${labels.get(l.id)?.detail || setup.owner(l, intName)}</b>
                ${MQ.librarySwitch.button(l,inventory)}${foldersLink(l)}${guideButton(l)}</div>
              <div class="st-library-checks" data-library-checks aria-live="polite"></div>` : ''}
              <h4 data-folder-title tabindex="-1">${!l.ownerDefined ? 'Server folders' : reads ? 'Folders' : l.manager ? 'Saved Singularr folders · Inactive' : 'Destination folders'}</h4>
              ${l.ownerDefined && l.manager ? html`<p class="st-fine">${setup.owner(l,intName)} manages imports. Review its root folders in All libraries.</p>` : ''}
              ${!l.manager && l.wholeSectionScan && l.canConfigure ? html`<p class="st-fine" data-whole-section>At least one destination has no server folder. Imports there ask the media server to scan the whole section. Choose Edit configuration to set its server folder.</p>` : ''}
              ${l.ownerDefined && !reads && !own && !l.plexKey && !l.wholeSectionScan ? html`<p class="st-fine">This library has no linked catalog source. For titles already on the server, open the discovered media server section.</p>` : ''}
              ${l.ownerDefined ? (roots.length ? paths(roots) : html`<div class="st-paths">${reads ? 'No folder' : 'No destination assigned'}</div>`) : (l.locations || []).length ? paths(l.locations) : html`<div class="st-paths">No folders reported</div>`}
              ${mount?.paths?.length ? html`<p class="st-fine">Mount <code>${mount.paths[0]}</code> ${sourceOf(mount)}</p>` : ''}
              ${(reads || own) && l.scanRefused ? refusedScan() : (reads || own) && l.scanError ? html`<div class="st-scan">${MQ.callout('Scan failed', '', 'warn')}<details class="mq-why"><summary>Details</summary><code>${l.scanError}</code></details></div>` : ''}
              ${l.manager && !l.ownerDefined ? html`<h4>${intName(l.manager)} root folders</h4>${roots.length ? paths(roots) : html`<div class="st-paths">No folders reported</div>`}
              <p class="st-fine">${l.management === 'connected' ? 'Manager selected in Singularr' : 'Manager matched by discovery'}</p>` : ''}
              ${(l.scanFolders || []).length ? html`<h4>Folders scanned for untracked files</h4>${paths(l.scanFolders)}<p class="st-fine">${sourceOf(scanMount)}</p>` : ''}
              ${own ? raw('<div data-title-folders></div>') : ''}
              <h4>Details</h4>${MQ.facts(facts, 'mq-facts--wide')}
              ${MQ.live && matchMedia('(min-width: 901px)').matches && ['movie', 'show'].includes(l.kind) ? html`<a class="mq-link" href="#tab=integrations&view=paths&check=${encodeURIComponent(l.id)}">Check library</a>` : ''}`,
            foot: html`${MQ.live && l.canConfigure ? html`<button type="button" class="mq-btn mq-btn--primary" data-edit-library>${l.configured ? 'Edit configuration' : 'Configure library'}</button>` : ''}<a class="mq-btn" href="${MQ.to(page[0], page[1])}">${icon(l.kind, 'mq-icon--sm')}Open ${l.name}</a>${l.ownerDefined && l.canConfigure ? html`<button type="button" class="mq-btn mq-btn--ghost" data-archive-library>Archive library</button>` : ''}${l.profile ? html`<a class="mq-btn" href="${MQ.to('rules', null, { tab: 'profiles', profile: l.profile })}">${icon('rules', 'mq-icon--sm')}Quality profile</a>` : ''}<span class="mq-spacer"></span><button type="button" class="mq-btn mq-btn--ghost" data-close>Close</button>`,
            onClose: () => {
              MQ.table.unmark();
              if (MQ.hash.get('open')) MQ.hash.set({ open: null });
              /* The table rebuilds on a hash change, including removal of the drawer address. */
              if (slot.isConnected) [...slot.querySelectorAll('[data-folders-library]')].find(b => b.dataset.foldersLibrary === id)?.focus();
            },
          });
          $('[data-archive-library]', drawer.el)?.addEventListener('click', () => archiveLibrary(l));
          $('[data-apply-scan]', drawer.el)?.addEventListener('click', () => applyScan(l));
          if (own && MQ.live) MQ.titleFolders.show($('[data-title-folders]', drawer.el), l);
          $('[data-edit-library]', drawer.el)?.addEventListener('click', () => configure(l));
          $('[data-native-library]', drawer.el)?.addEventListener('click', () => startNative(l.id));
          $('[data-switch-library]', drawer.el)?.addEventListener('click', () => switchManager(l.id));
          if (setup.media(l)) setup.checks($('[data-library-checks]', drawer.el), l, intName);
          if (MQ.hash.get('open') !== id) MQ.hash.set({ open: id });
        }
      };
      PANELS.libraries.place = 'top';

      /* ------------------------------------------------------------ people */
      PANELS.people = async slot => {
        const d = (await get('people.json')) || { people: [], roles: [] };
        const role = id => d.roles.find(r => r.id === id);
        const limit = l => (!l ? html`<span class="muted">No limit</span>` : html`<span class="st-limits">${['movies', 'seasons'].filter(k => l[k]).map(k => { const x = l[k]; const full = x.of != null && x.used >= x.of; return html`<span${raw(full ? ' class="tone-warn"' : '')}>${fmt.num(x.used)}${x.of == null ? '' : ` of ${fmt.num(x.of)}`} ${k}</span>`; })}<small>per ${dur((l.movies?.days || l.seasons?.days || 7) * 86400)}</small></span>`);
        slot.innerHTML = String(html`${MQ.live && MQ.caller?.kind === 'owner' ? html`<p><a class="mq-link" href="${MQ.to('requests', null, { tab: MQ.requestSiteHome() ? 'members' : 'viewers' })}">Who can sign in to the request site</a></p>` : ''}<div data-people></div>`);
        MQ.table($('[data-people]', slot), {
          id: 'people', rows: d.people, pageSize: 0, noun: 'person', nouns: 'people', searchPlaceholder: 'Filter people', api: 'GET /api/v1/people', sort: { key: 'role', dir: 'asc' },
          views: [{ id: 'all', label: 'All' }, ...d.roles.filter(r => d.people.some(p => p.role === r.id)).map(r => ({ id: r.id, label: r.label, filter: p => p.role === r.id }))],
          facets: [{ key: 'signIn', label: 'Sign-in method', labels: SIGNIN }, { key: 'auto', label: 'Approval', value: p => (p.autoApprove == null ? '' : p.autoApprove ? 'auto' : 'hand'), labels: { auto: 'Automatic', hand: 'Manual' } }],
          columns: [
            { key: 'name', label: 'Person', always: true, m: 'main', width: '22%', render: p => html`<span class="st-int">${MQ.avatar(p.name)}<span class="mq-cell-two"><b>${p.name}</b><small>${p.since ? `Since ${fmt.date(p.since)}` : role(p.role)?.label || ''}</small></span></span>` },
            { key: 'role', label: 'Role', m: 'side', value: p => d.roles.findIndex(r => r.id === p.role), render: p => html`<span class="st-role" data-role="${p.role}">${p.role === 'owner' ? icon('lock', 'mq-icon--sm') : ''}${role(p.role)?.label || humanize(p.role) || (p.signIn === 'key' ? 'Machine' : '')}</span>` },
            { key: 'signIn', label: 'Sign-in method', m: 'hide', cls: 'c-dim hide-lg', value: p => SIGNIN[p.signIn] || humanize(p.signIn) },
            { key: 'limits', label: 'Limits', m: 'sub', sort: false, render: p => limit(p.limits) },
            { key: 'autoApprove', label: 'Approval', m: 'hide', value: p => (p.autoApprove ? 0 : 1), render: p => (p.autoApprove == null ? '' : p.autoApprove ? MQ.stateDot('approved', 'Automatic') : html`<span class="muted">Manual</span>`) },
            { key: 'target', label: 'Quality', m: 'hide', cls: 'c-dim', width: '80px' },
            { key: 'requests', label: 'Requests', type: 'num', m: 'hide', render: p => (p.requests ? html`<a class="mq-link num" href="${MQ.to('requests', null, { q: p.name })}">${fmt.num(p.requests)}</a>` : html`<span class="faint">None</span>`) },
            { key: 'lastSeen', label: 'Last seen', type: 'rel', m: 'hide', cls: 'c-dim' },
          ],
          onRow: p => openPerson(p.id),
        });
        openers.person = openPerson;
        function openPerson(id) {
          const p = d.people.find(x => x.id === id); if (!p) return;
          const r = role(p.role);
          const perms = new Set(r?.permissions || []);
          const has = x => perms.has('*') || perms.has(x.id);
          const meter = (label, x) => (x ? MQ.meter(label, x.used || 0, x.of ?? null, { tone: x.of != null && x.used >= x.of ? 'warn' : 'info', text: x.of == null ? `${fmt.num(x.used)}, no limit` : `${fmt.num(x.used)} of ${fmt.num(x.of)}` }) : '');
          MQ.drawer({
            title: p.name, sub: [r?.label || humanize(p.role) || (p.signIn === 'key' ? 'Machine' : ''), SIGNIN[p.signIn] || p.signIn || ''].filter(Boolean).join(' · '), wide: true, cls: 'st-drawer',
            art: MQ.avatar(p.name, 'mq-avatar--lg'),
            body: html`${p.limits ? html`<h4>Limits</h4><div class="mq-stack">${meter('Movies', p.limits.movies)}${meter('Seasons', p.limits.seasons)}</div>` : ''}
              <h4>Access</h4>${MQ.facts([['Role', html`${r?.label || p.role}<span class="muted st-gap">${r?.description || ''}</span>`], ['Sign-in method', SIGNIN[p.signIn] || p.signIn], ['Approval', p.autoApprove == null ? '' : p.autoApprove ? 'Automatic' : 'Manual'], ['Quality', p.target], ['Last seen', p.lastSeen ? ago(p.lastSeen) : ''], ['Since', p.since ? fmt.date(p.since) : '']], 'mq-facts--wide')}
              <h4>Permissions</h4><ul class="st-ticks">${(d.permissions || []).map(x => html`<li${raw(has(x) ? '' : ' data-off="1"')}>${icon(has(x) ? 'check' : 'minus', 'mq-icon--sm')}${x.label}</li>`)}</ul>`,
            foot: html`<a class="mq-btn" href="${MQ.to('requests', null, { q: p.name })}">${icon('requests', 'mq-icon--sm')}View requests</a><a class="mq-btn mq-btn--ghost" href="${MQ.to('journal', null, { q: p.name })}">${icon('journal', 'mq-icon--sm')}View in Journal</a><span class="mq-spacer"></span><button type="button" class="mq-btn mq-btn--ghost" data-close>Close</button>`,
            onClose: () => { MQ.table.unmark(); if (MQ.hash.get('open')) MQ.hash.set({ open: null }); },
          });
          if (MQ.hash.get('open') !== id) MQ.hash.set({ open: id });
        }
      };
      PANELS.people.place = 'top';
      PANELS.roles = async slot => {
        const d = (await get('people.json')) || { roles: [], permissions: [] };
        if (!d.roles?.length) return;
        const rows = (d.permissions || []).map(p => ({ ...p }));
        slot.innerHTML = String(html`<div data-roles></div>`);
        MQ.table($('[data-roles]', slot), {
          id: 'roles', rows, toolbar: 'mini', title: 'Role permissions', pageSize: 0, sticky: false, api: 'GET /api/v1/people',
          columns: [
            { key: 'label', label: 'Permission', always: true, m: 'main', width: '30%', sort: false, render: p => html`<span class="mq-cell-two"><b class="st-perm">${p.label}</b><small>${p.group || ''}</small></span>` },
            ...d.roles.map(r => ({ key: 'r:' + r.id, label: r.label, tip: r.description, align: 'center', sort: false, m: 'hide', render: p => ((r.permissions || []).includes('*') || (r.permissions || []).includes(p.id) ? html`<span class="st-yes" aria-label="Allowed">${icon('check', 'mq-icon--sm')}</span>` : html`<span class="st-no" aria-label="Not allowed">${icon('minus', 'mq-icon--sm')}</span>`) })),
            { key: 'who', label: 'Allowed for', m: 'sub', cls: 'st-only-phone', sort: false, render: p => d.roles.filter(r => (r.permissions || []).includes('*') || (r.permissions || []).includes(p.id)).map(r => r.label).join(', ') },
          ],
        });
        $('[data-roles] .mq-tablebox', slot)?.insertAdjacentHTML('beforeend', String(html`<div class="st-rolenotes">${d.roles.map(r => html`<div><b>${r.label}</b><span>${r.description || ''}</span></div>`)}</div>`));
      };

      /* ----------------------------------------------------- notifications */
      /* The whole panel is js/notify.js: channels, their forms and tests, the delivery log. */
      PANELS.channels = async slot => { openers.channel = await MQ.notify.panel(slot); };
      PANELS.channels.place = 'top';

      /* -------------------------------------------------------------- jobs */
      PANELS.jobs = async slot => {
        const d = (await get('jobs.json')) || { jobs: [] };
        // Use the same workspace deadline for the result, tooltip and filter.
        // Older reports can have just a UTC clock, with no day to convert.
        for (const job of d.jobs) {
          const deadline = job.lastDeadline;
          if (!deadline?.label || !deadline.at) continue;
          const day = fmt.date(deadline.at);
          const time = fmt.time(deadline.at);
          if (day && time) {
            job.deadlineText = `${day}, ${time}`;
            job.lastDetail = `${deadline.label} ${job.deadlineText}`;
          }
        }
        slot.innerHTML = String(html`<div data-jobs></div>`);
        const table = MQ.table($('[data-jobs]', slot), {
          id: 'jobs', rows: d.jobs, pageSize: 0, sticky: false, api: 'GET /api/v1/jobs', sort: { key: 'nextRun', dir: 'asc' }, noun: 'job', searchPlaceholder: 'Filter jobs',
          heading: html`<div class="mq-section-head"><h2>Jobs</h2></div>`,
          views: [{ id: 'all', label: 'All' }, { id: 'failed', label: 'Failed', tone: 'bad', filter: j => j.lastResult === 'failed' }],
          empty: { title: 'No jobs', text: '', icon: 'clock' },
          columns: [
            { key: 'label', label: 'Job', always: true, m: 'main', width: '26%', render: j => html`<span class="mq-cell-two"><b>${j.label}</b><small>${j.description || ''}</small></span>` },
            { key: 'every', label: 'Interval', m: 'hide', type: 'num', render: j => dur(j.every) },
            { key: 'lastResult', label: 'Last run', m: 'side', value: j => j.lastRun, stateValue: j => j.running ? 'running' : j.lastResult, render: j => html`<span class="st-jobres" data-tip="${j.lastDetail || ''}">${j.running ? MQ.stateDot('searching', 'Running') : j.lastResult === 'failed' ? MQ.stateDot('failed', 'Failed') : j.lastResult === 'ok' ? MQ.stateDot('ok', 'Succeeded') : html`<span class="faint">Never</span>`}<small>${j.lastRun ? fmt.rel(j.lastRun) : ''}</small></span>`, live: true },
            { key: 'lastDetail', label: 'Result', m: 'sub', cls: 'c-dim', td: 'st-jobdetail',
              render: j => j.deadlineText ? html`${j.lastDeadline.label} <time datetime="${j.lastDeadline.at}">${j.deadlineText}</time>` : (j.lastDetail ?? '') },
            { key: 'took', label: 'Duration', align: 'end', m: 'hide', cls: 'hide-lg', render: j => took(j.took) },
            { key: 'nextRun', label: 'Next run', m: 'hide', type: 'rel', cls: 'c-dim' },
            { key: 'act', label: '', sort: false, always: true, td: 'c-actions', m: 'hide', render: j => html`<button type="button" class="mq-btn mq-btn--sm" data-run="${j.id}"${raw(j.canRun === false || j.running ? ' disabled' : '')}${MQ.live ? '' : MQ.off()}>${icon('play', 'mq-icon--sm')}Run now</button>`, live: true },
          ],
        });
        slot.addEventListener('click', async e => {
          const b = e.target.closest('[data-run]'); if (!b) return;
          const j = d.jobs.find(x => x.id === b.dataset.run); if (!j) return;
          if (!MQ.live) return;
          b.disabled = true;
          const r = await MQ.send('POST', `/jobs/${encodeURIComponent(j.id)}/run`);
          if (r.ok) { j.running = true; table.patch(j); MQ.toast(html`<b>${j.label}</b> started`, 'ok'); } else { b.disabled = false; MQ.toast(html`Couldn't start <b>${j.label}</b>${r.data?.detail ? `: ${r.data.detail}` : ''}`, 'bad'); }
        });
      };
      PANELS.jobs.place = 'top';
      PANELS.cache = async slot => {
        const d = await get('jobs.json');
        const rows = d?.cache || [];
        if (!rows.length) return;
        const total = rows.reduce((n, c) => n + (c.size || 0), 0);
        slot.innerHTML = String(html`<div data-cache></div>`);
        MQ.table($('[data-cache]', slot), {
          id: 'cachesizes', rows, toolbar: 'mini', title: 'Storage', pageSize: 0, sticky: false, extra: html`<span class="muted st-total">${fmt.size(total)} total</span>`,
          columns: [
            { key: 'label', label: 'Cache', always: true, m: 'main', render: c => html`<span class="mq-cell-two"><b>${c.label}</b><small>${c.detail || ''}</small></span>` },
            { key: 'entries', label: 'Entries', type: 'num', m: 'hide' },
            { key: 'size', label: 'Size', type: 'size', m: 'side', render: c => (c.size ? fmt.size(c.size) : html`<span class="faint">Empty</span>`) },
            { key: 'share', label: 'Share', sort: false, m: 'sub', width: '180px', render: c => (total ? MQ.progress((100 * (c.size || 0)) / total, 'info', fmt.pct((100 * (c.size || 0)) / total)) : '') },
          ],
        });
      };

      /* -------------------------------------------------------------- keys */
      /* A key reads; its grants say what more it may do: areas, each whole or narrowed to listed actions of its
         integrations and of Singularr itself (GET /api/v1/keys/grants). The keys are the owner's alone. */
      const KEYS_DEMO = 'mq:keys:demo';
      const demoKeys = () => { try { return JSON.parse(localStorage.getItem(KEYS_DEMO)) || { added: [], revoked: {} }; } catch { return { added: [], revoked: {} }; } };
      const putDemoKeys = v => { try { localStorage.setItem(KEYS_DEMO, JSON.stringify(v)); return true; } catch { return false; } };
      async function loadKeys() {
        if (MQ.live) {
          const r = await MQ.send('GET', '/keys');
          if (r.ok && Array.isArray(r.data?.items)) return { items: r.data.items };
          return { items: [], denied: r.status === 403, failed: !r.ok, error: r.data?.detail || r.data?.title || '' };
        }
        const base = (await get('keys.json'))?.items || [];
        const dk = demoKeys();
        return { items: [...dk.added, ...base].map(k => (dk.revoked[k.id] ? { ...k, revoked_at: dk.revoked[k.id] } : k)) };
      }
      const areaLabel = a => AREAS[a] || humanize(a);
      const countOf = g => Object.values(g.actions || {}).reduce((n, list) => n + (list || []).length, 0);
      /** A grant in a few words: the area, and how many actions a narrowed one lists. */
      const grantWords = g => {
        if (!g.actions) return areaLabel(g.area);
        const n = countOf(g);
        return `${areaLabel(g.area)}: ${n === 0 ? 'read-only' : n === 1 ? '1 action' : plural(n, 'actions')}`;
      };
      /** The grants of a key as tags; a key without any is read-only. */
      const grantTags = k => {
        if (k.reads === false) return html`<span class="mq-tag tone-bad">No read access</span>`;
        const gs = k.grants || [];
        if (!gs.length) return html`<span class="mq-tag">Read-only</span>`;
        return html`<span class="mq-tags">${gs.map(g => html`<span class="mq-tag">${grantWords(g)}</span>`)}</span>`;
      };
      PANELS.keys = async slot => {
        const d = await loadKeys();
        slot.innerHTML = String(html`${d.denied ? MQ.callout('Owner access required', '', 'warn') : d.failed ? MQ.callout("Couldn't load keys", d.error, 'bad') : ''}<div data-keys></div>`);
        MQ.table($('[data-keys]', slot), {
          id: 'keys', rows: d.items, pageSize: 0, sticky: false, api: 'GET /api/v1/keys', noun: 'key', searchPlaceholder: 'Filter keys',
          heading: html`<div class="mq-section-head"><h2>API keys</h2></div>`,
          extra: d.denied ? '' : html`<button type="button" class="mq-btn mq-btn--sm mq-btn--primary" data-newkey>${icon('plus', 'mq-icon--sm')}Create key</button>`,
          views: [{ id: 'active', label: 'Active', filter: k => !k.revoked_at }, { id: 'revoked', label: 'Revoked', filter: k => !!k.revoked_at }],
          empty: { title: 'No keys', text: '', icon: 'api' },
          columns: [
            { key: 'name', label: 'Name', always: true, m: 'main', width: '24%', render: k => html`<span class="mq-cell-two"><b>${k.name}</b><small class="mono">${k.prefix}${'•'.repeat(8)}</small></span>` },
            { key: 'grants', label: 'Grants', m: 'sub', sort: false, value: k => (k.grants || []).map(grantWords).join(' '), render: grantTags },
            { key: 'created_at', label: 'Created', m: 'hide', cls: 'c-dim', render: k => html`<span class="mq-cell-two"><span>${fmt.date(k.created_at)}</span><small>${k.created_by || ''}</small></span>` },
            { key: 'last_used', label: 'Last used', m: 'side', value: k => k.last_used || '', render: k => (k.revoked_at ? html`<span class="tone-bad">Revoked ${fmt.rel(k.revoked_at)}</span>` : ago(k.last_used)) },
            { key: 'act', label: '', sort: false, always: true, td: 'c-actions', m: 'hide', render: k => (k.revoked_at || d.denied ? '' : html`<button type="button" class="mq-btn mq-btn--sm mq-btn--ghost mq-btn--danger" data-revoke="${k.id}">Revoke</button>`) },
          ],
        });
        slot.onclick = e => {
          if (e.target.closest('[data-newkey]')) {
            createKey(async () => {
              await PANELS.keys(slot);
              if (document.activeElement === document.body) $('[data-newkey]', slot)?.focus();
            });
            return;
          }
          const rv = e.target.closest('[data-revoke]'); if (!rv) return;
          const k = d.items.find(x => String(x.id) === rv.dataset.revoke); if (k) revokeKey(k, () => PANELS.keys(slot));
        };
      };
      PANELS.keys.place = 'top';
      /** One area of the grants: its switch, and below it once on, all of its actions or the ones picked. */
      const grantRow = a => {
        const narrows = (a.integrations || []).some(i => (i.actions || []).length);
        return html`<div class="st-grant" data-area="${a.area}">
          <label class="st-scope"><input type="checkbox" class="mq-check" data-area-on="${a.area}"><span><b>${a.label}</b><small>${a.detail}</small></span></label>
          ${narrows ? html`<div class="st-grant-more" hidden>
            <div class="mq-seg" role="group" aria-label="${a.label} actions"><button type="button" data-mode="all" aria-pressed="true">All actions</button><button type="button" data-mode="only" aria-pressed="false">Selected actions</button></div>
            <div class="st-grant-actions" hidden>${a.integrations.filter(i => (i.actions || []).length).map(i => html`<fieldset class="st-grant-int"><legend>${i.name}</legend>${i.actions.map(x => html`<label class="st-grant-act"><input type="checkbox" class="mq-check" data-int="${i.id}" value="${x.id}"><span>${x.label}</span></label>`)}</fieldset>`)}</div>
          </div>` : ''}
        </div>`;
      };
      /** The two choices that stand for every area. Full control also does what is else the owner's. */
      const EVERY = ['full', 'all'];
      /** The grants as the form holds them, as `POST /api/v1/keys` takes them. */
      const grantsIn = box => {
        const every = EVERY.find(a => $(`[data-area-on="${a}"]`, box)?.checked);
        if (every) return [{ area: every }];
        return $$('.st-grant', box).filter(r => !EVERY.includes(r.dataset.area) && $('[data-area-on]', r).checked).map(r => {
          const area = r.dataset.area;
          if ($('[data-mode="only"]', r)?.getAttribute('aria-pressed') !== 'true') return { area };
          const actions = {};
          for (const c of $$('[data-int]:checked', r)) (actions[c.dataset.int] ||= []).push(c.value);
          return { area, actions };
        });
      };
      function createKey(done) {
        let refreshOnClose = false;
        let pending = false;
        const dlg = MQ.dialog({
          title: 'Create key', wide: true,
          canClose: () => !pending,
          onClose: () => { if (refreshOnClose) done(); },
          body: html`<div data-step="form"><div class="mq-field"><label for="key-name">Name</label><input class="mq-input" id="key-name" placeholder="Home dashboard" autofocus><small class="st-err" data-name-err role="alert"></small></div>
            <div class="mq-field mt-5"><span class="mq-label">Grants</span><small class="st-fine">None: read-only</small><div class="st-scopes st-grants" data-grants><span class="faint">Loading</span></div></div></div>
            <div data-step="done" hidden></div>`,
          foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-create>Create key</button>`,
        });
        const box = $('[data-grants]', dlg.el);
        (async () => {
          const areas = (await get('key-grants.json'))?.areas || [];
          box.innerHTML = String(html`${grantRow({ area: 'full', label: AREAS.full, detail: 'Everything you can do here, also moving libraries and connecting services. Not API keys, your sign-in or saved passwords', integrations: [] })}${grantRow({ area: 'all', label: AREAS.all, detail: 'Every area below', integrations: [] })}${areas.map(grantRow)}`);
        })();
        /* An area on shows its choice of actions; full control and `all` stand for every area. */
        box.addEventListener('change', e => {
          const on = e.target.closest('[data-area-on]'); if (!on) return;
          const row = on.closest('.st-grant');
          const more = $('.st-grant-more', row); if (more) more.hidden = !on.checked;
          if (EVERY.includes(on.dataset.areaOn)) for (const r of $$('.st-grant', box)) if (r !== row) { r.toggleAttribute('data-off', on.checked); for (const c of $$('input', r)) c.disabled = on.checked; for (const b of $$('button', r)) b.disabled = on.checked; }
        });
        box.addEventListener('click', e => {
          const b = e.target.closest('[data-mode]'); if (!b) return;
          const row = b.closest('.st-grant');
          for (const x of $$('[data-mode]', row)) x.setAttribute('aria-pressed', String(x === b));
          $('.st-grant-actions', row).hidden = b.dataset.mode !== 'only';
        });
        const create = $('[data-create]', dlg.el);
        create.addEventListener('click', async () => {
          const name = $('#key-name', dlg.el).value.trim();
          const grants = grantsIn(box);
          if (!name) { $('[data-name-err]', dlg.el).textContent = 'Name required'; return; }
          create.disabled = true;
          $('[data-name-err]', dlg.el).textContent = '';
          let secret; let note = '';
          if (MQ.live) {
            pending = true;
            dlg.el.setAttribute('aria-busy', 'true');
            for (const button of $$('[data-close]', dlg.el)) button.disabled = true;
            const r = await MQ.send('POST', '/keys', { name, grants }, AbortSignal.timeout(30000));
            pending = false;
            dlg.el.removeAttribute('aria-busy');
            for (const button of $$('[data-close]', dlg.el)) button.disabled = false;
            if (r.status === 0 || r.status === 408 || r.status >= 500 ||
                (r.ok && (typeof r.data?.secret !== 'string' || !r.data.secret.trim()))) {
              refreshOnClose = true;
              const title = 'Check your API keys';
              $('.mq-dialog-head h2', dlg.el).textContent = title;
              dlg.el.setAttribute('aria-label', title);
              $('.mq-dialog-body', dlg.el).innerHTML = String(MQ.callout("Couldn't confirm key creation",
                'Check the key list for this name. If it was created, revoke it before creating a replacement.', 'warn'));
              $('.mq-dialog-foot', dlg.el).innerHTML = String(html`<span class="mq-spacer"></span><button type="button" class="mq-btn mq-btn--primary" data-close>View keys</button>`);
              $('.mq-dialog-foot [data-close]', dlg.el).focus();
              return;
            }
            if (!r.ok) { create.disabled = false; $('[data-name-err]', dlg.el).textContent = r.data?.detail || r.data?.title || "Couldn't create key"; return; }
            secret = r.data.secret;
          } else {
            const bytes = new Uint8Array(20); crypto.getRandomValues(bytes);
            secret = 'mq_' + [...bytes].map(b => b.toString(16).padStart(2, '0')).join('');
            const dk = demoKeys();
            dk.added.unshift({ id: 'demo-' + Date.now(), name, prefix: secret.slice(0, 7), grants, reads: true, created_by: 'This browser', created_at: new Date(MQ.now).toISOString(), last_used: null, revoked_at: null });
            if (!putDemoKeys(dk)) { create.disabled = false; $('[data-name-err]', dlg.el).textContent = "Couldn't save in this browser"; return; }
            note = 'Demo key, not valid';
          }
          refreshOnClose = true;
          const title = 'API key created';
          $('.mq-dialog-head h2', dlg.el).textContent = title;
          dlg.el.setAttribute('aria-label', title);
          $('[data-step="form"]', dlg.el).hidden = true;
          const shown = $('[data-step="done"]', dlg.el); shown.hidden = false;
          shown.innerHTML = String(html`${MQ.callout('Copy the key now', 'Shown only once', 'warn')}
            <div class="mq-field mt-5"><span class="mq-label">${name} · ${grants.length ? grants.map(grantWords).join(', ') : 'Read-only'}</span><pre class="mq-code st-newkey">${secret}</pre></div>${note ? html`<p class="st-fine mt-3">${note}</p>` : ''}`);
          $('.mq-dialog-foot', dlg.el).innerHTML = String(html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-copykey>${icon('copy', 'mq-icon--sm')}Copy key</button><button type="button" class="mq-btn mq-btn--primary" data-close>Done</button>`);
          const copy = $('[data-copykey]', dlg.el);
          copy.addEventListener('click', () => MQ.copy(secret, 'API key'));
          copy.focus();
        });
      }
      function revokeKey(k, done) {
        const dlg = MQ.dialog({
          title: `Revoke ${k.name}?`,
          body: html`<p>Calls with this key will fail. This cannot be undone.</p><p class="st-err" data-err></p>`,
          foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--danger" data-go>Revoke key</button>`,
        });
        $('[data-go]', dlg.el).addEventListener('click', async () => {
          if (MQ.live) {
            const r = await MQ.send('DELETE', `/keys/${encodeURIComponent(k.id)}`);
            if (!r.ok) { $('[data-err]', dlg.el).textContent = r.data?.detail || r.data?.title || "Couldn't revoke key"; return; }
          } else {
            const dk = demoKeys(); dk.revoked[k.id] = new Date(MQ.now).toISOString(); putDemoKeys(dk);
          }
          dlg.close(); MQ.toast(html`<b>${k.name}</b> revoked`, 'ok'); done();
        });
      }
      PANELS.webhooks = async slot => {
        const d = MQ.live ? await MQ.notify.load() : (await get('notifications.json')) || { channels: [], events: [] };
        const hooks = d.channels.filter(c => c.type === 'webhook');
        const evLabel = id => d.events.find(e => e.id === id)?.label || humanize(id);
        const origin = MQ.live ? location.origin : 'https://singularr.example.com';
        slot.innerHTML = String(html`<div data-hooks></div>
          <div class="st-twocol">
            <section class="mq-panel st-group"><header class="st-ghead"><div><h3>Example request</h3></div></header><div class="mq-panel-body"><pre class="mq-code">curl -H "Authorization: Bearer $SINGULARR_KEY" \\\n  ${origin}/api/v1/libraries</pre></div></section>
            <section class="mq-panel st-group"><header class="st-ghead"><div><h3>Reference</h3></div></header><div class="mq-list">${[['API reference', 'Routes, requests and responses', '/api/docs'], ['OpenAPI document', 'For client generators', '/api/v1/openapi.json'], ['Event stream', 'Live journal, Server-Sent Events', '/api/v1/events/stream']].map(([t, s, h]) => html`<a class="mq-list-row st-ref" href="${h}"${MQ.live ? raw(' target="_blank" rel="noopener"') : MQ.off()}><span class="st-mono">${icon('api', 'mq-icon--sm')}</span><div><b>${t}</b><small>${s}</small></div><span class="mq-list-end mono">${h}</span></a>`)}</div></section>
          </div>`);
        MQ.table($('[data-hooks]', slot), {
          id: 'hooks', rows: hooks, toolbar: 'mini', title: 'Webhooks', pageSize: 0, sticky: false, extra: html`<a class="mq-btn mq-btn--sm" href="#tab=notifications">${icon('bell', 'mq-icon--sm')}Manage in Notifications</a>`,
          empty: { title: 'No webhooks', text: '', icon: 'link' },
          columns: [
            { key: 'name', label: 'Webhook', always: true, m: 'main', width: '22%', render: h => html`<span class="mq-cell-two"><b>${h.name}</b><small>${(MQ.live ? h.secrets?.signingSecret === true : h.signed) ? 'Signed, HMAC-SHA256' : 'Unsigned'}</small></span>` },
            { key: 'target', label: 'Address', m: 'hide', render: h => html`<span class="mono st-addr st-ellipsis">${MQ.live ? h.destination : h.target}</span>` },
            { key: 'events', label: 'Events', m: 'sub', sort: false, td: 'c-wrap', render: h => html`<span class="mq-tags">${(h.events || []).map(e => html`<span class="mq-tag">${evLabel(e)}</span>`)}</span>` },
            { key: 'lastSent', label: 'Last delivery', type: 'rel', m: 'side', cls: 'c-dim', value: h => h.lastDelivery?.finishedAt || h.lastDelivery?.at || h.lastSent },
          ],
          onRow: () => { location.hash = 'tab=notifications'; },
        });
        $('[data-hooks] .mq-tablebox', slot)?.insertAdjacentHTML('beforeend', String(html`<p class="st-fine mt-3">Signed webhooks carry <code>Singularr-Delivery</code>, <code>Singularr-Timestamp</code> and <code>Singularr-Signature</code>. Verify the signature over <code>v1.&lt;delivery&gt;.&lt;timestamp&gt;.</code> followed by the raw request body.</p>`));
      };

      /* ------------------------------------------------------------ system */
      const backupHistory = history => {
        if (!MQ.live || MQ.caller?.kind !== 'owner') return '';
        const when = at => at ? html`<time datetime="${at}">${fmt.datetime(at)}</time>` : html`<span class="faint">Never</span>`;
        if (!history) return html`<section aria-label="Backup history">${MQ.callout('Backup history unavailable', 'Try reloading Settings.', 'warn')}</section>`;
        const { madeAt, failedAt, verifiedAt, verifiedBackupAt, checkFailedAt, latestCheckFailedAt, latestVerified } = history;
        return html`<section class="st-services" aria-label="Backup history">
          <article class="mq-panel st-service">
            <header>${icon('disk')}<h3>Last successful backup</h3></header>
            <b class="st-provider">${when(madeAt)}</b>
            ${latestCheckFailedAt ? html`<p><span class="mq-badge" data-tone="bad">Restore check failed</span> ${when(latestCheckFailedAt)}</p>`
              : madeAt ? html`<p>${latestVerified ? 'Latest backup verified' : 'Latest backup not verified'}</p>` : ''}
            ${failedAt ? html`<p><span class="mq-badge" data-tone="bad">Backup failed</span> ${when(failedAt)}</p>` : ''}
          </article>
          <article class="mq-panel st-service">
            <header>${icon('check')}<h3>Last successful restore check</h3></header>
            <b class="st-provider">${when(verifiedAt)}</b>
            <p>Database only. Back up media and subtitles separately.</p>
            ${verifiedAt ? html`<p>${verifiedBackupAt ? html`Backup made ${when(verifiedBackupAt)}` : 'No matching backup in this history'}</p>` : ''}
            ${checkFailedAt && checkFailedAt !== latestCheckFailedAt ? html`<p><span class="mq-badge" data-tone="bad">Check failed</span> ${when(checkFailedAt)}</p>` : ''}
          </article>
        </section>`;
      };
      PANELS.services = async slot => {
        const d = (await get('system.json')) || { services: [], checks: [] };
        const ICON = { database: 'disk', search: 'search', cache: 'layers', artwork: 'grid' };
        slot.innerHTML = String(html`<div class="st-services">${(d.services || []).map(s => {
          const now = (s.choices || []).find(c => c.id === s.provider);
          const others = (s.choices || []).filter(c => c.id !== s.provider);
          return html`<article class="mq-panel st-service"><header>${icon(ICON[s.id] || 'settings')}<h3>${s.label}</h3>${MQ.stateDot(s.state)}</header><b class="st-provider">${now?.label || humanize(s.provider)}</b><p>${s.detail || ''}</p>
            ${others.length ? html`<div class="st-choices"><span>Alternatives</span>${others.map(c => html`<span class="mq-tag" data-tip="${c.needs ? `Needs ${c.needs}` : 'No requirements'}">${c.label}</span>`)}</div>` : html`<div class="st-choices"><span>${now?.needs || ''}</span></div>`}</article>`;
        })}</div>${backupHistory(d.backupHistory)}<div data-checks></div>`);
        MQ.table($('[data-checks]', slot), {
          id: 'checks', rows: d.checks || [], toolbar: 'mini', title: 'Health checks', pageSize: 0, sticky: false, api: 'GET /api/v1/system',
          columns: [
            { key: 'label', label: 'Check', always: true, m: 'main', width: '34%', render: c => html`<b class="st-perm">${c.label}</b>` },
            { key: 'state', label: 'Status', m: 'side', width: '140px', value: c => ({ ok: 1, warn: 0, down: -1 }[c.state] ?? 2), render: c => MQ.stateDot(c.state) },
            { key: 'detail', label: 'Detail', m: 'sub', cls: 'c-dim' },
          ],
        });
      };
      PANELS.services.place = 'top';
      PANELS.about = async slot => {
        const d = (await get('system.json')) || {};
        const paths = d.paths || {};
        const PATH = { web: 'Web client', policy: 'Policy', instance: 'Instance file', data: 'Data' };
        slot.innerHTML = String(html`<section class="mq-panel st-group"><header class="st-ghead"><div><h3>About</h3></div></header>
          ${MQ.facts([
            ['Version', d.version ? html`<span class="mono">${d.version}</span>${d.build ? html`<span class="muted st-gap">build <span class="mono">${d.build}</span></span>` : ''}` : ''],
            ['Running since', d.started ? html`${fmt.datetime(d.started)}<span class="muted st-gap">${fmt.rel(d.started)}</span>` : ''],
            ['Mode', d.mode === 'observe' ? html`${icon('eye', 'mq-icon--sm st-inline-icon')}Read-only` : d.mode === 'act' ? 'Write access' : humanize(d.mode || '')],
            ...Object.entries(paths).map(([k, v]) => [PATH[k] || humanize(k), html`<code>${v}</code>`]),
            ['Metadata credits', html`This product uses the TMDB API but is not endorsed or certified by TMDB. Shows TMDB lacks from <a class="mq-link" href="https://thetvdb.com" target="_blank" rel="noreferrer">TheTVDB</a> and <a class="mq-link" href="https://www.tvmaze.com" target="_blank" rel="noreferrer">TVmaze</a>. Edition lengths from <a class="mq-link" href="https://thediscdb.com" target="_blank" rel="noreferrer">TheDiscDB</a>. <a class="mq-link" href="brand/publisher-credits.txt">Publisher artwork credits</a>`],
            ['Reference', d.links?.reference ? html`<a class="mq-link" href="${d.links.reference}"${MQ.live ? '' : MQ.off()}>${d.links.reference}</a>` : ''],
          ], 'mq-facts--wide')}</section>`);
      };

      /* The configuration as a file: every value with its source, secrets as set or not, never their values. */
      async function exportConfig() {
        const [ints, notes, sys] = await Promise.all([integrationsData(), get('notifications.json'), get('system.json')]);
        const out = {
          exported: new Date(MQ.now).toISOString(), version: sys?.version || null, source: MQ.live ? 'live' : 'demo',
          settings: Object.fromEntries(allFields().map(f => [f.key, { value: f.type === 'secret' ? (f.set ? 'set' : 'not set') : f.value, source: f.source, ...(f.env ? { env: f.env } : {}), ...(f.file ? { file: f.file } : {}) }])),
          integrations: ints.integrations.map(i => ({ id: i.id, type: i.type, name: i.name, address: i.address || null, source: i.source || null })),
          notifications: (notes?.channels || []).map(c => ({ id: c.id, type: c.type, name: c.name, events: c.events, enabled: c.enabled, source: c.source || null })),
        };
        download(`singularr-configuration-${new Date(MQ.now).toISOString().slice(0, 10)}.json`, out);
        MQ.toast('Configuration exported, without secret values', 'ok');
      }

      /* ------------------------------------------------------------ page events */
      function openFromHash() {
        if (drawn === 'folders') { openers.folders?.(); return; }
        if (drawn === 'integrations' && !openers.integration) return;
        if (drawn === 'libraries' && openers.library && MQ.librarySetup.desktop()) {
          const target = MQ.hash.get('switchManager');
          if (target) {
            MQ.hash.set({switchManager:null, native:null, add:null, open:null});
            openers.switchManager(target);
            return;
          }
          const native = MQ.hash.get('native');
          if (native || MQ.hash.get('add') === 'library') {
            MQ.hash.set({native:null, add:null, open:null});
            if (native) openers.native(native);
            else openers.addLibrary();
            return;
          }
        }
        const type = MQ.hash.get('configure');
        if (type && drawn === 'integrations') {
          MQ.hash.set({ configure: null });
          integrationsData().then(d => {
            const connector = d.typeMap.get(type);
            if (drawn === 'integrations' && connector && connector.available !== false) integrationForm(d, connector);
          }).catch(() => MQ.toast('Could not load connection instructions', 'warn'));
          return;
        }
        const id = MQ.hash.get('open'); if (!id) { detailRead++; return; } if (MQ.drawer.current) return;
        const fn = openers.integration || openers.library || openers.person || openers.channel;
        if (fn) fn(id);
      }
      root.addEventListener('click', e => {
        const sw = e.target.closest('.st-switch-btn');
        if (sw) {
          MQ.menu(sw, sections.map(s => ({ label: s.label, icon: iconOf(s.id), href: `#tab=${s.id}`, checked: s.id === drawn })));
          return;
        }
        const add = e.target.closest('[data-add-integration]'); if (add) { addIntegration(add.dataset.addIntegration || null); return; }
        if (e.target.closest('[data-add-channel]')) { MQ.notify.add(); return; }
        if (e.target.closest('[data-export]')) { exportConfig(); return; }
        if (e.target.closest('[data-sync-plex]')) {
          integrationsData().then(d => { const plex = MQ.mediaServer(d.integrations); if (!plex) { MQ.toast('No media server', 'warn'); return; } if (!MQ.live) return; MQ.send('POST', `/integrations/${encodeURIComponent(plex.id)}/sync`).then(r => MQ.toast(r.ok ? 'Library sync started' : r.data?.detail || r.data?.title || "Couldn't start sync", r.ok ? 'ok' : 'bad')); });
          return;
        }
      });
      document.addEventListener('click', e => { if (e.target.closest('.mq-drawer [data-export]')) exportConfig(); });
      addEventListener('beforeunload', e => { if (dirty() || plexEditor?.pending()) { e.preventDefault(); e.returnValue = ''; } });
      let shownTab = null; let asking = false;
      const onHash = () => {
        if (requestSite()) return;
        const tab = current();
        if (tab !== shownTab) {
          /* The question is asked once: while it is on the screen another change of the address waits for its answer. */
          if (asking) return;
          if (plexEditor?.pending()) {
            history.replaceState(null, '', location.pathname + location.search + '#tab=' + shownTab);
            dispatchEvent(new CustomEvent('mq:hash'));
            MQ.toast('Wait for the Plex operation to finish.', 'warn'); return;
          }
          const n = shownTab ? dirty() : 0;
          if (n) {
            const back = shownTab; let leave = false;
            asking = true;
            const dlg = MQ.dialog({
              title: 'Leave without saving?', body: html`<p>${MQ.plural(n, 'unsaved change')} in ${sections.find(s => s.id === back)?.label}</p>`,
              foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-stay>Cancel</button><button type="button" class="mq-btn mq-btn--danger" data-leave>Discard changes</button>`,
              /* Closed any other way than Discard changes (Cancel, the cross, Escape, a press beside it): the section stays and its address is put back. */
              onClose: () => {
                asking = false;
                if (leave) return;
                history.replaceState(null, '', location.pathname + location.search + (back === sections[0]?.id ? '' : '#tab=' + back));
                dispatchEvent(new CustomEvent('mq:hash'));
              },
            });
            $('[data-stay]', dlg.el).addEventListener('click', () => dlg.close());
            $('[data-leave]', dlg.el).addEventListener('click', () => { leave = true; dlg.close(); plexEditor?.discard(); ctl.discardAll(); shownTab = current(); draw().then(() => scrollTo({ top: 0 })); });
            return;
          }
          shownTab = tab; draw().then(() => {
            if (tab !== 'integrations' || !MQ.hash.get('panel')) scrollTo({ top: 0 });
          });
          return;
        }
        if (tab === 'integrations') {
          const drawer = MQ.drawer.current;
          if (drawer?.el.dataset.integration && MQ.hash.get('open') !== drawer.el.dataset.integration) drawer.close();
          renderRole?.();
        }
        openFromHash();
      };
      /* core.js raises mq:hash for every change of the address, a hashchange included: one listener, or this runs twice. */
      addEventListener('mq:hash', onHash);
      shownTab = current();
      await draw();
    },
  });
})();
