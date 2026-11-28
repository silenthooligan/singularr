/* Processing: the processing services on one page. Runs (as Activity shows them), Flows (the
   processing controller's flows as one table, each opening its page: what it applies to, its steps
   as cards with their settings, its output, the flow in Tdarr, the parity with the worker flows it
   replaces, its versions, its state there with the difference, Apply, Restore and Open in Tdarr; below the
   table each worker flow as a card), Worker
   (nodes with their limits, what each worker is on, the queue, the server's resources and
   history), Libraries (each with its folder, its flow and folder watching) and Rules (Singularr's
   own processing rules, each with its log). A control that changes a service is drawn as one
   that cannot act until the service has write access; rules are Singularr's own and save for real.
   Records: GET /api/v1/processing, /processing/flows (and a flow's own, /tdarr, /parity and
   /versions), /processing/workers/{id}, /processing/rules and their log. */
(() => {
  'use strict';
  const { html, raw, icon, fmt, $, $$ } = MQ;
  const P = () => MQ.proc;

  /* ------------------------------------------------------------ words */
  const KINDS = [['transcodeGpu', 'Transcode GPU'], ['transcodeCpu', 'Transcode CPU'], ['healthGpu', 'Health check GPU'], ['healthCpu', 'Health check CPU']];
  const OUTCOME = { shadow: ['Would send', 'info'], held: ['Held', 'warn'], skipped: ['Skipped', 'mute'], sending: ['Sending', 'info'], unconfirmed: ['Unconfirmed', 'warn'], sent: ['Sent', 'ok'], refused: ['Refused', 'bad'], failed: ['Failed', 'bad'] };
  const outcome = o => { const w = OUTCOME[o] || [fmt.cap(o || ''), 'mute']; return html`<span class="mq-state" data-tone="${w[1]}"><span class="mq-dot"></span>${w[0]}</span>`; };
  /* The condition language's fields, as chips: enumerations, lists of words, numbers. */
  const FIELDS = [
    { key: 'video_codec', label: 'Video codec', options: [['H264', 'H.264'], ['H265', 'HEVC'], ['Av1', 'AV1'], ['Vc1', 'VC-1'], ['Mpeg2', 'MPEG-2'], ['Xvid', 'XviD'], ['Vp9', 'VP9']] },
    { key: 'resolution', label: 'Resolution', options: ['480p', '576p', '720p', '1080p', '1440p', '2160p'].map(r => [r, r]) },
    { key: 'source', label: 'Source', options: [['Remux', 'Remux'], ['BluRay', 'Blu-ray'], ['WebDl', 'WEB-DL'], ['WebRip', 'WEBRip'], ['Tv', 'TV'], ['Dvd', 'DVD']] },
    { key: 'hdr', label: 'Dynamic range', options: [['DolbyVision', 'DV'], ['Hdr10Plus', 'HDR10+'], ['Hdr10', 'HDR10'], ['Hlg', 'HLG'], ['Hdr', 'HDR']] },
    { key: 'sdr', label: 'SDR', flag: true },
    { key: 'audio_codec', label: 'Audio codec', options: [['TrueHd', 'TrueHD'], ['DtsX', 'DTS:X'], ['DtsHdMa', 'DTS-HD MA'], ['Dts', 'DTS'], ['Eac3', 'EAC3'], ['Ac3', 'AC3'], ['Aac', 'AAC'], ['Opus', 'Opus'], ['Flac', 'FLAC']] },
    { key: 'atmos', label: 'Atmos', flag: true },
    { key: 'group', label: 'Release group', words: true },
    { key: 'title_tag', label: 'Tag', words: true },
    { key: 'libraries', label: 'Library', top: true, libraries: true },
    { key: 'min_size_gb', label: 'Size at least (GB)', number: true },
    { key: 'max_size_gb', label: 'Size at most (GB)', number: true },
    { key: 'minBitrate', label: 'Bitrate at least (Mbit/s)', number: true, top: true },
    { key: 'maxBitrate', label: 'Bitrate at most (Mbit/s)', number: true, top: true },
  ];
  const fieldOf = key => FIELDS.find(f => f.key === key);
  /* The value of a field in a rule's conditions, and the conditions with a field set or cleared. */
  const get = (c, f) => (f.top ? c[f.key] : c.file?.[f.key]);
  const put = (c, f, v) => {
    const next = { ...c, file: { ...(c.file || {}) } };
    const empty = v == null || v === '' || (Array.isArray(v) && !v.length);
    if (f.top) { if (empty) delete next[f.key]; else next[f.key] = v; } else if (empty) delete next.file[f.key]; else next.file[f.key] = v;
    return next;
  };
  const chipText = (f, v, ws) => {
    if (f.flag) return v ? f.label : `Not ${f.label.toLowerCase()}`;
    if (f.number) return `${f.label}: ${v}`;
    if (f.libraries) return `${f.label}: ${v.map(id => (ws.libraries || []).find(l => l.id === id)?.name || id).join(', ')}`;
    if (f.options) return `${f.label}: ${v.map(x => (f.options.find(o => o[0] === x) || [x, x])[1]).join(', ')}`;
    return `${f.label}: ${v.join(', ')}`;
  };
  const conditionChips = (c, ws) => FIELDS.map(f => [f, get(c || {}, f)]).filter(([, v]) => v != null && v !== '' && !(Array.isArray(v) && !v.length));

  /* ------------------------------------------------- the controller's flows */
  /* Tdarr's state of a flow, in the status words: never applied or gone from Tdarr, as applied, changed there
     since, not read. */
  const TDARR = { missing: ['Missing', 'mute'], available: ['Available', 'ok'], degraded: ['Degraded', 'warn'], unknown: ['Offline', 'mute'] };
  const tdarrState = s => { const w = TDARR[s] || [fmt.cap(s || ''), 'mute']; return html`<span class="mq-state" data-tone="${w[1]}"><span class="mq-dot"></span>${w[0]}</span>`; };
  /* The labels of a setting's key: `clean.quality` is Clean, quality. */
  const FIELD = {
    codec: 'Codec', quality: 'Quality', cap: 'Cap', bit_depth: 'Bit depth', preset: 'Preset', scale: 'Scale', hdr: 'HDR',
    dolby_vision: 'Dolby Vision', same_codec: 'Same codec', threshold_kbps: 'Threshold', default: 'Default track',
    languages: 'Languages', bitrates: 'Bitrates', compat: 'Compatibility track', pass_target: 'Target passthrough',
    never_above_source: 'Source bitrate limit', commentary: 'Commentary', lossless: 'Lossless', asr: 'Language by speech',
    keep_text: 'Text subtitles', drop_bitmap: 'Image subtitle removal', flag_forced: 'Forced flag', retry_without: 'Fallback without subtitles',
    health: 'Health check', tracks_agree: 'Track tolerance', video_coverage: 'Video coverage', size: 'Size', when: 'Condition',
    then: 'Outcome', reason: 'Reason', group: 'Release group', to: 'Destination', import_mode: 'Import mode', after: 'Follow-up',
    vmaf_pooled: 'VMAF pooled', vmaf_sample: 'VMAF sample', cambi_rise: 'CAMBI rise', ladder: 'Ladder', name: 'Name',
    dolby_vision_profile: 'Dolby Vision profile', grainy_when: 'Grainy condition',
  };
  const PART = { video: 'Video', clean: 'Clean', grainy: 'Grainy', probe: 'Probe', audio: 'Audio', subtitles: 'Subtitles', verify: 'Verify', output: 'Output', check: 'Check', quality_search: 'Quality search' };
  const fieldWord = k => FIELD[k] || fmt.cap(String(k).replace(/_/g, ' '));
  const settingWord = key => { const i = key.indexOf('.'); return i < 0 ? fieldWord(key) : `${PART[key.slice(0, i)] || fmt.cap(key.slice(0, i))}, ${fieldWord(key.slice(i + 1)).toLowerCase()}`; };
  const settings = list => MQ.kv((list || []).map(x => [settingWord(x.key), x.value]));
  /* The records: live from /processing/flows, else the sample set (one sample flow stands for every flow). */
  const flowsRecord = () => (MQ.live ? MQ.api('/processing/flows') : MQ.maybe('processing-flows.json'));
  const flowRecord = (key, part, sample) => (MQ.live ? MQ.api(`/processing/flows/${encodeURIComponent(key)}${part}`) : MQ.maybe(sample));
  const json = v => html`<pre class="mq-code">${JSON.stringify(v, null, 2)}</pre>`;
  /* One value of a document in a difference: text as it is, anything else as JSON. */
  const docValue = v => (v == null ? html`<span class="faint">Not set</span>` : html`<code>${typeof v === 'string' ? v : JSON.stringify(v)}</code>`);
  /* A flow's documents in Tdarr against what is written, each with its badge and its changed fields. A field only
     Tdarr holds changes nothing written: it reads dim. */
  const docDiffs = (docs, worker) => (docs || []).map(d => {
    const badge = !d.inTdarr ? ['Missing', 'warn'] : !d.written ? ['Not written', 'warn'] : d.counted ? [MQ.plural(d.counted, 'difference'), 'warn'] : ['No differences', 'ok'];
    return html`<details class="pr-parity"${raw(d.counted ? ' open' : '')}><summary><code class="mq-proc-id">${d.id}</code> <span class="pr-meta">${MQ.join([d.document === 'flow' ? 'Flow' : 'Library', d.root], ' · ')}</span> <span class="mq-badge" data-tone="${badge[1]}">${badge[0]}</span></summary>
      ${(d.changes || []).length ? html`<table class="pr-parity-table"><thead><tr><th>Field</th><th>Written</th><th>${worker}</th></tr></thead><tbody>${d.changes.map(c => html`<tr${raw(c.counts ? '' : ' class="pr-same"')}><td class="mono">${c.at}</td><td>${docValue(c.written)}</td><td>${docValue(c.live)}</td></tr>`)}</tbody></table>` : ''}
      ${d.more ? html`<p class="pr-meta">${MQ.plural(d.more, 'more field')}</p>` : ''}</details>`;
  });
  /* A read that failed: its line, and Retry. */
  const again = what => MQ.empty(`Couldn't load ${what}`, '', 'alert', html`<button type="button" class="mq-btn mq-btn--primary" data-again>${icon('refresh', 'mq-icon--sm')}Retry</button>`);
  /* The folder's files that are not in force: each by name, the cause in its tooltip (the owner's alone). */
  const problems = list => (list || []).length
    ? MQ.callout('Files not in force', html`${list.map(p => html`<span class="pr-problem"${raw(p.detail ? ` data-tip="${MQ.esc(p.detail)}"` : '')}>${p.file}: ${p.what}</span>`)}`, 'warn')
    : '';

  /* A control that changes a service: live while its own action has write access on the service (the page's
     actions), else drawn as one that cannot act. */
  const may = (page, action) => (page?.actions || []).some(a => a.id === action && a.access === 'act');
  const tip = name => `Needs write access to ${name}`;
  const need = name => ` aria-disabled="true" data-tip="${MQ.esc(tip(name))}"`;
  const btn = (label, attrs, ok, name, cls = '') => html`<button type="button" class="mq-btn mq-btn--sm ${cls}" ${raw(attrs)}${raw(ok ? '' : need(name))}>${label}</button>`;
  /* A field that cannot change: disabled, its tooltip on what holds it. */
  const held = (ok, name, field) => (ok ? field : html`<span data-tip="${tip(name)}">${field}</span>`);
  /* A failure in a few words; the server's detail sits in its tooltip (copy rule 5). */
  const failed = (r, what) => MQ.toast(r.data?.detail ? html`<span data-tip="${r.data.detail}">${what}</span>` : what, 'bad');
  /* The tab shown now: a follow ends with the tab that asked. */
  let shownTab = null;
  /* The flows tab follows the flow in the address once, for the page's life. */
  let flowsHashBound = false;
  /* A change of a worker: `send` asks for it. One that outlasts the route's wait or got no clear answer is followed
     until its reads end (about 100 s), then answered as the route would. The answer counts while `el` and the tab
     that asked are shown, through the route's own wait and through the follow: null else: nothing is said of it. */
  const rested = async (el, send) => {
    const mine = shownTab;
    const here = () => el.isConnected && shownTab === mine;
    const r = await send();
    if (!here()) return null;
    const unclear = r.status === 504 && r.data?.act != null;
    if (r.status !== 202 && !unclear) return r;
    MQ.toast(unclear ? 'Unconfirmed' : 'Sending', 'info');
    const act = await MQ.follow(unclear ? r.data.act : r.data?.id, () => here(), { unknown: 50 });
    return act ? MQ.actAnswer(act) : null;
  };

  MQ.page({
    id: 'processing', title: 'Processing',
    async render(root, ws) {
      const summary = (await P().summary()) || { services: [], flows: [], open: [], recent: [], counts: {} };
      const workers = (summary.services || []).filter(s => s.role === 'worker');
      const bridges = (summary.services || []).filter(s => s.role === 'bridge');
      root.innerHTML = String(html`<div class="mq-wrap">
        <header class="mq-head"><h1>Processing<span class="mq-head-meta">${MQ.join((summary.services || []).map(s => s.name), ', ')}</span></h1>
          <div class="mq-head-actions"><a class="mq-btn mq-btn--ghost" href="${MQ.to('activity', null, { tab: 'processing' })}">${icon('activity', 'mq-icon--sm')}All runs</a></div></header>
        <div id="tabs"></div><div id="view"></div></div>`);
      const view = $('#view', root);
      const workerOf = id => workers.find(w => w.id === id) || workers[0];
      const pages = {};
      /* The worker's own page, read when a tab needs it. */
      const workerPage = async id => (pages[id] ||= MQ.live ? MQ.api(`/processing/workers/${encodeURIComponent(id)}`) : Promise.resolve(null));

      /* ---------------------------------------------------------- runs */
      function runs() {
        const rows = [...(summary.open || []), ...(summary.recent || [])].map(P().normalize);
        view.innerHTML = String(html`<div class="mq-proc-services">${(summary.services || []).map(s => html`<span>${MQ.stateDot(s.state === 'ok' ? 'available' : s.state === 'warn' ? 'requested' : 'failed', s.name)}<span>${MQ.join([s.version, s.detail], ' · ')}</span></span>`)}</div><div id="pr-queue"></div><div id="runs"></div>`);
        queue($('#pr-queue', view));
        for (const [kind, label] of [['movie', 'Movies'], ['show', 'Shows']]) {
          MQ.table($('#runs', view), { id: `pr-runs-${kind}`, toolbar: 'mini', rows: rows.filter(r => r.kind === kind), columns: P().columns(kind), sort: { key: 'at', dir: 'desc' }, pageSize: 25,
            title: html`<span class="mq-kind-icon">${icon(kind)}</span>${label}`, onRow: r => P().drawer(r, { onClose: MQ.table.unmark }), empty: { title: 'No runs' }, api: 'GET /api/v1/processing' });
        }
      }

      /* --------------------------------------------------------- queue */
      /* The controller's queue: each class with its limit, its runs in the worker and the ones that wait, and its
         pause. Read live; the demo has no queue. */
      const CLASS_WORDS = { hand: 'By hand', rule: 'By rule', batch: 'By batch' };
      async function queue(host) {
        if (!MQ.live || !host) return;
        const q = await MQ.api('/processing/queue');
        /* Shown once a flow is applied, so Pause is there before runs are; a paused class shows too. */
        if (!q || !(q.applied || q.settings?.paused || (q.classes || []).some(c => c.queued.length || c.inTdarr || c.paused))) { host.innerHTML = ''; return; }
        const key = { hand: 'hand', rule: 'rule', batch: 'batch' };
        host.innerHTML = String(html`<section class="pr-card"><header><b>Queue</b><small>${MQ.join([`${q.inAll} in the worker at most`, q.settings.paused ? 'Paused' : ''], ' · ')}</small>
          <button type="button" class="mq-btn mq-btn--sm" data-pause-all="${q.settings.paused ? '0' : '1'}">${q.settings.paused ? 'Resume' : 'Pause'}</button></header>
          ${MQ.kv(q.classes.map(c => [CLASS_WORDS[c.class] || c.class, html`${MQ.join([`${c.inTdarr} of ${c.limit} in the worker`, c.queued.length ? `${c.queued.length} queued` : '', c.paused ? 'Paused' : ''], ' · ')} <button type="button" class="mq-btn mq-btn--sm mq-btn--ghost" data-pause="${key[c.class]}" data-to="${c.paused ? '0' : '1'}">${c.paused ? 'Resume' : 'Pause'}</button>`]))}</section>`);
        if (host.dataset.bound) return;
        host.dataset.bound = '1';
        host.addEventListener('click', async e => {
          const b = e.target.closest('[data-pause],[data-pause-all]'); if (!b) return;
          const paused = b.dataset.pauseAll ? { all: b.dataset.pauseAll === '1' } : { [b.dataset.pause]: b.dataset.to === '1' };
          const r = await MQ.send('PATCH', '/processing/queue', { paused });
          if (r.ok) { MQ.toast('Saved', 'ok'); queue(host); } else failed(r, "Couldn't change the queue");
        });
      }

      /* --------------------------------------------------------- flows */
      /* The controller's flows as one table, and below it each flow a worker or a bridge runs today. A flow opens
         as a state of this tab (#tab=flows&flow=<key>). */
      function serviceCards() {
        const cards = workers.flatMap(w => (w.flows || []).map(f => {
          const libs = (w.libraries || []).filter(l => l.flow?.id === f.id);
          const done = libs.reduce((n, l) => n + (l.transcodes || 0), 0);
          const saved = libs.reduce((n, l) => n + (l.savedBytes || 0), 0);
          return html`<article class="pr-card"><header><b>${f.name || f.id}</b><small>${w.name}</small></header><div>
            ${f.about && f.about !== f.name ? html`<p class="pr-meta pr-clamp" title="${f.about}">${f.about}</p>` : ''}
            ${(f.steps || []).length ? html`<details><summary>${MQ.plural(f.steps.length, 'step')}</summary><ol>${f.steps.map(s => html`<li>${s}</li>`)}</ol></details>` : ''}
            ${MQ.kv([['Libraries', libs.length ? libs.map(l => l.name).join(', ') : html`<span class="faint">None</span>`], ['Transcodes', done ? fmt.num(done) : ''], ['Saved', saved ? fmt.size(saved) : '']])}
            <code class="mq-proc-id">${f.id}</code></div></article>`;
        }));
        const bridgeCards = (summary.flows || []).filter(f => bridges.some(b => b.id === f.service)).map(f => html`<article class="pr-card"><header><b>${f.label || f.id}</b><small>${bridges.find(b => b.id === f.service)?.name || f.service}</small></header><div>
          ${f.about ? html`<p class="pr-meta">${f.about}</p>` : ''}
          ${MQ.kv([['Runs', fmt.num(f.runs || 0)], ['Imported', fmt.num(f.imported || 0)], ['Saved', f.savedPercent != null ? `${Math.round(f.savedPercent)}%` : ''], ['Typical duration', f.medianSeconds != null ? P().span(f.medianSeconds) : ''], ['Tag', f.tag || '']])}</div></article>`);
        return html`${cards.length ? html`<section class="pr-section"><h3>Worker flows</h3><div class="pr-cards">${cards}</div></section>` : ''}
          ${bridgeCards.length ? html`<section class="pr-section"><h3>Service flows</h3><div class="pr-cards">${bridgeCards}</div></section>` : ''}`;
      }

      async function flows() {
        const key = MQ.hash.get('flow');
        if (key) { await flowPage(key); return; }
        view.innerHTML = String(MQ.empty('Loading', '', 'refresh'));
        const list = await flowsRecord();
        if (MQ.hash.get('flow') || shownTab !== 'flows') return;
        if (MQ.live && !list) {
          view.innerHTML = String(again('flows'));
          view.onclick = e => { if (e.target.closest('[data-again]')) flows(); };
          return;
        }
        const rows = list?.flows || [];
        const src = list?.source || {};
        const saved = src.kind === 'saved';
        const live = MQ.live && !!list;
        const off = why => raw(` aria-disabled="true" data-tip="${MQ.esc(why)}"`);
        view.innerHTML = String(html`<div class="mq-toolbar"><span class="pr-meta">${src.kind === 'file' ? MQ.join(['Flows folder', src.folder], ' ') : src.kind === 'saved' ? 'Saved flows' : ''}</span><span class="mq-spacer"></span>
            <button type="button" class="mq-btn" data-import${live ? '' : off('Not available')}>Import</button>
            <button type="button" class="mq-btn mq-btn--primary" data-add${live && saved ? '' : off(live ? 'Read-only' : 'Not available')}>${icon('plus', 'mq-icon--sm')}Add flow</button></div>
          ${problems(src.problems)}
          <div id="pr-flows"></div>
          ${serviceCards()}`);
        MQ.table($('#pr-flows', view), { id: 'pr-flows', rows, toolbar: 'mini', pageSize: 0, rowId: f => f.key, empty: { title: 'No flows' }, api: 'GET /api/v1/processing/flows',
          columns: [
            { key: 'name', label: 'Flow', always: true, render: f => html`<span class="mq-cell-two"><b>${f.name}</b><small class="mono">${f.key}</small></span>` },
            { key: 'applies', label: 'Applies to', cls: 'c-dim' },
            { key: 'steps', label: 'Steps', value: f => (f.steps || []).join(', '), render: f => (f.steps || []).join(' · '), cls: 'hide-md' },
            { key: 'runs', label: 'Runs (30 d)', type: 'num', value: f => f.runs?.runs || 0 },
            { key: 'saved', label: 'Size change', type: 'size', value: f => f.runs?.savedBytes || 0, cls: 'hide-md' },
            { key: 'failed', label: 'Failures', type: 'num', value: f => f.runs?.failed || 0, cls: 'hide-md' },
            { key: 'tdarr', label: 'Tdarr', render: f => tdarrState(f.tdarr) },
          ], onRow: f => MQ.hash.set({ flow: f.key }) });
        view.onclick = async e => {
          const b = e.target.closest('button'); if (!b || b.getAttribute('aria-disabled') === 'true') return;
          if (b.hasAttribute('data-add')) importFile('Add flow');
          else if (b.hasAttribute('data-import')) {
            if (saved) { importFile('Import'); return; }
            const ask = MQ.dialog({ title: 'Import the flows folder?', body: html`<p>${src.folder || ''}</p>`, foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-yes>Import</button>` });
            $('[data-yes]', ask.el).addEventListener('click', async () => {
              const r = await MQ.send('POST', '/processing/flows/import', {});
              ask.close();
              if (r.ok) { MQ.toast(`${MQ.plural((r.data.saved || []).length, 'flow')} imported`, 'ok'); flows(); } else failed(r, "Couldn't import");
            });
          }
        };
      }

      /* A flow file to save as its flow's next version: pasted, or read from a file on this machine. */
      function importFile(title) {
        const dlg = MQ.dialog({ title, wide: true, body: html`<div class="pr-editor"><label>Flow file<textarea class="mq-input mono pr-toml" rows="16" data-file spellcheck="false"></textarea></label><input type="file" accept=".toml,text/plain" data-pick aria-label="Open file"></div>`,
          foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-save>Save</button>` });
        $('[data-pick]', dlg.el).addEventListener('change', async e => { const f = e.target.files?.[0]; if (f) $('[data-file]', dlg.el).value = await f.text(); });
        $('[data-save]', dlg.el).addEventListener('click', async () => {
          const r = await MQ.send('POST', '/processing/flows/import', { file: $('[data-file]', dlg.el).value });
          if (r.ok) { dlg.close(); MQ.toast('Saved', 'ok'); const k = r.data.saved?.[0]?.key; if (k) MQ.hash.set({ flow: k }); else flows(); } else failed(r, "Couldn't save flow");
        });
      }

      /* One flow: what it applies to, its steps, its output, Tdarr, the parity, its versions. */
      async function flowPage(key) {
        view.innerHTML = String(MQ.empty('Loading', '', 'refresh'));
        const [f, tdarr, parity, versions] = await Promise.all([
          flowRecord(key, '', 'processing-flow.json'),
          flowRecord(key, '/tdarr', 'processing-flow-tdarr.json'),
          flowRecord(key, '/parity', 'processing-flow-parity.json'),
          flowRecord(key, '/versions', 'processing-flow-versions.json'),
        ]);
        if (MQ.hash.get('flow') !== key || shownTab !== 'flows') return;
        if (!f) {
          view.innerHTML = String(MQ.live ? again('flow') : MQ.empty('Not available', '', 'alert'));
          view.onclick = e => { if (e.target.closest('[data-again]')) flowPage(key); };
          return;
        }
        const card = s => html`<article class="pr-card"><header><b>${s.number}. ${s.label}</b>${s.smart ? html`<span class="mq-badge" data-tone="proc">Toolkit</span>` : ''}</header><div>
          ${settings(s.settings)}
          ${(s.variants || []).map(v => html`<div class="pr-variant"><small>${v.when}</small>${settings(v.settings)}</div>`)}</div></article>`;
        const libs = tdarr?.live?.libraries || [];
        const wname = tdarr?.worker?.name || 'Tdarr';
        /* A button that cannot act: disabled, its tooltip on what it needs. The demo has no server to act on. */
        const off = (ok, why) => (ok && MQ.live ? '' : raw(` aria-disabled="true" data-tip="${MQ.esc((MQ.live && why) || 'Not available')}"`));
        const degraded = tdarr?.state === 'degraded';
        const tdarrCard = tdarr ? html`<article class="pr-card"><header><b>${wname}</b>${tdarrState(tdarr.state)}</header><div>
          ${MQ.kv([['Flow', html`<code class="mq-proc-id">${tdarr.live?.id || ''}</code>`], ['Libraries', libs.length ? html`${libs.map(l => html`<code class="mq-proc-id">${l.id}</code> `)}` : ''], ['Version applied', tdarr.appliedVersion != null ? String(tdarr.appliedVersion) : ''], ['Applied', tdarr.applied ? MQ.join([fmt.rel(tdarr.applied.at), tdarr.applied.by], ' · ') : ''], ['Apply', tdarr.pending ? 'Sent' : ''], ['Last apply', tdarr.failed ? html`<span class="mq-cell-two"><span>${MQ.stateDot('failed', `Failed: ${tdarr.failed.reason}`)}</span><small>${MQ.join([tdarr.failed.label, fmt.rel(tdarr.failed.at)], ' · ')}</small></span>` : ''], ['Written', tdarr.writtenError || '']])}
          <div class="mq-row"><button type="button" class="mq-btn mq-btn--sm mq-btn--primary" data-apply${off(tdarr.apply?.enabled, tdarr.apply?.reason)}>Apply</button>
            ${degraded ? html`<button type="button" class="mq-btn mq-btn--sm" data-diff>Show difference</button><button type="button" class="mq-btn mq-btn--sm" data-restore${off(tdarr.restore?.enabled, tdarr.restore?.reason)}>Restore</button>` : ''}
            <button type="button" class="mq-btn mq-btn--sm mq-btn--ghost" data-written${tdarr.written ? '' : raw(' aria-disabled="true" data-tip="Not available"')}>Show JSON</button>
            ${tdarr.open ? html`<a class="mq-btn mq-btn--sm mq-btn--ghost" href="${tdarr.open}" target="_blank" rel="noopener">Open in ${wname}</a>` : ''}</div></div></article>` : '';
        /* Apply and Restore ask first. Apply shows what it writes: Tdarr against the flow's documents now. */
        const write = (path, word, done) => async () => {
          const r = await MQ.send('POST', `/processing/flows/${encodeURIComponent(key)}/${path}`, path === 'apply' ? { hash: tdarr.apply?.hash } : undefined);
          if (r.status === 202) MQ.toast('Sending', 'info');
          else if (r.ok) {
            /* What Tdarr holds after, in the card's words: Available is the write done; Offline when it could not be read back. */
            const [said, tone] = TDARR[r.data?.state] || TDARR.unknown;
            MQ.toast(r.data?.state === 'available' ? done : said, tone === 'mute' ? 'info' : tone);
          } else failed(r, `Couldn't ${word}`);
          flowPage(key);
        };
        const ask = (title, line, verb, then) => {
          const dlg = MQ.dialog({ title, wide: true, body: line, foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-yes>${verb}</button>` });
          $('[data-yes]', dlg.el).addEventListener('click', async () => { dlg.close(); await then(); });
        };
        const replaced = tdarr?.replaces || [];
        const compared = c => html`<tr${raw(c.same ? ' class="pr-same"' : '')}><td>${settingWord(c.key)}</td><td>${c.flow ?? html`<span class="faint">Not set</span>`}</td><td title="${c.node || ''}">${c.live ?? html`<span class="faint">Not set</span>`}</td><td class="pr-meta">${c.same ? '' : c.why || html`<span class="mq-badge" data-tone="warn">Missing</span>`}</td></tr>`;
        const block = p => html`<details class="pr-parity"${raw(p.unexplained ? ' open' : '')}><summary><b>${p.library?.name || p.folder}</b> <span class="pr-meta">${MQ.join([p.flow?.name, p.kind, p.height], ' · ')}</span> <span class="mq-badge" data-tone="${p.unexplained ? 'warn' : p.differences ? 'info' : 'ok'}">${p.differences ? MQ.plural(p.differences, 'difference') : 'No differences'}</span></summary>
          <table class="pr-parity-table"><thead><tr><th>Setting</th><th>Flow</th><th>Worker flow</th><th>Why</th></tr></thead><tbody>${[...p.settings.filter(c => !c.same), ...p.settings.filter(c => c.same)].map(compared)}</tbody></table></details>`;
        view.innerHTML = String(html`<header class="pr-flow-head"><a class="mq-link" href="#tab=flows">${icon('chevron-left', 'mq-icon--sm')}Flows</a>
            <h2>${f.name} <small class="mono">${f.key}</small></h2>
            <span class="pr-meta">${MQ.join([f.version != null ? `version ${f.version}` : '', f.file, f.source], ' · ')}</span>
            ${f.editable ? html`<div class="mq-head-actions"><button type="button" class="mq-btn mq-btn--sm mq-btn--danger" data-delete${off(true, '')}>Delete flow</button></div>` : ''}</header>
          <section class="pr-section"><h3>Applies to</h3><p>${f.applies}</p></section>
          <section class="pr-section"><h3>Steps</h3><div class="pr-cards">${(f.cards || []).map(card)}</div></section>
          <section class="pr-section"><h3>Output</h3>${settings(f.output)}</section>
          <section class="pr-section"><h3>Tdarr</h3><div class="pr-cards">${tdarrCard}</div>
            ${replaced.length ? html`<div id="pr-replaced"></div>` : ''}</section>
          <section class="pr-section"><h3>Parity <span class="mq-count">${fmt.num(parity?.differences || 0)}</span></h3>
            ${!parity ? (MQ.live ? again('parity') : MQ.empty('Not available')) : parity.compared === false ? MQ.empty('No worker flows') : !parity.read ? MQ.empty('Worker not read') : (parity.libraries || []).length ? (parity.libraries || []).map(block) : MQ.empty('No worker libraries')}</section>
          <section class="pr-section"><h3>History</h3><div id="pr-versions"></div></section>`);
        if (replaced.length) MQ.table($('#pr-replaced', view), { id: 'pr-replaced', rows: replaced, toolbar: false, pageSize: 0, rowId: r => r.folder,
          columns: [
            { key: 'library', label: 'Replaces', always: true, value: r => r.library?.name || '', render: r => html`<span class="mq-cell-two"><b>${r.library?.name || html`<span class="faint">Not found</span>`}</b><small class="mono">${r.folder}</small></span>` },
            { key: 'flow', label: 'Worker flow', value: r => r.flow?.name || '', cls: 'c-dim' },
          ] });
        MQ.table($('#pr-versions', view), { id: 'pr-versions', rows: versions?.versions || [], toolbar: false, pageSize: 25, rowId: v => String(v.version), sort: { key: 'version', dir: 'desc' }, empty: { title: 'No versions' },
          columns: [
            { key: 'version', label: 'Version', type: 'num', always: true },
            { key: 'at', label: 'Saved', type: 'rel', cls: 'c-dim' },
            { key: 'author', label: 'By', cls: 'c-dim' },
            { key: 'stepsHash', label: 'Steps', render: v => html`<code class="mq-proc-id">${v.stepsHash}</code>`, cls: 'hide-md' },
          ], onRow: v => MQ.drawer({ title: `${f.name}, version ${v.version}`, label: f.name, wide: true, body: json(v.flow), onClose: MQ.table.unmark }) });
        view.onclick = e => {
          const b = e.target.closest('button'); if (!b || b.getAttribute('aria-disabled') === 'true') return;
          if (b.hasAttribute('data-again')) { flowPage(key); return; }
          if (b.hasAttribute('data-written') && tdarr?.written) MQ.drawer({ title: 'Written JSON', label: f.name, wide: true, body: html`${json(tdarr.written)}${tdarr.live?.flow ? html`<h3>In ${wname}</h3>${json(tdarr.live.flow)}` : ''}` });
          if (b.hasAttribute('data-diff') && tdarr) MQ.drawer({ title: 'Difference', label: f.name, wide: true, body: html`${docDiffs(tdarr.difference, wname)}` });
          if (b.hasAttribute('data-apply') && tdarr) ask('Apply this flow?', html`<p>${tdarr.apply?.needed ? `Writes the flow and its libraries to ${wname}.` : `${wname} holds this version already.`}</p>${docDiffs(tdarr.apply?.difference, wname)}`, 'Apply', write('apply', 'apply', 'Applied'));
          if (b.hasAttribute('data-restore') && tdarr) ask('Restore this flow?', html`<p>Writes the last applied version to ${wname} again.</p>`, 'Restore', write('restore', 'restore', 'Restored'));
          if (b.hasAttribute('data-delete')) {
            MQ.ask('Delete this flow?', `Its libraries in ${wname} stop at once, and leave ${wname} with the flow once no run is open.`, 'Delete flow', { danger: true }).then(async yes => {
              if (!yes) return;
              const r = await MQ.send('DELETE', `/processing/flows/${encodeURIComponent(key)}`);
              if (r.ok) { MQ.toast('Deleted', 'ok'); MQ.hash.set({ flow: null }); } else failed(r, "Couldn't delete flow");
            });
          }
        };
      }
      /* A flow opens and closes in the address: the tab follows its key. */
      if (!flowsHashBound) {
        flowsHashBound = true;
        let lastFlow = MQ.hash.get('flow');
        addEventListener('mq:hash', () => { const k = MQ.hash.get('flow'); if (k !== lastFlow) { lastFlow = k; if (shownTab === 'flows') flows(); } });
      }

      /* -------------------------------------------------------- worker */
      async function worker() {
        const w = workerOf(MQ.hash.get('worker'));
        if (!w) { view.innerHTML = String(MQ.empty('No worker')); return; }
        view.innerHTML = String(MQ.empty('Loading', '', 'refresh'));
        const page = await workerPage(w.id);
        if (!page) { view.innerHTML = String(MQ.empty(MQ.live ? "Couldn't load worker" : 'Not available', '', 'alert')); return; }
        const can = action => may(page, action); const name = w.name;
        const node = n => html`<div class="pr-node" data-node="${n.id}">
          <div class="pr-node-head"><b>${n.name}</b>${n.paused ? MQ.badge('attention', 'Paused') : ''}<span class="mq-spacer"></span>${btn(n.paused ? 'Resume' : 'Pause', `data-pause="${n.paused ? '0' : '1'}"`, can('pause'), name)}</div>
          <div class="pr-limits">${KINDS.map(([k, label]) => html`<div class="pr-limit"><span>${label}</span><span class="pr-step">
            <button type="button" class="mq-btn mq-btn--sm mq-btn--icon" data-limit="${k}" data-to="${(n.limits?.[k] || 0) - 1}" aria-label="Fewer workers"${raw(can('limits') && (n.limits?.[k] || 0) > 0 ? '' : need(name))}>${icon('minus', 'mq-icon--sm')}</button>
            <b class="num">${n.limits?.[k] ?? 0}</b>
            <button type="button" class="mq-btn mq-btn--sm mq-btn--icon" data-limit="${k}" data-to="${(n.limits?.[k] || 0) + 1}" aria-label="More workers"${raw(can('limits') ? '' : need(name))}>${icon('plus', 'mq-icon--sm')}</button></span></div>`)}</div>
          <div class="pr-busy">${(n.workers || []).length ? n.workers.map(b => html`<div class="pr-busy-row"><span><code>${b.file ? b.file.split(/[\\/]/).pop() : ''}</code> <span class="pr-meta">${MQ.join([b.status, b.kind], ' · ')}</span></span>
            <span>${MQ.progress(b.percent || 0, 'proc')}</span>${btn('Cancel file', `data-cancel="${b.id || ''}" data-job="${b.job || ''}"`, can('cancel') && b.id, name)}</div>`) : html`<span class="pr-meta">No worker busy</span>`}</div></div>`;
        const r = page.resources;
        view.innerHTML = String(html`${workers.length > 1 ? html`<div id="pick"></div>` : ''}
          ${page.unread?.length ? MQ.callout('Not read', page.unread.join(', '), 'warn') : ''}
          <section class="pr-section"><h3>Nodes</h3>${(page.nodes || []).length ? page.nodes.map(node) : MQ.empty('No nodes')}</section>
          <section class="pr-section"><h3>Queue <span class="mq-count">${fmt.num(page.queue?.total || 0)}</span></h3><div id="queue"></div></section>
          ${r ? html`<section class="pr-section"><h3>Resources</h3>${MQ.kv([['Processor', r.cpuPercent != null ? `${Math.round(r.cpuPercent)}%` : ''], ['Memory', r.memoryUsed ? `${fmt.size(r.memoryUsed)} of ${fmt.size(r.memoryTotal)}` : ''], ['Server memory', r.processMemory ? fmt.size(r.processMemory) : ''], ['Uptime', r.uptimeSeconds ? P().span(r.uptimeSeconds) : '']])}</section>` : ''}
          ${(page.history || []).length ? html`<section class="pr-section"><h3>History</h3><div id="history"></div></section>` : ''}`);
        if (workers.length > 1) $('#pick', view).replaceChildren(MQ.seg(workers.map(x => ({ id: x.id, label: x.name })), w.id, v => MQ.hash.set({ worker: v }), 'Worker'));
        MQ.table($('#queue', view), { id: 'pr-queue', rows: page.queue?.files || [], toolbar: false, pageSize: 25, empty: { title: 'Queue is empty' },
          columns: [
            { key: 'file', label: 'File', always: true, render: f => html`<span class="mq-cell-two"><b>${f.file}</b><small class="mono">${f.library?.name || ''}</small></span>` },
            { key: 'resolution', label: 'Resolution', cls: 'c-dim' }, { key: 'codec', label: 'Codec', cls: 'c-dim' },
            { key: 'size', label: 'Size', type: 'size' }, { key: 'added', label: 'Added', type: 'rel', cls: 'hide-md c-dim' },
          ] });
        if ((page.history || []).length) MQ.table($('#history', view), { id: 'pr-history', rows: page.history, toolbar: false, pageSize: 0, sticky: false,
          columns: [{ key: 'bucket', label: 'Period', always: true }, { key: 'savedBytes', label: 'Saved', type: 'size' }, { key: 'transcoded', label: 'Transcoded', type: 'num' },
            { key: 'transcodeFailed', label: 'Failed', type: 'num' }, { key: 'notRequired', label: 'Not needed', type: 'num' }, { key: 'healthy', label: 'Healthy', type: 'num', cls: 'hide-md' }] });
        view.onclick = async e => {
          const b = e.target.closest('button'); if (!b || b.getAttribute('aria-disabled') === 'true') return;
          const nodeId = b.closest('[data-node]')?.dataset.node;
          const at = `/processing/workers/${encodeURIComponent(w.id)}`;
          const node = `${at}/nodes/${encodeURIComponent(nodeId)}`;
          let send;
          if (b.dataset.limit) send = () => MQ.send('POST', `${node}/limits`, { kind: b.dataset.limit, to: Number(b.dataset.to) });
          else if (b.dataset.pause) send = () => MQ.send('POST', `${node}/pause`, { paused: b.dataset.pause === '1' });
          /* A cancel names the job the page shows: a worker on the next one by then is left alone. */
          else if (b.dataset.cancel) send = () => MQ.send('POST', `${node}/workers/${encodeURIComponent(b.dataset.cancel)}/cancel`, b.dataset.job ? { job: b.dataset.job } : {});
          else return;
          const r = await rested(view, send);
          if (!r) return;
          /* Whatever came of it, the nodes show what the worker says now. */
          if (!r.ok) failed(r, "Couldn't change worker");
          delete pages[w.id]; worker();
        };
      }

      /* ----------------------------------------------------- libraries */
      async function libraries() {
        const w = workerOf(MQ.hash.get('worker'));
        if (!w) { view.innerHTML = String(MQ.empty('No libraries')); return; }
        const page = await workerPage(w.id);
        const can = action => may(page, action); const name = w.name;
        const libs = (page?.service?.libraries || w.libraries || []).slice().sort((a, b) => (a.priority ?? 999) - (b.priority ?? 999));
        const flowsOf = page?.service?.flows || w.flows || [];
        /* A library of a processing flow: its flow and its folder watching are written by the flow's Apply, and the controller
           alone hands it files: no Scan. A flow of Singularr's runs in its own libraries alone: other libraries do not offer it. */
        const ofFlow = l => String(l.id || '').startsWith('singularr-');
        const theirs = flowsOf.filter(f => !String(f.id || '').startsWith('singularr-'));
        const byApply = field => html`<span data-tip="Written by Apply">${field}</span>`;
        view.innerHTML = String(html`<div id="libs"></div>`);
        MQ.table($('#libs', view), { id: 'pr-libs', rows: libs, toolbar: false, pageSize: 0, empty: { title: 'No libraries' },
          columns: [
            { key: 'name', label: 'Library', always: true, render: l => html`<span class="mq-cell-two"><b>${l.name}</b><small class="mono">${l.folder || ''}</small></span>` },
            { key: 'flow', label: 'Flow', value: l => l.flow?.name || '', render: l => (ofFlow(l) ? byApply(l.flow?.name || '') : held(can('flow'), name, html`<select class="mq-select" data-flow="${l.id}" aria-label="Flow"${raw(can('flow') ? '' : ' disabled')}>${!l.flow ? html`<option value="">None</option>` : ''}${theirs.map(f => html`<option value="${f.id}"${raw(f.id === l.flow?.id ? ' selected' : '')}>${f.name || f.id}</option>`)}${l.flow && !theirs.some(f => f.id === l.flow.id) ? html`<option value="${l.flow.id}" selected>${l.flow.name}</option>` : ''}</select>`)) },
            { key: 'watching', label: 'Watching', render: l => (ofFlow(l) ? byApply(html`<input type="checkbox" class="mq-switch" aria-label="Folder watching"${raw(l.watching ? ' checked' : '')} disabled>`) : held(can('watch'), name, html`<input type="checkbox" class="mq-switch" data-watch="${l.id}" aria-label="Folder watching"${raw(l.watching ? ' checked' : '')}${raw(can('watch') ? '' : ' disabled')}>`)) },
            { key: 'transcodes', label: 'Transcodes', type: 'num', cls: 'hide-md' },
            { key: 'savedBytes', label: 'Saved', type: 'size', cls: 'hide-md' },
            { key: 'scan', label: '', sort: false, td: 'c-actions', render: l => (ofFlow(l) ? '' : btn('Scan', `data-scan="${l.id}"`, can('scan'), name)) },
          ] });
        const at = id => `/processing/workers/${encodeURIComponent(w.id)}/libraries/${encodeURIComponent(id)}`;
        /* A control shows the server's state on any no; a follow that ended says nothing. What it shows is what the
           change asked once it took place (`keep`), the state before every change on a no (`undo`): never what the
           control happens to show when an answer comes. */
        const done = (r, word, keep, undo) => {
          if (!r) return;
          if (!r.ok) { failed(r, `Couldn't ${word}`); undo(); return; }
          keep(); MQ.toast('Saved', 'ok'); delete pages[w.id];
        };
        view.onchange = async e => {
          const f = e.target.closest('[data-flow]');
          if (f && f.value) {
            const asked = f.value;
            const keep = () => { [...f.options].forEach(o => { o.defaultSelected = o.value === asked; }); f.value = asked; };
            const undo = () => { f.value = [...f.options].find(o => o.defaultSelected)?.value ?? ''; };
            done(await rested(view, () => MQ.send('POST', `${at(f.dataset.flow)}/flow`, { flow: asked })), 'assign flow', keep, undo);
          }
          const s = e.target.closest('[data-watch]');
          if (s) {
            const asked = s.checked;
            const keep = () => { s.defaultChecked = asked; s.checked = asked; };
            const undo = () => { s.checked = s.defaultChecked; };
            done(await rested(view, () => MQ.send('POST', `${at(s.dataset.watch)}/watch`, { on: asked })), 'switch watching', keep, undo);
          }
        };
        view.onclick = async e => {
          const b = e.target.closest('[data-scan]'); if (!b || b.getAttribute('aria-disabled') === 'true') return;
          const r = await rested(view, () => MQ.send('POST', `${at(b.dataset.scan)}/scan`));
          if (!r) return;
          if (r.ok) MQ.toast('Scan started', 'ok'); else failed(r, "Couldn't scan");
        };
      }

      /* --------------------------------------------------------- rules */
      const services = (summary.services || []).filter(s => (summary.flows || []).some(f => f.service === s.id));
      /* The flows a service offers: the ones its adapter words (a flow only runs name has neither words nor tag). */
      const flowsFor = id => (summary.flows || []).filter(f => f.service === id && (f.about || f.tag));
      async function rules() {
        const list = MQ.live ? await MQ.api('/processing/rules') : null;
        const all = list?.rules || [];
        const card = r => html`<article class="pr-card" data-rule="${r.id}"><header><b>${r.name}</b>${r.enabled ? MQ.badge('available', 'On') : html`<span class="mq-badge" data-tone="mute">Off</span>`}</header><div>
          <span class="pr-meta">${MQ.join([r.when === 'request' ? 'On request' : 'On import', `${r.serviceName}, ${r.flowLabel}`, `version ${r.version}`], ' · ')}</span>
          <div class="pr-chips">${conditionChips(r.conditions, ws).map(([f, v]) => html`<span class="pr-chip">${chipText(f, v, ws)}</span>`)}</div>
          <span class="pr-meta">${MQ.join(Object.entries(r.counts || {}).filter(([, n]) => n).map(([k, n]) => `${fmt.num(n)} ${(OUTCOME[k] || [k])[0].toLowerCase()}`), ' · ') || 'No matches'}</span>
          <div class="mq-row"><button type="button" class="mq-btn mq-btn--sm" data-edit="${r.id}">Edit</button><button type="button" class="mq-btn mq-btn--sm mq-btn--ghost" data-log="${r.id}">View log</button>${r.when === 'request' && r.enabled ? html`<button type="button" class="mq-btn mq-btn--sm mq-btn--ghost" data-run="${r.id}">Run now</button>` : ''}</div></div></article>`;
        view.innerHTML = String(html`<div class="mq-toolbar"><span class="mq-spacer"></span><button type="button" class="mq-btn mq-btn--primary" data-add${raw(MQ.live && services.length ? '' : ` aria-disabled="true" data-tip="Not available"`)}>${icon('plus', 'mq-icon--sm')}Add rule</button></div>
          ${all.length ? html`<div class="pr-cards">${all.map(card)}</div>` : MQ.empty('No rules')}`);
        view.onclick = async e => {
          const t = e.target.closest('button'); if (!t || t.getAttribute('aria-disabled') === 'true') return;
          if (t.hasAttribute('data-add')) editor(null);
          else if (t.dataset.edit) editor(all.find(r => String(r.id) === t.dataset.edit));
          else if (t.dataset.log) log(all.find(r => String(r.id) === t.dataset.log));
          else if (t.dataset.run) {
            const r = await MQ.send('POST', `/processing/rules/${t.dataset.run}/run`);
            if (r.ok) { MQ.toast(`${fmt.num(r.data.sent)} queued`, 'ok'); rules(); } else failed(r, "Couldn't run rule");
          }
        };
      }

      /* A rule's log in a drawer: what it sent and would have sent, next to what the service did. */
      async function log(rule) {
        const page = await MQ.api(`/processing/rules/${rule.id}/log`);
        const entries = page?.entries || [];
        const d = MQ.drawer({ title: rule.name, label: rule.name, wide: true, sub: rule.when === 'request' ? 'On request' : 'On import', body: html`<div id="pr-log"></div>` });
        /* A send not confirmed holds its file: the row offers Mark not sent alone. Marked, the file is free and the
           row offers Send: the send dialog, a click each time. It opens with the whole title record: its line of the
           file's last run shows. A title that does not load opens nothing. */
        d.el.addEventListener('click', async e => {
          const n = e.target.closest('[data-notsent]');
          if (n) { MQ.notSent(n.dataset.notsent, () => log(rule), 'Rules can send this file again.'); return; }
          const b = e.target.closest('[data-resend]'); if (!b) return;
          const x = entries.find(y => y.path === b.dataset.resend); if (!x) return;
          const t = x.title?.id ? await MQ.title(x.title.id).catch(() => null) : null;
          if (!t) { MQ.toast("Couldn't load title", 'bad'); return; }
          const held = (t.library?.editions || []).flatMap(ed => ed.files || []).find(file => file.fileName === x.file);
          MQ.proc.send(t, held || { fileName: x.file });
        });
        MQ.table($('#pr-log', d.el), { id: 'pr-log', rows: entries, toolbar: false, pageSize: 50, empty: { title: 'No matches' },
          columns: [
            { key: 'at', label: 'Date', type: 'rel', always: true, cls: 'c-dim' },
            { key: 'file', label: 'File', render: x => html`<span class="mq-cell-two"><b>${x.title?.title || x.file}</b><small class="mono">${x.file}</small></span>` },
            { key: 'outcome', label: 'Status', render: x => html`${outcome(x.attention ? 'unconfirmed' : x.outcome)}${x.detail ? html` <span class="pr-meta">${x.detail}</span>` : ''}${x.attention && x.act ? html` <button type="button" class="mq-btn mq-btn--sm" data-notsent="${x.act}">Mark not sent</button>` : ''}${x.markedNotSent ? html` <button type="button" class="mq-btn mq-btn--sm" data-resend="${x.path}">Send</button>` : ''}` },
            { key: 'serviceDid', label: 'Service run', render: x => (x.serviceDid ? html`<span class="mq-cell-two"><b>${x.serviceDid.flow}</b><small>${MQ.join([P().word({ state: x.serviceDid.state }), x.serviceDid.trigger], ' · ')}</small></span>` : html`<span class="faint">None</span>`) },
            { key: 'evidence', label: 'Why', cls: 'hide-md c-dim' },
          ] });
      }

      /* The editor: name, when, flow, conditions as chips with the live match count beside them. */
      function editor(rule) {
        const svc0 = rule?.service || services[0]?.id || '';
        let draft = { name: rule?.name || '', enabled: !!rule?.enabled, when: rule?.when || 'import', service: svc0, flow: rule?.flow || flowsFor(svc0)[0]?.id || '', conditions: rule?.conditions ? JSON.parse(JSON.stringify(rule.conditions)) : { file: {} } };
        let editing = null;
        const dlg = MQ.dialog({ title: rule ? 'Edit rule' : 'Add rule', wide: true, body: html`<div class="pr-editor" id="pr-ed"></div>`,
          foot: html`${rule ? html`<button type="button" class="mq-btn mq-btn--danger" data-delete>Delete rule</button>` : ''}<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-save>Save</button>` });
        const host = $('#pr-ed', dlg.el);
        let timer = 0;
        const count = () => { clearTimeout(timer); timer = setTimeout(async () => {
          const slot = $('#pr-matches', host); if (!slot) return;
          if (!conditionChips(draft.conditions, ws).length) { slot.innerHTML = ''; return; }
          const r = await MQ.send('POST', '/processing/rules/preview', { conditions: draft.conditions });
          slot.innerHTML = String(r.ok ? html`<b class="pr-count">${MQ.plural(r.data.count, 'file')}</b><div class="pr-matches">${(r.data.files || []).slice(0, 20).map(f => html`<span title="${f.evidence}">${f.file}</span>`)}</div>` : html`<span class="pr-meta">${r.data?.detail || "Couldn't count"}</span>`);
        }, 300); };
        const fieldEditor = f => {
          const v = get(draft.conditions, f);
          if (f.flag) return html`<div class="pr-options"><button type="button" class="mq-chip" data-flagv="true" aria-pressed="${v === true}">${f.label}</button><button type="button" class="mq-chip" data-flagv="false" aria-pressed="${v === false}">Not ${f.label.toLowerCase()}</button></div>`;
          if (f.number) return html`<input class="mq-input" type="number" min="0" step="0.1" data-num value="${v ?? ''}" aria-label="${f.label}">`;
          if (f.words) return html`<input class="mq-input" data-words value="${(v || []).join(', ')}" aria-label="${f.label}" placeholder="Comma separated">`;
          const options = f.libraries ? (ws.libraries || []).map(l => [l.id, l.name]) : f.options;
          return html`<div class="pr-options">${options.map(([id, label]) => html`<button type="button" class="mq-chip" data-opt="${id}" aria-pressed="${(v || []).includes(id)}">${label}</button>`)}</div>`;
        };
        const paint = () => {
          const chips = conditionChips(draft.conditions, ws);
          const svcFlows = flowsFor(draft.service);
          host.innerHTML = String(html`
            <label>Name<input class="mq-input" data-name value="${draft.name}" maxlength="120"></label>
            <label>Runs<select class="mq-select" data-when><option value="import"${raw(draft.when === 'import' ? ' selected' : '')}>On import</option><option value="request"${raw(draft.when === 'request' ? ' selected' : '')}>On request</option></select></label>
            <label>Flow<select class="mq-select" data-flow>${services.map(s => html`<optgroup label="${s.name}">${flowsFor(s.id).map(f => html`<option value="${s.id}|${f.id}"${raw(s.id === draft.service && f.id === draft.flow ? ' selected' : '')}>${f.label || f.id}</option>`)}</optgroup>`)}</select></label>
            <label class="mq-row"><input type="checkbox" class="mq-switch" data-on${raw(draft.enabled ? ' checked' : '')}><span>On</span></label>
            <div><b>Conditions</b><div class="pr-chips">${chips.map(([f, v]) => html`<span class="pr-chip"><button type="button" class="mq-link" data-open="${f.key}">${chipText(f, v, ws)}</button><button type="button" data-drop="${f.key}" aria-label="Remove condition">${icon('x', 'mq-icon--sm')}</button></span>`)}
              <button type="button" class="mq-btn mq-btn--sm mq-btn--ghost" data-addc>${icon('plus', 'mq-icon--sm')}Add condition</button></div></div>
            ${editing ? html`<div class="pr-field" data-field="${editing.key}"><b>${editing.label}</b>${fieldEditor(editing)}<div class="mq-row"><button type="button" class="mq-btn mq-btn--sm" data-done>Done</button></div></div>` : ''}
            <div><b>Matches</b> <span id="pr-matches"></span></div>`);
          if (!svcFlows.length && draft.service) draft.flow = '';
          count();
        };
        dlg.el.addEventListener('input', e => {
          if (e.target.matches('[data-name]')) draft.name = e.target.value;
          const f = editing; if (!f) return;
          if (e.target.matches('[data-num]')) { const n = parseFloat(e.target.value); draft.conditions = put(draft.conditions, f, Number.isFinite(n) ? n : null); count(); }
          if (e.target.matches('[data-words]')) { draft.conditions = put(draft.conditions, f, e.target.value.split(',').map(s => s.trim()).filter(Boolean)); count(); }
        });
        dlg.el.addEventListener('change', e => {
          if (e.target.matches('[data-when]')) draft.when = e.target.value;
          if (e.target.matches('[data-on]')) draft.enabled = e.target.checked;
          if (e.target.matches('[data-flow]')) { const [s, f] = e.target.value.split('|'); draft.service = s; draft.flow = f; }
        });
        dlg.el.addEventListener('click', async e => {
          const t = e.target.closest('button'); if (!t) return;
          if (t.hasAttribute('data-addc')) {
            MQ.menu(t, FIELDS.filter(f => get(draft.conditions, f) == null).map(f => ({ label: f.label, onClick: () => { editing = f; paint(); } })));
          } else if (t.dataset.open) { editing = fieldOf(t.dataset.open); paint(); }
          else if (t.dataset.drop) { draft.conditions = put(draft.conditions, fieldOf(t.dataset.drop), null); if (editing?.key === t.dataset.drop) editing = null; paint(); }
          else if (t.dataset.opt && editing) { const cur = get(draft.conditions, editing) || []; draft.conditions = put(draft.conditions, editing, cur.includes(t.dataset.opt) ? cur.filter(x => x !== t.dataset.opt) : [...cur, t.dataset.opt]); paint(); }
          else if (t.dataset.flagv && editing) { draft.conditions = put(draft.conditions, editing, t.dataset.flagv === 'true'); paint(); }
          else if (t.hasAttribute('data-done')) { editing = null; paint(); }
          else if (t.hasAttribute('data-save')) {
            const r = await MQ.send(rule ? 'PUT' : 'POST', rule ? `/processing/rules/${rule.id}` : '/processing/rules', draft);
            if (r.ok) { dlg.close(); MQ.toast('Saved', 'ok'); rules(); } else failed(r, "Couldn't save rule");
          } else if (t.hasAttribute('data-delete')) {
            const ask = MQ.dialog({ title: 'Delete this rule?', body: html`<p>Its log stays.</p>`, foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--danger" data-yes>Delete rule</button>` });
            $('[data-yes]', ask.el).addEventListener('click', async () => {
              const r = await MQ.send('DELETE', `/processing/rules/${rule.id}`);
              ask.close();
              if (r.ok) { dlg.close(); MQ.toast('Deleted', 'ok'); rules(); } else failed(r, "Couldn't delete rule");
            });
          }
        });
        paint();
      }

      const TABS = { runs, flows, worker, libraries, rules };
      MQ.tabs.mount($('#tabs', root), [
        { id: 'runs', label: 'Runs', count: summary.counts?.open || 0, tone: summary.counts?.stuck ? 'warn' : '' },
        { id: 'flows', label: 'Flows' },
        { id: 'worker', label: 'Worker' },
        { id: 'libraries', label: 'Libraries' },
        { id: 'rules', label: 'Rules' },
      ], tab => { shownTab = tab; view.onclick = null; view.onchange = null; TABS[tab](); });
    },
  });
})();
