/* Setup: the first run, guided steps on one centered page without the shell (body data-face="setup").
   It is Settings in another order: the same samples and routes (integrations, libraries, people,
   settings) and the same field kit. The server checkpoints active owner setup. Manual reruns and
   static previews navigate by the step in the address. */
(() => {
  'use strict';
  const { html, raw, icon, fmt, $, $$ } = MQ;
  const { group, wire, save, demo } = MQ.cfg;

  const STEPS = [
    ['path', 'Management', 'Choose your management path'],
    ['server', 'Media server', 'Connect the media server'],
    ['integrations', 'Integrations', 'Add integrations'],
    ['libraries', 'Libraries', 'Map libraries'],
    ['people', 'People', 'People and sign-in'],
    ['review', 'Review', 'Review your setup'],
  ];
  const KIND = { movie: 'Movies', show: 'Shows', music: 'Music', homevideo: 'Home video' };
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
      const groupLabel = id => (ints?.groups || []).find(g => g.id === id)?.label || humanize(id);
      const libs = libsData?.libraries || ws.libraries || [];
      const profileName = id => (rules?.profiles || []).find(p => p.id === id)?.label || id;
      const ids = STEPS.map(s => s[0]);
      const hashStep = () => MQ.hash.get('step') === 'done' ? 'review' : MQ.hash.get('step');
      let progress = initial;
      let current = progress && progress !== 'complete' ? progress : ids.includes(hashStep()) ? hashStep() : 'path';
      let busy = false;
      let plexEditor = null;
      const dirtyFields = () => (ctl?.dirty() || 0) + Number(!!plexEditor?.dirty());
      const dirty = () => dirtyFields() + Number(current === 'path' && picked !== currentPath());
      let ctl = null;

      const pathField = fields.find(f => f.key === 'general.managementPath');
      const pathNames = { native: 'Singularr Native', connected: 'Connected stack' };
      const managerTypes = new Set(['radarr', 'sonarr', 'seerr']);
      const installedManagers = () => integrations().filter(i => managerTypes.has(i.type) && i.configured !== false);
      const currentPath = () => pathField?.value || (installedManagers().length ? 'connected' : 'native');
      let picked = currentPath();
      let savingPath = false;

      function pathStep(body) {
        const active = currentPath();
        const managers = installedManagers().map(i => i.name).join(', ');
        const locked = !pathField?.editable || (MQ.live && MQ.sampled.has('settings.json'));
        const guidance = managers ? `Configured services: ${managers}. To use Native, remove their connection settings and recreate the workspace service.`
          : pathField?.source === 'environment' ? 'Your deployment sets the path with SINGULARR_MANAGEMENT_PATH.'
          : 'This account can view the current setup path.';
        body.innerHTML = String(html`<fieldset class="su-paths-choice"><legend class="sr">How do you want to manage your library?</legend>
          ${[['native', 'Start with Plex and Singularr’s built-in library, playback and quality tools.'],
             ['connected', 'Keep Radarr, Sonarr and your other services. Manage them together in Singularr.']].map(([value, copy]) => html`
            <label class="su-path-card"><input type="radio" name="managementPath" value="${value}"${raw(picked === value ? ' checked' : '')}>
            <span><b>${pathNames[value]}</b><small>${copy}</small></span></label>`)}
          </fieldset>
          <div class="su-path-details" aria-live="polite"></div>
          ${locked ? html`<p class="su-note">Current path · ${pathNames[active]}<span>${guidance}</span></p>` : ''}
          <div role="alert" data-path-error></div>`);
        function describe() {
          const native = picked === 'native';
          const capabilities = native ? [
            ['Movies and shows', 'See Plex library sections and playback history. Optionally import older plays from Tautulli. Search title metadata with a TMDB connection. Native monitoring and import are planned.'],
            ['Requests', 'Grant viewers access in Requests. They sign in with Plex and can request a movie, a season or one episode. Check your Plex library for episodes you already have.'],
            ['Music', 'Scan a mounted music folder for artists, albums and tracks. Music acquisition is planned.'],
            ['Library automation', 'Search direct indexers for a movie or one episode and compare releases against your quality profile. Download submission and import are in development.']
          ] : [
            ['Movies and shows', 'Review releases, compare files and see the actions allowed for each manager.'],
            ['Requests', 'Keep your Seerr viewers and requests. Manage portal access in Requests, import a completed Sonarr episode and confirm it in Plex.'],
            ['Downloads and processing', 'See client queues and run configured Tdarr flows. Each service reports its own progress.'],
            ['Playback history', 'Use built-in Plex statistics and optionally import earlier plays from Tautulli.'],
            ['Other managers', 'Lidarr, Bazarr, Cleanuparr and Maintainerr have no connector in this build.']
          ];
          const expanded = $('details', body)?.open;
          const overview = native ? 'Native organizes the media you already have. Automatic acquisition and import are planned.'
            : 'Radarr handles movie acquisition and Sonarr handles shows. Singularr brings their queues, decisions and allowed actions together.';
          $('.su-path-details', body).innerHTML = String(html`<p>${overview}</p><details${raw(expanded ? ' open' : '')}>
            <summary>What works with ${pathNames[picked]}?</summary>
            <dl class="su-capabilities">${capabilities.map(([k,v]) => html`<div><dt>${k}</dt><dd>${v}</dd></div>`)}</dl>
          </details>`);
          const next = $('[data-continue-path]', root);
          next.disabled = savingPath || (locked && picked !== active);
        }
        body.addEventListener('change', e => {
          if (e.target.name !== 'managementPath') return;
          picked = e.target.value;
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
          const row = rows.find(i => i.type === 'plex' && i.id === effective.integrationId);
          const detail = effective.source === 'deployment' ? await MQ.api('/integrations/' + encodeURIComponent(effective.integrationId)) : null;
          if (!body.isConnected) return [];
          const showNext = view => {
            const next = $('[data-next]', root);
            if (next) next.innerHTML = String(html`${view.configured ? 'Continue' : 'Continue without Plex'}${icon('right', 'mq-icon--sm')}`);
          };
          showNext(effective);
          plexEditor = MQ.plexConnection.editor(body, effective, {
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
          const source = partial?.source === 'file' ? 'your mounted instance file and deployment environment' : 'your deployment environment';
          const help = partial ? `Complete the existing ${partial.name} connection in ${source}. With Compose, recreate the workspace after updating its configuration.` : 'Use the server address and Plex token to connect. You can finish setup and add Plex later.';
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
      function integrationsStep(body) {
        const list = integrations().filter(i => i.group !== 'server' && i.configured !== false);
        const connected = currentPath() === 'connected';
        const choices = [...types.values()].filter(t => t.group !== 'server' && (connected || !managerTypes.has(t.type)));
        const groups = (ints?.groups || []).filter(g => choices.some(t => t.group === g.id));

        function service(t) {
          if (t.available === false) return html`<span class="su-listed"><b>${t.label}</b> · Configuration only</span>`;
          const existing = list.filter(i => i.type === t.type);
          if (t.max && existing.length >= t.max) {
            return html`<a class="mq-chip" href="${MQ.to('settings')}#tab=integrations&open=${encodeURIComponent(existing[0].id)}">${t.label}</a>`;
          }
          if (ints.editable === false) {
            return html`<a class="mq-chip" href="${MQ.to('settings')}#tab=integrations&configure=${encodeURIComponent(t.type)}">${t.label}</a>`;
          }
          return html`<button type="button" class="mq-chip" data-add="${t.type}">${t.label}</button>`;
        }

        body.innerHTML = String(html`<p class="su-note">${connected ? 'Choose the services you already use. You can add others later in Settings.' : 'Plex is enough to get started. Choose any extra capabilities you want to use.'}</p>
          <div class="su-types">${groups.map(g => html`<section class="su-typegroup"><h2>${g.label}</h2>
            <p>${g.description || ''}</p><div class="su-options">${choices.filter(t => t.group === g.id).map(service)}</div>
            ${g.id === 'indexers' ? html`<p><a class="mq-link" href="${MQ.to('settings')}#tab=integrations&amp;role=indexers">Set up direct indexers</a> for Native movie and episode search.</p><details class="su-helpers"><summary>Indexer helpers</summary><p>Byparr and FlareSolverr are optional services managed in your indexer stack. Singularr has no direct connector for either.</p></details>` : ''}
          </section>`)}</div>
          ${list.length ? html`<div data-ints></div>` : ''}`);
        if (!list.length) return [];
        MQ.table($('[data-ints]', body), {
          id: 'su-ints', rows: list, toolbar: 'mini', title: 'Connected', pageSize: 0, sticky: false, sort: { key: 'group', dir: 'asc' },
          empty: { title: 'No integrations', text: '', icon: 'plug' },
          columns: [
            { key: 'name', label: 'Integration', always: true, m: 'main', render: i => (i.name === i.typeLabel ? html`<b class="su-name">${i.name}</b>` : html`<span class="mq-cell-two"><b>${i.name}</b><small>${i.typeLabel}</small></span>`) },
            { key: 'group', label: 'Category', m: 'hide', value: i => (ints?.groups || []).findIndex(g => g.id === i.group), render: i => groupLabel(i.group), cls: 'c-dim hide-md' },
            { key: 'state', label: 'Status', m: 'side', render: i => html`<span data-tip="${i.detail || ''}">${MQ.stateDot(i.state)}</span>` },
            { key: 'address', label: 'Address', m: 'sub', render: i => html`<span class="mono su-addr">${i.address || ''}</span>` },
          ],
        });
        return [];
      }
      async function librariesStep(body) {
        let libraryRows = libs;
        if (MQ.live) {
          try { libraryRows = (await readPart('libraries', 'libraries')).libraries; }
          catch {
            body.innerHTML = String(html`<p role="alert">Could not read your libraries.</p><button type="button" class="mq-btn" data-review-retry>Retry libraries</button>`);
            return [];
          }
        }
        const all = integrations();
        const name = id => all.find(i => i.id === id)?.name || id;
        const g = groupOf('libraries', 'new');
        body.innerHTML = String(html`<div data-libs></div>${g ? group(g, {}) : ''}${MQ.storageCheck.available() ? html`<div data-storage></div>` : ''}`);
        if (MQ.storageCheck.available()) MQ.storageCheck.mount($('[data-storage]', body));
        MQ.table($('[data-libs]', body), {
          id: 'su-libs', rows: libraryRows, toolbar: 'mini', title: 'Libraries', pageSize: 0, sticky: false,
          empty: { title: 'No libraries', text: '', icon: 'layers' },
          columns: [
            { key: 'name', label: 'Library', always: true, m: 'main', render: l => html`<span class="su-lib">${icon(l.kind, 'mq-icon--sm')}<span class="mq-cell-two"><b>${l.name}</b><small>${MQ.join([l.name === KIND[l.kind] ? '' : KIND[l.kind] || humanize(l.kind), `${fmt.num(l.titles)} titles`, fmt.size(l.size)], ' · ')}</small></span></span>` },
            { key: 'manager', label: 'Manager', m: 'side', render: l => (l.manager ? name(l.manager) : html`<span class="muted">None</span>`) },
            { key: 'folders', label: 'Folders', m: 'sub', sort: false, td: 'c-wrap', render: l => html`<span class="su-paths">${(l.locations || []).map((p, n) => html`<code>${p}</code>${l.manager && l.roots?.[n] && l.roots[n] !== p ? html`<span class="muted"> as ${l.roots[n]}</span>` : ''}`)}</span>` },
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
        reviewVerified = false; finish.disabled = true;
        body.innerHTML = String(html`<p class="su-note" role="status">Checking current connections and libraries…</p>`);
        let all = integrations(), libraryRows = libs, reviewFields = fields, effective = null;
        if (MQ.live) {
          try {
            const [catalog, library, settings, connection] = await Promise.all([
              readPart('integrations', 'integrations'), readPart('libraries', 'libraries'), readPart('settings', 'sections'), MQ.plexConnection.read(),
            ]);
            effective = connection; all = catalog.integrations; libraryRows = library.libraries;
            reviewFields = settings.sections.flatMap(s => (s.groups || []).flatMap(g => g.fields || []));
          } catch {
            body.innerHTML = String(html`<div role="alert">Could not verify current connections, libraries and settings. Retry before finishing.</div><button type="button" class="mq-btn" data-review-retry>Retry review</button>`);
            return [];
          }
        }
        if (!body.isConnected) return [];
        reviewVerified = true; finish.disabled = false;
        const plex = effective ? (effective.configured ? all.find(i => i.type === 'plex' && i.id === effective.integrationId) || { name: 'Plex' } : null)
          : MQ.mediaServer(all.filter(i => !MQ.live || i.configured === true));
        const libraries = libraryRows.map(l => l.name).filter(Boolean);
        const connected = all.filter(i => (i.group || types.get(i.type)?.group) !== 'server' && (!MQ.live || i.configured === true));
        let status = ['Plex connection still needed', 'info'];
        const lastTest = effective ? MQ.plexConnection.proof(effective) : probes.get(plex?.id);
        if (plex && lastTest !== undefined) {
          const result = lastTest;
          status = result === null ? ['The last Plex test could not be verified', 'warn']
            : result ? ['Plex passed the connection test', 'ok'] : ['Plex failed the connection test', 'bad'];
        } else if (plex) {
          status = !effective && plex.state === 'ok' ? ['Plex responded at its last sync', 'ok'] : ['Plex connection needs verification', 'warn'];
        }
        const [message, tone] = status;
        const statusIcon = { info: 'server', warn: 'info', bad: 'alert', ok: 'check' }[tone];
        const selectedPath = reviewFields.find(f => f.key === 'general.managementPath')?.value || currentPath();
        const methods = reviewFields.find(f => f.key === 'access.methods');
        body.innerHTML = String(html`<div class="su-done" data-tone="${tone}">${icon(statusIcon, 'mq-icon--lg')}<div><b>${message}</b><p>Finish to open your workspace. You can return to setup from Settings.</p></div></div>
          <dl class="su-summary">${[
            ['Management path', pathNames[selectedPath], 'path'],
            ['Media server', plex ? (effective ? MQ.join([plex.name, effective.url], ' · ') : MQ.join([plex.name, plex.version, plex.detail], ' · ')) : 'Not configured', 'server'],
            ['Integrations', MQ.plural(connected.length, 'configured integration'), 'integrations'],
            ['Libraries', libraries.length ? libraries.join(', ') : 'No libraries discovered', 'libraries'],
            ['Sign-in methods', methods ? MQ.cfg.display(methods) : '', 'people'],
          ].map(([k, v, s]) => html`<div><dt>${k}</dt><dd>${v || ''}</dd><a class="mq-link" href="#step=${s}">Change</a></div>`)}</dl>`);
        return [];
      }
      const BODY = { path: pathStep, server: serverStep, integrations: integrationsStep, libraries: librariesStep, people: peopleStep, review: reviewStep };

      /* Add an integration from the step: its typed form, saved as Settings saves it. */
      function addIntegration(type) {
        const t = types.get(type); if (!t) return;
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
        const id = current; const n = ids.indexOf(id);
        const [, , title] = STEPS[n];
        root.innerHTML = String(html`<div class="su">
          <header class="su-brand"><span class="su-logo">${MQ.mark('horizon')}</span><b>${ws.name || 'Singularr'}</b><span class="muted">Setup</span></header>
          <nav class="mq-steps su-steps" aria-label="Setup steps">${STEPS.map(([sid, label], i) => html`<a class="mq-step" href="#step=${sid}"${raw(i < n ? ' data-done="1"' : i === n ? ' data-now="1" data-tone="info" aria-current="step"' : '')}>${label}</a>`)}</nav>
          <section class="mq-panel su-card">
            <header class="su-head"><span class="su-kicker">Step ${n + 1} of ${STEPS.length}</span><h1 tabindex="-1">${title}</h1></header>
            <div class="su-body" id="su-body"></div>
            <p class="su-note" data-progress-note role="status" hidden></p>
            <footer class="su-foot">${n > 0 ? html`<a class="mq-btn mq-btn--ghost" href="#step=${ids[n - 1]}">${icon('left', 'mq-icon--sm')}Back</a>` : html`<span></span>`}${id === 'review' ? html`<button type="button" data-finish class="mq-btn mq-btn--primary">Finish setup${icon('right', 'mq-icon--sm')}</button>` : html`<button type="button" data-next${raw(id === 'path' ? ' data-continue-path' : '')} class="mq-btn mq-btn--primary">Continue${icon('right', 'mq-icon--sm')}</button>`}</footer>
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
        document.title = `${STEPS[n][1]} · Setup · ${ws.name || 'Singularr'}`;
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
        if (!discard && dirty() && !await MQ.ask('Setup changed in another tab', 'Reload the saved setup and discard your unsaved edits on this step?', 'Reload setup')) {
          say('Your edits are still here. Continue again to reload the saved setup.'); return;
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
            if (!await MQ.ask('Skip setup?', 'Open the workspace and stop automatic setup on future visits. Unsaved edits on this step will be discarded. You can reopen setup from Settings.', 'Skip setup')) return;
          } else if (dirtyFields() && !await MQ.ask('Leave without saving?', `Discard ${MQ.plural(dirtyFields(), 'unsaved change')} on this step?`, 'Discard changes')) return;
          const tracking = !!progress && progress !== 'complete';
          if (pathChanges && !skip) {
            if (!pathField?.editable || (MQ.live && MQ.sampled.has('settings.json'))) { say('Select the current management path to continue.'); return; }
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
              say('Could not save setup progress. Your step is still open. Try again.'); return;
            }
            if (pathChanges && !skip) pathField.value = picked;
            progress = to;
          }
          plexEditor?.discard(); ctl?.discardAll();
          if (to === 'complete') {
            try { sessionStorage.removeItem(probeKey); } catch { /* private mode */ }
            picked = currentPath(); location.assign(MQ.to('index')); return;
          }
          current = to; putHash(to); await paint(true); scrollTo({ top: 0 });
        } catch { say('Could not reach the server. Your setup step is still open. Try again.'); }
        finally {
          savingPath = false; busy = false;
          $('.su-card', root)?.removeAttribute('aria-busy');
          for (const radio of $$('input[name="managementPath"]', root)) radio.disabled = false;
        }
      }
      root.addEventListener('click', async e => {
        const next = e.target.closest('[data-next]');
        const jump = e.target.closest('a[href^="#step="]');
        const skip = e.target.closest('[data-skip]');
        const finish = e.target.closest('[data-finish]');
        if (e.target.closest('[data-review-retry]')) { await paint(true); return; }
        if (finish && !reviewVerified) return;
        if (next || jump || skip || finish) {
          e.preventDefault();
          const to = skip || finish ? 'complete' : jump ? new URLSearchParams(jump.hash.slice(1)).get('step') : ids[ids.indexOf(current) + 1];
          await navigate(to, !!skip); return;
        }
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
        const proposed = hashStep();
        putHash(current);
        if (ids.includes(proposed)) navigate(proposed);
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
        say(progress === 'complete' ? 'Setup was finished in another tab. You can open the workspace.' : 'Setup changed in another tab. Continue from the saved step.');
      }
    },
  });
})();
