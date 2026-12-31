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
  const owner = l => native(l) ? 'Singularr' : manager(l) ? (name(l.manager) === l.manager ? l.manager : name(l.manager) + ' · ' + l.manager) : l.management === 'catalog' ? 'Catalog only' : 'Unassigned';

  function inventory(libraries, reads, result) {
    const { work, schedules, identities, claims } = result;
    const risks = new Map();
    const warn = (topic, message) => {
      if (!risks.has(topic)) risks.set(topic, new Set());
      risks.get(topic).add(message);
    };
    const count = (n, unit) => (n ?? 'Unknown') + ' ' + unit + (n === 1 ? '' : 's');
    const relevant = libraries.filter(kind);
    if (!reads.length) warn('Manager', 'No configured manager found. Check Services before relying on manager search or import.');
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
      if (native(l) && reads.some(m => m.kind === l.kind)) warn('Monitoring', `${l.name} uses Singularr alongside a manager. Keep one search schedule per title.`);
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
          <p>${ids ? `${ids.onServer} also in Plex across all sections · ${ids.exclusive} only here · ${ids.shared} shared with other managers`
            : current && !r.titles ? 'No titles' : 'Identity counts unavailable'}</p>
          <p>${count(queue?.claims || 0, 'recorded download claim')}</p></div>
        <div><p>${r.profiles?.length ? r.profiles.map(p => p + ' → ' + (Object.hasOwn(r.mappings || {}, p) ? r.mappings[p] || 'Unmapped' : 'Unverified')).join(' · ') : 'No manager profile observed'}</p>
          <p>${r.lastTitlesAt ? `${r.unmapped} unmapped · ${r.unmatched} without a TMDB ID` : 'Mapping unknown'}</p>
          ${(r.roots || []).map(p => html`<code>${p}</code>`)}</div></li>`;
    });
    if (work.length) warn('Singularr work', 'Resolve open downloads and imports before changing destinations or sending another grab.');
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
      <h3>Pending Singularr work</h3>
      ${work.length ? work.map(w => html`<p>${libraries.find(l => l.id === w.library)?.name || w.library} · ${count(w.imports, 'open import')} · ${count(w.activeDownloads, 'active download')} · ${count(w.unsettledGrabs, 'unsettled grab')}</p>`) : 'No open imports, active downloads or unsettled grabs recorded.'}
      <h3>Schedules in Singularr</h3>
      ${schedules.length ? html`<ul class="pi-rows">${schedules.map(s => html`<li><span>${s.integration ? name(s.integration) + ' · ' : ''}${s.key}</span>
        <span>${s.enabled ? 'Enabled' : 'Disabled'}${s.pending ? ' · Work pending' : ''}</span></li>`)}</ul>` : 'No manager reads, release collection or import schedules recorded.'}
      <p>Manager sync reads activity. Check automatic searches, import and naming in Radarr or Sonarr. A path change cannot stop an external job or undo work already sent.</p>
    </section>`;
  }

  const groups = {
    shared: 'In both', managerOnly: 'Manager only', plexOnly: 'Plex only',
    duplicate: 'Duplicates', unverified: 'Unverified',
  };
  const savedKey = 'mq.impact.comparison';
  const when = date => date ? fmt.datetime(date) : 'No observation';
  const field = (label, text) => html`<div><dt>${label}</dt><dd>${text}</dd></div>`;
  const exact = (s, e) => s == null ? 'Whole title' : `${s ? 'Season ' + s : 'Specials'}${e ? ' · Episode ' + e : ''}`;
  const choice = value => value == null ? 'Unknown' : value ? 'Monitored' : 'Off';
  const points = value => value == null ? 'Unknown' : `${value > 0 ? '+' : ''}${value} points`;
  const reasons = r => r ? [r.label, r.detail].filter(Boolean).join(' · ') : '';
  const formats = list => list.map(f => f.name + ' → ' + (f.bindings.join(', ') || 'Unmapped')).join(' · ') || 'No formats reported';
  const parts = list => html`<ul>${list.map(p => html`<li>${p.label} · ${p.counted === false ? 'Uncounted' : points(p.points)} ${p.why}</li>`)}</ul>`;

  function scoreView(score, nativeProfile) {
    const n = score.native;
    return html`<div class="pi-score">
      <h3>Current file · ${n.files[0]?.name}</h3>
      <p>${nativeProfile ? 'Destination profile' : 'Mapped profile simulation only'} · <a data-compare-rules class="mq-link" href="${MQ.to('rules', null, { tab: 'profiles', profile: n.profile })}">${n.profile}</a></p>
      <dl class="pi-facts">
        ${field('Manager', html`<b>${points(score.managerScore)}</b> · ${formats(score.managerFormats)}`)}
        ${field('Singularr', html`<b>${points(n.files[0]?.score)}</b> · ${n.files[0]?.quality || 'Unknown quality'}${parts(score.heldPoints)}`)}
        ${field('Upgrade rules', `Minimum ${n.minimumScore} · Gain ${n.minimumGain} · Cutoff ${n.cutoffScore} · ${n.cutoffQuality || 'No quality cutoff'}`)}
      </dl>
      <p>Manager results include totals. Per-format points and exact upgrade thresholds need review in the original profile.</p>
      ${n.offers.length ? html`<h3>Search sample · ${score.searchAgeSeconds}s ago</h3>
        <p>${nativeProfile ? 'Singularr' : 'Mapped profile'} would ${n.decision.action === 'take' ? 'take ' + (n.offers[n.decision.offer]?.name || 'a release') : 'hold'} · ${reasons(n.decision.reason)}</p>
        <small>Up to 20 results from the last matching search. Equal source priority, no seeder floor. The decision applies only to this sample and file.</small>
        ${n.offers.map((o, i) => {
          const m = score.managerOffers[i];
          return html`<article><strong>${o.name}</strong><dl class="pi-facts">
            ${field('Manager', html`<b>${points(m.score)}</b> · ${m.temporary ? 'Deferred' : m.approved ? 'Approved' : 'Rejected'}
              <div>${m.reasons.join(' · ')}</div><small>${formats(m.formats)}</small>`)}
            ${field('Singularr', html`<b>${points(o.score)}</b> · ${o.accepted ? 'Eligible' : 'Rejected'}
              <div>${[...o.reasons, o.outcome].map(reasons).filter(Boolean).join(' · ')}</div>${parts(o.parts)}`)}
          </dl></article>`;
        })}` : html`<p>No usable search sample. Run Interactive search for this file in the manager, then compare again within 30 minutes.</p>`}
    </div>`;
  }

  function evidence(report, row, loss, focused) {
    const files = report.files.filter(f => f.titleId === row.id);
    const scopes = report.scopes.filter(s => s.titleId === row.id);
    const more = report.filesTruncated || report.scopesTruncated;
    return html`<article class="pi-evidence">
      <strong>${row.title || 'Unknown title'} ${row.year || ''}</strong> · ${groups[row.group]}
      <small>${row.tmdbId ? 'TMDB ' + row.tmdbId : 'Missing TMDB ID'} ${row.tvdbId ? ' · TVDB ' + row.tvdbId : ''}</small>
      ${row.id < 0 ? html`<p>Observed in Plex without a catalog link. Verify this identity before planning a move.</p>` : ''}
      ${loss && row.id > 0 ? html`<p class="pi-loss">${row.retained ? 'The catalog retains this title.' : 'At risk of leaving the catalog.'}
        ${row.managerIds.length && report.pruneOnRemoval ? 'Manager file records and monitoring would be lost.' : ''}</p>` : ''}
      <dl class="pi-facts">
        ${field('Manager', row.managerIds.length ? `${row.managerIds.map(id => '#' + id).join(', ')} · ${when(row.managerAt)}` : 'No record')}
        ${field('Selected Plex', [when(row.serverAt), ...row.editions].join(' · '))}
        ${field('Profile', row.binding ? html`${row.profile} → <a data-compare-rules class="mq-link" href="${MQ.to('rules', null, { tab: 'profiles', profile: row.binding })}">${row.binding} in Rules</a>` :
          `${row.profile || 'No profile'} · No unique binding`)}
      </dl>
      <details><summary>Monitoring and files</summary>
        <small>Explicit choices only. Missing manager overrides are unknown. Whole-show monitoring covers regular seasons. Check specials separately.</small>
        <table><thead><tr><th>Scope</th><th>Manager</th><th>Singularr</th></tr></thead><tbody>
        ${scopes.map(s => html`<tr><td>${exact(s.season, s.episode)}</td><td>${choice(s.manager)}</td>
          <td>${s.native == null ? 'No explicit choice' : choice(s.native) + ' · ' + when(s.setAt)}</td></tr>`)}</tbody></table>
        ${files.length ? files.map(f => {
          const show = f.seasonNumber != null;
          const compare = f.engine === report.manager && (report.nativeProfile || row.binding) && row.tmdbId && row.group !== 'duplicate' && (!show || f.episodeNumbers.length === 1);
          return html`<div class="pi-file"><div>${f.engine} · ${show ? f.episodeNumbers.map(e => exact(f.seasonNumber, e)).join(', ') : f.editionMarked ? f.editionLabel : 'Unmarked cut'}
            · ${points(f.arrScore)} <small>${when(f.updatedAt)} · ${f.arrCustomFormats.join(', ')}</small></div>
            ${compare ? html`<button type="button" class="mq-btn mq-btn--sm" data-compare-file="${f.id}">Compare scores</button>` : ''}</div>`;
        }) : html`<p>No files in this sample.</p>`}
        ${more ? html`<p>Limited to 500 files and 1,000 scopes per page. Open a single title for a narrower sample.</p>` : ''}
      </details>
      ${focused || row.id < 0 ? '' : html`<button type="button" class="mq-btn mq-btn--sm" data-compare-title="${row.id}">Focus title</button>`}
    </article>`;
  }

  function risks(r) {
    return html`<details><summary>Paths, rules and exceptions</summary>
      <dl class="pi-facts">${field('Manager roots', r.roots.join(' · ') || 'Unknown')}
        ${field('Singularr folders', r.destinations.join(' · ') || 'No destinations')}
        ${field('Singularr category', r.category || 'No category')}
        ${r.mapping.map(m => field(m.subject, html`<b>${m.state === 'samePaths' ? 'Same path text' : m.state}</b> · ${m.reason}`))}
      </dl></details>
      <details><summary>Queue and schedules · ${r.queue.length}${r.queueTruncated ? '+' : ''} ${r.queue.length === 1 ? 'entry' : 'entries'} · ${r.schedules.length} ${r.schedules.length === 1 ? 'schedule' : 'schedules'}</summary>
        <p>Check both the manager queue and download client before changing ownership. Category matches alone cannot identify an owner.</p>
        ${r.queue.map(d => html`<p><b>${d.title || 'Unresolved title'}</b> · ${[d.client || 'No client match', d.category, d.status,
          d.native && 'Singularr grab', d.competing && 'Competing owner', d.unresolved && 'Check claim', when(d.observedAt)].filter(Boolean).join(' · ')}</p>`)}
        ${r.schedules.map(s => html`<p>${s.key} · ${s.enabled ? 'Enabled' : 'Paused'} ${s.pending ? ' · Pending' : ''} ${s.nextRunAt ? ' · Next ' + when(s.nextRunAt) : ''}</p>`)}
      </details>
      <details><summary>Pause and recovery checklist</summary><ol>${r.recovery.map(text => html`<li>${text}</li>`)}</ol></details>`;
  }

  function compare(slot, reads, restored) {
    if (restored && reads.filter(r => r.manager === restored.manager && r.library === restored.library).length !== 1) {
      slot.textContent = 'The selected manager library is unavailable. Check the connection and sync it before comparing again.';
      return;
    }
    if (!reads.length) return;
    let selection = {}, loss = false, generation = 0;
    function display(r) {
      const counts = new Map(r.counts.map(c => [c.group, c.count]));
      const total = selection.group ? counts.get(selection.group) || 0 : r.counts.reduce((n, c) => n + c.count, 0);
      const last = Math.max(1, Math.ceil(total / r.pageSize));
      const ready = r.managerCurrent && r.section?.discovery?.state === 'ready';
      const section = r.sections.find(s => s.library === selection.section);
      const main = $('[data-compare-body]', slot);
      main.innerHTML = String(html`
        <label>Media server section
          <select class="mq-input" data-compare-section>
            <option value="">Choose a section</option>
            ${r.sections.map(s => html`<option value="${s.library}">${s.name} · ${s.library}</option>`)}
          </select>
        </label>
        <p>Manager read · ${when(r.titlesAt)} ${section ? ' · Plex listing · ' + when(section.observedAt) : ''}</p>
        ${!ready ? html`<p class="pi-loss">${!section ? 'Select a media server section for verified comparisons.' :
          'Missing, stale or incomplete evidence. Refresh both sources before planning a move.'}</p>` : ''}
        ${section && !r.listingComplete ? html`<p class="pi-loss">Incomplete Plex coverage. Counts are observations only. A missing link cannot prove absence. Refresh the listing and check unidentified items.</p>` : ''}
        ${r.nativeProfile ? html`<p>Destination profile · <a data-compare-rules class="mq-link" href="${MQ.to('rules', null, { tab: 'profiles', profile: r.nativeProfile })}">${r.nativeProfile}</a></p>` : ''}
        ${section?.manager && section.manager !== r.manager ? html`<p class="pi-loss">Section assigned to ${section.manager}. Review ownership.</p>` : ''}
        ${MQ.monitoringRehearsal.assessment(r,section)}
        ${risks(r)}
        <div class="pi-counts" role="group" aria-label="Title comparison">
          ${Object.entries(groups).map(([key, label]) => html`<button type="button" data-compare-group="${key}"
            aria-pressed="${selection.group === key ? 'true' : 'false'}"><b>${counts.get(key) || 0}</b>${label}</button>`)}
        </div>
        <div class="pi-tools">
          <button class="mq-btn mq-btn--sm" type="button" data-compare-all>All titles</button>
          <label><input type="checkbox" data-loss> Simulate manager removal</label>
        </div>
        ${loss && r.pruneOnRemoval === false ? html`<p>Removing the last non-indexer leaves catalog records in place. The manager will stop refreshing them.</p>` : ''}
        ${loss ? html`<p class="pi-loss">Simulation only. This checks all other catalog sources. Files stay on disk. Old records may no longer reflect actual availability.</p>` : ''}
        ${selection.titleId ? html`<button type="button" class="mq-btn mq-btn--sm" data-compare-return>Back to results</button>` :
          html`<div class="pi-tools"><b>${total} ${total === 1 ? 'title' : 'titles'} · Page ${r.page} of ${last}</b>
          ${r.page > 1 ? html`<button class="mq-btn mq-btn--sm" type="button" data-compare-page="${r.page - 1}">Previous</button>` : ''}
          ${r.page < last ? html`<button class="mq-btn mq-btn--sm" type="button" data-compare-page="${r.page + 1}">Next</button>` : ''}</div>`}
        <div class="pi-list">${r.titles.map(t => evidence(r, t, loss, selection.titleId))}</div>
        ${r.scoring ? scoreView(r.scoring, r.nativeProfile) : selection.copyId ? html`<p>No reliable comparison. Check identity, edition and profile binding.</p>` : ''}`);
      MQ.monitoringRehearsal.exercise($('[data-exercise]',main),r.section?.kind==='show'?'show':'movie');
      const select = $('[data-compare-section]', main);
      select.value = selection.section || '';
      select.onchange = () => load(select.value ? { section: select.value } : {});
      const simulate = $('[data-loss]', main);
      simulate.checked = loss;
      simulate.onchange = () => {
        loss = simulate.checked;
        display(r);
        $('[data-loss]', main).focus();
      };
      const base = selection.section ? { section: selection.section } : {};
      const list = { ...base, ...(selection.group ? { group: selection.group } : {}), page: selection.page || 1 };
      main.onclick = event => {
        const link = event.target.closest('[data-compare-rules]');
        if (link) {
          try {
            sessionStorage.setItem(savedKey, JSON.stringify({ path: location.pathname + location.hash,
              manager: r.manager, library: r.library, selection, loss, at: Date.now() }));
          } catch { /* Navigation still works when storage is disabled. */ }
          return;
        }
        const btn = event.target.closest('button');
        if (!btn) return;
        const data = btn.dataset;
        if (data.compareGroup) load({ ...base, group: data.compareGroup });
        if ('compareAll' in data) load(base);
        if ('compareReturn' in data) load(list);
        if (data.comparePage) load({ ...list, page: Number(data.comparePage) });
        if (data.compareTitle) load({ ...list, titleId: Number(data.compareTitle) });
        if (data.compareFile) {
          const f = r.files.find(f => String(f.id) === data.compareFile);
          if (f) load({ ...list, titleId: f.titleId, copyId: f.id,
            ...(f.seasonNumber != null ? { season: f.seasonNumber, episode: f.episodeNumbers[0] } : {}) });
        }
      };
      const focus = $('.pi-score', main) || (selection.titleId && $('.pi-evidence', main)) || $('.pi-counts', main);
      focus.tabIndex = -1;
      focus.focus();
      focus.scrollIntoView({ block: 'nearest' });
    }
    slot.innerHTML = String(html`<div class="pi-tools"><label>Manager library
      <select class="mq-input" data-compare-manager>
        ${reads.map((r, i) => html`<option value="${i}">${[...new Set([name(r.manager), r.manager, r.library])].join(' · ')}</option>`)}
      </select></label>
      <button type="button" class="mq-btn mq-btn--primary" data-compare>Compare with Singularr</button></div>
      <div data-compare-body></div>`);
    const picker = $('[data-compare-manager]', slot);
    const body = $('[data-compare-body]', slot);
    picker.onchange = () => { generation++; body.replaceChildren(); loss = false; };
    $('[data-compare]', slot).onclick = () => load({});
    async function load(next) {
      const seq = ++generation;
      const source = reads[Number(picker.value)];
      const query = new URLSearchParams({ manager: source.manager, library: source.library });
      for (const key of ['section', 'group', 'page', 'titleId', 'copyId', 'season', 'episode']) {
        if (next[key] != null && !(key === 'page' && next.titleId)) query.set(key, next[key]);
      }
      body.textContent = 'Comparing saved evidence…';
      try {
        const r = await MQ.fetchJson('/setup/comparison?' + query, { tries: 1, timeout: 15000 });
        if (!body.isConnected || seq !== generation) return;
        selection = next;
        display(r);
      } catch {
        if (seq === generation) body.textContent = 'Comparison unavailable. Check the selected manager and section, then compare again.';
      }
    }
    const idx = restored && reads.findIndex(r => r.manager === restored.manager && r.library === restored.library);
    if (Number.isInteger(idx) && idx >= 0 && restored.selection) {
      picker.value = String(idx);
      loss = !!restored.loss;
      load(restored.selection);
    }
  }

  function review(to, placed, restored) {
    const connected = to === 'connected';
    return new Promise(done => {
      let confirmed = false;
      const dialog = MQ.dialog({
        title: to ? (connected ? 'Use Radarr or Sonarr by default?' : 'Use Singularr by default?') : 'Management impact',
        wide: true,
        body: html`<div class="pi-body">
          ${to ? html`<p><strong>${connected ? 'Radarr and Sonarr decide what to grab and import.' :
            placed ? 'Singularr search scores releases. Authorized placement can copy completed downloads.' : 'Singularr search scores releases. File placement is unavailable.'}</strong></p>` : ''}
          <p>Changing the workspace default keeps library settings and permissions. It leaves files and services in place.</p>
          <p>You can keep using Radarr or Sonarr. To leave a manager, review its queue and back up first. Removing its configuration and restarting can remove its copies and manager-only titles from the catalog. Plex-linked titles retain their identity.</p>
          ${to ? '' : html`<section class="pi-compare" data-compare-host></section>`}<div data-inventory role="status"></div></div>`,
        foot: html`<button type="button" class="mq-btn" data-close>${to ? 'Cancel' : 'Close'}</button>
          ${to ? html`<button type="button" class="mq-btn mq-btn--primary" disabled data-switch-path>Change default</button>` : ''}`,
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
          if (!to) compare($('[data-compare-host]', root), reads, restored);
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
    const open = $('[data-impact]', root);
    if (!open || !enabled()) return;
    open.addEventListener('click', () => review());
    try {
      const saved = JSON.parse(sessionStorage.getItem(savedKey) || 'null');
      if (saved?.path !== location.pathname + location.hash) return;
      sessionStorage.removeItem(savedKey);
      if (Date.now() - saved.at < 1800000) review(null, false, saved);
    } catch { /* The picker works without storage. */ }
  }
  MQ.pathImpact = { enabled, link, mount, review };
})();
