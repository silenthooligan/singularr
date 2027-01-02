/* Interactive manager search and comparison against a file in the catalog. */
(() => {
  'use strict';
  const { html, icon, fmt, $ } = MQ;
  const selected = matchMedia('(min-width: 901px)').matches ? MQ.param('library') : null;
  const nameOf = id => (MQ.workspace?.integrations || []).find(i => i.id === id)?.name || id;
  const number = n => n == null ? 'Unknown' : fmt.num(n);
  const words = a => (a || []).join(', ');
  function episodes(r) {
    if (r.season == null) return r.episodes?.length ? `Episode ${words(r.episodes)} (season unconfirmed)` : '';
    if (r.fullSeason) return `Season ${r.season} pack`;
    return words(r.episodes?.map(n => fmt.ep(r.season, n)));
  }
  const chips = r => (r.singularr.chips || []).map(c => html`<span class="mq-badge" data-tone="${r.singularr.accepted ? 'ok' : 'mute'}">${c.label}</span>`);
  const query = scope => {
    const p = new URLSearchParams();
    for (const key of ['season', 'episode', 'copyId']) if (scope[key] != null) p.set(key, scope[key]);
    return p.size ? `?${p}` : '';
  };
  const peers = r => r.protocol === 'usenet' ? `${number(r.grabs)} grabs` : r.protocol === 'torrent' ? `${number(r.seeders)} seeds / ${number(r.leechers)} peers` : '';
  const delta = (r, held) => held && !r.held && r.singularr.score != null && held.singularr.score != null ? r.singularr.score - held.singularr.score : null;
  const signed = n => n == null ? '' : n > 0 ? `+${fmt.num(n)}` : fmt.num(n);
  const stateMark = (text, tone) => html`<span class="mq-badge" role="status" data-tone="${tone}">${text}</span>`;
  const copy = r => html`<button type="button" class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-copy-name="${r.name}" aria-label="Copy ${r.held ? 'file' : 'release'} name">${icon('copy','mq-icon--sm')}</button>`;

  function columns(list, baseline) {
    const manager = list.manager.name;
    const canGrab = list.manager.canGrab && MQ.permits('acquire', list.manager.id, 'grab');
    return [
      { key: 'name', label: 'Release', always: true, td: 'c-wrap', m: 'main', render: r => html`<div class="mq-release-name"><span>${r.held ? html`<strong class="mq-release-current">Current file</strong>` : ''}${r.held ? html`<code>${r.name}</code>` : html`<button type="button" class="mq-release-detail" data-release-detail="${r.id}"><code>${r.name}</code></button>`}<small>${[r.singularr.group, r.singularr.edition, episodes(r)].filter(Boolean).join(' · ')}</small><small class="mq-release-mobile">${[r.quality || r.singularr.quality, fmt.size(r.size), r.held ? words(r.manager.formats) : r.indexer, !r.held && signed(delta(r, baseline())) && `Difference ${signed(delta(r, baseline()))}`].filter(Boolean).join(' · ')}</small></span>${copy(r)}</div>` },
      { key: 'quality', label: 'Quality', value: r => r.quality || r.singularr.quality || '', render: r => fmt.quality(r.quality || r.singularr.quality) },
      { key: 'size', label: 'Size', type: 'size' },
      { key: 'score', label: 'Singularr score', type: 'num', m: 'sub', value: r => r.singularr.score, render: r => number(r.singularr.score) },
      { key: 'delta', label: 'Difference', type: 'num', value: r => delta(r, baseline()), render: r => signed(delta(r, baseline())) },
      { key: 'indexer', label: 'Indexer', value: r => r.indexer || '' },
      { key: 'age', label: 'Age', type: 'num', value: r => r.age ?? null, render: r => r.held ? '' : r.age == null ? 'Unknown' : `${fmt.num(r.age)} d` },
      { key: 'availability', label: 'Seeds / grabs', type: 'num', value: r => (r.protocol === 'torrent' ? r.seeders : r.grabs) ?? null, render: peers },
      { key: 'leechers', label: 'Peers', optional: true, type: 'num', value: r => r.leechers ?? null },
      { key: 'formats', label: 'Custom formats', td: 'c-wrap', value: r => words(r.manager.formats), render: r => words(r.manager.formats) || 'None' },
      { key: 'managerScore', label: `${manager} score`, type: 'num', value: r => r.manager.score ?? null, render: r => number(r.manager.score) },
      { key: 'verdict', label: 'Verdict', value: r => r.singularr.chips?.[0]?.label || '', render: r => r.held ? '' : html`<div class="mq-release-chips">${chips(r)}${desktop() && enough(r, list.profile) && r.singularr.accepted !== r.manager.accepted ? html`<button type="button" class="mq-link" data-compare-decisions="${r.id}" aria-label="Compare decisions for ${r.name}">Why they differ</button>` : ''}</div>` },
      { key: 'rejections', label: `${manager} decision`, td: 'c-wrap', value: r => r.held ? '' : words(r.manager.rejections) || (r.manager.accepted ? 'Accepted' : 'Refused') },
      { key: 'languages', label: 'Languages', value: r => words(r.languages) },
      { key: 'protocol', label: 'Protocol', value: r => r.protocol || '' },
      { key: 'grab', label: '', sort: false, always: true, td: 'c-actions', m: 'side', live: true,
        render: r => r.held ? '' : r.outcome ? stateMark(r.outcome.label, r.outcome.tone) : canGrab
          ? html`<button type="button" class="mq-btn mq-btn--sm" data-grab="${r.id}">${icon('download', 'mq-icon--sm')}Grab</button>`
          : html`<span class="muted">Read-only</span>` },
    ];
  }

  const desktop = () => matchMedia('(min-width: 901px)').matches;
  const enough = (r, p) => p && Number.isInteger(p.minScore) && Number.isInteger(r.singularr.score)
    && (r.quality || r.singularr.quality) && typeof r.singularr.accepted === 'boolean' && typeof r.manager.accepted === 'boolean';
  function comparison(r, list) {
    if (!desktop() || r.held) return '';
    const p = list.profile, local = r.singularr, remote = r.manager;
    const known = enough(r, p);
    const same = local.accepted === remote.accepted;
    const verdict = !known ? 'Comparison incomplete' : same ? (local.accepted ? 'Both would accept' : 'Both would pass over this release')
      : local.accepted ? `Singularr prefers it · ${list.manager.name} refused` : `${list.manager.name} accepts it · Singularr would pass`;
    const mapping = !p ? 'No local profile applied.' : p.fallback ? 'No stored match. Used the first local profile for this manager.'
      : !p.managerProfile ? 'Manager profile unknown. Sync this manager and search again.'
      : p.mappingCurrent === false ? 'The stored mapping no longer matches. Sync titles and check the profile name in Rules.'
      : p.mappingCurrent ? 'Matched by manager and profile name.' : 'Mapping unverified.';
    return html`<section class="mq-decision" data-verdict>
      <header><strong>${verdict}</strong>${list.searched ? html`<small>At search · ${fmt.datetime(list.searched)}</small>` : ''}</header>
      <div class="mq-decision-grid">
        <div><small>Singularr · ${p?.label || 'No local profile'}</small>
          <strong>${p ? number(local.score) + ' points' : 'Unscored'}${Number.isInteger(p?.minScore) ? ' · minimum ' + number(p.minScore) : ''}</strong>
          <p>${local.reasons?.[0] || local.chips?.[0]?.label || 'No local reason available.'}</p>
          ${p?.id ? html`<a class="mq-link" href="${MQ.to('rules', null, { tab:'profiles', profile:p.id })}">Review local profile</a>` : ''}
        </div>
        <div><small>${list.manager.name} · ${list.manager.id} · ${p?.managerProfile || 'Profile unknown'}</small>
          <strong>${remote.accepted == null ? 'Unknown' : remote.accepted ? 'Accepted' : remote.temporary ? 'Temporarily refused' : 'Refused'} · ${remote.score == null ? 'Score unavailable' : number(remote.score) + ' points'}</strong>
          <p>${remote.rejections?.[0] || (remote.accepted ? 'No rejection reported.' : 'No reason reported.')}</p>
          <small>In ${list.manager.name}, open Settings → Profiles.</small>
        </div>
      </div>
      <p>${mapping} Each side uses its own scoring scale.</p>
      ${known ? html`<details><summary>Try a different local minimum</summary>
        <label>Proposed minimum <input class="mq-input" type="number" min="-2147483648" max="2147483647" step="1" data-try-min value="${p.minScore}"></label>
        <p role="status" data-trial></p>
        <small>Only this score check is previewed. Quality, cutoff and other rules still apply. Nothing is saved or sent to ${list.manager.name}.</small>
      </details>` : html`<p>Check the local profile, quality and release details before comparing decisions.</p>`}
    </section>`;
  }

  function previewMinimum(root, r, p) {
    const input = $('[data-try-min]', root);
    if (!input) return;
    const answer = n => r.singularr.score >= n ? 'passes' : 'falls short';
    const update = () => {
      const n = input.valueAsNumber;
      $('[data-trial]', root).textContent = input.validity.valid && Number.isInteger(n)
        ? `${number(r.singularr.score)} points · Current (${number(p.minScore)}) ${answer(p.minScore)} · Proposed (${number(n)}) ${answer(n)}`
        : 'Enter a whole number in range.';
    };
    input.addEventListener('input', update);
    update();
  }

  function details(r, list, held) {
    const against = r.singularr.against;
    const basis = against == null ? null : list.held.find(h => h.copyId === against);
    const d = MQ.dialog({
      title: 'Release details', wide: true,
      body: html`<div class="mq-release-name"><code>${r.name}</code>${copy(r)}</div>
        ${comparison(r, list)}
        ${MQ.kv([['Indexer', r.indexer], ['Indexer flags', r.indexerFlags == null ? 'Not reported' : (r.indexerFlags.join(', ') || 'None')], ['Protocol', r.protocol], ['Age', r.age == null ? '' : `${r.age} d`], ['Published', fmt.datetime(r.published)], ['Size', fmt.size(r.size)], ['Availability', peers(r)], ['Quality', fmt.quality(r.quality)], ['Group', r.singularr.group], ['Languages', words(r.languages)], ['Episodes', episodes(r)], ['Decision based on', basis?.file || (against == null ? 'No matching file' : 'File unavailable')], ['Table comparison', held?.file], ['Table score difference', signed(delta(r, held))]])}
        <h4>Singularr</h4><div class="mq-release-chips">${chips(r)}</div>
        ${r.singularr.reasons?.length ? html`<ul>${r.singularr.reasons.map(x => html`<li>${x}</li>`)}</ul>` : ''}
        ${r.singularr.trace?.length ? MQ.trace(r.singularr.trace, r.singularr.score) : ''}
        <h4>${list.manager.name}</h4>${MQ.kv([['Decision', r.manager.accepted ? 'Accepted' : 'Refused'], ['Score', number(r.manager.score)], ['Custom formats', words(r.manager.formats)]])}
        ${r.manager.rejections?.length ? html`<ul>${r.manager.rejections.map(x => html`<li>${x}</li>`)}</ul>` : ''}`,
      foot: html`<button type="button" class="mq-btn" data-close>Close</button>`,
    });
    $('[data-copy-name]', d.el)?.addEventListener('click', () => MQ.copy(r.name, 'Release name'));
    previewMinimum(d.el, r, list.profile);
  }

  const clientStates = { downloading:'Downloading', queued:'Queued', paused:'Paused', stalled:'Stalled', checking:'Checking', unpacking:'Unpacking', seeding:'Seeding', completed:'Completed', failed:'Failed' };
  async function followGrab(id, alive, show) {
    if (!id) return;
    const until = Date.now() + 15 * 60000;
    while (alive() && Date.now() < until) {
      let act;
      try { act = await MQ.fetchJson(`/acts/${encodeURIComponent(id)}`, { tries: 1 }); } catch { /* A later read can recover. */ }
      if (!alive()) return;
      if (act) {
        const d = act.download;
        if (act.state === 'confirmed' && d?.client && clientStates[d.status]) {
          show(`${clientStates[d.status]} in ${nameOf(d.client)}`, d.status === 'failed' ? 'bad' : 'ok');
          if (['completed','failed','seeding'].includes(d.status)) return;
        } else if (act.state === 'confirmed') {
          show('Grabbed', 'ok');
          if (!act.result?.confirmed?.verified_download) return;
        } else if (act.state === 'sent') show('Grabbed', 'ok');
        else if (act.state === 'unknown') show('Unconfirmed', 'warn');
        else if (['failed','cancelled'].includes(act.state)) {
          show(act.state === 'cancelled' ? 'Canceled' : 'Failed', 'bad');
          MQ.toast(MQ.actAnswer(act).data.detail, 'bad'); return;
        }
      }
      await new Promise(resolve => setTimeout(resolve, 5000));
    }
  }

  async function grab(t, scope, row, list, ctl, alive, again = false) {
    const show = (label, tone) => { row.outcome = { label, tone }; ctl.patch(row); };
    if (row.outcome && !again) return;
    const allowed = () => list.manager.canGrab === true && MQ.permits('acquire', list.manager.id, 'grab');
    if (!allowed()) { MQ.toast(`Grabbing is read-only on ${list.manager.name}.`, 'warn'); return; }
    if (!again && scope.episode != null && ['episode_bundle', 'other_episode', 'unconfirmed_episode'].includes(row.singularr.chips?.[0]?.code)) {
      const confirmed = await MQ.ask(`Grab this release for ${fmt.ep(scope.season, scope.episode)}?`,
        `${list.manager.name} will grab ${row.name} for ${t.title}. ${row.singularr.reasons[0]}`, 'Grab release');
      if (!confirmed || !alive()) return;
    }
    if (!allowed()) { MQ.toast('Grab access changed. Search again.', 'warn'); return; }
    show('Waiting for manager', 'info');
    const payload = { guid: row.guid, indexerId: row.indexerId, again };
    if (scope.copyId != null) payload.copyId = scope.copyId;
    let r = await MQ.send('POST', `/titles/${encodeURIComponent(t.id)}/grab`, payload);
    if (r.status === 202) {
      const act = Number.isSafeInteger(r.data?.id) && r.data.id > 0 && await MQ.follow(r.data.id, () => alive());
      if (!alive()) return;
      r = act ? MQ.actAnswer(act) : { ok:false, status:504 };

    }
    if (r.ok && !MQ.managerReceipt(r.data)) r = { ok:false, status:504 };
    if (!r.ok) {
      if (r.status === 504 || !r.status || (r.status >= 500 && !r.data?.act)) {
        show('Unconfirmed', 'warn');
        followGrab(r.data?.act, alive, show);
      } else { row.outcome = null; ctl.patch(row); }
      MQ.toast(r.data?.detail || r.data?.title || (row.outcome ? "Couldn't confirm the grab. Check " + MQ.downloadsLabel() + "." : "Couldn't grab"), row.outcome ? 'warn' : 'bad'); return;
    }
    if (r.data?.earlier) {
      show('Grabbed', 'ok');
      if (await MQ.ask('Grab this release again?', `${list.manager.name} grabbed this release ${fmt.rel(r.data.confirmed_at)}.`, 'Grab again')) return grab(t, scope, row, list, ctl, alive, true);
    } else {
      show('Grabbed', 'ok');
      MQ.toast(`Grabbed ${row.name}`, 'ok');
    }
    followGrab(r.data?.act_id, alive, show);
  }

  function open(t, scope = {}) {
    const what = scope.episode != null ? fmt.ep(scope.season, scope.episode) : scope.season != null ? `Season ${scope.season}` : t.year;
    const d = MQ.drawer({ title: 'Interactive search', label: 'Interactive search', sub: [t.title, what].filter(Boolean).join(' · '), wide: true, cls: 'mq-drawer--xl mq-release-drawer', onClose: MQ.table?.unmark });
    const body = $('.mq-drawer-body', d.el);
    const endpoint = `/titles/${encodeURIComponent(t.id)}/releases${query(scope)}`;
    let rows = [], ctl, list, current;
    const alive = () => d.el.isConnected;
    d.el.addEventListener('click', e => {
      const copyButton = e.target.closest('[data-copy-name]');
      if (copyButton) { e.stopPropagation(); MQ.copy(copyButton.dataset.copyName, copyButton.closest('[data-pinned]') ? 'File name' : 'Release name'); return; }
      const detail = e.target.closest('[data-release-detail],[data-compare-decisions]');
      if (detail) { e.stopPropagation(); details(rows[Number(detail.dataset.releaseDetail ?? detail.dataset.compareDecisions)], list, current); return; }
      const g = e.target.closest('button[data-grab]');
      if (g) { e.stopPropagation(); const row = rows[Number(g.dataset.grab)]; if (row) grab(t, scope, row, list, ctl, alive); return; }
      if (e.target.closest('[data-retry]:not([data-signin])')) load();
    }, true);
    body.addEventListener('change', e => {
      if (!e.target.matches('[data-baseline]')) return;
      current = list.held.find(h => String(h.copyId) === e.target.value);
      ctl.update(rows);
    });
    async function load() {
      body.innerHTML = String(html`<div class="mq-loading" role="status">Searching indexers</div>`);
      try { list = await MQ.fetchJson(endpoint, { timeout: 150000, tries: 1 }); }
      catch (e) {
        body.innerHTML = String(e.profileMissing ? html`<div class="mq-failed" data-no-profile>
          <h3>Local profile needed</h3><p>${e.profileMissing}</p>
          <a class="mq-link" href="${MQ.to('rules', null, {tab:'profiles'})}">Review local profiles</a>
          <button type="button" class="mq-btn" data-retry>Retry</button></div>` : MQ.failed(e, 'releases'));
        return;
      }
      if (!alive()) return;
      if (selected && !MQ.workspace?.libraries?.some(l => l.id === selected && l.kind === t.kind &&
          l.manager && l.manager === list.manager?.id && !['native','catalog'].includes(l.management))) {
        body.textContent = 'Manager changed. Reload the selected library before searching again.';
        return;
      }
      rows = list.releases.map((r, id) => ({ ...r, id }));
      current = list.held[0];
      body.innerHTML = String(html`<div class="mq-release-head"><h3>${MQ.plural(rows.length, 'release')}</h3><span class="muted">${[list.manager.name, list.profile?.label, list.searched && fmt.datetime(list.searched)].filter(Boolean).join(' · ')}</span></div>
        <p class="mq-section-note" data-release-owner>${list.manager.name} decides what it accepts. Singularr scores the releases separately.
          ${list.manager.canGrab && MQ.permits('acquire', list.manager.id, 'grab') ? `Grab sends this release to ${list.manager.name} for ${t.title}${scope.copyId != null ? ' (copy ' + scope.copyId + ')' : ''}. The manager handles download and import.` : `Grabbing is read-only for this account on ${list.manager.name}.`}</p>
        ${list.held.length > 1 ? html`<label class="mq-release-baseline">Compare with <select class="mq-select" data-baseline>${list.held.map(h => html`<option value="${h.copyId}">${h.file}</option>`)}</select></label>` : current ? '' : html`<p class="muted">No file in the library for this search.</p>`}
        <div data-release-table></div>`);
      ctl = MQ.table($('[data-release-table]', body), {
        id: 'rel', rows, mobileSort:true, columns: columns(list, () => current), pageSize: 50, sort: { key: 'score', dir: 'desc' },
        pinnedRow: () => current && ({ ...current, held:true, name:current.file, quality:current.manager.quality, singularr:{ ...current.singularr, edition:current.edition } }),
        views: [{ id:'all', label:'All' }, { id:'accepted', label:'Accepted by Singularr', filter:r => r.singularr.accepted }, { id:'manager', label:`Accepted by ${list.manager.name}`, filter:r => r.manager.accepted }],
        facets:[{ key:'indexer', label:'Indexer', value:r => r.indexer }, { key:'protocol', label:'Protocol', value:r => r.protocol }],
        searchPlaceholder:'Filter releases', search:r => [r.name,r.indexer,r.quality,r.protocol,r.singularr.group,words(r.indexerFlags),words(r.languages),words(r.manager.formats),words(r.manager.rejections)].filter(Boolean).join(' '),
        onRow: r => details(r, list, current), empty: { title:'No releases' }, api: `GET /api/v1${endpoint}`,
      });
    }
    load();
    return d;
  }

  function button(o = {}) {
    return html`<button type="button" class="mq-btn${o.sm ? ' mq-btn--sm' : ''}${o.ghost ? ' mq-btn--ghost' : ''}" ${MQ.raw(MQ.live ? 'data-releases' : 'disabled')}${MQ.raw(o.season != null ? ` data-season="${Number(o.season)}"` : '')}${MQ.raw(o.episode != null ? ` data-episode="${Number(o.episode)}"` : '')}>${icon('table')}Interactive search</button>`;
  }
  async function search(t, body = {}) {
    let r = await MQ.send('POST', `/titles/${encodeURIComponent(t.id)}/search`, body);
    if (r.status === 202) {
      MQ.toast('Waiting for manager', 'info');
      const page = document.querySelector('main.mq-page') || document.body;
      const act = Number.isSafeInteger(r.data?.id) && r.data.id > 0 && await MQ.follow(r.data.id, () => page.isConnected);
      if (!page.isConnected) return false;
      r = act ? MQ.actAnswer(act) : { ok:false, status:504 };
    }
    if (r.ok && !MQ.managerReceipt(r.data)) r = { ok:false, status:504 };
    if (!r.ok) { MQ.toast(r.data?.detail || r.data?.title || "Couldn't confirm the search. Check " + MQ.downloadsLabel() + ".", 'bad'); return false; }
    const evidence = r.data?.state === 'confirmed' && r.data.act_id ? await MQ.api(`/acts/${encodeURIComponent(r.data.act_id)}`) : null;
    const finished = evidence?.result?.confirmed?.status === 'completed';
    MQ.toast(`${finished ? 'Searched by' : 'Search accepted by'} ${nameOf(r.data?.manager)}`, 'ok');
    return true;
  }

  /* A Native grab: a release sent to the download client of its protocol. Where each protocol goes and why it
     cannot, and the grab of the title open now, come with the search's answer (`grab`). */
  const sameOffer = (open, r) => !!open && open.connector === r.connector && open.indexer === r.indexer && open.key === r.release;
  const grabWhy = (grab, r) => {
    if (!r.protocol) return 'Needs a new search';
    const route = grab?.[r.protocol];
    if (!route) return 'Not available';
    if (route.unavailable) return route.unavailable;
    if (grab.open && !sameOffer(grab.open, r)) return 'Needs the open grab to settle';
    return '';
  };
  const openLabel = state => (state === 'unknown' ? ['Unconfirmed', 'warn'] : ['Grabbed', 'ok']);
  const grabAnswer = act => {
    if (act.state === 'sent' || act.state === 'confirmed') return { ok: true, status: 200, data: { act: act.id, state: act.state, client: act.integration, clientName: nameOf(act.integration) } };
    if (act.errorClass === 'link_gone') return { ok: false, status: 409, data: { act: act.id, detail: 'Link expired. Search again.' } };
    if (act.state === 'unknown' && act.result?.already) return { ok: false, status: 409, data: { act: act.id, code: 'singularr.unconfirmed', detail: `Already in ${nameOf(act.integration)}.` } };
    return MQ.actAnswer(act);
  };
  /* A grab followed after its answer: the client's own state once it lists the download. */
  async function followNative(id, alive, show) {
    if (!id) return;
    const until = Date.now() + 15 * 60000;
    while (alive() && Date.now() < until) {
      await new Promise(resolve => setTimeout(resolve, 5000));
      if (!alive()) return;
      let act;
      try { act = await MQ.fetchJson(`/acts/${encodeURIComponent(id)}`, { tries: 1 }); } catch { /* A later read can recover. */ }
      if (!act) continue;
      const d = act.download;
      if (d?.client && clientStates[d.status]) {
        show(`${clientStates[d.status]} in ${nameOf(d.client)}`, d.status === 'failed' ? 'bad' : 'ok');
        if (['completed', 'failed', 'seeding'].includes(d.status)) return;
      } else if (act.state === 'unknown') show('Unconfirmed', 'warn');
      else if (['failed', 'cancelled'].includes(act.state)) {
        show('Failed', 'bad');
        MQ.toast(grabAnswer(act).data.detail, 'bad'); return;
      } else if (['pending', 'sending'].includes(act.state)) show('Waiting', 'info');
      else show('Grabbed', 'ok');
    }
  }
  async function nativeGrab(t, ask, row, ctl, alive, again = false) {
    const show = (label, tone) => { row.grabState = { label, tone }; ctl.patch(row); };
    if (row.grabState && !again) return;
    /* A release its search did not accept is grabbed only on purpose: a refused one by the owner alone. */
    if (!again && !row.accepted) {
      const refused = verdictWord(row) === 'Refused';
      if (!(await MQ.ask(refused ? 'Grab a refused release?' : 'Grab this release?', verdictNote(row) || row.identity, 'Grab release')) || !alive()) return;
    }
    show('Waiting', 'info');
    /* A release not accepted goes only with the owner's word, given in the dialog above. */
    let r = await MQ.send('POST', `/titles/${encodeURIComponent(t.id)}/native-grab`, { ...ask, source: row.connector, indexer: row.indexer, release: row.release, again, ...(row.accepted ? {} : { confirmed: true }) });
    if (!alive()) return;
    if (r.status === 202) {
      const act = Number.isSafeInteger(r.data?.id) && r.data.id > 0 && await MQ.follow(r.data.id, () => alive());
      if (!alive()) return;
      r = act ? grabAnswer(act) : { ok: false, status: 504, data: { act: r.data?.id, detail: "Couldn't confirm the grab. Check " + MQ.downloadsLabel() + "." } };
    }
    if (!r.ok) {
      /* No clear answer, or a release the client holds already: the grab waits for the owner. */
      const unconfirmed = r.status === 504 || r.data?.code === 'singularr.unconfirmed';
      if (unconfirmed) { show('Unconfirmed', 'warn'); followNative(r.data?.act, alive, show); }
      else { row.grabState = null; ctl.patch(row); }
      MQ.toast(r.data?.detail || r.data?.title || "Couldn't grab", unconfirmed ? 'warn' : 'bad'); return;
    }
    show('Grabbed', 'ok');
    if (r.data?.earlier) {
      if (await MQ.ask('Grab this release again?', `Sent to ${r.data.clientName} within the last day`, 'Grab again') && alive()) return nativeGrab(t, ask, row, ctl, alive, true);
      return;
    }
    MQ.toast(`Grabbed ${row.name}`, 'ok');
    followNative(r.data?.act, alive, show);
  }

  /* Native search: each offer's verdict, the score's parts, and the automatic choice. */
  const lower = s => s ? s[0].toLowerCase() + s.slice(1) : '';
  const episodeWords = r => episodes(r);
  /** The episodes a grab of a season release takes, in runs: `S01E01-E08, E10`. */
  function takesWords(r) {
    const n = r.takes || [];
    if (r.season == null || n.length < 2) return '';
    const e = x => 'E' + String(x).padStart(2, '0');
    const runs = [];
    for (const x of n) { const last = runs.at(-1); if (last && last[1] === x - 1) last[1] = x; else runs.push([x, x]); }
    return `S${String(r.season).padStart(2, '0')}` + runs.map(([a, b]) => (a === b ? e(a) : `${e(a)}-${e(b)}`)).join(', ');
  }
  const reasonText = x => x.detail ? `${x.label} · ${x.detail}` : x.label;
  // Only an ambiguous identity stops it: it is scored and every reason is about the identity.
  const unconfirmed = r => !r.accepted && r.score != null && r.reasons?.length > 0 && r.reasons.every(x => x.kind === 'identity');
  const verdictWord = r => r.accepted ? 'Accepted' : unconfirmed(r) ? 'Unconfirmed' : 'Refused';
  const verdictMark = r => html`<span class="mq-badge" data-tone="${r.accepted ? 'ok' : unconfirmed(r) ? 'warn' : 'mute'}">${verdictWord(r)}</span>`;
  const verdictNote = r => r.accepted ? r.outcome?.label : r.reasons?.[0] && `${r.reasons[0].label}${r.reasons.length > 1 ? ` +${r.reasons.length - 1}` : ''}`;
  const verdictCell = r => html`<div class="mq-native-verdict">${verdictMark(r)}${verdictNote(r) ? html`<small>${verdictNote(r)}</small>` : ''}</div>`;
  const parts = r => (r.parts || []).map(p => ({ label: p.label, points: p.points, muted: !p.counted,
    why: p.counted ? (p.unknown?.length ? `${p.evidence || p.why} · ${p.unknown.map(lower).join(', ')} unknown` : p.evidence || p.why)
      : `${p.points < 0 ? 'Not passed' : 'Not counted'} · ${(p.unknown || []).map(lower).join(', ')} unknown` }));
  const currentText = c => !c || c.state === 'none' ? 'None' : c.state === 'unread' ? 'Not read'
    : html`${c.files.map(f => html`<span class="mq-native-current"><code>${f.name}</code><small>${[fmt.quality(f.quality), f.edition, `Score ${fmt.num(f.score)}`].filter(Boolean).join(' · ')}</small></span>`)}`;

  // The server compared this exact release with the files in the selected
  // library. A filename or a score on its own cannot establish a new cut.
  function movieChange(r, data) {
    if (data.episode != null || data.season != null || !r?.accepted || r.reasons?.length
        || data.current?.state !== 'files' || !data.current.files?.length) return '';
    // An interactive source can offer an accepted release even when the
    // automatic choice holds. Discard comparisons the server found stale.
    const reason = data.decision?.reason?.code;
    if (!reason || ['profile_changed', 'profile_unavailable', 'library_changed', 'current_changed', 'current_unknown'].includes(reason)) return '';
    switch (r.outcome?.code) {
      case 'edition_not_held': return 'Add another edition';
      case 'better_quality': case 'better_score': case 'held_outside': return 'Upgrade this edition';
      default: return '';
    }
  }

  // Only explain the selected offer in the recorded search. Row order in the
  // table changes when sorted, but the original result index stays with it.
  function scoreGuide(snapshot, r, data) {
    const rules = snapshot?.historical;
    const offer = rules?.offers?.[r.id];
    if (snapshot?.version !== 1 || snapshot.unavailable || snapshot.library !== data.library ||
        snapshot.revision !== data.revision || snapshot.episode !== data.episode || snapshot.season !== data.season ||
        !data.policyHash || rules?.policyHash !== data.policyHash || !offer ||
        !['name', 'source', 'score', 'accepted', 'quality', 'edition'].every(k => offer[k] === r[k]) ||
        ![rules.minimumScore, rules.minimumGain, rules.cutoffScore, offer.floor].every(Number.isSafeInteger)) return null;

    const cutoff = rules.cutoffQuality ? `At ${fmt.quality(rules.cutoffQuality)} or better, that score also stops quality upgrades.` : 'Better quality can still win.';
    const file = rules.holding === 'files' && rules.files?.length === 1 && rules.files[0];
    // A profile can group WEBRip and WEB-DL at one rank. Only the server can
    // confirm that two different qualities shared that rank in this decision.
    const sameRank = offer.outcome?.code === 'better_score' ||
      offer.reasons?.some(x => x.kind === 'current' && x.code === 'not_better');
    const sameFile = data.episode != null || (offer.edition && file?.edition === offer.edition && offer.outcome?.code !== 'edition_not_held');
    const equal = file && Number.isSafeInteger(file.score) &&
      (sameRank || (sameFile && file.quality && file.quality === offer.quality));
    const diff = equal ? offer.score - file.score : 0;
    const gain = equal ? `File ${fmt.num(file.score)} → release ${fmt.num(offer.score)} (${diff > 0 ? '+' : ''}${fmt.num(diff)}). ` : '';
    return html`<p><strong>${data.profile} at search time</strong></p>
      ${MQ.kv([
        ['Release score', `${fmt.num(offer.score)} points · minimum ${fmt.num(rules.minimumScore)}`],
        ['Lowest possible score', offer.floor < offer.score
          ? `${fmt.num(offer.floor)} points if all uncertain penalties apply.${offer.floor < rules.minimumScore ? ' This falls below the minimum.' : ''}` : ''],
        ['Same quality rank', `${gain}An upgrade needs a gain of ${fmt.num(rules.minimumGain)} points.`],
        ['Cutoff', rules.cutoffScore === 2147483647 ? 'No score cutoff' : `A file at ${fmt.num(rules.cutoffScore)} points or more stops same-quality upgrades. ${cutoff}`],
      ])}
      <p>Only counted rules add or subtract points. A failed requirement still blocks the release. Check the verdict for the reason.</p>`;
  }

  function nativeDetails(r, data, library) {
    const movie = library.kind === 'movie';
    const ref = data.explanation;
    const explain = matchMedia('(min-width: 901px)').matches && MQ.live && MQ.caller?.kind === 'owner' &&
      Number.isSafeInteger(r.score) && data.library === library.id && ref?.version === 1 && !ref.unavailable && /^[a-f0-9]{64}$/.test(ref.id);
    const selection = movie && Number.isSafeInteger(data.revision) ? MQ.choiceName(library) + ' · Revision ' + data.revision : '';
    const d = MQ.dialog({
      title: 'Release details', wide: true,
      body: html`<div class="mq-release-name"><code>${r.name}</code>${copy(r)}</div>
        ${MQ.kv([['Source', r.source], ['Size', r.size == null ? 'Unknown' : fmt.size(r.size)], ['Seeders', r.seeders == null ? '' : fmt.num(r.seeders)],
          ['Quality', r.quality ? fmt.quality(r.quality) : 'Unknown'], ['Match', r.identity], ['Episodes', episodes(r)], ['Takes', takesWords(r)],
          ['Edition', data.episode == null ? (r.edition || 'None named') : ''], ['Edition evidence', r.editionEvidence],
          ['Library change', movieChange(r, data)], ['Current file', currentText(data.current)],
          ['Library', selection], ['Library folders', movie ? nativeFolders(data) : '']])}
        <h4>Verdict</h4><div class="mq-release-chips">${verdictMark(r)}</div>
        ${r.reasons?.length ? html`<ul class="mq-native-reasons">${r.reasons.map(x => html`<li>${reasonText(x)}</li>`)}</ul>` : r.outcome ? html`<p>${reasonText(r.outcome)}</p>` : ''}
        <h4>Score${r.score == null || !matchMedia('(min-width: 901px)').matches ? '' : ` · ${fmt.num(r.score)} points`}</h4>
        ${explain ? html`<section class="mq-score-guide">
          <button type="button" class="mq-btn mq-btn--sm" data-explain aria-expanded="false">Explain this score</button>
          <div role="status" data-explanation></div></section>` : ''}
        ${r.score == null ? html`<p class="muted">Not scored</p>` : MQ.trace(parts(r), r.score) || html`<p class="muted">No rule matched</p>`}`,
      foot: html`<button type="button" class="mq-btn" data-close>Close</button>`,
    });
    $('[data-copy-name]', d.el)?.addEventListener('click', () => MQ.copy(r.name, 'Release name'));
    $('[data-explain]', d.el)?.addEventListener('click', async e => {
      const btn = e.currentTarget;
      if (btn.getAttribute('aria-disabled') === 'true') return;
      const out = $('[data-explanation]', d.el);
      if (out.dataset.loaded) {
        out.hidden = !out.hidden;
      } else {
        btn.setAttribute('aria-disabled', 'true');
        out.textContent = 'Reading saved rules…';
        const result = await MQ.send('POST', `/acquire/decisions/${ref.id}/replay`, {}, AbortSignal.timeout(20000), {cache:'no-store'});
        if (!d.el.isConnected) return;
        btn.removeAttribute('aria-disabled');
        const guide = result.ok && scoreGuide(result.data, r, data);
        if (!guide) {
          const kept = result.data?.historical?.offers?.length;
          out.textContent = kept && r.id >= kept
            ? `Only the best ${fmt.num(kept)} releases of a search keep their explanation.`
            : 'Saved rules unavailable. Try again or run a new search.';
          return;
        }
        out.innerHTML = String(guide);
        out.dataset.loaded = '1';
      }
      btn.textContent = out.hidden ? 'Explain this score' : 'Hide explanation';
      btn.setAttribute('aria-expanded', String(!out.hidden));
    });
  }

  function nativeFolders(data) {
    const paths = data.destinations;
    if (!Array.isArray(paths)) return '';
    return html`<span class="mq-native-current" data-native-folders>${paths.length
      ? paths.map(path => html`<span class="mq-native-current"><code>${path}</code></span>`)
      : 'No library folder configured'}</span>`;
  }

  function nativeDecision(data, offers) {
    const choice = data.decision;
    if (!choice) return '';
    const named = choice.offer != null ? offers[choice.offer] : null;
    const take = choice.action === 'take' && named;
    return html`<div class="mq-native-decision" data-action="${choice.action}">${MQ.kv([
      ['Automatic choice', take ? html`<code>${named.name}</code>` : 'None'],
      ['Reason', choice.reason.detail && !take ? reasonText(choice.reason) : choice.reason.label],
      ['Release', !take && named ? html`<code>${named.name}</code>` : ''],
      ['Library change', take ? movieChange(named, data) : ''],
      ['Current file', currentText(data.current)],
      ['Library folders', nativeFolders(data)]])}</div>`;
  }

  /* The libraries of Singularr's own a title can be searched for: the one chosen in the address, else the library
     that decides for the title (`ownLibrary`), else each one of its kind. */
  function nativeLibraries(t) {
    const one = selected || t.library?.ownLibrary || null;
    return MQ.live ? (MQ.workspace?.libraries || []).filter(l => l.kind === t.kind &&
      (!one || one === l.id) && Number.isSafeInteger(l.nativeSearchRevision)) : [];
  }

  function openNative(t, scope = {}) {
    const libraries = nativeLibraries(t);
    const show = t.kind === 'show';
    const seasons = t.seasons || [];
    const drawer = MQ.drawer({ title: 'Search with Singularr', sub: t.title, wide: true, cls: 'mq-drawer--xl mq-release-drawer' });
    const body = $('.mq-drawer-body', drawer.el);
    body.innerHTML = String(html`<form class="mq-native-search">
      <div class="mq-native-field"><label for="native-source">Search with</label><select name="source" id="native-source" class="mq-select"><option value="collected">Collected releases</option><option value="direct">Direct indexers · live</option>${MQ.indexerManagers().map(type => html`<option value="${type}">${MQ.INDEXER_MANAGERS[type]} · live</option>`)}</select></div>
      <div class="mq-native-field"><label for="native-search-library">Library</label><select id="native-search-library" name="library" class="mq-select">${libraries.length > 1 ? html`<option value="">Choose a library</option>` : ''}${libraries.map(l => html`<option value="${l.id}">${MQ.choiceName(l)}</option>`)}</select></div>
      ${show ? html`<div class="mq-native-field"><label for="native-search-season">Season</label><select id="native-search-season" class="mq-select" name="season">${seasons.map(s => html`<option value="${s.number}">${s.name || (s.number ? 'Season ' + s.number : 'Specials')}</option>`)}</select></div>
      <div class="mq-native-field"><label for="native-search-episode">Episode</label><select id="native-search-episode" name="episode" class="mq-select"></select></div>` : html`<div class="mq-native-field"><label for="native-search-edition">Edition (optional)</label><input id="native-search-edition" class="mq-input" name="edition" maxlength="160" placeholder="Any edition"></div>`}
      <button class="mq-btn mq-btn--primary" type="submit">${icon('search')}Show collected releases</button>
      </form><div data-native-results aria-live="polite"></div>`);
    const form = $('form', body), out = $('[data-native-results]', body);
    const submit = $('button[type=submit]', form);
    const selectedLibrary = new URLSearchParams(location.search).get('library');
    if (libraries.some(l => l.id === selectedLibrary)) form.elements.library.value = selectedLibrary;
    const ready = () => !!form.elements.library.value && (!show || !!form.elements.episode.value);
    /** The season's releases, not one episode's. */
    const wholeSeason = () => show && form.elements.episode.value === 'season';
    submit.disabled = !ready();
    let version = 0, seasonVersion = 0;
    let timer, shown = null;
    function readCollected() {
      clearTimeout(timer);
      if (form.elements.source.value==='collected' && ready()) timer=setTimeout(()=>{
        if(drawer.el.isConnected && form.elements.source.value==='collected' && ready()) form.requestSubmit();
      },180);
    }
    async function episodes(selected) {
      ++version;
      const token = ++seasonVersion;
      const number = Number(form.elements.season.value);
      const season = seasons.find(s => s.number === number);
      const control = form.elements.episode;
      control.replaceChildren(); submit.disabled = true;
      if (!season) { out.textContent = 'No seasons are listed for this show.'; return; }
      out.textContent = 'Loading episodes…';
      let rows = season.episodes;
      if (!rows?.length) {
        try { rows = (await MQ.season(t.id, number))?.episodes; } catch { rows = null; }
      }
      if (!drawer.el.isConnected || token !== seasonVersion) return;
      if (rows?.some(e => e.number > 0 && !e.placeholder)) control.add(new Option('Whole season', 'season'));
      for (const e of rows || []) if (e.number > 0 && !e.placeholder) {
        control.add(new Option(`${fmt.ep(number, e.number)}${e.title ? ' · ' + e.title : ''}`, e.number));
      }
      if (selected != null) control.value = selected;
      else if (control.options.length > 1) control.selectedIndex = 1;
      submit.disabled = !ready();
      out.textContent = !control.value ? 'Episode information is unavailable for this season.' : '';
      readCollected();
    }
    if (show) {
      form.elements.season.value = scope.season ?? seasons.find(s => s.number > 0)?.number ?? seasons[0]?.number ?? '';
      episodes(scope.episode);
    }
    form.addEventListener('input', e => {
      if (e.target.name === 'season') { episodes(); return; }
      ++version;
      submit.textContent=form.elements.source.value==='collected'?'Show collected releases':'Search indexers';
      out.replaceChildren();
      submit.disabled = !ready();
      readCollected();
    });
    form.addEventListener('submit', async e => {
      e.preventDefault();
      const lib = libraries.find(l => l.id === form.elements.library.value);
      if (!lib) return;
      const params = new URLSearchParams({ library: lib.id, revision: lib.nativeSearchRevision });
      const local=form.elements.source.value==='collected';
      params.set('source',form.elements.source.value);
      if (show) { params.set('season', form.elements.season.value); if (!wholeSeason()) params.set('episode', form.elements.episode.value); }
      else if (form.elements.edition.value.trim()) params.set('edition', form.elements.edition.value.trim());
      const token = ++version;
      submit.disabled = true; out.textContent = 'Searching indexers…';
      try {
        const data = await MQ.fetchJson(`/titles/${encodeURIComponent(t.id)}/native-releases?${params}`, { timeout: 90000, tries: 1 });
        if (!drawer.el.isConnected || token !== version) return;
        const { sources } = data.results;
        const offers = data.results.offers.map((o, id) => ({ ...o, id }));
        const grab = data.grab || null;
        const ask = { library: lib.id, revision: lib.nativeSearchRevision, season: show ? Number(form.elements.season.value) : null, episode: show ? data.episode : null, edition: show ? null : form.elements.edition.value.trim() || null };
        const openElsewhere = grab?.open && !offers.some(o => sameOffer(grab.open, o)) ? grab.open : null;
        const chosen = data.decision?.action === 'take' ? data.decision.offer : null;
        shown = { data, offers, library: lib };
        const answered = sources.filter(s => s.status === 'Answered');
        // An indexer with more than one search can read says so. What it sent is all in the list.
        const more = sources.filter(s => s.more).length;
        out.innerHTML = String(html`<div class="mq-release-head"><h3>${MQ.plural(offers.length, 'release')}</h3><span>${MQ.choiceName(lib)} · ${data.profile}${Number.isSafeInteger(data.revision) ? ` · Revision ${data.revision}` : ''}</span></div>
          ${local ? html`<p>Every stored release, scored with this library’s current profile. ${offers.length?'':'Choose a live source to check upstream.'}</p>` : sources.length ? html`<details class="mq-native-sources"><summary>${answered.length} of ${MQ.plural(sources.length, 'source')} answered${more ? ` · ${more} ${more === 1 ? 'has' : 'have'} more` : ''}</summary>
          <ul>${sources.map(s => html`<li><b>${s.name}</b> · ${s.status !== 'Answered' ? s.status : `${MQ.plural(s.returned, 'release')}${s.more ? ', and more than one search can read' : ''}`}</li>`)}</ul></details>`
          : html`<p>No enabled indexers answered for this source. <a class="mq-link" href="${MQ.to('settings')}#tab=indexers">Manage indexers</a></p>`}
          ${(sources.length || offers.length) && data.decision ? nativeDecision(data, offers) : MQ.kv([['Library folders', nativeFolders(data)]])}
          ${openElsewhere ? html`<p class="mq-native-open"><span class="mq-badge" data-tone="${openLabel(openElsewhere.state)[1]}">${openLabel(openElsewhere.state)[0]}</span> <code>${openElsewhere.release}</code></p>` : ''}
          <div data-native-offers></div>`);
        const alive = () => drawer.el.isConnected && token === version;
        let ctl = null;
        if (sources.length) ctl = MQ.table($('[data-native-offers]', out), {
          id:'native-releases',rows:offers,pageSize:25,mobileSort:true,
          searchPlaceholder:'Filter releases or sources',search:r=>[r.name,r.source,r.quality,r.identity,r.edition,...(r.reasons||[]).map(x=>x.label)].filter(Boolean).join(' '),
          views:[{ id:'all', label:'All' }, { id:'accepted', label:'Accepted', filter:r => r.accepted }],
          facets:[{ key:'source', label:'Source', value:r => r.source }],
          rowAttrs:r => r.id === chosen ? ' data-choice="take"' : '',
          onRow:r => nativeDetails(r, data, lib),
          columns:[
            {key:'name',label:'Release',always:true,td:'c-wrap',m:'main',render:r=>html`<div class="mq-release-name"><span>${r.id === chosen ? html`<strong class="mq-release-current">Automatic choice</strong>` : ''}<button type="button" class="mq-release-detail" data-native-detail="${r.id}"><code>${r.name}</code></button><small>${[fmt.quality(r.quality),r.edition,takesWords(r) || episodeWords(r),r.size && fmt.size(r.size)].filter(Boolean).join(' · ')}</small></span></div>`},
            {key:'source',label:'Source',m:'sub'},
            {key:'identity',label:'Match',m:'sub'},
            {key:'score',label:'Score',type:'num',m:'sub',value:r=>r.score,render:r=>r.score == null ? html`<span class="muted">Not scored</span>` : fmt.num(r.score)},
            {key:'verdict',label:'Verdict',m:'side',value:r=>verdictWord(r),render:r=>verdictCell(r)},
            {key:'grab',label:'',sort:false,always:true,td:'c-actions',m:'sub',live:true,render:r=>{
              if (r.grabState) return stateMark(r.grabState.label, r.grabState.tone);
              if (sameOffer(grab?.open, r)) return stateMark(...openLabel(grab.open.state));
              const why = grabWhy(grab, r);
              return why ? html`<button type="button" class="mq-btn mq-btn--sm" aria-disabled="true" data-tip="${why}" aria-label="Grab ${r.name}">${icon('download','mq-icon--sm')}Grab</button>`
                : html`<button type="button" class="mq-btn mq-btn--sm" data-native-grab="${r.id}" aria-label="Grab ${r.name}">${icon('download','mq-icon--sm')}Grab</button>`;
            }},
          ],empty:{title:answered.length ? 'The responding indexers returned no releases' : 'No indexer could complete this search'},
        });
        out.onclick = e => {
          const b = e.target.closest('button[data-native-grab]');
          if (!b || !ctl) return;
          e.stopPropagation();
          const row = offers[Number(b.dataset.nativeGrab)];
          if (row) nativeGrab(t, ask, row, ctl, alive);
        };
      } catch (error) {
        if (drawer.el.isConnected && token === version) out.innerHTML = String(MQ.failed(error, 'indexer results'));
      } finally {
        if (token === version) submit.disabled = false;
      }
    });
    out.addEventListener('click', e => { if (e.target.closest('[data-retry]:not([data-signin])')) form.requestSubmit(); });
    out.addEventListener('click', e => {
      const detail = e.target.closest('[data-native-detail]');
      const row = detail && shown?.offers[Number(detail.dataset.nativeDetail)];
      if (row) nativeDetails(row, shown.data, shown.library);
    });
    readCollected();
  }

  /* Automatic search with Singularr: the same search as the list above, the decision's choice sent through the grab. */
  const SOURCES = { collected: 'Collected releases', direct: 'Direct indexers', ...MQ.INDEXER_MANAGERS };
  /** Where a Native search can read its offers: the drawer's own choices. */
  function nativeSources() {
    return [{ id: 'collected', name: SOURCES.collected, detail: 'Releases already collected' },
      { id: 'direct', name: SOURCES.direct, detail: 'Live search of each direct indexer' },
      ...MQ.indexerManagers().map(id => ({ id, name: SOURCES[id], detail: `Live search through ${SOURCES[id]}` }))];
  }
  /** Why no automatic search can send anything, in a control's words; empty when one can. */
  function autoUnavailable() {
    const clients = (MQ.workspace?.integrations || []).filter(i => i.role === 'downloads' && (i.actions || []).some(a => a.id === 'grab'));
    if (!clients.length) return 'Needs a download client';
    if (clients.some(c => c.actions.some(a => a.id === 'grab' && a.access === 'act'))) return '';
    return clients.length === 1 ? `Needs write access to ${clients[0].name}` : 'Needs write access to a download client';
  }
  const GRAB_STATES = { pending: ['Waiting', 'info'], sending: ['Waiting', 'info'], sent: ['Grabbed', 'ok'], confirmed: ['Grabbed', 'ok'],
    unknown: ['Unconfirmed', 'warn'], failed: ['Failed', 'bad'], cancelled: ['Canceled', 'bad'] };
  /* What a run of each source does while it runs. */
  const SEARCHING = { collected: 'Searching collected releases', direct: 'Searching indexers',
    ...Object.fromEntries(Object.entries(MQ.INDEXER_MANAGERS).map(([type, name]) => [type, `Searching ${name}`])) };
  /* The download a hold names, by its release, and its row in Activity: the queue narrowed to that release, on the
     chip that lists it (a done download is not among the active ones). */
  const DONE_STAGES = ['seeding', 'completed', 'failed'];
  function heldDownload(why) {
    const state = DONE_STAGES.includes(why.stage) ? why.stage : null;
    return html`<span class="mq-native-download"><code>${why.release}</code><a class="mq-link" href="${MQ.to('activity', null, { q: why.release, state })}">Open in ${MQ.downloadsLabel()}</a></span>`;
  }
  /* One result: the choice and its reason, then the grab or why nothing was sent; or why it was not searched, with the
     download that holds it. A failed one, and one held by a client that couldn't be read, offers Retry once its run
     ended: a new press, in which what the run sent is held. */
  function autoResult(one, part) {
    const again = html` <button type="button" class="mq-btn mq-btn--sm" data-retry hidden>${icon('refresh', 'mq-icon--sm')}Retry</button>`;
    if (!one.decision) {
      const held = one.held;
      const failed = !held || held.reason.startsWith("Couldn't");
      const why = held ? held.reason : "Couldn't search";
      return html`<div class="mq-native-decision" data-action="${failed ? 'failed' : 'hold'}">${MQ.kv([
        part ? [one.edition ? 'Edition' : 'Episode', part] : null,
        ['Automatic choice', 'None'],
        ['Reason', html`${!held && one.error ? html`<span data-tip="${one.error}" aria-description="${one.error}">${why}</span>` : why}${failed ? again : ''}`],
        held?.release ? ['Download', heldDownload(held)] : null])}</div>`;
    }
    const take = one.decision.action === 'take';
    const reason = one.decision.reason;
    const grab = one.grab;
    return html`<div class="mq-native-decision" data-action="${take && grab ? 'take' : 'hold'}">${MQ.kv([
      part ? [one.edition ? 'Edition' : 'Episode', part] : null,
      ['Automatic choice', take && one.release ? html`<code>${one.release.name}</code>` : 'None'],
      ['Reason', !take && reason.detail ? reasonText(reason) : reason.label],
      ['Release', !take && one.release ? html`<code>${one.release.name}</code>` : ''],
      ['Grab', grab ? html`<span data-auto-act="${grab.act}">${stateMark(...(GRAB_STATES[grab.state] || GRAB_STATES.pending))}</span>${grab.detail ? html` <small>${grab.detail}</small>` : ''}`
        : one.notSent ? html`<span class="muted">${one.notSent.reason}</span>` : ''],
      one.notSent?.release ? ['Download', heldDownload(one.notSent)] : null,
      ['Releases', fmt.num(one.candidates)]])}</div>`;
  }
  /** Search a Native movie, episode or season's wanted episodes and send what the decision takes. The press answers at
      once with its run; the drawer follows it, each result as soon as it is decided, and a grab to the client's state.
      A run the server no longer holds (a restart, or long ended) cannot be followed: the journal has every decision. */
  function autoNative(t, scope, library, source) {
    const season = scope.season != null && scope.episode == null;
    const what = scope.episode != null ? fmt.ep(scope.season, scope.episode) : season ? scope.label : scope.edition || t.year;
    const d = MQ.drawer({ title: 'Automatic search with Singularr', sub: [t.title, what].filter(Boolean).join(' · '), wide: true, cls: 'mq-release-drawer' });
    const body = $('.mq-drawer-body', d.el);
    const alive = () => d.el.isConnected;
    const searching = SEARCHING[source] || SEARCHING.collected;
    const ask = { library: library.id, revision: library.nativeSearchRevision, source };
    if (scope.season != null) ask.season = scope.season;
    if (scope.episode != null) ask.episode = scope.episode;
    if (scope.edition) ask.edition = scope.edition;
    const retry = (title, detail) => html`<div class="mq-failed">${MQ.empty(title, '', 'alert', html`<button type="button" class="mq-btn mq-btn--primary" data-retry>${icon('refresh', 'mq-icon--sm')}Retry</button>`)}${detail ? html`<details class="mq-failed-why"><summary>Details</summary><code>${detail}</code></details>` : ''}</div>`;
    /* A run that cannot be read: forgotten by the server (its decisions are in the journal), or out of reach for now. */
    const lost = gone => html`<div class="mq-failed">${MQ.empty("Couldn't follow search", '', 'alert', gone
      ? html`<a class="mq-btn" href="${MQ.to('journal', null, { q: t.title })}">${icon('journal', 'mq-icon--sm')}Open in Journal</a>`
      : html`<button type="button" class="mq-btn mq-btn--primary" data-follow>${icon('refresh', 'mq-icon--sm')}Retry</button>`)}</div>`;
    let run = null;
    let shown = 0;
    const status = content => { const at = $('[data-auto-status]', body); if (at) at.innerHTML = String(content); };
    /* The results decided since the last read, added below the others: a grab already followed keeps its state. */
    function paint() {
      const searches = run.searches || [];
      $('[data-auto-count]', body).textContent = season ? (run.episodes?.length ? MQ.plural(run.episodes.length, 'wanted episode') : 'Wanted episodes') : searches[0]?.edition ? 'Chosen editions' : 'Result';
      const list = $('[data-auto-results]', body);
      for (const x of searches.slice(shown)) {
        list.insertAdjacentHTML('beforeend', String(autoResult(x, season ? fmt.ep(x.season, x.episode) : x.edition || '')));
        if (x.grab && !['failed', 'cancelled'].includes(x.grab.state)) {
          const show = (label, tone) => { const at = body.querySelector(`[data-auto-act="${x.grab.act}"]`); if (at) at.innerHTML = String(stateMark(label, tone)); };
          followNative(x.grab.act, alive, show);
        }
      }
      shown = searches.length;
      for (const again of list.querySelectorAll('[data-retry]')) again.hidden = run.state === 'running';
      const next = season && run.episodes ? run.episodes[searches.length] : null;
      if (run.state === 'running') status(html`<div class="mq-loading" role="status">${next != null ? `Searching ${fmt.ep(scope.season, next)}` : searching}</div>`);
      else if (run.state === 'failed') status(retry("Couldn't search", run.error));
      else status(html`${season && run.episodes && !run.episodes.length ? MQ.empty('No wanted episodes', '', 'search') : ''}${searches.some(x => x.grab) ? html`<p><a class="mq-link" href="${MQ.to('activity')}">Open ${MQ.downloadsLabel()}</a></p>` : ''}`);
    }
    async function follow() {
      let misses = 0;
      while (alive() && run.state === 'running') {
        await new Promise(resolve => setTimeout(resolve, 1500));
        if (!alive()) return;
        try {
          run = await MQ.fetchJson(`/titles/${encodeURIComponent(t.id)}/native-search/${encodeURIComponent(run.run)}`, { tries: 1, cache: 'no-store' });
          misses = 0;
        } catch (e) {
          if (!alive()) return;
          if (e?.kind === 'auth') { status(MQ.failed(e, 'search')); return; }
          if (e?.status === 404 || ++misses >= 20) { status(lost(e?.status === 404)); return; }
          continue;
        }
        if (alive()) paint();
      }
    }
    async function start() {
      body.innerHTML = String(html`<div class="mq-loading" role="status">${searching}</div>`);
      const r = await MQ.send('POST', `/titles/${encodeURIComponent(t.id)}/native-search`, ask);
      if (!alive()) return;
      /* A refusal says what it needs; a failure on the way offers Retry. */
      if (!r.ok) { body.innerHTML = String(r.status >= 400 && r.status < 500 && r.data?.title ? MQ.callout(r.data.title, r.data.detail || '', 'bad') : retry("Couldn't search", r.data?.detail || r.data?.title || '')); return; }
      run = r.data;
      shown = 0;
      body.innerHTML = String(html`<div class="mq-release-head"><h3 data-auto-count></h3><span>${[MQ.choiceName(library), run.profile, SOURCES[run.source]].filter(Boolean).join(' · ')}</span></div>
        <div data-auto-results></div><div data-auto-status></div>`);
      paint();
      follow();
    }
    body.addEventListener('click', e => {
      if (e.target.closest('[data-retry]:not([data-signin])')) { e.stopPropagation(); start(); }
      else if (e.target.closest('[data-follow]')) { e.stopPropagation(); status(html`<div class="mq-loading" role="status">${searching}</div>`); follow(); }
    });
    start();
    return d;
  }

  MQ.releases = { open, button, search, nativeLibraries, openNative, nativeSources, autoUnavailable, autoNative };
})();
