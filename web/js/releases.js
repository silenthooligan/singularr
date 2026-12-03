/* Interactive manager search and comparison against a file in the catalog. */
(() => {
  'use strict';
  const { html, icon, fmt, $ } = MQ;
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
    const canGrab = list.manager.canGrab;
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
      { key: 'verdict', label: 'Verdict', value: r => r.singularr.chips?.[0]?.label || '', render: r => r.held ? '' : html`<div class="mq-release-chips">${chips(r)}</div>` },
      { key: 'rejections', label: `${manager} decision`, td: 'c-wrap', value: r => r.held ? '' : words(r.manager.rejections) || (r.manager.accepted ? 'Accepted' : 'Refused') },
      { key: 'languages', label: 'Languages', value: r => words(r.languages) },
      { key: 'protocol', label: 'Protocol', value: r => r.protocol || '' },
      { key: 'grab', label: '', sort: false, always: true, td: 'c-actions', m: 'side', live: true,
        render: r => r.held ? '' : r.outcome ? stateMark(r.outcome.label, r.outcome.tone) : canGrab
          ? html`<button type="button" class="mq-btn mq-btn--sm" data-grab="${r.id}">${icon('download', 'mq-icon--sm')}Grab</button>`
          : html`<span class="muted">Read-only</span>` },
    ];
  }

  function details(r, list, held) {
    const d = MQ.dialog({
      title: 'Release details', wide: true,
      body: html`<div class="mq-release-name"><code>${r.name}</code>${copy(r)}</div>
        ${MQ.kv([['Indexer', r.indexer], ['Indexer flags', r.indexerFlags == null ? 'Not reported' : (r.indexerFlags.join(', ') || 'None')], ['Protocol', r.protocol], ['Age', r.age == null ? '' : `${r.age} d`], ['Published', fmt.datetime(r.published)], ['Size', fmt.size(r.size)], ['Availability', peers(r)], ['Quality', fmt.quality(r.quality)], ['Group', r.singularr.group], ['Languages', words(r.languages)], ['Episodes', episodes(r)], ['Compared with', held?.file], ['Score difference', signed(delta(r, held))]])}
        <h4>Singularr</h4><div class="mq-release-chips">${chips(r)}</div>
        ${r.singularr.reasons?.length ? html`<ul>${r.singularr.reasons.map(x => html`<li>${x}</li>`)}</ul>` : ''}
        ${r.singularr.trace?.length ? MQ.trace(r.singularr.trace, r.singularr.score) : ''}
        <h4>${list.manager.name}</h4>${MQ.kv([['Decision', r.manager.accepted ? 'Accepted' : 'Refused'], ['Score', number(r.manager.score)], ['Custom formats', words(r.manager.formats)]])}
        ${r.manager.rejections?.length ? html`<ul>${r.manager.rejections.map(x => html`<li>${x}</li>`)}</ul>` : ''}`,
      foot: html`<button type="button" class="mq-btn" data-close>Close</button>`,
    });
    $('[data-copy-name]', d.el)?.addEventListener('click', () => MQ.copy(r.name, 'Release name'));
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
    if (!again && scope.episode != null && ['episode_bundle', 'other_episode', 'unconfirmed_episode'].includes(row.singularr.chips?.[0]?.code)) {
      const confirmed = await MQ.ask(`Grab this release for ${fmt.ep(scope.season, scope.episode)}?`,
        row.singularr.reasons[0], 'Grab release');
      if (!confirmed || !alive()) return;
    }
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
      MQ.toast(r.data?.detail || r.data?.title || (row.outcome ? "Couldn't confirm the grab. Check Activity." : "Couldn't grab"), row.outcome ? 'warn' : 'bad'); return;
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
      const detail = e.target.closest('[data-release-detail]');
      if (detail) { e.stopPropagation(); details(rows[Number(detail.dataset.releaseDetail)], list, current); return; }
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
      catch (e) { body.innerHTML = String(MQ.failed(e, 'releases')); return; }
      if (!alive()) return;
      rows = list.releases.map((r, id) => ({ ...r, id }));
      current = list.held[0];
      body.innerHTML = String(html`<div class="mq-release-head"><h3>${MQ.plural(rows.length, 'release')}</h3><span class="muted">${[list.manager.name, list.profile?.label, list.searched && fmt.datetime(list.searched)].filter(Boolean).join(' · ')}</span></div>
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
    if (!r.ok) { MQ.toast(r.data?.detail || r.data?.title || "Couldn't confirm the search. Check Activity.", 'bad'); return false; }
    const evidence = r.data?.state === 'confirmed' && r.data.act_id ? await MQ.api(`/acts/${encodeURIComponent(r.data.act_id)}`) : null;
    const finished = evidence?.result?.confirmed?.status === 'completed';
    MQ.toast(`${finished ? 'Searched by' : 'Search accepted by'} ${nameOf(r.data?.manager)}`, 'ok');
    return true;
  }

  function nativeLibraries(t) {
    return MQ.live ? (MQ.workspace?.libraries || []).filter(l => l.kind === t.kind && Number.isSafeInteger(l.nativeSearchRevision)) : [];
  }

  function openNative(t, scope = {}) {
    const libraries = nativeLibraries(t);
    const show = t.kind === 'show';
    const seasons = t.seasons || [];
    const drawer = MQ.drawer({ title: 'Native interactive search', sub: t.title, wide: true, cls: 'mq-drawer--xl mq-release-drawer' });
    const body = $('.mq-drawer-body', drawer.el);
    body.innerHTML = String(html`<form class="mq-native-search">
      <div class="mq-native-field"><label for="native-source">Search with</label><select name="source" id="native-source" class="mq-select"><option value="collected">Collected releases</option><option value="direct">Direct indexers · live</option>${(MQ.workspace?.integrations || []).some(i => i.type === 'prowlarr' && i.configured !== false) ? html`<option value="prowlarr">Prowlarr · live</option>` : ''}</select></div>
      <div class="mq-native-field"><label for="native-search-library">Library</label><select id="native-search-library" name="library" class="mq-select">${libraries.length > 1 ? html`<option value="">Choose a library</option>` : ''}${libraries.map(l => html`<option value="${l.id}">${l.name}</option>`)}</select></div>
      ${show ? html`<div class="mq-native-field"><label for="native-search-season">Season</label><select id="native-search-season" class="mq-select" name="season">${seasons.map(s => html`<option value="${s.number}">${s.name || (s.number ? 'Season ' + s.number : 'Specials')}</option>`)}</select></div>
      <div class="mq-native-field"><label for="native-search-episode">Episode</label><select id="native-search-episode" name="episode" class="mq-select"></select></div>` : html`<div class="mq-native-field"><label for="native-search-edition">Edition (optional)</label><input id="native-search-edition" class="mq-input" name="edition" maxlength="160" placeholder="Any edition"></div>`}
      <button class="mq-btn mq-btn--primary" type="submit">${icon('search')}Show collected releases</button>
      </form><div data-native-results aria-live="polite"></div>`);
    const form = $('form', body), out = $('[data-native-results]', body);
    const submit = $('button[type=submit]', form);
    const selectedLibrary = new URLSearchParams(location.search).get('library');
    if (libraries.some(l => l.id === selectedLibrary)) form.elements.library.value = selectedLibrary;
    const ready = () => !!form.elements.library.value && (!show || !!form.elements.episode.value);
    submit.disabled = !ready();
    let version = 0, seasonVersion = 0;
    let timer;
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
      for (const e of rows || []) if (e.number > 0 && !e.placeholder) {
        control.add(new Option(`${fmt.ep(number, e.number)}${e.title ? ' · ' + e.title : ''}`, e.number));
      }
      if (selected != null) control.value = selected;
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
      if (show) { params.set('season', form.elements.season.value); params.set('episode', form.elements.episode.value); }
      else if (form.elements.edition.value.trim()) params.set('edition', form.elements.edition.value.trim());
      const token = ++version;
      submit.disabled = true; out.textContent = 'Searching indexers…';
      try {
        const data = await MQ.fetchJson(`/titles/${encodeURIComponent(t.id)}/native-releases?${params}`, { timeout: 90000, tries: 1 });
        if (!drawer.el.isConnected || token !== version) return;
        const { sources, offers } = data.results;
        const answered = sources.filter(s => s.status === 'Answered');
        const omitted = sources.reduce((n, s) => n + s.omitted, 0);
        out.innerHTML = String(html`<div class="mq-release-head"><h3>${MQ.plural(offers.length, 'release')}</h3><span>${lib.name} · ${data.profile}</span></div>
          ${local ? html`<p>Stored releases scored with this library’s current profile. ${offers.length?'':'Choose a live source to check upstream.'}</p>` : sources.length ? html`<details class="mq-native-sources"><summary>${answered.length} of ${sources.length} sources answered${omitted ? ' · ' + MQ.plural(omitted, 'offer') + ' omitted' : ''}</summary>
          <ul>${sources.map(s => html`<li><b>${s.name}</b> · ${s.status}${s.status === 'Answered' ? ' · ' + MQ.plural(s.returned, 'offer') : ''}${s.omitted ? ' · ' + s.omitted + ' omitted' : ''}</li>`)}</ul></details>`
          : html`<p>No enabled indexers answered for this source. <a class="mq-link" href="${MQ.to('settings')}#tab=integrations&amp;role=indexers">Manage indexers</a></p>`}
          <div data-native-offers></div>`);
        if (sources.length) MQ.table($('[data-native-offers]', out), {
          id:'native-releases',rows:offers,pageSize:25,mobileSort:true,
          searchPlaceholder:'Filter releases or sources',search:r=>[r.name,r.source,r.quality,r.identity,r.edition].filter(Boolean).join(' '),
          sort:{key:'score',dir:'desc'},columns:[
            {key:'name',label:'Release',always:true,td:'c-wrap',m:'main',render:r=>html`<div class="mq-release-name"><code>${r.name}</code><small>${[r.quality,r.edition,r.size && fmt.size(r.size)].filter(Boolean).join(' · ')}</small></div>`},
            {key:'source',label:'Source',m:'sub'},
            {key:'identity',label:'Match',m:'sub'},
            {key:'score',label:'Profile score',m:'sub',value:r=>r.score,render:r=>html`<span>${r.score ?? '—'}</span><small class="mq-copy-context">${r.profileResult || ''}</small>`},
          ],empty:{title:answered.length ? 'The responding indexers returned no releases' : 'No indexer could complete this search'},
        });
      } catch (error) {
        if (drawer.el.isConnected && token === version) out.innerHTML = String(MQ.failed(error, 'indexer results'));
      } finally {
        if (token === version) submit.disabled = false;
      }
    });
    out.addEventListener('click', e => { if (e.target.closest('[data-retry]:not([data-signin])')) form.requestSubmit(); });
    readCollected();
  }

  MQ.releases = { open, button, search, nativeLibraries, openNative };
})();
