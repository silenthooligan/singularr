/* Compare saved assignments with the last reads. This dialog never starts a
   sync or makes a change. The calling form owns the existing workspace save. */
(() => {
  'use strict';
  const { html, $, fmt } = MQ;
  const enabled = () => MQ.live && MQ.caller?.kind === 'owner' && matchMedia('(min-width: 901px)').matches;
  const link = () => enabled() ? html`<button type="button" class="mq-btn mq-btn--sm" data-impact>Review management impact</button>` : '';
  const path = value => value.replaceAll('\\', '/').replace(/\/+$/, '').toLowerCase();
  const overlaps = (a, b) => {
    const x = path(a), y = path(b);
    return x === y || x.startsWith(y + '/') || y.startsWith(x + '/');
  };
  const kind = l => l.kind === 'movie' || l.kind === 'show';
  const native = l => l.management === 'native';
  const folders = l => (l.roots?.length ? l.roots : l.locations || []).filter(Boolean);
  const manager = l => ['native','catalog'].includes(l.management) ? null : l.manager;
  const name = id => MQ.workspace?.integrations?.find(i => i.id === id)?.name || id;
  const owner = l => native(l) ? 'Singularr Native' : manager(l) ? (name(l.manager) === l.manager ? l.manager : name(l.manager) + ' · ' + l.manager) : l.management === 'catalog' ? 'Catalog only' : 'Unassigned';

  function inventory(libraries, reads, result) {
    const { work, schedules, identities, claims } = result;
    const risks = new Map();
    const warn = (topic, message) => {
      if (!risks.has(topic)) risks.set(topic, new Set());
      risks.get(topic).add(message);
    };
    const count = (n, unit) => (n ?? 'Unknown') + ' ' + unit + (n === 1 ? '' : 's');
    const relevant = libraries.filter(kind);
    if (!reads.length) warn('Manager', 'No configured manager found. Check Services before relying on Connected search or import.');
    const targets = [];
    const add = (who, label, roots) => {
      for (const root of roots) {
        for (const other of targets) {
          if (other.who !== who && overlaps(root, other.root)) warn('Folders', `Possible folder overlap between ${other.label} and ${label}. Compare mounts and choose separate destinations before enabling import.`);
        }
        targets.push({who, label, root});
      }
    };
    const rows = relevant.map(l => {
      const remote = manager(l);
      const source = reads.find(r => r.manager === remote && r.kind === l.kind && (!l.managerLibrary || r.library === l.managerLibrary));
      if ((remote && !source) || (l.management === 'connected' && !remote)) warn('Library', `${l.name} needs a matching manager and library. Repair the assignment in Settings → Libraries.`);
      if (native(l) && reads.some(m => m.kind === l.kind)) warn('Monitoring', `${l.name} uses Native alongside a manager. Keep one search schedule per title.`);
      if (native(l) && !folders(l).length) warn('Folders', `${l.name} has no reported destination. Set a folder in Libraries before importing.`);
      if (native(l) || remote) add(remote ? 'manager:' + remote : 'local:' + l.id, l.name + ' (' + l.id + ')', folders(l));
      return html`<li><div><strong>${l.name}</strong> <small>${l.id}${l.sidebarHidden ? ' · Hidden' : ''}</small>
          <p>${owner(l)}${native(l) ? ' · ' + (l.profile || 'No selected profile') : ''}</p></div>
        <div>${folders(l).length ? folders(l).map(p => html`<code>${p}</code>`) : 'Folders unknown'}</div></li>`;
    });
    const sources = reads.map(r => {
      const ids = identities.find(row => row.manager === r.manager && row.library === r.library);
      const queue = claims.find(c => c.manager === r.manager);
      const current = r.ok && r.lastTitlesAt && !r.failedShows && !r.pending;
      if (!current) warn('Sync', `${r.manager} needs a completed title read. Check the sync in Services and reopen the preview.`);
      if (ids?.shared) warn('Shared titles', `${r.manager} shares titles with another manager. Check cuts, quality and monitoring in both.`);
      add('manager:' + r.manager, r.manager, r.roots || []);
      return html`<li><div><strong>${name(r.manager)}</strong> <small>${r.manager} · ${r.library}</small>
          <p>${r.lastTitlesAt ? 'Last title read · ' + fmt.datetime(r.lastTitlesAt) : 'No complete read'}${current ? '' : ' · Unverified'}</p>
          <p>${ids ? `${ids.onServer} also in Plex · ${ids.exclusive} only here · ${ids.shared} shared with other managers`
            : current && !r.titles ? 'No titles' : 'Identity counts unavailable'}</p>
          <p>${count(queue?.claims || 0, 'recorded download claim')}</p></div>
        <div><p>${r.profiles?.length ? r.profiles.map(p => p + ' → ' + (Object.hasOwn(r.mappings || {}, p) ? r.mappings[p] || 'Unmapped' : 'Unverified')).join(' · ') : 'No manager profile observed'}</p>
          <p>${r.lastTitlesAt ? `${r.unmapped} unmapped · ${r.unmatched} without a TMDB ID` : 'Mapping unknown'}</p>
          ${(r.roots || []).map(p => html`<code>${p}</code>`)}</div></li>`;
    });
    if (work.length) warn('Native work', 'Resolve open downloads and imports before changing destinations or sending another grab.');
    for (const claim of claims) {
      if (claim.overlapping) warn('Queue', `${claim.manager} has ${count(claim.overlapping, 'overlapping download claim')}. Check IDs and client categories. Use one importer.`);
      if (!reads.some(r => r.manager === claim.manager)) warn('Queue', `${claim.manager} has recorded claims without a configured manager. Verify its queue in the original app.`);
    }
    return html`<section>
      <h3>Before switching</h3>
      ${risks.size ? html`<dl class="pi-warnings">${[...risks].map(([topic, messages]) => html`<div><dt>${topic}</dt><dd>${[...messages].map(text => html`<div>${text}</div>`)}</dd></div>`)}</dl>` : ''}
      <p>Verify mounts, queues and schedules in each app. Different paths may share storage and saved claims can be stale.</p>
      <h3>Libraries · ${relevant.length}</h3>
      ${rows.length ? html`<ul class="pi-rows">${rows}</ul>` : 'No movie or show libraries found.'}
      <p>Other media types keep their existing catalogs. Edit an individual assignment in Settings → Libraries.</p>
      <h3>Catalog identity and profiles</h3>
      ${sources.length ? html`<ul class="pi-rows">${sources}</ul>` : 'No connected title sources.'}
      <p>Counts use the same catalog ID. A shared title may also be in Plex. Sync after renaming a manager profile and check the matching local rule in Rules.</p>
      <h3>Pending Native work</h3>
      ${work.length ? work.map(w => html`<p>${libraries.find(l => l.id === w.library)?.name || w.library} · ${count(w.imports, 'open import')} · ${count(w.activeDownloads, 'active download')} · ${count(w.unsettledGrabs, 'unsettled grab')}</p>`) : 'No open imports, active downloads or unsettled grabs recorded.'}
      <h3>Schedules in Singularr</h3>
      ${schedules.length ? html`<ul class="pi-rows">${schedules.map(s => html`<li><span>${s.integration ? name(s.integration) + ' · ' : ''}${s.key}</span>
        <span>${s.enabled ? 'Enabled' : 'Disabled'}${s.pending ? ' · Work pending' : ''}</span></li>`)}</ul>` : 'No manager reads, release collection or import schedules recorded.'}
      <p>Manager sync reads activity. Check automatic searches, import and naming in Radarr or Sonarr. A path change cannot stop an external job or undo work already sent.</p>
    </section>`;
  }

  function review(to, placed) {
    const connected = to === 'connected';
    return new Promise(done => {
      let confirmed = false;
      const dialog = MQ.dialog({
        title: to ? (connected ? 'Switch to the Connected stack?' : 'Switch to Singularr Native?') : 'Management impact',
        wide: true,
        body: html`<div class="pi-body">
          ${to ? html`<p><strong>${connected ? 'Radarr and Sonarr decide what to grab and import.' :
            placed ? 'Native search scores releases. Authorized placement can copy completed downloads.' : 'Native search scores releases. File placement is unavailable.'}</strong></p>` : ''}
          <p>Changing the workspace default keeps library settings and permissions. It leaves files and services in place.</p>
          <p>Keep Connected as long as you like. To leave a manager, review its queue and back up first. Removing its configuration and restarting can remove its copies and manager-only titles from the catalog. Plex-linked titles retain their identity.</p>
          <div data-inventory role="status"></div></div>`,
        foot: html`<button type="button" class="mq-btn" data-close>${to ? 'Cancel' : 'Close'}</button>
          ${to ? html`<button type="button" class="mq-btn mq-btn--primary" disabled data-switch-path>Switch path</button>` : ''}`,
        onClose: () => done(confirmed),
      });
      const root = dialog.el;
      const slot = $('[data-inventory]', root);
      const go = $('[data-switch-path]', root);
      go?.addEventListener('click', () => {
        if (go.disabled) return;
        confirmed = true;
        dialog.close();
      });
      async function load() {
        slot.textContent = 'Reading libraries and saved work…';
        if (go) go.disabled = true;
        try {
          const [libs, reads, result] = await Promise.all(['/libraries', '/setup/managers', '/setup/impact']
            .map(path => MQ.fetchJson(path, { tries: 1, timeout: 8000 })));
          if (!root.isConnected) return;
          if (![libs?.libraries, reads, result?.work, result?.identities, result?.schedules, result?.claims].every(Array.isArray)) throw Error();
          slot.innerHTML = String(inventory(libs.libraries, reads, result));
        } catch {
          if (!root.isConnected) return;
          slot.innerHTML = String(html`<p>Inventory unavailable. Pending work and overlaps are unknown. Check Libraries and Downloads before switching.</p>
            <button type="button" class="mq-btn mq-btn--sm" data-review-again>Retry</button>`);
          $('[data-review-again]', slot).onclick = load;
        }
        if (go) go.disabled = false;
      }
      load();
    });
  }
  function mount(root) {
    $('[data-impact]', root)?.addEventListener('click', () => review());
  }
  MQ.pathImpact = { enabled, link, mount, review };
})();
