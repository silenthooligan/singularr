/* The service list reads the same role inventory as Home. It never reads connection fields.
   A service selection stays in the address. Role links still open the original role tools. */
(() => {
  'use strict';
  const { $, $$, html, raw, icon, fmt } = MQ;
  const order = ['managers', 'requests', 'upkeep', 'playback', 'downloads', 'indexers', 'server', 'processing', 'placement', 'subtitles', 'speech', 'ai', 'metadata'];
  const labels = { managers: 'Managers', downloads: 'Downloads', indexers: 'Indexers', server: 'Media servers',
    requests: 'Requests', upkeep: 'Subtitles and cleanup', playback: 'Playback', processing: 'Processing', placement: 'Import', subtitles: 'Subtitles', speech: 'Speech recognition', ai: 'AI', metadata: 'Metadata' };
  const nameOf = i => i.name || i.typeLabel || i.type;
  const job = i => ({ radarr: 'Movies', sonarr: 'Shows', qbittorrent: 'Torrents', transmission: 'Torrents', deluge: 'Torrents', sabnzbd: 'Usenet' }[i.type] || fmt.cap(i.role || i.typeLabel || i.type));
  const label = key => MQ.stack.role(key)?.label || key;
  const isManager = i => ['radarr', 'sonarr'].includes(i.type);
  const actionName = (i, action) => {
    if (action.id === 'edit' && i.type === 'radarr') return 'Assign an existing profile or change the movie folder during processing';
    return action.label || action.id;
  };
  function ownership(i) {
    if (!isManager(i)) return '';
    const actions = i.actions || [];
    const usable = actions.filter(a => MQ.managerAction(i, a.id));
    const denied = actions.filter(a => !MQ.managerAction(i, a.id));
    const movie = i.type === 'radarr';
    const offered = movie && actions.some(a => a.id === 'edit');
    return html`<section class="sv-owner">
      <h3>Saved in Singularr</h3>
      <p><a class="mq-link" href="#tab=libraries">Switch manager in Libraries</a> to choose Singularr or ${movie ? 'Radarr' : 'Sonarr'} for each library.</p>
      <p><a class="mq-link" href="${MQ.to('rules')}">Quality profiles</a> score releases here. Saving one leaves the profiles in ${nameOf(i)} unchanged.</p>
      <h3>Through ${nameOf(i)}</h3>
      ${usable.length ? html`<ul>${usable.map(a => html`<li>${actionName(i, a)}</li>`)}</ul>` : html`<p>Read-only for this account.</p>`}
      ${denied.length ? html`<details><summary>Read-only actions (${denied.length})</summary>
        <ul>${denied.map(a => html`<li>${actionName(i, a)}<small>${i.configured === false ? 'Complete setup first' : a.access !== 'act' ? 'Write access is off' : a.id === 'import-edit' && !MQ.managerAction(i, 'edit') ? 'Also needs movie editing access' : 'Your account lacks this permission'}</small></li>`)}</ul></details>` : ''}
      <h3>Managed in ${nameOf(i)}</h3>
      <p>Change quality definitions and cutoffs in Settings → Profiles. Change naming in Settings → Media Management.</p>
      <p>${offered ? 'Assigning a profile changes one movie. Its profile definition stays the same.' : movie ? 'Assign a profile in the movie editor.' : 'Assign a profile in the series editor. Episode searches use that series profile.'}</p>
    </section>`;
  }
  /* What the service does here: from who does each job, once that is read. */
  const partLine = (i, model) => { const p = model && i.configured !== false ? MQ.jobs.partOf(model, i) : null; return p ? p.does.join('. ') || p.note || job(i) : job(i); };
  function partBody(i, model) {
    const p = model && i.configured !== false ? MQ.jobs.partOf(model, i) : null;
    if (!p || (!p.does.length && !p.note)) return '';
    return html`<h3>What it does here</h3><p>${p.does.join('. ') || p.note}</p>
      ${p.guide ? html`<p><a class="mq-link" href="${p.guide}">${p.does.length || i.type === 'tautulli' ? `Let Singularr do it instead of ${nameOf(i)}` : `Takeover from ${nameOf(i)}`}</a></p>` : ''}`;
  }
  /* The services that say what they did last: read when one is selected, and kept for a few minutes. */
  const tells = i => MQ.live && MQ.caller?.kind === 'owner' && i.configured !== false && ['bazarr', 'maintainerr', 'cleanuparr'].includes(i.type);
  const told = new Map();
  async function lately(i) {
    const had = told.get(i.id);
    if (had && Date.now() - had.at < 300000) return had.acts;
    const r = await MQ.send('GET', `/takeovers/${encodeURIComponent(i.id)}/plan`).catch(() => null);
    const acts = r?.ok ? r.data.lately : null;
    if (acts) told.set(i.id, { at: Date.now(), acts });
    return acts;
  }
  const actRow = a => html`<li><b>${a.title}</b><small>${a.trial ? 'Trial: ' : ''}${a.what}${a.at ? html` · <time datetime="${a.at}" title="${fmt.datetime(a.at)}">${fmt.rel(a.at)}</time>` : a.when ? ` · ${a.when}` : ''}</small></li>`;
  /* A service the owner can connect right here. */
  const connects = i => MQ.live && MQ.caller?.kind === 'owner' && i.configured === false && i.editable !== false && !!MQ.serviceConnection?.adds(i.type, []);
  const sync = i => i.lastSync ? html`<time datetime="${i.lastSync}" title="${fmt.datetime(i.lastSync)}">${fmt.rel(i.lastSync)}</time>` : 'No sync yet';
  const state = i => MQ.stateDot(i.state, i.state === 'off' ? 'Not configured' : MQ.state(i.state).label);
  const hint = i => {
    if (i.state === 'off') return MQ.serviceConnection?.note(i.type) || 'Complete the connection settings to use this service.';
    if (i.state === 'configured') return 'Configured. No check recorded yet.';
    if (i.state === 'down') return 'Check the connection in this service’s settings, then test again.';
    if (i.attention) return 'Open Manage to review the most recent check.';
    return '';
  };
  // Never echo a backend URL, token, path or raw exception in the overview.
  const cause = i => {
    if (i.state === 'off') return '';
    if (/refused/i.test(i.detail)) return 'Connection refused';
    if (/timed? out|timeout/i.test(i.detail)) return 'Connection timed out';
    if (/unauthori[sz]ed|forbidden|credentials|401|403/i.test(i.detail)) return 'Access denied';
    return '';
  };
  /* Show only the fields in this PATCH. Never repeat a key, an address or a path. */
  MQ.reviewIntegration = (i, fields, values) => new Promise(resolve => {
    const changes = fields.filter(f => Object.hasOwn(values, f.key));
    const description = f => {
      const value = values[f.key];
      if (Array.isArray(value)) return value.length ? MQ.plural(value.length, 'rule') : 'Clear rules';
      if (f.type === 'secret') return value ? 'Replace stored credential' : 'Clear stored credential';
      if (value === null || value === '') return 'Clear saved value';
      if (f.type === 'url' || f.type === 'path') return 'Update connection location';
      if (f.type === 'duration') return `${value} seconds`;
      if (typeof value === 'boolean') return value ? 'Turn on' : 'Turn off';
      if (typeof value === 'number') return fmt.num(value);
      return 'Update saved value';
    };
    let confirmed = false;
    const dlg = MQ.dialog({
      title: i ? `Save settings for ${nameOf(i)}?` : 'Save movie import checks?',
      body: html`<p>Saved in Singularr. ${i ? `This changes how Singularr connects to ${nameOf(i)}.` : 'These rules apply to future import checks. Saving sends no command to a manager.'} Media files stay in place.</p>
        <dl class="sv-review">${changes.map(f => html`<dt>${f.label}</dt><dd>${description(f)}</dd>`)}</dl>
        ${changes.some(f => f.restart) ? html`<p>Restart Singularr for these changes to take effect.</p>` : ''}`,
      foot: html`<button type="button" class="mq-btn" data-close>Cancel</button>
        <button type="button" class="mq-btn mq-btn--primary" data-confirm-settings>Save in Singularr</button>`,
      onClose: () => resolve(confirmed),
    });
    $('[data-confirm-settings]', dlg.el).addEventListener('click', () => { confirmed = true; dlg.close(); });
  });

  // Render the actual path alongside the handoff points, without fetching service secrets or changing a grant.
  /* Who does what: the jobs of the installation and who does each one (MQ.jobs), then a check of one library or
     title. The default for a new library is one line here; each existing library says its own manager above. */
  MQ.pathGuide = (path, sections) => {
    const available = id => sections.some(s => s.id === id);
    return html`<div class="sv-guide">
      <div data-jobs-slot><div class="mq-section-head"><h2>Who does what</h2></div><p class="jb-sum" role="status">Reading who does each job</p></div>
      <p class="jb-default">A new library starts with ${path === 'native' ? 'Singularr' : 'Radarr or Sonarr'} as its manager.
        ${available('general') ? html`<a class="mq-link" href="#tab=general">Change this default</a>` : ''} ${MQ.pathImpact?.link() || ''}</p>
      <div class="mq-section-head"><h3>Check a library or a title</h3></div>
      <section class="mq-panel sv-library-check" data-library-check aria-label="Library check"></section>
    </div>`;
  };

  MQ.serviceList = (slot, { path, roleHref, runCheck, mono, accessSummary, countLabel, onCheck, testing }) => {
    const layout = $('.st-role-layout', slot);
    const backTab = MQ.hash.get('back');
    const backDownloads = ['queue','history'].includes(backTab) ? MQ.to('activity', null, {
      tab:backTab, kind:MQ.hash.get('media'), state:MQ.hash.get('filter'), q:MQ.hash.get('search'),
      delivery:backTab === 'history' ? MQ.hash.get('attempt') : null,
    }) : null;
    const pane = MQ.el(html`<div class="sv" hidden>
      <div class="sv-top" hidden>
        <nav class="sv-views" aria-label="Integration views">
          ${backDownloads ? html`<a class="mq-link" href="${backDownloads}">Back to ${backTab === 'queue' ? 'queue' : 'history'}</a>` : ''}
          <a class="sv-back" href="#tab=integrations">Services</a>
          <button type="button" data-filter="all">Services <b></b></button>
          <button type="button" data-filter="issues">Needs attention <b></b></button>
          <a data-view="paths" href="#tab=integrations&view=paths">Who does what</a>
          <a data-view="roles" href="${roleHref('')}">All roles</a>
          <a data-view="config" href="#tab=integrations&view=config">Configuration</a>
        </nav>
        <span class="sv-path">${icon('layers', 'mq-icon--sm')}<span data-jobs-line></span>
          <a class="mq-link" href="#tab=integrations&view=paths">Who does what</a></span>
      </div>
      <p class="mq-callout" data-missing-service role="status" hidden></p>
      <div class="sv-gaps"></div>
      <div data-takeover-offer></div>
      <div class="sv-body">
        <div class="sv-list">
          <div class="sv-tools">
            <label class="sv-find">${icon('search', 'mq-icon--sm')}<input class="mq-input" type="search" placeholder="Filter by service or role" aria-label="Filter by service or role"></label>
            <small role="status"></small>
            <details class="sv-options"><summary class="mq-btn mq-btn--sm">View ${icon('down', 'mq-icon--sm')}</summary>
              <div><label><input type="checkbox" name="access" checked>Access</label>
                <label><input type="checkbox" name="sync" checked>Last sync</label>
                <label><input type="checkbox" name="dense">Compact rows</label></div></details>
          </div>
          <div class="sv-rows"></div>
        </div>
        <aside class="sv-inspector" aria-label="Selected service" hidden></aside>
      </div>
    </div>`);
    const top = $('.sv-top', pane), back = $('.sv-back', top);
    layout.before(top, pane);
    const rows = $('.sv-rows', pane), panel = $('.sv-inspector', pane), search = $('input[type=search]', pane);
    const fields = $('.sv-options', pane);
    const list = $('.sv-list', pane);
    /* What stands above the list (a notice, a gap to fill) takes its height from the inspector, whose buttons stay in view. */
    const body = $('.sv-body', pane);
    new ResizeObserver(() => {
      const above = Math.round(body.getBoundingClientRect().top + scrollY) + 'px';
      if (!pane.hidden && body.style.getPropertyValue('--sv-above') !== above) body.style.setProperty('--sv-above', above);
    }).observe(pane);
    const current = () => MQ.hash.get('service');
    const results = new Map();
    const buttons = () => $$('[data-pick]', rows);
    let inventory, all = [], shown = [], filter = 'all', selected, last, restore = false, model = null;
    const checked = name => $('input[name=' + name + ']', fields).checked;
    const rowFor = id => buttons().find(b => b.dataset.pick === id);
    const matches = i => {
      if (filter === 'issues' && !i.attention) return false;
      const source = [nameOf(i), job(i), i.typeLabel, i.type, labels[i.group], ...i.roles.map(label)].join(' ').toLowerCase();
      return search.value.trim().toLowerCase().split(/\s+/).every(word => source.includes(word));
    };
    function accessFor(i) {
      if (!isManager(i)) return accessSummary([i]);
      const actions = i.actions || [];
      const on = actions.filter(a => MQ.managerAction(i, a.id));
      return on.length ? on.length === actions.length ? 'Write access' : 'Partial write access' : 'Read-only';
    }
    function drawRows() {
      shown = all.filter(matches);
      const groups = [...new Set(shown.map(i => i.group))];
      const access = checked('access'), time = checked('sync');
      list.classList.toggle('sv-dense', checked('dense'));
      $('.sv-tools small', pane).textContent = `${shown.length} of ${MQ.plural(all.length, 'service')}`;
      if (!shown.length) {
        rows.innerHTML = String(html`<div class="sv-empty">${icon('plug')}
          <h3>${!all.length ? 'No services yet' : filter === 'issues' && !search.value ? 'No services need attention' : 'No matching services'}</h3>
          ${all.length ? html`<button type="button" class="mq-btn" data-clear>Show all services</button>` :
            html`<p>Add an integration or <a class="mq-link" href="${roleHref('')}">review what each role needs</a>.</p>`}</div>`);
        return;
      }
      rows.innerHTML = String(html`<table><caption class="sv-caption">Services</caption>
        <thead><tr><th>Service</th><th>Status</th>${access ? html`<th>Access</th>` : ''}${time ? html`<th>Last sync</th>` : ''}<th>Actions</th></tr></thead>
        ${groups.map(group => html`<tbody>
          <tr class="sv-group"><th scope="rowgroup" colspan="${3 + Number(time) + Number(access)}">${labels[group] || 'Other services'}</th></tr>
          ${shown.filter(i => i.group === group).map(i => html`<tr data-instance="${i.id}">
            <th scope="row"><button type="button" data-pick="${i.id}" aria-pressed="false">
              ${mono(i.typeLabel || i.type, i.group)}<span><b>${nameOf(i)}</b><small data-part>${partLine(i, model)}</small></span></button></th>
            <td data-health>${state(i)}</td>
            ${access ? html`<td>${accessFor(i)}</td>` : ''}${time ? html`<td>${sync(i)}</td>` : ''}
            <td><button type="button" class="mq-link" data-manage="${i.id}" aria-label="Manage ${nameOf(i)}">Manage</button></td>
          </tr>`)}</tbody>`)}
      </table>`);
    }
    function resultOf(i) {
      const result = results.get(i.id);
      if (!result) return '';
      return MQ.callout(result.message, '', result.tone);
    }
    function inspect(i, focusPanel = false) {
      const missing = $('[data-missing-service]', pane);
      const id = current();
      missing.hidden = !id || all.some(service => service.id === id);
      missing.textContent = missing.hidden ? '' : `Service ${id} is no longer listed. Check the connection in Integrations.`;
      if (!missing.hidden) i = null;
      // The address identifies a pending Manage read, including a retry or a restored link.
      const pending = MQ.hash.get('open');
      if (pending && pending === current() && pending !== i?.id && !MQ.drawer.current) {
        MQ.hash.set({ open: null });
      }
      selected = i;
      for (const b of buttons()) b.setAttribute('aria-pressed', String(b.dataset.pick === i?.id));
      /* The list gets narrower beside an opened inspector and its lines wrap: the picked row stays where it was. */
      const held = panel.hidden && i ? rowFor(i.id) : null, was = held?.getBoundingClientRect().top;
      panel.hidden = !i;
      if (!i) { panel.replaceChildren(); return; }
      if (was >= 0 && was < innerHeight) scrollBy({ top: held.getBoundingClientRect().top - was, behavior: 'instant' });
      const canTest = MQ.live && i.configured !== false;
      const counts = Object.entries(i.counts || {});
      const serviceRoles = i.roles.map(key => html`<a class="mq-link" href="${roleHref(key)}">${label(key)}</a>`);
      panel.innerHTML = String(html`<header>
          ${mono(i.typeLabel || i.type, i.group)}
          <div><h2 tabindex="-1">${nameOf(i)}</h2><small>${job(i) === nameOf(i) ? labels[i.group] : job(i)}</small></div>
          <button class="mq-btn mq-btn--ghost mq-btn--icon" data-hide aria-label="Close inspector">${icon('x')}</button>
        </header>
        <div class="sv-info">
          <section>
            <div class="sv-health" data-tone="${MQ.state(i.state).tone}">${state(i)}
              ${cause(i) ? html`<p>${cause(i)}</p>` : ''}</div>
            <p data-hint${raw(hint(i) ? '' : ' hidden')}>${hint(i)}</p>
            <dl><dt>Last successful sync</dt><dd>${sync(i)}</dd>
              <dt>Last check</dt><dd data-checked>${i.lastCheck ? fmt.rel(i.lastCheck) : 'No check yet'}</dd></dl>
          </section>
          <section data-part-slot${raw(partBody(i, model) ? '' : ' hidden')}>${partBody(i, model)}</section>
          ${tells(i) ? html`<section data-lately><h3>What it did last</h3><p role="status">Reading</p></section>` : ''}
          <section><h3>Service roles</h3><div class="sv-roles">${serviceRoles}</div></section>
          ${counts.length ? html`<section class="sv-counts"><h3>Last known</h3>
            <dl>${counts.map(([key, value]) => html`<dt>${fmt.cap(countLabel(key))}</dt><dd>${fmt.num(value)}</dd>`)}</dl>
          </section>` : ''}
          <section><h3>Access in Singularr</h3><p>${accessFor(i)}</p>
            ${i.source === 'environment' || i.source === 'file' ? html`<p>Connection managed in the ${i.source === 'file' ? 'instance file' : 'environment'}.</p>` : ''}
            ${!MQ.live ? html`<p>Tests need a connected workspace.</p>` : ''}
          </section>
          ${ownership(i)}
          <div data-result role="status">${resultOf(i)}</div>
        </div>
        <footer>${connects(i) ? html`<a class="mq-btn mq-btn--primary" href="${MQ.serviceConnection.href(i.type)}">Connect</a>` : ''}<button class="mq-btn" data-details>Manage service</button>
          <button class="mq-btn" data-check="${i.id}"${raw(testing.has(i.id) ? ' disabled data-ready="Test connection"' : canTest ? '' : ' disabled')}>${testing.has(i.id) ? 'Testing' : 'Test connection'}</button></footer>`);
      if (focusPanel) $('h2', panel).focus({ preventScroll: true });
      if (tells(i)) showLately(i);
    }
    async function showLately(i) {
      const acts = await lately(i), slot = $('[data-lately]', panel);
      if (!slot || selected?.id !== i.id) return;
      slot.innerHTML = String(html`<h3>What it did last</h3>${!acts ? html`<p>${nameOf(i)} did not say.</p>` : acts.length ? html`<ul class="sv-lately">${acts.slice(0, 6).map(actRow)}</ul>` : html`<p>Nothing yet.</p>`}`);
    }
    /* Who does each job was read, or read again: each row and the open service say their part in place. */
    function parts(next) {
      model = next;
      if (!pane.isConnected) return;
      for (const b of buttons()) { const i = all.find(x => x.id === b.dataset.pick); if (i) $('[data-part]', b).textContent = partLine(i, model); }
      const slot = $('[data-part-slot]', panel);
      if (!slot || !selected) return;
      const body = String(partBody(selected, model));
      slot.hidden = !body;
      if (slot.innerHTML !== body) slot.innerHTML = body;
    }
    function totals() {
      $('[data-filter=all] b', top).textContent = fmt.num(all.length);
      $('[data-filter=issues] b', top).textContent = fmt.num(all.filter(i => i.attention).length);
      for (const b of $$('[data-filter]', top)) b.setAttribute('aria-pressed', String(b.dataset.filter === filter));
    }
    function repaint() {
      totals();
      drawRows();
      const row = shown.find(i => i.id === current()) || shown.find(i => i.id === selected?.id);
      inspect(MQ.hash.get('panel') === 'closed' ? null : row || shown.find(i => i.attention) || shown[0]);
    }
    function close() {
      const target = rowFor(selected?.id);
      MQ.hash.set({ service: null, panel: 'closed', open: null });
      (target || search).focus({ preventScroll: true });
    }
    search.addEventListener('input', repaint);
    fields.addEventListener('change', repaint);
    fields.addEventListener('focusout', e => { if (!fields.contains(e.relatedTarget)) fields.open = false; });
    pane.addEventListener('keydown', e => {
      if (e.key !== 'Escape') return;
      if (fields.open) { fields.open = false; $('summary', fields).focus(); }
      else if (e.target === search && search.value) return;
      else if (selected) close();
      e.stopPropagation();
    });
    top.addEventListener('click', e => {
      const tab = e.target.closest('[data-filter]');
      if (!tab) return;
      filter = tab.dataset.filter;
      repaint();
    });
    pane.addEventListener('click', async e => {
      if (e.target.closest('[data-clear]')) {
        filter = 'all';
        search.value = ''; search.focus();
        repaint();
        return;
      }
      const manage = e.target.closest('[data-manage]');
      if (manage || (selected && e.target.closest('[data-details]'))) {
        const id = manage ? manage.dataset.manage : selected.id;
        if (MQ.hash.get('open') === id) return;
        const hash = new URLSearchParams({ tab: 'integrations', service: id, open: id });
        rowFor(id)?.focus({ preventScroll: true });
        location.hash = hash.toString();
        return;
      }
      const row = e.target.closest('[data-instance]');
      if (row) {
        const id = row.dataset.instance;
        const newHash = new URLSearchParams(location.hash.slice(1));
        newHash.set('service', id);
        newHash.delete('panel');
        newHash.delete('open');
        if (current() === id && !MQ.hash.get('open')) inspect(shown.find(i => i.id === id), true);
        else {
          restore = true;
          location.hash = newHash.toString();
        }
        return;
      }
      if (e.target.closest('[data-hide]')) { close(); return; }
      if (!selected) return;
      const check = e.target.closest('[data-check]');
      if (check && !check.disabled) await runCheck(check, selected, 'test', panel, true);
    });
    function tested(id, status) {
      const i = all.find(x => x.id === id);
      if (!pane.isConnected) return;
      if (!i) {
        if (status) onCheck({ id, state: status, lastCheck: new Date().toISOString(), detail: '' });
        return;
      }
      const at = fmt.time(new Date());
      const message = status === 'ok' ? `Test passed at ${at}` : status === 'down' ? `Test failed at ${at}` : 'Test unavailable';
      results.set(id, { message, tone: status === 'ok' ? 'ok' : 'warn' });
      if (status) {
        Object.assign(i, { state: status, attention: status !== 'ok', lastCheck: new Date().toISOString(), detail: '' });
        onCheck(i);
        totals();
        const row = rowFor(id)?.closest('tr');
        if (row) $('[data-health]', row).innerHTML = String(state(i));
        if (filter === 'issues') {
          const focused = buttons().find(b => b === document.activeElement)?.dataset.pick;
          drawRows();
          for (const b of buttons()) b.setAttribute('aria-pressed', String(b.dataset.pick === selected?.id));
          if (focused) (rowFor(focused) || search).focus({ preventScroll: true });
          if (selected?.id === id && !i.attention) {
            const fromPanel = panel.contains(document.activeElement) || document.activeElement === document.body;
            inspect(shown[0]);
            $('.sv-tools small', pane).textContent += ' · ' + message;
            if (fromPanel && !pane.hidden && !MQ.drawer.current) (buttons()[0] || search).focus({ preventScroll: true });
            return;
          }
        }
      }
      if (selected?.id !== id) return;
      const health = $('.sv-health', panel);
      health.dataset.tone = MQ.state(i.state).tone;
      health.innerHTML = String(html`${state(i)}${cause(i) ? html`<p>${cause(i)}</p>` : ''}`);
      const next = $('[data-hint]', panel);
      next.textContent = hint(i);
      next.hidden = !next.textContent;
      if (status) $('[data-checked]', panel).textContent = fmt.rel(i.lastCheck);
      const result = $('[data-result]', panel);
      result.innerHTML = String(resultOf(i));
      if (document.activeElement === document.body && !MQ.drawer.current && !pane.hidden) $('[data-check]', panel).focus({ preventScroll: true });
      if (panel.contains(document.activeElement)) result.scrollIntoView({ block: 'nearest' });
    }
    function show(roles, mode, refresh) {
      const wide = matchMedia('(min-width: 901px)').matches;
      const selection = JSON.stringify([current(), MQ.hash.get('panel')]);
      const visible = wide && mode === 'services';
      layout.hidden = wide && mode !== 'roles';
      pane.hidden = !visible;
      top.hidden = !wide;
      $('.sv-path', top).hidden = mode === 'paths' || (mode === 'roles' && !MQ.hash.get('role'));
      back.hidden = visible;
      for (const tab of $$('[data-filter]', top)) tab.hidden = !visible;
      for (const a of $$('[data-view]', top)) {
        if (a.dataset.view === mode) a.setAttribute('aria-current', 'page');
        else a.removeAttribute('aria-current');
      }
      if (!visible) {
        back.href = selected ? '#tab=integrations&service=' + encodeURIComponent(selected.id) : '#tab=integrations';
        return;
      }
      show.gaps(roles);
      if (!inventory || refresh) {
        inventory = MQ.stack.inventory(roles);
        const rank = i => order.includes(i.group) ? order.indexOf(i.group) : order.length;
        all = inventory.services.sort((a, b) => rank(a) - rank(b));
        repaint();
      } else if (last !== selection && !MQ.drawer.current) {
        const choice = shown.find(i => i.id === current());
        const prev = rowFor(selected?.id);
        inspect(MQ.hash.get('panel') === 'closed' ? null : choice || (!current() ? null : selected), restore);
        if (!restore && prev && !MQ.hash.get('open')) prev.focus({ preventScroll: true });
      }
      last = selection;
      restore = false;
    }
    show.gaps = roles => {
      const facts = MQ.stack.inventory(roles);
      const gaps = [...new Set([...facts.gaps, ...facts.unknown])];
      const off = path === 'native' && roles.find(r => r.id === 'import' && r.state === 'off');
      $('.sv-gaps', pane).innerHTML = String(html`${off ? html`<a class="sv-import" href="${roleHref('import')}">Import off · ${off.line} ${icon('right', 'mq-icon--sm')}</a>` : ''}${gaps.map(r => html`<a href="${roleHref(r.id)}">${icon('alert', 'mq-icon--sm')}${r.label} · ${r.word} ${icon('right', 'mq-icon--sm')}</a>`)}`);
    };
    show.tested = tested;
    show.parts = parts;
    return show;
  };
})();

/* A library check is an explicit read. An engine, a display name and a catalog
   section can all name different things. Never match on a display name. */
(() => {
  'use strict';
  const { $, html, fmt } = MQ;
  const movieOrShow = l => l && ['movie', 'show'].includes(l.kind);
  const native = l => l.management === 'native';
  const managerOf = l => native(l) || l.management === 'catalog' ? null : l.manager;
  const mode = l => native(l) ? 'Singularr' : managerOf(l) ? (l.kind === 'movie' ? 'Radarr' : 'Sonarr') : 'Catalog only';
  const disabled = x => MQ.raw(x ? ' disabled' : '');
  const name = x => x.name || x.typeLabel || x.id;
  const link = (to, label) => to ? html`<a class="mq-link" href="${to}">${label}</a>` : '';
  const manage = id => '#tab=integrations&open=' + encodeURIComponent(id);
  const libraryLink = () => link('#tab=libraries', 'Open libraries');
  const denied = r => r?.status === 403 || r?.status === 401;
  const words = { unmonitored: 'Unmonitored', unreleased: 'Not released', unaired: 'Not aired', missing: 'Missing',
    get inPlex() { return MQ.inServer(); }, unverified: 'Unverified', upgrade: 'Below cutoff', available: 'Available' };

  function report(ctx, lib, t, mon, season, episode, queue) {
    const { roles, feeds, ws, d, roleHref } = ctx;
    const assigned = managerOf(lib);
    const source = lib.sourceLibrary;
    const managed = assigned && t.engines?.find(e => e.engine === assigned && e.library === lib.managerLibrary);
    const connection = assigned && d.integrations.find(i => i.id === assigned && i.type === (t.kind === 'movie' ? 'radarr' : 'sonarr'));
    const workspace = ws.libraries?.find(l => l.id === lib.id && l.kind === lib.kind);
    const ready = native(lib) && Number.isSafeInteger(workspace?.nativeSearchRevision);
    const info = mon?.library;
    const group = info?.seasons?.find(s => s.season === season);
    const scope = episode != null ? group?.episodes?.find(e => e.episode === episode) : season != null ? group : info;
    const managerSeason = season == null ? null : managed?.seasons?.find(s => s.season_number === season);
    const key = t.tmdb_id > 0 ? t.kind + '-' + t.tmdb_id : null;
    const target = key && MQ.to('title', { id: key, ...(native(lib) ? { library: lib.id } : {}) }, t.kind === 'movie' ? { at: 'library' } :
      { tab: 'episodes', ...(season == null ? {} : { season }) });
    const open = link(target, 'Open title');
    const settings = assigned ? link(manage(assigned), 'Manage') : libraryLink();
    const who = connection ? name(connection) : assigned;
    const rows = [];
    const add = (step, status, text, next = '', tone = '') => rows.push({ step, status, text, next, tone });
    const gap = (step, text, next) => add(step, 'Needs setup', text, next, 'warn');
    const unknown = (step, text, next) => add(step, 'Unverified', text, next, 'muted');
    const limited = (step, text, next) => add(step, 'Read-only', text, next, 'warn');
    const offline = (step, text, next) => add(step, 'Offline', text, next, 'bad');
    const handoff = (step, text) => add(step, 'In manager', text, settings);
    const role = id => roles.find(r => r.id === id)?.working || [];
    const roleLink = (id, text) => link(roleHref(id), text);
    const assignedHere = !assigned || !!managed;
    const inScope = (s, list) => season == null || (s === season && (episode == null || list?.includes(episode)));
    const copies = (t.copies || []).filter(c => inScope(c.season_number, c.episode_numbers) && (assigned ?
      c.library === lib.managerLibrary && c.engine === assigned : [source, lib.id].includes(c.library)));
    const identity = t.title + (t.year ? ' (' + t.year + ')' : '');
    const seen = source && t.server_libraries?.includes(source);
    if (assigned && !managed) unknown('Catalog', 'No matching record from the assigned manager', settings);
    else add('Catalog', 'Listed', [identity, lib.name, who].filter(Boolean).join(' · '), open, 'ok');
    if (assigned) {
      const choice = season == null ? managed : managerSeason;
      if (typeof choice?.monitored === 'boolean') add('Monitoring', choice.monitored ? 'Monitored' : 'Unmonitored', who, settings);
      else unknown('Monitoring', 'Manager has no reading for this selection', settings);
    } else if (denied(mon)) limited('Monitoring', 'Requires acquisition access');
    else if (!ready) add('Monitoring', 'Unsupported', 'Monitoring requires a Singularr destination or a manager', libraryLink(), 'warn');
    else if (!scope || typeof scope.monitored !== 'boolean') unknown('Monitoring', mon?.reason || 'No monitoring record', open);
    else add('Monitoring', scope.monitored ? 'Monitored' : 'Unmonitored', info.reason || (t.engines?.length ? 'Singularr choice · Also listed by a manager' : 'Singularr'), open);
    const profile = assigned ? managed?.profile : info?.profile || lib.profile;
    const profileName = !assigned && ws.profiles?.find(p => p.id === profile)?.label || profile;
    const rules = link(MQ.to('rules', null, { tab: 'profiles' }), 'Quality profiles');
    if (!profile || info?.reason === 'Quality profile unavailable') gap('Profile', info?.reason || 'No profile selected', settings);
    else if (assigned && !managed?.lane) unknown('Profile', profile + ' · No matching Singularr profile', rules);
    else add('Profile', assigned ? 'Mapped' : 'Selected', [profileName, assigned && managed.lane].filter(Boolean).join(' · '), rules);
    if (assigned) {
      const count = season != null ? managerSeason?.episode_file_count : managed?.file_count;
      if (count == null) unknown('Wanted', 'No manager file count', settings);
      else add('Wanted', 'In manager', MQ.plural(count, t.kind === 'show' ? 'episode file' : 'file') + ' · ' + who + ' decides what to search', settings);
    } else if (scope && words[scope.state]) {
      add('Wanted', words[scope.state], scope.stateReason || (scope.state === 'missing' ? 'No file in this selection' : 'Current library monitoring'), open);
    } else unknown('Wanted', mon?.reason || 'No current assessment', open);
    const managerAction = (step, action) => {
      if (!connection || connection.configured === false) gap(step, 'Assigned manager unavailable', settings);
      else if (connection.state === 'down') offline(step, who, settings);
      else if (!assignedHere || connection.state !== 'ok') unknown(step, 'Check the selected manager', settings);
      else if (!connection.actions?.some(a => a.id === action)) handoff(step, who + ' handles this action');
      else if (!MQ.managerAction(connection, action)) limited(step, who + ' requires ' + action + ' access', settings);
      else add(step, 'Allowed', who + ' · Confirm the instance on the title', open);
    };
    const sources = role('indexers');
    const enabled = feeds?.filter(i => i.enabled && i.preferences?.interactive !== false
      && i.preferences?.[t.kind === 'movie' ? 'movies' : 'episodes'] !== false) || [];
    const live = sources.filter(s => s.state === 'ok');
    const indexers = roleLink('indexers', 'Check indexers');
    const clients = role('downloads').filter(i => i.actions?.some(a => a.id === 'grab'));
    const downloads = roleLink('downloads', 'Check clients');
    const writable = clients.filter(i => i.actions.some(a => a.id === 'grab' && a.access === 'act') && MQ.permits('acquire', i.id, 'grab'));
    const canRead = MQ.permits('acquire');
    if (ctx.sync !== true) {
      const status = link('#tab=integrations', 'Check services');
      for (const step of ['Search', 'Grab']) {
        if (ctx.sync === false) gap(step, 'Sync disabled on this installation', status);
        else unknown(step, 'Sync status unavailable', status);
      }
    } else if (assigned) {
      managerAction('Search', 'search');
      managerAction('Grab', 'grab');
    } else if (!ready || !key) {
      const reason = !key ? 'Missing title identity' : 'Choose an indexed Singularr destination';
      gap('Search', reason, libraryLink());
      gap('Grab', reason, libraryLink());
    } else if (!canRead) {
      limited('Search', 'Requires acquisition access');
      limited('Grab', 'Requires acquisition access');
    } else {
      if (denied(mon)) limited('Search', 'Requires acquisition access');
      else if (!info) unknown('Search', mon?.reason || 'Check library settings', libraryLink());
      else if (!profile || info?.reason) gap('Search', info?.reason || 'Select a quality profile', rules);
      else if (enabled.length || live.length) add('Search', 'Configured', [enabled.length && MQ.plural(enabled.length, 'enabled feed'), ...live.map(name)].filter(Boolean).join(' · '), open);
      else if (sources.length && sources.every(i => i.state === 'down') && feeds) offline('Search', 'No live indexer available', indexers);
      else if (!feeds || sources.length) unknown('Search', 'Live indexer status unavailable', indexers);
      else gap('Search', 'No live sources · Check collected releases', indexers);
      if (denied(mon)) limited('Grab', 'Requires acquisition access');
      else if (!info) unknown('Grab', mon?.reason || 'Check library settings', libraryLink());
      else if (!profile || info?.reason) gap('Grab', info?.reason || 'Select a quality profile', rules);
      else if (!clients.length) gap('Grab', 'No supported download client', downloads);
      else if (!writable.length) limited('Grab', 'Client or account lacks grab access', downloads);
      else if (writable.every(i => i.state === 'down')) offline('Grab', writable.map(name).join(', '), downloads);
      else if (!writable.some(i => i.state === 'ok')) unknown('Grab', 'Check download client health', downloads);
      else unknown('Grab', 'Check the selected client, protocol and Usenet category in Singularr interactive search', open);
    }
    const queueLink = link(MQ.to('activity', null, { tab: 'queue', q: t.title }), 'Open queue');
    const jobs = queue?.data?.queue;
    if (denied(queue)) limited('Queue', 'Requires acquisition access');
    else if (!Array.isArray(jobs) || !key) unknown('Queue', 'No current queue reading', queueLink);
    else {
      const matches = jobs.filter(q => q.title?.id === key && (assigned ? q.managerId === assigned :
        !q.managerId && q.nativeLibraryId === lib.id) && inScope(q.episode?.season ?? q.pack?.season, [q.episode?.number]));
      add('Queue', matches.length ? 'Tracked' : 'No match', matches.length ?
        matches.map(q => [q.client, fmt.cap(q.stage)].filter(Boolean).join(' · ')).join(', ') : 'No exact match in the current queue', queueLink);
    }
    if (assigned) {
      handoff('Import', who + ' places completed files');
      handoff('Naming', 'Review naming in ' + who);
      handoff('Upgrades', 'Review quality cutoffs in ' + who);
    } else {
      const worker = d.integrations.find(i => i.type === 'placement' && i.configured !== false);
      const placement = roleLink('import', 'Review import');
      if (!ready || !lib.roots?.length) gap('Import', 'Choose a Singularr destination folder', libraryLink());
      else if (!d.placementWorker || !worker) gap('Import', 'Placement worker unavailable', placement);
      else if (worker.state === 'down') offline('Import', 'Placement worker offline', placement);
      else if (!worker.actions?.some(a => a.id === 'place' && a.access === 'act')) limited('Import', 'Enable placement for the worker', placement);
      else if (worker.state !== 'ok') unknown('Import', 'Check the placement worker', placement);
      else add('Import', 'Configured', 'Worker online · File checks still apply', placement);
      if (!ready) add('Naming', 'Unsupported', 'Choose a Singularr library for import naming', libraryLink(), 'warn');
      else add('Naming', 'Built in', 'Preview names on a title with files', link(MQ.to('rules', null, { tab: 'naming' }), 'Naming rules'));
      const scoring = link(MQ.to('rules', null, { tab: 'scoring', scoring: profile || '' }), 'How scoring works');
      if (!profile || info?.reason || scope?.stateReason === 'Quality profile unavailable') unknown('Upgrades', info?.reason || scope?.stateReason || 'Choose a quality profile', rules);
      else if (scope?.state === 'upgrade') add('Upgrades', 'Below cutoff', 'A higher quality or score can improve this file', scoring);
      else if (scope?.state === 'available') add('Upgrades', 'Available', 'Meets the selected profile cutoff', scoring);
      else unknown('Upgrades', scope?.stateReason || 'Requires a monitored, assessed file', scoring);
    }
    if (copies.length) add('Files', 'Available', MQ.plural(copies.length, 'file') + ' · ' + (copies[0].relative_path || lib.name) + (t.copies_total > t.copies.length ? ' · Partial listing' : ''), open);
    else if (!assigned && season == null && t.native_holdings?.some(h => [source, lib.id].includes(h.library_id))) add('Files', 'In library', '' + lib.name + ' · Check file details on the title', open);
    else unknown('Files', t.copies_total > t.copies?.length ? 'Partial file listing' : 'No matching file reported', open);
    if (!source) add('Playback', 'Not linked', 'A media server is optional', libraryLink());
    else if (!seen) unknown('Playback', 'Title not confirmed by the linked section', roleLink('server', 'Media servers'));
    else if (season != null) unknown('Playback', 'Series listed · Check episode availability', open);
    else add('Playback', 'Listed', 'Media server lists this title', open);
    const issues = rows.filter(r => ['warn', 'bad', 'muted'].includes(r.tone));
    return html`<div class="lc-summary"><strong>${mode(lib)} · ${lib.name}</strong>
      <span>${issues.length ? MQ.plural(issues.length, 'step') + ' to review' : 'Checks complete'}${lib.scanned ? ' · Synced ' + fmt.rel(lib.scanned) : ''}</span></div>
      <div class="lc-steps">${rows.map(r => html`<div data-step="${r.step}">
        <strong>${r.step}</strong><span data-tone="${r.tone}">${r.status}</span><span>${r.text}</span><span>${r.next}</span>
      </div>`)}</div>`;
  }

  MQ.libraryCheck = (root, ctx) => {
    const inventory = ctx.inventory?.libraries;
    const libs = Array.isArray(inventory) ? inventory.filter(movieOrShow).sort((a, b) => Number(native(b)) - Number(native(a))) : [];
    const library = id => libs.find(l => l.id === id);
    const initial = MQ.hash.get('check');
    const allow = MQ.permits('library');
    const unavailable = !allow ? 'Requires library access' : !Array.isArray(inventory) ? 'Library list unavailable' : !libs.length ? 'No movie or series libraries' : '';
    const form = html`<form class="lc-pick">
      <label>Library<select class="mq-input" name="library">${libs.map(l => html`<option value="${l.id}">${l.name} · ${mode(l)}</option>`)}</select></label>
      <label>Find a title<input type="search" class="mq-input" name="q" maxlength="160" placeholder="All titles in this library"></label>
      <button type="submit" class="mq-btn">Find titles</button>
    </form><div data-results></div><div data-scope></div><div data-report aria-live="polite"></div>`;
    root.innerHTML = String(html`<div class="lc-head"><h3>Check a library</h3><span>Read-only</span></div>
      ${unavailable ? html`<p>${unavailable} ${allow ? libraryLink() : ''}</p>` : form}`);
    if (unavailable) return;
    const pick = $('form', root), list = $('[data-results]', root), filters = $('[data-scope]', root), output = $('[data-report]', root);
    const selected = pick.elements.library;
    if (initial) selected.value = initial;
    let abort, titles = [], search = '', page = 1, detail, queue;
    let chosenSeason = null, chosenEpisode = null;
    const clear = () => {
      abort?.abort();
      list.replaceChildren();
      filters.replaceChildren();
      output.replaceChildren();
      titles = [];
    };
    const begin = () => {
      abort?.abort();
      abort = new AbortController();
      return abort.signal;
    };
    const read = (path, signal) => MQ.send('GET', path, undefined, signal, { cache: 'no-store' });
    const active = signal => root.isConnected && !signal.aborted;
    function error(host, text, retry) {
      host.innerHTML = String(html`<p role="status">${text} ${retry ? html`<button type="button" class="mq-btn mq-btn--sm">Retry</button>` : ''}</p>`);
      if (retry) $('button', host).onclick = retry;
    }
    function draw(lib, mon, season, episode) {
      output.innerHTML = String(report(ctx, lib, detail, mon, season, episode, queue));
    }
    async function scopes(lib, signal, season = null, episode = null) {
      chosenSeason = season;
      chosenEpisode = episode;
      const t = detail;
      const key = t.kind + '-' + t.tmdb_id;
      const owner = ctx.ws.libraries?.find(l => l.id === lib.id && l.kind === t.kind);
      const manager = managerOf(lib);
      const managerSeason = manager && t.engines?.find(e => e.engine === manager && e.library === lib.managerLibrary)?.seasons;
      let mon = {};
      const revision = owner?.nativeSearchRevision;
      if (native(lib) && Number.isSafeInteger(revision) && t.tmdb_id > 0) {
        if (!MQ.permits('acquire')) mon.status = 403;
        else {
          const params = new URLSearchParams({library:lib.id});
          if (season != null) params.set('season', season);
          const result = await read('/titles/' + key + '/monitoring?' + params, signal);
          if (!active(signal)) return;
          const answer = result.data;
          const item = result.ok && answer?.title === key && answer.titleId === t.id
            && answer.libraries?.find(l => l.id === lib.id && l.revision === revision);
          mon = {status:result.status, library:item || null, reason:item ? '' : 'Monitoring unavailable · Refresh library settings'};
        }
      }
      const seasons = manager ? managerSeason?.map(s => ({season:s.season_number})) : mon.library?.seasons;
      if (season != null && !seasons?.some(s => s.season === season)) {
        filters.replaceChildren();
        return error(output, 'Selected season unavailable · Choose the title again', () => check());
      }
      if (t.kind === 'show' && seasons?.length) {
        const episodes = seasons.find(s => s.season === season)?.episodes;
        filters.innerHTML = String(html`<div class="lc-choose">
          <label>Season<select class="mq-input" data-season><option value="">Whole series</option>${seasons.map(s => html`<option value="${s.season}">${s.season ? 'Season ' + s.season : 'Specials'}</option>`)}</select></label>
          ${episodes?.length ? html`<label>Episode<select class="mq-input" data-episode><option value="">Whole season</option>${episodes.map(e => html`<option value="${e.episode}">${fmt.ep(season, e.episode)} ${e.title || ''}</option>`)}</select></label>` : ''}
          ${manager && season != null ? html`<span>Episode monitoring stays in the manager</span>` : ''}
        </div>`);
        const select = $('[data-season]', filters);
        select.value = season ?? '';
        select.onchange = async () => {
          output.textContent = 'Checking season...';
          const n = select.value === '' ? null : Number(select.value);
          const next = begin();
          $('[data-episode]', filters)?.closest('label').remove();
          await scopes(lib, next, n);
          if (active(next)) $('[data-season]', filters)?.focus({preventScroll:true});
        };
        const ep = $('[data-episode]', filters);
        if (ep) ep.onchange = () => {
          chosenEpisode = ep.value === '' ? null : Number(ep.value);
          draw(lib, mon, season, chosenEpisode);
        };
        if (episode != null && !episodes?.some(e => e.episode === episode)) {
          if (ep) ep.selectedIndex = -1;
          return error(output, 'Selected episode unavailable · Choose again', () => check(season, episode));
        }
        if (ep) ep.value = episode ?? '';
      } else filters.replaceChildren();
      draw(lib, mon, season, episode);
    }
    async function check(season = null, episode = null) {
      chosenSeason = season;
      chosenEpisode = episode;
      const lib = library(selected.value);
      const t = titles.find(row => String(row.id) === $('select', list)?.value);
      const signal = begin();
      filters.replaceChildren();
      output.textContent = 'Checking title...';
      if (!lib || !t || !Number.isSafeInteger(t.id)) return error(output, 'Title unavailable');
      const [res, work, summary] = await Promise.all([
        read('/titles/' + t.id, signal),
        MQ.permits('acquire') ? read('/activity/queue', signal) : { status: 403 },
        read('/summary', signal),
      ]);
      if (!active(signal)) return;
      if (denied(res)) return error(output, 'Requires library access');
      if (!res.ok || res.data?.id !== t.id || res.data.kind !== lib.kind || res.data.tmdb_id !== t.tmdb_id) return error(output, 'Title reading unavailable', () => check(season, episode));
      ctx.sync = summary.ok ? summary.data?.sync_enabled : null;
      detail = res.data;
      queue = work.ok ? work : { status:work.status };
      await scopes(lib, signal, season, episode);
    }
    async function find(number) {
      clear();
      const lib = library(selected.value);
      if (!lib) return error(list, 'Choose a library');
      const source = managerOf(lib) ? lib.managerLibrary : lib.id;
      if (!source) return error(list, 'Assigned manager unavailable');
      const signal = begin();
      const params = new URLSearchParams({kind:lib.kind,library:source,sort:'title',page:number,per_page:40,q:search});
      list.textContent = 'Reading titles...';
      const res = await read('/titles?' + params, signal);
      if (!active(signal)) return;
      if (denied(res)) return error(list, 'Requires library access');
      if (!res.ok || !Array.isArray(res.data?.items)) return error(list, 'Title list unavailable', () => find(number));
      page = number;
      titles = res.data.items.filter(t => t.kind === lib.kind);
      if (!titles.length) return error(list, search ? 'No matching titles' : 'No titles listed');
      list.innerHTML = String(html`<div class="lc-choose">
        <label>Title<select class="mq-input" data-title>${titles.map(t => html`<option value="${t.id}">${t.title}${t.year ? ' (' + t.year + ')' : ''}</option>`)}</select></label>
        <span>${MQ.plural(res.data.total, 'title')}</span>
        ${res.data.total > 40 ? html`<button class="mq-btn mq-btn--sm" type="button" data-prev${disabled(page === 1)}>Previous</button>
          <span>Page ${page}</span><button class="mq-btn mq-btn--sm" type="button" data-next${disabled(page * 40 >= res.data.total)}>Next</button>` : ''}
        <button class="mq-btn mq-btn--sm" type="button" data-recheck>Check again</button>
      </div>`);
      if ($('[data-prev]', list)) {
        $('[data-prev]', list).onclick = () => find(page - 1);
        $('[data-next]', list).onclick = () => find(page + 1);
      }
      $('select', list).onchange = () => check();
      $('[data-recheck]', list).onclick = () => check(chosenSeason, chosenEpisode);
      await check();
    }
    pick.onsubmit = e => { e.preventDefault(); search = pick.elements.q.value.trim(); find(1); };
    pick.elements.q.oninput = clear;
    selected.onchange = () => { clear(); pick.elements.q.value = ''; };
    if (initial && !library(initial)) error(list, 'Library no longer available');
    else if (initial) find(1);
  };
})();
