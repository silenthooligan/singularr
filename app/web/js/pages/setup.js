/* Setup: the first run, guided steps on one centered page without the shell (body data-face="setup").
   It is Settings in another order: the same samples and routes (integrations, indexers, libraries, people,
   settings) and the same field kit. The server checkpoints active owner setup. Manual reruns and
   the demo navigate by the step in the address.

   The Native path, the default, asks for what Singularr cannot do by itself: a media server, a download client and
   an indexer, then the libraries. The Connected path connects the managers an owner runs instead. */
(() => {
  'use strict';
  const { html, raw, icon, fmt, $, $$ } = MQ;
  const { group, wire, save, demo } = MQ.cfg;

  /* Each step's place in the steps and its heading. */
  const STEPS = {
    path: ['Management', 'Who manages your libraries?'],
    server: ['Media server', 'Connect the media server'],
    downloads: ['Download client', 'Add a download client'],
    indexers: ['Indexers', 'Add indexers'],
    integrations: ['Managers', 'Connect managers'],
    libraries: ['Libraries', 'Map libraries'],
    people: ['People', 'People and sign-in'],
    review: ['Review', 'Review the setup'],
  };
  const PATH_STEPS = {
    native: ['path', 'server', 'downloads', 'indexers', 'libraries', 'people', 'review'],
    connected: ['path', 'server', 'integrations', 'libraries', 'people', 'review'],
  };
  const KIND = { movie: 'Movies', show: 'Shows', music: 'Music', homevideo: 'Home videos', video: 'Other videos' };
  /* What a library holds, in its own word: albums, recordings, titles. */
  const held = l => (l.kind === 'music' ? MQ.plural(l.albums ?? l.titles ?? 0, 'album')
    : ['homevideo', 'video'].includes(l.kind) ? MQ.plural(l.have ?? l.titles ?? 0, 'recording')
    : MQ.plural(l.titles ?? 0, 'title'));
  const humanize = k => fmt.cap(String(k || '').replace(/[._-]+/g, ' '));

  MQ.page({
    id: 'setup', title: 'Setup',
    async render(root, ws) {
      root.innerHTML = String(html`<div class="su"><p class="su-note" role="status">Loading setup…</p></div>`);
      async function readPart(name, field) {
        if (!MQ.live) return MQ.maybe(name + '.json');
        const data = await MQ.fetchJson('/' + name, { timeout: 8000, tries: 2 });
        if (!Array.isArray(data?.[field])) throw new Error('Could not verify ' + name + ' from the server');
        return data;
      }
      /* The direct indexers: null when the server does not list them. */
      const readFeeds = () => (MQ.live ? MQ.send('GET', '/indexers').then(r => (r.ok && Array.isArray(r.data) ? r.data : null), () => null) : Promise.resolve([]));
      const [initial, st, ints, libsData, people, rules] = await Promise.all([
        MQ.setupProgress(), readPart('settings', 'sections'), readPart('integrations', 'integrations'),
        readPart('libraries', 'libraries'), readPart('people', 'people'), readPart('rules', 'profiles'),
      ]);
      const sections = st?.sections || [];
      const fields = sections.flatMap(s => (s.groups || []).flatMap(g => g.fields || []));
      MQ.cfg.applyDemo(fields);
      const groupOf = (sectionId, groupId) => sections.find(s => s.id === sectionId)?.groups?.find(g => g.id === groupId);
      const types = new Map((ints?.types || []).map(t => [t.type, t]));
      const integrations = () => {
        const list = [...(ints?.integrations || [])];
        if (!MQ.live) {
          const saved = demo.all();
          for (const k of Object.keys(saved)) {
            const m = /^integrations\.([^.]+)\.type$/.exec(k); if (!m || list.some(i => i.id === m[1])) continue;
            const t = types.get(saved[k]) || {};
            list.push({ id: m[1], type: saved[k], group: t.group, name: saved[`integrations.${m[1]}.name`] || t.label, state: 'warn', detail: 'Saved in this browser', address: saved[`integrations.${m[1]}.address`] || '', source: 'saved' });
          }
        }
        return list.map(i => ({ ...i, group: i.group || types.get(i.type)?.group || 'other', typeLabel: types.get(i.type)?.label || humanize(i.type) }));
      };
      /* The integrations a step shows as connected: in the demo every one, live the configured ones. */
      const connectedOf = groupId => integrations().filter(i => i.group === groupId && (!MQ.live || i.configured !== false));
      const libs = libsData?.libraries || ws.libraries || [];
      /* A service was connected from a step: the step shows it. */
      async function connectedOne() {
        const fresh = await MQ.api('/integrations').catch(() => null);
        if (Array.isArray(fresh?.integrations)) Object.assign(ints, fresh);
        await paint();
      }
      const profileName = id => (rules?.profiles || []).find(p => p.id === id)?.label || id;
      let busy = false;
      let plexEditor = null;
      let landing = null;
      const dirtyFields = () => (ctl?.dirty() || 0) + Number(!!plexEditor?.dirty());
      const dirty = () => dirtyFields() + Number(current === 'path' && picked !== currentPath());
      let ctl = null;

      const pathField = fields.find(f => f.key === 'general.managementPath');
      const pathNames = { native: 'Manage with Singularr', connected: 'Keep Radarr or Sonarr' };
      /* The managers configured: the integrations of a type whose configuration selects the External managers, as the
         server says per type. */
      const installedManagers = () => MQ.stack.managersOf({ types: [...types.values()], integrations: integrations() });
      const currentPath = () => pathField?.value || (installedManagers().length ? 'connected' : 'native');
      let picked = currentPath();
      let savingPath = false;

      /* The steps of the path shown: the one being picked on the path step, the saved one after it. A step of the
         other path, as setup was left before, is the matching step of this one. */
      const stepsOf = path => PATH_STEPS[path === 'connected' ? 'connected' : 'native'];
      const ids = () => stepsOf(current === 'path' ? picked : currentPath());
      const onPath = (step, path) => (stepsOf(path).includes(step) ? step
        : step === 'integrations' ? 'downloads' : ['downloads', 'indexers'].includes(step) ? 'integrations' : null);
      const hashStep = () => MQ.hash.get('step') === 'done' ? 'review' : MQ.hash.get('step');
      let progress = initial;
      let current = 'path';
      current = progress && progress !== 'complete' ? onPath(progress, currentPath()) || 'path' : onPath(hashStep(), currentPath()) || 'path';

      /* A connector to add: its form here, a link to its instructions in Settings for one without a form, or the
         integration already there. */
      function service(t) {
        if (t.available === false) return html`<span class="su-listed"><b>${t.label}</b> · Configuration only</span>`;
        const existing = integrations().filter(i => i.type === t.type && (!MQ.live || i.configured !== false));
        if (t.max && existing.length >= t.max) {
          return html`<a class="mq-chip" href="${MQ.to('settings')}#tab=integrations&open=${encodeURIComponent(existing[0].id)}">${t.label}</a>`;
        }
        const here = MQ.live && MQ.caller?.kind === 'owner' && MQ.serviceConnection.adds(t.type, integrations());
        if (ints.editable === false && !here) {
          return html`<a class="mq-chip" href="${MQ.to('settings')}#tab=integrations&configure=${encodeURIComponent(t.type)}">${t.label}</a>`;
        }
        return html`<button type="button" class="mq-chip" data-add="${t.type}">${t.label}</button>`;
      }

      function stepsNav() {
        const list = ids(); const n = list.indexOf(current);
        return html`<nav class="mq-steps su-steps" aria-label="Setup steps">${list.map((sid, i) => html`<a class="mq-step" href="#step=${sid}"${raw(i < n ? ' data-done="1"' : i === n ? ' data-now="1" data-tone="info" aria-current="step"' : '')}>${STEPS[sid][0]}</a>`)}</nav>`;
      }

      function pathStep(body) {
        const active = currentPath();
        const managers = installedManagers().map(i => i.name).join(', ');
        const locked = !pathField?.editable || (MQ.live && MQ.sampled.has('settings.json'));
        const incomplete = MQ.live && MQ.caller?.kind === 'owner' && matchMedia('(min-width: 901px)').matches
          ? integrations().filter(i => ['radarr', 'sonarr'].includes(i.type) && i.configured === false) : [];
        const guidance = managers ? `Installed managers · ${managers}. Choose who manages each library in Settings → Libraries.`
          : pathField?.source === 'environment' ? 'The deployment sets the path with SINGULARR_MANAGEMENT_PATH.'
          : 'This account can view the current setup path.';
        body.innerHTML = String(html`${MQ.serviceFinder?.offer() || ''}<fieldset class="su-paths-choice"><legend class="sr">Management path</legend>
          ${[['native', 'Singularr chooses releases, sends downloads and places files when import is enabled. Connect an indexer, a download client and a media server.'],
             ['connected', MQ.connectedSetup.enabled() ? 'Radarr manages movies and Sonarr manages shows. Review them from Singularr.' : 'Radarr and Sonarr keep the catalog, search and import']].map(([value, copy]) => html`
            <label class="su-path-card"><input type="radio" name="managementPath" value="${value}"${raw(picked === value ? ' checked' : '')}>
            <span><b>${pathNames[value]}</b><small>${copy}</small></span></label>`)}
          </fieldset>
          ${MQ.connectedSetup.enabled() ? html`<p class="su-note">This sets the workspace default. Existing libraries keep their manager. <a class="mq-link" href="/settings#tab=libraries">Switch manager in Libraries</a></p>` : ''}
          ${MQ.pathImpact?.link() || ''}
          <div class="su-path-details" aria-live="polite"></div>
          ${locked ? html`<p class="su-note">Workspace default · ${pathNames[active]}<span>${guidance}</span></p>` : ''}
          ${!locked && !installedManagers().length ? html`<p class="su-need" data-path-need hidden><span>${MQ.stack.NEEDS_MANAGER}</span><span class="su-need-links">${[...types.values()].filter(t => t.selectsConnected).map(service)}</span></p>` : ''}
          ${incomplete.length ? html`<div class="su-need"><span>Finish an existing connection before adding a new manager.</span>
            <span class="su-need-links">${incomplete.map(i => html`<a class="mq-chip" data-incomplete-manager="${i.id}" href="${MQ.to('settings', null, {tab:'integrations',service:i.id,open:i.id})}">Manage ${i.name} · ${i.id}</a>`)}</span></div>` : ''}
          <details class="su-helpers">
            <summary>Music, subtitles, retention and cleanup</summary>
            <p>On either path, you can browse the music on the media server. Use separate tools to download new albums, apply retention rules or clean up downloads automatically. The search for missing subtitles is on <b>Subtitles</b>.</p>
            <p>Choosing a path leaves write access unchanged. Check each service in Settings → Integrations.</p>
          </details>
          <div role="alert" data-path-error></div>`);
        MQ.pathImpact?.mount(body);
        /* The stack of the path picked: what each role needs on it, in the words Settings uses. Import is built in
           only where the server imports; until then it is Off on Native, as in Settings, since only a manager would
           fill it and a manager selects the External managers. */
        function describe() {
          const roles = MQ.stack.build({ path: picked, integrations: [], types: [...types.values()], feeds: [], nativeImport: !!ints?.nativeImport });
          const word = r => (r.builtIn ? 'Built in' : r.leavesNative ? 'Off' : r.required ? 'Required' : 'Optional');
          $('.su-path-details', body).innerHTML = String(html`<dl class="su-stack" aria-label="${pathNames[picked]}">${roles.map(r => html`<div data-need="${word(r)}"><dt>${r.label}</dt><dd>${word(r)}</dd></div>`)}</dl>`);
          const nav = $('.su-steps', root);
          if (nav) nav.outerHTML = String(stepsNav());
          const kicker = $('.su-kicker', root);
          if (kicker) kicker.textContent = `Step 1 of ${ids().length}`;
          const next = $('[data-continue-path]', root);
          next.disabled = savingPath || (locked && picked !== active);
          /* A switch to the External managers needs a configured manager; a External managers saved before stays. */
          const refused = !!$('[data-path-need]', body) && picked === 'connected' && picked !== active;
          $('[data-path-need]', body)?.toggleAttribute('hidden', !refused);
          if (refused) { next.setAttribute('aria-disabled', 'true'); next.dataset.tip = MQ.stack.NEEDS_MANAGER; }
          else { next.removeAttribute('aria-disabled'); delete next.dataset.tip; }
        }
        body.addEventListener('change', e => {
          if (e.target.name !== 'managementPath') return;
          picked = e.target.value;
          $('[data-path-error]', body).textContent = '';
          describe();
        });
        describe();
        return [];
      }

      /* ------------------------------------------------------- steps */
      async function serverStep(body) {
        const rows = integrations();
        let effective;
        try { effective = await MQ.plexConnection.read(); }
        catch { MQ.plexConnection.failed(body, () => paint(true)); return []; }
        if (!body.isConnected) return [];
        if (effective) {
          /* Plex has its own form. Another server is connected like every other service, beside Plex or instead of it. */
          const others = ['jellyfin', 'emby'].filter(id => types.has(id)), there = connectedOf('server').filter(i => others.includes(i.type));
          const own = MQ.el(html`<div></div>`);
          body.replaceChildren(own, ...others.length ? [MQ.el(html`<section class="su-typegroup su-others"><h2>Jellyfin or Emby</h2>
            ${there.length ? html`<p>${MQ.stack.listWords(there.map(i => i.name))} ${there.length === 1 ? 'is' : 'are'} connected.</p>` : html`<p>Connect one of them instead of Plex, or beside it.</p>`}
            <div class="su-options">${others.filter(id => !there.some(i => i.type === id)).map(id => service(types.get(id)))}</div></section>`)] : []);
          const row = rows.find(i => i.type === 'plex' && i.id === effective.integrationId);
          const detail = effective.source === 'deployment' ? await MQ.api('/integrations/' + encodeURIComponent(effective.integrationId)) : null;
          if (!body.isConnected) return [];
          const showNext = view => {
            const next = $('[data-next]', root);
            if (next) next.innerHTML = String(html`${view.configured || there.length ? 'Continue' : 'Continue without a media server'}${icon('right', 'mq-icon--sm')}`);
          };
          showNext(effective);
          plexEditor = MQ.plexConnection.editor(own, effective, {
            onChange: showNext, name: row?.name || 'Plex', pins: (detail?.settings || []).filter(f => (f.part || 'connection') === 'connection' && (f.env || f.file)),
          });
          return [];
        }
        const plex = MQ.mediaServer(rows.filter(i => !MQ.live || i.configured === true));
        const t = types.get('plex') || { fields: [] };
        if (MQ.live && !plex) {
          const partial = MQ.mediaServer(rows);
          const detail = partial ? await MQ.api('/integrations/' + encodeURIComponent(partial.id)) : null;
          const fields = (detail?.settings || []).filter(f => (f.part || 'connection') === 'connection' && (f.env || f.file));
          const source = partial?.source === 'file' ? 'the mounted instance file and the deployment environment' : 'the deployment environment';
          const help = partial ? `Complete the existing ${partial.name} connection in ${source}. With Compose, recreate the workspace after updating its configuration.` : 'Server address and Plex token';
          const target = partial ? { tab: 'integrations', open: partial.id } : { tab: 'integrations', configure: 'plex' };
          body.innerHTML = String(html`${MQ.callout('Connect Plex', help, 'info')}${fields.length ? html`<dl class="su-summary">${fields.map(f => html`<div><dt>${f.label}</dt><dd><code>${f.env || f.file}</code></dd></div>`)}</dl>` : ''}<a class="mq-link" href="${MQ.to('settings', null, target)}">Plex connection instructions</a>`);
          return [];
        }
        let g;
        if (plex) {
          const det = MQ.live ? await MQ.api('/integrations/' + encodeURIComponent(plex.id)) : await MQ.maybe(`integrations/${plex.id}.json`);
          if (!det && MQ.live) {
            body.innerHTML = String(html`${MQ.callout('Could not read the Plex connection', 'Retry to load its current settings.', 'warn')}<button type="button" class="mq-btn" data-reload>Retry connection details</button>`);
            return [];
          }
          const fs = (det?.settings || []).map(f => ({ ...f }));
          MQ.cfg.applyDemo(fs);
          g = { id: 'plex', label: 'Connection', help: plex.source === 'environment' ? 'Set in the environment' : '', fields: fs.filter(f => (f.part || 'connection') === 'connection') };
        } else {
          g = { id: 'plex', label: 'Connection', fields: (t.fields || []).filter(f => f.part !== 'schedule').map(f => ({ ...f, key: `integrations.plex.${f.key}`, value: '', editable: true, source: 'default' })) };
        }
        body.innerHTML = String(html`${plex ? html`<div class="su-status">${MQ.stateDot(plex.state)}<div><b>${plex.name}</b><small>${MQ.join([plex.version ? `Version ${plex.version}` : '', plex.detail], ' · ')}</small></div><button type="button" class="mq-btn mq-btn--sm" data-test="${plex.id}"${MQ.live ? '' : MQ.off()}>${icon('bolt', 'mq-icon--sm')}Test</button></div><div data-result></div>` : ''}${g.fields.length ? group(g, {}) : ''}`);
        return [g];
      }
      /* The Native path's download client: grabs go to it. */
      function downloadsStep(body) {
        const clients = connectedOf('downloads');
        const kinds = [...types.values()].filter(t => t.group === 'downloads');
        const takers = kinds.filter(t => (t.writes || []).length).map(t => t.label);
        /* A grab goes to a client whose type adds releases, once its action has write access. */
        const grabs = i => {
          const a = (i.actions || []).find(x => x.id === 'grab');
          if (!a) return 'Not supported';
          return a.access === 'act' ? 'Write access' : 'Read-only';
        };
        body.innerHTML = String(html`${MQ.serviceFinder?.offer() || ''}<p class="su-need"><span class="mq-badge mq-badge--line">Required</span>${takers.length ? html`<span>Grabs: ${takers.join(' or ')}</span>` : ''}</p>
          ${clients.length ? html`<div data-clients></div>` : ''}
          <section class="su-typegroup"><h2>${clients.length ? 'Other clients' : 'Download clients'}</h2><div class="su-options">${kinds.map(service)}</div></section>`);
        if (!clients.length) return [];
        MQ.table($('[data-clients]', body), {
          id: 'su-clients', rows: clients, toolbar: 'mini', title: 'Download clients', pageSize: 0, sticky: false,
          columns: [
            { key: 'name', label: 'Client', always: true, m: 'main', render: i => (i.name === i.typeLabel ? html`<b class="su-name">${i.name}</b>` : html`<span class="mq-cell-two"><b>${i.name}</b><small>${i.typeLabel}</small></span>`) },
            { key: 'state', label: 'Status', m: 'side', render: i => html`<span data-tip="${i.detail || ''}">${MQ.stateDot(i.state)}</span>` },
            { key: 'grabs', label: 'Grabs', m: 'sub', value: grabs, render: i => html`<span>${grabs(i)}</span>${grabs(i) === 'Read-only' ? html` <a class="mq-link" href="${MQ.to('settings')}#tab=integrations&open=${encodeURIComponent(i.id)}">Change</a>` : ''}` },
            { key: 'address', label: 'Address', m: 'hide', cls: 'hide-md', render: i => html`<span class="mono su-addr">${i.address || ''}</span>` },
          ],
        });
        return [];
      }
      /* The Native path's indexers: the direct indexers in place, an indexer manager as an option. */
      function indexersStep(body) {
        const managers = connectedOf('indexers');
        const kinds = [...types.values()].filter(t => t.group === 'indexers');
        body.innerHTML = String(html`${MQ.serviceFinder?.offer() || ''}<p class="su-need"><span class="mq-badge mq-badge--line">Required</span><span>At least one indexer</span></p>
          <div data-direct></div>
          <section class="su-typegroup"><h2>Indexer managers</h2><p>${MQ.stack.role('indexers').adds}</p>
            <div class="su-options">${managers.map(i => html`<span class="su-int">${MQ.stateDot(i.state, i.name)}</span>`)}${kinds.map(service)}</div>
            <details class="su-helpers"><summary>Indexer helpers</summary><p>Byparr and FlareSolverr run beside the indexers, without a connector.</p></details></section>`);
        const direct = $('[data-direct]', body);
        if (MQ.live) MQ.nativeIndexers.mount(direct);
        else direct.innerHTML = String(html`<div class="mq-section-head"><h3>Direct indexers</h3></div>${MQ.empty('No direct indexers', '', 'search')}`);
        return [];
      }
      /* The Connected path's managers, then the services beside them by role. */
      function integrationsStep(body) {
        const managers = installedManagers().filter(i => i.group === 'managers' && ['radarr', 'sonarr'].includes(i.type));
        if (MQ.connectedSetup.enabled() && managers.length) {
          MQ.connectedSetup.mount(body, managers);
          return [];
        }
        const list = integrations().filter(i => i.group !== 'server' && i.configured !== false);
        const order = ['managers', 'downloads', 'indexers', 'requests', 'playback', 'upkeep', 'processing', 'subtitles', 'speech', 'ai', 'metadata'];
        const choices = [...types.values()].filter(t => t.group !== 'server');
        const groups = (ints?.groups || []).filter(g => choices.some(t => t.group === g.id))
          .sort((a, b) => (order.indexOf(a.id) + 1 || 99) - (order.indexOf(b.id) + 1 || 99));
        body.innerHTML = String(html`${MQ.serviceFinder?.offer() || ''}<div class="su-types">${groups.map(g => html`<section class="su-typegroup"><h2>${g.label}${g.id === 'managers' ? html` <span class="mq-badge mq-badge--line">Required</span>` : ''}</h2>
            <p>${g.description || ''}</p><div class="su-options">${choices.filter(t => t.group === g.id).map(service)}</div>
            ${g.id === 'indexers' ? html`<p><a class="mq-link" href="${MQ.to('settings')}#tab=indexers">Direct indexers</a></p><details class="su-helpers"><summary>Indexer helpers</summary><p>Byparr and FlareSolverr run beside the indexers, without a connector.</p></details>` : ''}
          </section>`)}</div>
          ${list.length ? html`<div data-ints></div>` : ''}`);
        if (!list.length) return [];
        const groupLabel = id => (ints?.groups || []).find(g => g.id === id)?.label || humanize(id);
        MQ.table($('[data-ints]', body), {
          id: 'su-ints', rows: list, toolbar: 'mini', title: 'Connected', pageSize: 0, sticky: false, sort: { key: 'group', dir: 'asc' },
          empty: { title: 'No integrations', text: '', icon: 'plug' },
          columns: [
            { key: 'name', label: 'Integration', always: true, m: 'main', render: i => (i.name === i.typeLabel ? html`<b class="su-name">${i.name}</b>` : html`<span class="mq-cell-two"><b>${i.name}</b><small>${i.typeLabel}</small></span>`) },
            { key: 'group', label: 'Category', m: 'hide', value: i => order.indexOf(i.group), render: i => groupLabel(i.group), cls: 'c-dim hide-md' },
            { key: 'state', label: 'Status', m: 'side', render: i => html`<span data-tip="${i.detail || ''}">${MQ.stateDot(i.state)}</span>` },
            { key: 'address', label: 'Address', m: 'sub', render: i => html`<span class="mono su-addr">${i.address || ''}</span>` },
          ],
        });
        return [];
      }
      async function librariesStep(body) {
        const setup = MQ.librarySetup;
        let inventory = libsData;
        if (MQ.live) {
          try { inventory = await readPart('libraries', 'libraries'); }
          catch {
            body.innerHTML = String(html`<p role="alert">Could not read the libraries.</p><button type="button" class="mq-btn" data-review-retry>Retry libraries</button>`);
            return [];
          }
        }
        const all = integrations();
        const name = id => all.find(i => i.id === id)?.name || id;
        const libraryRows = inventory?.libraries || libs;
        const edit = hash => MQ.to('settings', {from:'setup', step:'libraries'}, {tab:'libraries', ...hash});
        const titles = connectedOf('metadata');
        const sources = [...types.values()].filter(t => t.group === 'metadata' && !titles.some(i => i.type === t.type));
        const g = groupOf('libraries', 'new');
        body.innerHTML = String(html`${titles.length || sources.length ? html`<section class="su-typegroup su-titles"><h2>Titles and artwork</h2>
            <p>TMDB names what is in your folders and finds new titles. Its token is free. TVDB is optional and adds its own episode order.</p>
            <div class="su-options">${titles.map(i => html`<span class="su-int">${MQ.stateDot(i.state, types.get(i.type)?.label || i.name)}</span>`)}${sources.map(service)}</div></section>` : ''}
          ${setup.desktop() && MQ.permits('settings') ? html`<div class="st-folder-actions"><a class="mq-btn" href="${edit({})}">Manage libraries</a>
          ${MQ.folderRoutes() ? html`<a class="mq-btn" href="${edit({tab:'folders'})}">Library folders</a>` : ''}
          ${inventory?.canCreate ? html`<a class="mq-btn mq-btn--primary" href="${edit({add:'library'})}">Add library</a>` : ''}</div>` : ''}<div data-libs></div>${g ? group(g, {}) : ''}${MQ.storageCheck.available() ? html`<div data-storage></div>` : ''}`);
        if (MQ.storageCheck.available()) MQ.storageCheck.mount($('[data-storage]', body));
        MQ.table($('[data-libs]', body), {
          id: 'su-libs', rows: libraryRows, toolbar: 'mini', title: 'Libraries', pageSize: 0, sticky: false,
          empty: { title: 'No libraries', text: '', icon: 'layers' },
          columns: [
            { key: 'name', label: 'Library', always: true, m: 'main', render: l => html`<span class="su-lib">${icon(l.kind, 'mq-icon--sm')}<span class="mq-cell-two"><b>${l.name}</b><small>${MQ.join([l.name === KIND[l.kind] ? '' : KIND[l.kind] || humanize(l.kind), held(l), fmt.size(l.size)], ' · ')}</small></span></span>` },
            { key: 'manager', label: 'Manager', m: 'side', render: l => setup.media(l) ? setup.owner(l, name) : (l.manager ? name(l.manager) : l.management === 'native' ? 'Singularr' : html`<span class="muted">None</span>`) },
            { key: 'folders', label: 'Folders', m: 'sub', sort: false, td: 'c-wrap', render: l => setup.media(l) ? html`<span class="su-paths">${l.plexKey ? MQ.sectionName(l.plexKey) : 'No linked section'}
              <small>${l.manager ? 'Folders in ' + setup.owner(l,name) : l.ownerDefined && l.roots?.length ? 'Destination · ' + l.roots.join(', ') : 'No destination assigned'}</small></span>` : html`<span class="su-paths">${(l.locations || []).map((p, n) => html`<code>${p}</code>${l.manager && l.roots?.[n] && l.roots[n] !== p ? html`<span class="muted"> as ${l.roots[n]}</span>` : ''}`)}</span>` },
            ...(setup.desktop() && MQ.permits('settings') ? [{key:'setup', label:'Setup', sort:false, render:l => html`<div class="st-folder-actions">
              <a class="mq-btn mq-btn--sm" href="${edit(setup.media(l) && MQ.folderRoutes() ? {tab:'folders', library:l.id} : {open:l.id})}">Folders</a>
              ${setup.media(l) && MQ.folderRoutes() ? html`<a class="mq-btn mq-btn--sm" href="${edit({library:l.id})}">Check library</a>` : ''}
              ${setup.canGuide(l, inventory) ? html`<a class="mq-btn mq-btn--sm" href="${edit({switchManager:l.id})}">Switch manager</a>` : ''}</div>`}] : []),
            { key: 'profile', label: 'Quality profile', m: 'hide', cls: 'hide-md', render: l => (l.profile ? profileName(l.profile) : html`<span class="faint">None</span>`) },
          ],
        });
        return g ? [g] : [];
      }
      function peopleStep(body) {
        const gs = ['signin', 'defaults'].map(id => groupOf('people', id)).filter(Boolean);
        const roles = people?.roles || [];
        const count = r => (people?.people || []).filter(p => p.role === r.id).length;
        body.innerHTML = String(html`${roles.length ? html`<div class="su-roles">${roles.map(r => html`<div><b>${fmt.num(count(r))}</b><span>${r.label}</span></div>`)}</div>` : ''}
          ${gs.map(g => group(g, {}))}`);
        return gs;
      }
      const probeKey = 'mq:setup:plex-tests:' + (MQ.caller?.name || '');
      let probes = new Map();
      try {
        const stored = JSON.parse(sessionStorage.getItem(probeKey) || '[]');
        probes = new Map(stored.filter(([id, ok]) => typeof id === 'string' && (typeof ok === 'boolean' || ok === null)));
      } catch { /* In-memory results still work when storage is unavailable. */ }
      let reviewVerified = false;
      async function reviewStep(body) {
        const finish = $('[data-finish]', root);
        reviewVerified = false; finish.disabled = true; landing = null;
        body.innerHTML = String(html`<p class="su-note" role="status">Checking current connections and libraries…</p>`);
        let snapshot = ints, all = integrations(), libraryRows = libs, reviewFields = fields, effective = null, feeds = null;
        if (MQ.live) {
          try {
            const [catalog, library, settings, connection, direct] = await Promise.all([
              readPart('integrations', 'integrations'), readPart('libraries', 'libraries'), readPart('settings', 'sections'), MQ.plexConnection.read(), readFeeds(),
            ]);
            effective = connection; snapshot = catalog; all = catalog.integrations; libraryRows = library.libraries; feeds = direct;
            reviewFields = settings.sections.flatMap(s => (s.groups || []).flatMap(g => g.fields || []));
          } catch {
            body.innerHTML = String(html`<div role="alert">Could not verify current connections, libraries and settings. Retry before finishing.</div><button type="button" class="mq-btn" data-review-retry>Retry review</button>`);
            return [];
          }
        } else feeds = [];
        if (!body.isConnected) return [];

        const ready = MQ.mediaServer(all.filter(i => !MQ.live || i.configured === true));
        /* Plex as its own form knows it, or the other server that stands in for it. */
        const own = effective?.configured ? effective : null, name = own || !ready ? 'Plex' : ready.name;
        const plex = own ? all.find(i => i.type === 'plex' && i.id === own.integrationId) || { name: 'Plex' } : ready;
        const libraries = libraryRows.map(l => l.name).filter(Boolean);
        const groupOfRow = i => i.group || types.get(i.type)?.group;
        const connected = all.filter(i => groupOfRow(i) !== 'server' && (!MQ.live || i.configured === true));
        const named = list => MQ.stack.listWords(list.map(i => i.name));
        const missing = MQ.stateDot('warn', 'Not configured');
        let status = ['No media server connected yet', 'info'];
        const lastTest = own ? MQ.plexConnection.proof(own) : probes.get(plex?.id);
        if (plex && lastTest !== undefined) {
          const result = lastTest;
          status = result === null ? [`The last ${name} test could not be verified`, 'warn']
            : result ? [`${name} passed the connection test`, 'ok'] : [`${name} failed the connection test`, 'bad'];
        } else if (plex) {
          status = !own && plex.state === 'ok' ? [`${name} responded at its last sync`, 'ok'] : [`${name} connection needs verification`, 'warn'];
        }
        const [message, tone] = status;
        const statusIcon = { info: 'server', warn: 'info', bad: 'alert', ok: 'check' }[tone];
        const selectedPath = reviewFields.find(f => f.key === 'general.managementPath')?.value || currentPath();
        const methods = reviewFields.find(f => f.key === 'access.methods');
        const settingsLink = `${MQ.to('settings')}#tab=integrations`;
        /* Each path's own rows: what it requires, and on Native what is optional beside it. */
        let rows;
        if (selectedPath === 'connected') {
          const managers = connected.filter(i => groupOfRow(i) === 'managers');
          rows = [
            ['Managers', managers.length ? named(managers) : missing, '#step=integrations', 'Change'],
            ['Integrations', MQ.plural(connected.length, 'configured integration'), settingsLink, 'Settings'],
          ];
        } else {
          const clients = connected.filter(i => groupOfRow(i) === 'downloads');
          const indexerManagers = connected.filter(i => groupOfRow(i) === 'indexers');
          const enabled = (feeds || []).filter(f => f.enabled !== false).length;
          const indexers = [enabled ? MQ.plural(enabled, 'direct indexer') : '', ...indexerManagers.map(i => i.name)].filter(Boolean);
          const titles = connected.filter(i => groupOfRow(i) === 'metadata');
          const optional = connected.filter(i => !['downloads', 'indexers', 'metadata'].includes(groupOfRow(i)));
          rows = [
            ['Download client', clients.length ? named(clients) : missing, '#step=downloads', 'Change'],
            ['Titles and artwork', titles.length ? MQ.stack.listWords(titles.map(i => types.get(i.type)?.label || i.name)) : missing, '#step=libraries', 'Change'],
            ['Indexers', indexers.length ? MQ.stack.listWords(indexers) : feeds ? missing : html`<span class="faint">Unknown</span>`, '#step=indexers', 'Change'],
            ['Optional integrations', optional.length ? named(optional) : 'None', settingsLink, 'Settings'],
          ];
        }
        const currentTypes = new Map((snapshot?.types || [...types.values()]).map(t => [t.type, t]));
        const roles = MQ.stack.build({ path: selectedPath, feeds, types: [...currentTypes.values()],
          integrations: all.map(i => ({ ...i, group: i.group || currentTypes.get(i.type)?.group })),
          nativeImport: snapshot?.nativeImport, placementWorker: snapshot?.placementWorker });
        const target = selectedPath === 'connected' ? await MQ.connectedSetup.landing(all, libraryRows) : null;
        if (!body.isConnected) return [];
        landing = target;
        if (landing) rows.push(['Open after setup', landing.name, '#step=integrations', 'Change']);
        reviewVerified = true; finish.disabled = false;
        const { issues, gaps } = MQ.stack.inventory(roles);
        if (issues.length || gaps.length) rows.push(['Needs attention',
          MQ.stack.listWords([...issues.map(i => i.name || i.id), ...gaps.map(r => r.label)]), settingsLink, 'Review']);
        body.innerHTML = String(html`<div class="su-done" data-tone="${tone}">${icon(statusIcon, 'mq-icon--lg')}<div><b>${message}</b></div></div>
          <dl class="su-summary">${[
            ['Management path', pathNames[selectedPath], '#step=path', 'Change'],
            ['Media server', plex ? (own ? MQ.join([plex.name, own.url], ' · ') : MQ.join([plex.name, plex.version, plex.detail], ' · ')) : missing, '#step=server', 'Change'],
            ...rows,
            ['Libraries', libraries.length ? libraries.join(', ') : 'No libraries discovered', '#step=libraries', 'Change'],
            ['Sign-in methods', methods ? MQ.cfg.display(methods) : '', '#step=people', 'Change'],
          ].map(([k, v, href, verb]) => html`<div><dt>${k}</dt><dd>${v || ''}</dd><a class="mq-link" href="${href}">${verb}</a></div>`)}</dl>
          ${later(roles)}`);
        return [];
      }
      /* The services an installation can bring and has not, each with what it adds. They wait in Settings. */
      function later(roles) {
        const open = roles.filter(r => ['subtitles', 'speech', 'ai', 'processing'].includes(r.id) && !r.working.length);
        return open.length ? html`<section class="su-later" aria-labelledby="su-later"><h2 id="su-later">Optional services</h2><p>Each can be connected later in Settings.</p>
          <ul>${open.map(r => html`<li><a class="mq-link" href="${MQ.to('settings', null, { tab: 'integrations', role: r.id })}">${r.label}</a><span>${r.adds}</span></li>`)}</ul></section>` : '';
      }
      const BODY = { path: pathStep, server: serverStep, downloads: downloadsStep, indexers: indexersStep, integrations: integrationsStep, libraries: librariesStep, people: peopleStep, review: reviewStep };

      /* Add an integration from the step: its typed form, saved as Settings saves it. */
      function addIntegration(type) {
        const t = types.get(type); if (!t) return;
        if (MQ.live && MQ.serviceConnection.adds(type, integrations())) { MQ.serviceConnection.open(type, { onSaved: connectedOne }); return; }
        const taken = new Set(integrations().map(i => i.id));
        let id = t.type; for (let n = 2; taken.has(id); n++) id = `${t.type}-${n}`;
        const g = { id: 'su-new', label: '', fields: [{ key: 'name', label: 'Name', type: 'text', value: id === t.type ? t.label : `${t.label} ${id.split('-').pop()}`, required: true }, ...(t.fields || [])].map(f => ({ ...f, editable: true, source: 'default', value: f.value ?? (f.type === 'duration' ? 900 : '') })) };
        const dlg = MQ.dialog({
          title: `Add ${t.label}`, wide: true, body: html`<p class="muted mb-3">${t.description || ''}</p>${group(g, { flush: true, bar: false })}<div data-result></div>`,
          foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-create>${icon('plus', 'mq-icon--sm')}Add ${t.label}</button>`,
        });
        wire(dlg.el, [g], { flush: true, bar: false });
        $('[data-create]', dlg.el).addEventListener('click', async () => {
          const v = {}; let bad = 0;
          for (const r of $$('.st-row', dlg.el)) {
            const f = r._f; v[f.key] = MQ.cfg.TYPES[f.type].read(r);
            const why = MQ.cfg.check(f, v[f.key]) || (f.key === 'address' && !v.address ? 'Address required' : '');
            $('.st-err', r).textContent = why; if (why) bad++;
          }
          if (bad) return;
          const values = { [`integrations.${id}.type`]: t.type, [`integrations.${id}.name`]: v.name };
          for (const f of t.fields || []) if (v[f.key] !== '' && v[f.key] != null) values[`integrations.${id}.${f.key}`] = v[f.key];
          const res = await save(values);
          if (!res.ok) { $('[data-result]', dlg.el).innerHTML = String(MQ.callout("Couldn't add integration", res.message || '', 'bad')); return; }
          dlg.close(); MQ.toast(res.demo ? html`<b>${v.name}</b> saved in this browser` : html`<b>${v.name}</b> added`, 'ok');
          paint();
        });
      }

      /* ------------------------------------------------------- the page */
      let paintRevision = 0;
      async function paint(focusStep = false) {
        const revision = ++paintRevision;
        plexEditor = null;
        const id = current; const list = ids(); const n = list.indexOf(id);
        const [, title] = STEPS[id];
        root.innerHTML = String(html`<div class="su">
          <header class="su-brand"><span class="su-logo">${MQ.mark('horizon')}</span><b>${ws.name || 'Singularr'}</b><span class="muted">Setup</span></header>
          ${stepsNav()}
          <section class="mq-panel su-card">
            <header class="su-head"><span class="su-kicker">Step ${n + 1} of ${list.length}</span><h1 tabindex="-1">${title}</h1></header>
            <div class="su-body" id="su-body"></div>
            <p class="su-note" data-progress-note role="status" hidden></p>
            <footer class="su-foot">${n > 0 ? html`<a class="mq-btn mq-btn--ghost" href="#step=${list[n - 1]}">${icon('left', 'mq-icon--sm')}Back</a>` : html`<span></span>`}${id === 'review' ? html`<button type="button" data-finish class="mq-btn mq-btn--primary">Finish setup${icon('right', 'mq-icon--sm')}</button>` : html`<button type="button" data-next${raw(id === 'path' ? ' data-continue-path' : '')} class="mq-btn mq-btn--primary">Continue${icon('right', 'mq-icon--sm')}</button>`}</footer>
          </section>
          <p class="su-fine">${progress && progress !== 'complete' ? html`<button type="button" class="mq-link" data-skip>Skip setup</button>` : html`<a class="mq-link" href="${MQ.to('index')}">Return to workspace</a>`}</p></div>`);
        const body = $('#su-body', root);
        const groups = await BODY[id](body);
        if (revision !== paintRevision) return;
        ctl = wire(body, groups, {});
        if (MQ.live) for (const a of $$('a[href]', body)) {
          const u = new URL(a.href);
          if (u.origin === location.origin && u.pathname === MQ.to('settings')) {
            u.searchParams.set('from', 'setup'); u.searchParams.set('step', id);
            a.href = u.pathname + u.search + u.hash;
          }
        }
        if (focusStep) $('h1', root).focus({ preventScroll: true });
        document.title = `${STEPS[id][0]} · Setup · ${ws.name || 'Singularr'}`;
      }
      function say(message) {
        const note = $('[data-progress-note]', root);
        note.hidden = false; note.textContent = message;
      }
      function putHash(id) {
        history.replaceState(null, '', location.pathname + location.search + '#step=' + id);
      }
      async function stale(discard) {
        const latest = await MQ.setupProgress();
        if (!latest) throw new Error('The server could not read setup progress.');
        if (!discard && dirty() && !await MQ.ask('Setup changed in another tab', 'Reload the saved setup and discard the unsaved edits on this step?', 'Reload setup')) {
          say('The edits are still here. Continue again to reload the saved setup.'); return;
        }
        plexEditor?.discard(); ctl?.discardAll(); picked = currentPath();
        const target = new URL(location.href);
        target.searchParams.set('setupChanged', '1');
        target.hash = 'step=' + (latest === 'complete' ? 'review' : latest);
        location.replace(target.href);
      }
      async function navigate(to, skip = false) {
        if (busy || !to || (to === current && !skip)) return;
        if (plexEditor?.pending()) { say('Wait for the Plex operation to finish before leaving this step.'); return; }
        busy = true;
        try {
          const pathChanges = current === 'path' && picked !== currentPath();
          const discard = skip || !!dirtyFields();
          if (skip) {
            if (!await MQ.ask('Skip setup?', 'Open the workspace and stop automatic setup on future visits. Unsaved edits on this step will be discarded. Setup reopens from Settings.', 'Skip setup')) return;
          } else if (dirtyFields() && !await MQ.ask('Leave without saving?', `Discard ${MQ.plural(dirtyFields(), 'unsaved change')} on this step?`, 'Discard changes')) return;
          const tracking = !!progress && progress !== 'complete';
          if (pathChanges && !skip) {
            if (!pathField?.editable || (MQ.live && MQ.sampled.has('settings.json'))) { say('Select the current management path to continue.'); return; }
            if (picked === 'connected' && !installedManagers().length) { $('[data-path-error]', root).textContent = MQ.stack.NEEDS_MANAGER; return; }
            if (!await MQ.stack.confirmPath(picked, MQ.stack.places(ints))) return;
            savingPath = true;
            for (const radio of $$('input[name="managementPath"]', root)) radio.disabled = true;
            if (!tracking) {
              const result = await save({ 'general.managementPath': picked });
              if (!result.ok) {
                $('[data-path-error]', root).textContent = result.errors?.['general.managementPath'] || result.message || 'Could not save this choice. Try again.';
                return;
              }
              pathField.value = picked;
            }
          }
          if (tracking) {
            const card = $('.su-card', root);
            card.setAttribute('aria-busy', 'true');
            say('Saving setup progress…');
            const payload = { from: progress, step: to };
            if (pathChanges && !skip) payload.managementPath = picked;
            const result = await MQ.send('PATCH', '/setup', payload);
            if (result.status === 409) { await stale(discard); return; }
            if (result.status === 422 && pathChanges && !skip) {
              $('[data-progress-note]', root).hidden = true;
              $('[data-path-error]', root).textContent = result.data?.errors?.['general.managementPath'] || 'This management path cannot be saved.';
              return;
            }
            if (!result.ok || result.data?.step !== to) {
              say('Could not save setup progress. The step is still open. Try again.'); return;
            }
            if (pathChanges && !skip) pathField.value = picked;
            progress = to;
          }
          plexEditor?.discard(); ctl?.discardAll();
          if (to === 'complete') {
            try { sessionStorage.removeItem(probeKey); } catch { /* private mode */ }
            picked = currentPath();
            MQ.connectedSetup.clear();
            location.assign(!skip && picked === 'connected' && landing ? MQ.connectedSetup.destination(landing) : MQ.to('index'));
            return;
          }
          current = to; putHash(to); await paint(true); scrollTo({ top: 0 });
        } catch { say('Could not reach the server. The setup step is still open. Try again.'); }
        finally {
          savingPath = false; busy = false;
          $('.su-card', root)?.removeAttribute('aria-busy');
          for (const radio of $$('input[name="managementPath"]', root)) radio.disabled = false;
        }
      }
      /* A step asked for by its address: on this path, or the matching step of it. */
      const stepOf = step => onPath(step, current === 'path' ? picked : currentPath());
      root.addEventListener('click', async e => {
        const next = e.target.closest('[data-next]');
        const jump = e.target.closest('a[href^="#step="]');
        const skip = e.target.closest('[data-skip]');
        const finish = e.target.closest('[data-finish]');
        if (e.target.closest('[data-review-retry]')) { await paint(true); return; }
        if (finish && !reviewVerified) return;
        if (next || jump || skip || finish) {
          e.preventDefault();
          const to = skip || finish ? 'complete' : jump ? stepOf(new URLSearchParams(jump.hash.slice(1)).get('step')) : ids()[ids().indexOf(current) + 1];
          await navigate(to, !!skip); return;
        }
        if (e.target.closest('[data-find-services]')) { MQ.serviceFinder.open({ onConnected: connectedOne }); return; }
        const add = e.target.closest('[data-add]'); if (add && !add.disabled) { addIntegration(add.dataset.add); return; }
        const t = e.target.closest('[data-test]');
        if (e.target.closest('[data-reload]')) { location.reload(); return; }
        if (t) {
          const out = $('[data-result]', root);
          if (!MQ.live) return;
          t.disabled = true;
          const r = await MQ.send('POST', `/integrations/${encodeURIComponent(t.dataset.test)}/test`);
          t.disabled = false;
          const ok = r.ok && typeof r.data?.ok === 'boolean' ? r.data.ok : null;
          probes.set(t.dataset.test, ok);
          try { sessionStorage.setItem(probeKey, JSON.stringify([...probes])); } catch { /* private mode */ }
          if (current === 'review') await paint();
          out.innerHTML = String(MQ.callout(ok === null ? 'Test unavailable' : ok ? 'Test passed' : 'Test failed', ok ? MQ.join([r.data?.ms != null ? `${fmt.num(r.data.ms)} ms` : '', r.data?.detail], ' · ') : r.data?.detail || r.data?.title || '', ok ? 'ok' : 'bad'));
          return;
        }
      });
      addEventListener('beforeunload', e => {
        if (dirty() || plexEditor?.pending()) { e.preventDefault(); e.returnValue = ''; }
      });
      addEventListener('hashchange', () => {
        const proposed = stepOf(hashStep());
        putHash(current);
        if (proposed && ids().includes(proposed)) navigate(proposed);
      });
      addEventListener('pageshow', e => {
        if (e.persisted && MQ.live && !dirty()) location.reload();
      });
      putHash(current);
      await paint();
      if (MQ.param('setupChanged') === '1') {
        const clean = new URL(location.href);
        clean.searchParams.delete('setupChanged');
        history.replaceState(null, '', clean.pathname + clean.search + clean.hash);
        say(progress === 'complete' ? 'Setup was finished in another tab. The workspace is ready.' : 'Setup changed in another tab. Continue from the saved step.');
      }
    },
  });
})();
