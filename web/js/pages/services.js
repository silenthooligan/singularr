/* The service list reads the same role inventory as Home. It never reads connection fields.
   A service selection stays in the address. Role links still open the original role tools. */
(() => {
  'use strict';
  const { $, $$, html, raw, icon, fmt } = MQ;
  const order = ['managers', 'downloads', 'indexers', 'server', 'requests', 'playback', 'processing', 'placement', 'metadata'];
  const labels = { managers: 'Managers', downloads: 'Downloads', indexers: 'Indexers', server: 'Media servers',
    requests: 'Requests', playback: 'Playback', processing: 'Processing', placement: 'Import', metadata: 'Metadata' };
  const nameOf = i => i.name || i.typeLabel || i.type;
  const job = i => ({ radarr: 'Movies', sonarr: 'Shows', qbittorrent: 'Torrents', transmission: 'Torrents', deluge: 'Torrents', sabnzbd: 'Usenet' }[i.type] || fmt.cap(i.role || i.typeLabel || i.type));
  const label = key => MQ.stack.role(key)?.label || key;
  const pathName = path => path === 'native' ? 'Singularr Native' : 'Connected stack';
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
  const sync = i => i.lastSync ? html`<time datetime="${i.lastSync}" title="${fmt.datetime(i.lastSync)}">${fmt.rel(i.lastSync)}</time>` : 'No sync yet';
  const state = i => MQ.stateDot(i.state, i.state === 'off' ? 'Not configured' : MQ.state(i.state).label);
  const hint = i => {
    if (i.state === 'off') return 'Complete the connection settings to use this service.';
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
  MQ.guideStatus = r => {
    const current = r.path === 'connected' && r.id === 'downloads' && !r.working.length ? 'No direct client connection'
      : r.line || MQ.stack.listWords(r.working.map(nameOf)) || (r.builtIn ? 'Singularr' : r.word);
    return html`${current}${r.attention && r.word && current !== r.word ? html`<small>${r.word}</small>` : ''}`;
  };
  MQ.pathGuide = (path, roles, sections, roleHref, accessSummary) => {
    const native = path === 'native';
    const available = id => sections.some(s => s.id === id);
    const managers = MQ.stack.inventory(roles).services.filter(isManager);
    const roleLink = id => html`<a class="mq-link" href="${roleHref(id)}">${label(id)}</a>`;
    const jobs = [
      ['catalog', 'Radarr tracks movies and Sonarr tracks series. Sync brings their titles and files into Singularr.', 'Singularr builds its catalog from the media server. Choose a destination for each library.'],
      ['search', 'Managers search their indexers and apply their profiles. Singularr can compare releases using local rules.', 'Singularr searches direct indexers or an indexer manager and scores releases locally.'],
      ['downloads', 'The manager sends an approved grab to its download client.', 'Sending a grab requires a supported download client with write access.'],
      ['import', 'The manager imports and renames completed downloads. Set naming and upgrade cutoffs there.', 'File placement needs a native library, import support and an authorized placement worker.'],
    ];
    const step = ([id, connected, direct]) => {
      const r = roles.find(x => x.id === id);
      return html`<tr><th scope="row">${roleLink(id)}</th>
        <td>${connected}</td><td>${direct}</td>
        <td data-guide-role="${id}">${MQ.guideStatus(r)}</td></tr>`;
    };
    return html`<div class="sv-guide">
      <div class="mq-section-head"><h2>${native ? 'Using Singularr Native' : 'Using the Connected stack'}</h2>
        ${available('general') ? html`<a class="mq-link" href="#tab=general">Management settings ${icon('right', 'mq-icon--sm')}</a>` : ''}</div>
      <p>${native ? 'Check the media server, indexers and download client before searching. Review Import before relying on automatic placement.' :
        'Keep your Arr apps. Open Manage to test each connection and sync its library. Start read-only and allow individual actions in Access as needed.'}</p>
      ${managers.length ? html`<div class="sv-steps">${managers.map(i => html`<a class="mq-btn mq-btn--sm" href="#tab=integrations&view=paths&open=${encodeURIComponent(i.id)}">Manage ${nameOf(i)} <small>${accessSummary([i])}</small></a>`)}</div>` :
        !native ? html`<a class="mq-link" href="${roleHref('catalog')}">Connect a manager</a>` : ''}
      <div class="mq-panel"><table><thead><tr><th>Role</th><th>Connected stack${!native ? ' · Current' : ''}</th><th>Singularr Native${native ? ' · Current' : ''}</th><th>This workspace</th></tr></thead>
        <tbody>${jobs.map(step)}</tbody></table></div>
      <div class="sv-next">
        <section><h3>Compare a release</h3><p>Open a movie or episode and search for releases. <a class="mq-link" href="${MQ.to('rules')}">Quality profiles</a> score them here. Saving a rule leaves Radarr and Sonarr profiles unchanged.</p></section>
        <section><h3>Follow a download</h3><p>Use <a class="mq-link" href="${MQ.to('activity')}">${MQ.downloadsLabel()}</a> to follow the queue and history. A successful grab still needs an import before the file is available.</p></section>
        <section><h3>Check ownership</h3><p>${available('libraries') ? html`<a class="mq-link" href="#tab=libraries">Libraries</a>` : 'Libraries'} can have their own management settings. Check the destination and manager before changing the workspace path.</p></section>
      </div>
    </div>`;
  };

  MQ.serviceList = (slot, { path, roleHref, runCheck, mono, accessSummary, countLabel, onCheck, testing }) => {
    const layout = $('.st-role-layout', slot);
    const pane = MQ.el(html`<div class="sv" hidden>
      <div class="sv-top" hidden>
        <nav class="sv-views" aria-label="Integration views">
          <a class="sv-back" href="#tab=integrations">Services</a>
          <button type="button" data-filter="all">Services <b></b></button>
          <button type="button" data-filter="issues">Needs attention <b></b></button>
          <a data-view="roles" href="${roleHref('')}">All roles</a>
          <a data-view="config" href="#tab=integrations&view=config">Configuration</a>
          <a data-view="paths" href="#tab=integrations&view=paths">Connected vs Native</a>
        </nav>
        <span class="sv-path">${icon('layers', 'mq-icon--sm')}Management path: ${pathName(path)}</span>
      </div>
      <div class="sv-gaps"></div>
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
    const current = () => MQ.hash.get('service');
    const results = new Map();
    const buttons = () => $$('[data-pick]', rows);
    let inventory, all = [], shown = [], filter = 'all', selected, last, restore = false;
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
              ${mono(i.typeLabel || i.type, i.group)}<span><b>${nameOf(i)}</b><small>${job(i)}</small></span></button></th>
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
      // The address identifies a pending Manage read, including a retry or a restored link.
      const pending = MQ.hash.get('open');
      if (pending && pending === current() && pending !== i?.id && !MQ.drawer.current) {
        MQ.hash.set({ open: null });
      }
      selected = i;
      for (const b of buttons()) b.setAttribute('aria-pressed', String(b.dataset.pick === i?.id));
      panel.hidden = !i;
      if (!i) { panel.replaceChildren(); return; }
      const canTest = MQ.live && i.configured !== false;
      const counts = Object.entries(i.counts || {});
      const serviceRoles = i.roles.map(key => html`<a class="mq-link" href="${roleHref(key)}">${label(key)}</a>`);
      panel.innerHTML = String(html`<header>
          ${mono(i.typeLabel || i.type, i.group)}
          <div><h2 tabindex="-1">${nameOf(i)}</h2><small>${job(i)}</small></div>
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
          <section><h3>Service roles</h3><div class="sv-roles">${serviceRoles}</div>
            ${i.group === 'managers' ? html`<p>${nameOf(i)} controls upgrades and naming for the ${job(i).toLowerCase()} it manages.</p>` : ''}
          </section>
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
        <footer><button class="mq-btn" data-details>Manage service</button>
          <button class="mq-btn" data-check="${i.id}"${raw(testing.has(i.id) ? ' disabled data-ready="Test connection"' : canTest ? '' : ' disabled')}>${testing.has(i.id) ? 'Testing' : 'Test connection'}</button></footer>`);
      if (focusPanel) $('h2', panel).focus({ preventScroll: true });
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
      $('.sv-path', top).hidden = mode === 'roles' && !MQ.hash.get('role');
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
    return show;
  };
})();
