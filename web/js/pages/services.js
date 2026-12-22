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
    if (i.attention) return 'Review the most recent check in Details.';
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

  MQ.serviceList = (slot, { path, roleHref, runCheck, mono, accessSummary, countLabel, onCheck, testing }) => {
    const layout = $('.st-role-layout', slot);
    const pane = MQ.el(html`<div class="sv" hidden>
      <div class="sv-top">
        <div class="sv-views"><button type="button" data-filter="all">Services <b></b></button>
          <button type="button" data-filter="issues">Needs attention <b></b></button>
          <a href="${roleHref('')}">By role ${icon('right', 'mq-icon--sm')}</a></div>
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
    layout.before(pane);
    const back = MQ.el(html`<a class="mq-link sv-back" href="#tab=integrations">${icon('left', 'mq-icon--sm')} Services</a>`);
    layout.before(back);
    const rows = $('.sv-rows', pane), panel = $('.sv-inspector', pane), search = $('input[type=search]', pane);
    const fields = $('.sv-options', pane);
    const list = $('.sv-list', pane);
    const current = () => MQ.hash.get('service');
    const results = new Map();
    let details = null;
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
        <thead><tr><th>Service</th><th>Status</th>${access ? html`<th>Access</th>` : ''}${time ? html`<th>Last sync</th>` : ''}</tr></thead>
        ${groups.map(group => html`<tbody>
          <tr class="sv-group"><th scope="rowgroup" colspan="${2 + Number(time) + Number(access)}">${labels[group] || 'Other services'}</th></tr>
          ${shown.filter(i => i.group === group).map(i => html`<tr data-instance="${i.id}">
            <th scope="row"><button type="button" data-pick="${i.id}" aria-pressed="false">
              ${mono(i.typeLabel || i.type, i.group)}<span><b>${nameOf(i)}</b><small>${job(i)}</small></span></button></th>
            <td data-health>${state(i)}</td>
            ${access ? html`<td>${accessFor(i)}</td>` : ''}${time ? html`<td>${sync(i)}</td>` : ''}
          </tr>`)}</tbody>`)}
      </table>`);
    }
    function resultOf(i) {
      const result = results.get(i.id);
      if (!result) return '';
      return MQ.callout(result.message, '', result.tone);
    }
    function inspect(i, focusPanel = false) {
      if (details && details !== i?.id && MQ.hash.get('open') === details && !MQ.drawer.current) {
        details = null;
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
          <section><h3>Affected work</h3><div class="sv-roles">${serviceRoles}</div>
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
        <footer><button class="mq-btn" data-details>Details</button>
          <button class="mq-btn" data-check="${i.id}"${raw(testing.has(i.id) ? ' disabled data-ready="Test connection"' : canTest ? '' : ' disabled')}>${testing.has(i.id) ? 'Testing' : 'Test connection'}</button></footer>`);
      if (focusPanel) $('h2', panel).focus({ preventScroll: true });
    }
    function totals() {
      $('[data-filter=all] b', pane).textContent = fmt.num(all.length);
      $('[data-filter=issues] b', pane).textContent = fmt.num(all.filter(i => i.attention).length);
      for (const b of $$('[data-filter]', pane)) b.setAttribute('aria-pressed', String(b.dataset.filter === filter));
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
    pane.addEventListener('click', async e => {
      const tab = e.target.closest('[data-filter]');
      if (tab || e.target.closest('[data-clear]')) {
        filter = tab?.dataset.filter || 'all';
        if (!tab) { search.value = ''; search.focus(); }
        repaint();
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
      if (e.target.closest('[data-details]')) {
        if (MQ.hash.get('open') === selected.id) return;
        const hash = new URLSearchParams(location.hash.slice(1));
        hash.set('open', selected.id);
        details = selected.id;
        rowFor(details)?.focus({ preventScroll: true });
        location.hash = hash.toString();
        return;
      }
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
    function show(roles, byRole, refresh) {
      if (details && MQ.hash.get('open') !== details) {
        if (MQ.drawer.current?.el.matches('.st-drawer')) MQ.drawer.current.close();
        details = null;
      }
      const wide = matchMedia('(min-width: 901px)').matches;
      const selection = JSON.stringify([current(), MQ.hash.get('panel')]);
      const visible = wide && !byRole;
      layout.hidden = visible;
      pane.hidden = !visible;
      back.hidden = !wide || visible;
      if (!visible) {
        back.href = selected ? '#tab=integrations&service=' + encodeURIComponent(selected.id) : '#tab=integrations';
        return false;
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
      return true;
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
