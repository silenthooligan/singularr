/* A landing preference is a navigation hint, never a library assignment or grant. */
(() => {
  'use strict';
  const { html, $, fmt } = MQ;
  const key = 'singularr.setup.destination';
  const enabled = () => MQ.live && MQ.caller?.kind === 'owner' && matchMedia('(min-width: 901px)').matches;
  const settings = hash => MQ.to('settings', { from: 'setup', step: 'integrations' }, hash);
  const read = () => MQ.fetchJson('/setup/managers', { tries: 1, timeout: 8000 });
  const assigned = (r, l) => r && l.manager === r.manager && l.managerLibrary === r.library && l.kind === r.kind
    && !l.sidebarHidden && ['movie', 'show'].includes(l.kind) && (!l.management || ['connected', 'discovery'].includes(l.management));
  // An owner-defined Connected view lists only its linked media server section.
  // The standalone manager catalog remains useful before a Plex scan.
  const fits = (r, l) => assigned(r, l) && (!l.ownerDefined || (l.sourceLibrary && l.titles > 0));
  const destination = l => MQ.to(l.kind === 'movie' ? 'movies' : 'shows', { library: l.id });
  let choice;
  try { choice = JSON.parse(sessionStorage.getItem(key)); } catch { /* in memory only */ }
  function remember(manager, library) {
    choice = manager ? { manager, library } : null;
    try {
      if (choice) sessionStorage.setItem(key, JSON.stringify(choice));
      else sessionStorage.removeItem(key);
    } catch { /* in memory only */ }
  }

  async function landing(services, libraries) {
    if (!enabled() || !choice?.library || !services.some(i => i.id === choice.manager && i.configured)) return null;
    const rows = await read().catch(() => null);
    const row = Array.isArray(rows) && rows.find(r => r.manager === choice.manager && r.lastTitlesAt);
    return libraries.find(l => l.id === choice.library && fits(row, l));
  }

  function mount(body, managers) {
    body.innerHTML = String(html`<div class="su-source">
      <label class="mq-field">Manager instance<select class="mq-input" data-instance>
        ${managers.map(i => html`<option value="${i.id}">${i.name} · ${i.id}</option>`)}
      </select></label>
      <button type="button" class="mq-btn" data-connect>Test and read catalog</button>
      <button type="button" class="mq-btn mq-btn--ghost" data-refresh>Refresh</button>
    </div>
    <div class="su-links"><span data-manage></span><span>Reads titles and file details. Permissions stay the same.</span></div>
    <div aria-live="polite" data-sync></div>
    <div data-preview></div>
    <details class="su-helpers"><summary>Coming from Radarr or Sonarr?</summary>
      <p><b>Queue</b> tracks downloads and imports. <b>Wanted</b> lists missing or upgradeable titles.</p>
      <p><b>Quality profiles</b> set the allowed qualities and scoring rules in each manager. Its <b>cutoff</b> is the quality where upgrades can stop. Local profiles in Rules score releases separately.</p>
      <p>Leave the manager in charge as long as you like. To allow individual actions later, open Manage and review Access.</p>
    </details>`);
    const select = $('[data-instance]', body);
    const test = $('[data-connect]', body);
    const refresh = $('[data-refresh]', body);
    const preview = $('[data-preview]', body);
    const status = $('[data-sync]', body);
    if (managers.some(i => i.id === choice?.manager)) select.value = choice.manager;
    let revision = 0;
    function display(row, libs) {
      const known = !!row.lastTitlesAt;
      const available = libs.filter(l => fits(row, l));
      const waiting = libs.filter(l => assigned(row, l) && !fits(row, l));
      const selected = available.find(l => choice?.manager === row.manager && choice.library === l.id)
        || (available.length === 1 ? available[0] : null);
      const values = [[row.kind === 'movie' ? 'Movies' : 'Shows', row.titles],
        ['Without a TMDB match', row.unmatched], ['Without a local profile', row.unmapped]];
      const map = settings({ tab: 'libraries' });
      preview.innerHTML = String(html`<section class="su-discovery">
        <header><h2>${known ? 'Current catalog' : 'No successful title read yet'}</h2>
          ${known ? html`<time datetime="${row.lastTitlesAt}">Last successful title read · ${fmt.datetime(row.lastTitlesAt)}</time>` : ''}</header>
        ${known ? html`<div class="su-counts">${values.map(([name, n]) => html`<div><b>${fmt.num(n)}</b>${name}</div>`)}</div>
          <dl>${[['Root folders', row.roots], ['Assigned profiles', row.profiles]].map(([name, list]) =>
            html`<div><dt>${name}</dt><dd>${list?.length ? list.join(' · ') : 'None observed'}</dd></div>`)}</dl>
          ${row.failedShows ? html`<p>File details incomplete for ${fmt.num(row.failedShows)} shows. Retry the read.</p>` : ''}
          ${waiting.map(l => html`<p>${l.name} · ${l.sourceLibrary ? 'Sync its media server section to list titles here.' : 'Link a media server section in Libraries to use this view.'}</p>`)}
          ${available.length ? html`<label class="mq-field">Library to open after setup<select class="mq-input" data-destination>
            <option value="">Choose a library</option>${available.map(l => html`<option value="${l.id}">${l.name} · ${l.id}</option>`)}
          </select></label>` : html`<p>No visible library is ready to open. Check the manager and destination in Libraries.</p>`}
          <div class="su-links"><span data-visit></span><a class="mq-link" href="${map}">Review library mapping</a></div>`
        : html`<p>Test this connection to read its catalog. An unread catalog has no verified count.</p>`}
      </section>`);
      const picker = $('[data-destination]', preview);
      if (!picker) { remember(row.manager); return; }
      picker.value = selected?.id || '';
      const update = () => {
        const library = available.find(l => l.id === picker.value);
        remember(row.manager, library?.id);
        $('[data-visit]', preview).innerHTML = library ? String(html`<a class="mq-link" href="${destination(library)}">Open ${library.name}</a>`) : '';
      };
      picker.onchange = update;
      update();
    }

    async function inspect(start) {
      const version = ++revision;
      const active = () => body.isConnected && version === revision;
      const id = select.value;
      const manager = managers.find(i => i.id === id);
      if (id !== choice?.manager) remember(id);
      const href = settings({ tab: 'integrations', service: id, open: id });
      $('[data-manage]', body).innerHTML = String(html`<a class="mq-link" href="${href}">Manage ${manager.name}</a>`);
      preview.replaceChildren();
      test.disabled = refresh.disabled = true;
      status.textContent = start ? 'Testing connection…' : 'Checking the last catalog read…';
      const failed = 'Check the address and key in Manage, then test again.';
      try {
        let error = '';
        if (start) {
          const result = await MQ.send('POST', '/integrations/' + encodeURIComponent(id) + '/test');
          if (!active()) return;
          if (!result.ok || result.data?.ok !== true) error = 'Connection test failed. ' + failed;
        }
        let waiting, requested = false;
        for (let attempt = 0; active(); attempt++) {
          const [rows, libs] = await Promise.all([read(), MQ.fetchJson('/libraries', { tries: 1, timeout: 8000 })]);
          if (!active()) return;
          const row = rows.find(r => r.manager === id);
          if (!row) { status.textContent = 'Manager unavailable. Check its configuration in Manage.'; return; }
          if (start && !error && !requested && !row.pending && row.enabled) {
            waiting = row.attemptedAt;
            requested = true;
            status.textContent = 'Connection passed. Starting title read…';
            const result = await MQ.send('POST', '/jobs/' + encodeURIComponent(id + ':titles') + '/run');
            if (!active()) return;
            if (!result.ok && result.status !== 409) error = 'Could not start the read. Check Jobs, then refresh.';
            else continue;
          }
          const pending = row.pending || (requested && !error && waiting === row.attemptedAt);
          if (pending && !error && attempt < 15) {
            // Never queue a second run after joining an existing read.
            start = false;
            status.textContent = 'Reading the catalog for ' + manager.name + '…';
            await new Promise(resolve => setTimeout(resolve, 2000));
            continue;
          }
          status.textContent = error || (pending ? 'Still waiting for a result. Refresh to check again.'
            : !row.enabled ? 'Title reads are paused. Check Jobs and sync settings.'
            : row.ok === false ? 'Last title read failed. ' + failed
            : row.lastTitlesAt ? 'Catalog available from ' + manager.name + '.' : 'Ready to test ' + manager.name + '.');
          display(row, libs.libraries);
          return;
        }
      } catch {
        if (active()) status.textContent = 'Could not verify this catalog. Check the connection and refresh before trying again.';
      } finally {
        if (active()) test.disabled = refresh.disabled = false;
      }
    }
    select.onchange = refresh.onclick = () => inspect(false);
    test.onclick = () => inspect(true);
    inspect(false);
  }
  MQ.connectedSetup = { enabled, mount, landing, destination, clear: () => remember() };
})();
