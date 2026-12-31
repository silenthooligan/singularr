/* Processing: the processing services on one page. Runs (as Activity shows them), Flows (the
   processing controller's flows: the table and each flow's page, js/flows.js), Worker (nodes with their
   limits, what each worker is on, the queue, the server's resources and history), Libraries (each with its
   folder, its flow and folder watching) and Rules (Singularr's own processing rules, each with its log). A
   control that changes a service is drawn as one that cannot act until the service has write access; rules
   are Singularr's own and save for real.
   Records: GET /api/v1/processing, /processing/flows (js/flows.js), /processing/workers/{id},
   /processing/rules and their log. */
(() => {
  'use strict';
  const { html, raw, icon, fmt, $, $$ } = MQ;
  const P = () => MQ.proc;

  /* ------------------------------------------------------------ words */
  const KINDS = [['transcodeGpu', 'Transcode GPU'], ['transcodeCpu', 'Transcode CPU'], ['healthGpu', 'Health check GPU'], ['healthCpu', 'Health check CPU']];
  const OUTCOME = { shadow: ['Would send', 'info'], wouldQueue: ['Would queue', 'info'], held: ['Held', 'warn'], skipped: ['Skipped', 'mute'], sending: ['Sending', 'info'], unconfirmed: ['Unconfirmed', 'warn'], sent: ['Sent', 'ok'], queued: ['Queued', 'info'], refused: ['Refused', 'bad'], failed: ['Failed', 'bad'] };
  /* A rule on one of Singularr's flows queues runs: its shadow would queue one. */
  const OWN = 'singularr';
  const outcomeOf = (rule, o) => (rule?.service === OWN && o === 'shadow' ? 'wouldQueue' : o);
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
    { key: 'anyAudio', label: 'Any audio track', top: true, options: [['TrueHd', 'TrueHD'], ['DtsX', 'DTS:X'], ['DtsHdMa', 'DTS-HD MA'], ['DtsHdHra', 'DTS-HD HRA'], ['Dts', 'DTS'], ['Flac', 'FLAC'], ['Pcm', 'PCM'], ['Eac3', 'EAC3'], ['Ac3', 'AC3'], ['Aac', 'AAC'], ['Opus', 'Opus']] },
    { key: 'dubFirst', label: 'Dub plays first', flag: true, top: true, not: 'No dub plays first' },
    { key: 'extraDubs', label: 'Extra dubs', flag: true, top: true, not: 'No extra dubs' },
    { key: 'imageSubtitles', label: 'Image subtitles', flag: true, top: true, not: 'No image subtitles' },
    { key: 'unmarkedForced', label: 'Unmarked forced subtitles', flag: true, top: true, not: 'No unmarked forced subtitles' },
    { key: 'group', label: 'Release group', words: true },
    { key: 'title_tag', label: 'Tag', words: true },
    { key: 'libraries', label: 'Library', top: true, libraries: true },
    { key: 'minDemand', label: 'Minimum demand reports', top: true, number: true },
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
    if (f.flag) return v ? f.label : f.not || `Not ${f.label.toLowerCase()}`;
    if (f.key === 'minDemand') return `${v}+ demand ${v === 1 ? 'report' : 'reports'} in 7 days`;
    if (f.number) return `${f.label}: ${v}`;
    if (f.libraries) return `${f.label}: ${v.map(id => (ws.libraries || []).find(l => l.id === id)?.name || id).join(', ')}`;
    if (f.options) return `${f.label}: ${v.map(x => (f.options.find(o => o[0] === x) || [x, x])[1]).join(', ')}`;
    return `${f.label}: ${v.join(', ')}`;
  };
  const conditionChips = (c, ws) => FIELDS.map(f => [f, get(c || {}, f)]).filter(([, v]) => v != null && v !== '' && !(Array.isArray(v) && !v.length));

  const meaningful = v => v != null && v !== '' && (Array.isArray(v) ? v.length > 0 : typeof v === 'object' ? Object.values(v).some(meaningful) : true);
  const extraConditions = c => [
    ...Object.entries(c?.file || {}).filter(([k, v]) => meaningful(v) && !FIELDS.some(f => !f.top && f.key === k)),
    ...Object.entries(c || {}).filter(([k, v]) => k !== 'file' && meaningful(v) && !FIELDS.some(f => f.top && f.key === k)),
  ];
  const describeValue = v => Array.isArray(v) ? v.map(describeValue).join(', ') :
    typeof v === 'object' && v !== null ? Object.entries(v).filter(([, x]) => meaningful(x)).map(([k, x]) => `${k.replaceAll('_', ' ')}: ${describeValue(x)}`).join('; ') : String(v);
  const preserved = c => extraConditions(c).map(([k, v]) => html`<span class="pr-chip">${fmt.cap(k.replaceAll('_', ' '))}: ${describeValue(v)}</span>`);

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
      const result = await P().summary(true);
      const summary = result || { services: [], flows: [], open: [], recent: [], counts: {} };
      const workers = (summary.services || []).filter(s => s.role === 'worker');
      const desktop = matchMedia('(min-width: 901px)').matches;
      const setup = desktop && MQ.permits('settings') ? html`<a class="mq-btn" href="${MQ.to('settings', null, { tab:'integrations', role:'processing' })}">${icon('plug', 'mq-icon--sm')}Tdarr setup</a>` : '';
      root.innerHTML = String(html`<div class="mq-wrap">
        <header class="mq-head"><h1>Processing<span class="mq-head-meta">${MQ.join((summary.services || []).map(s => s.name), ', ')}</span></h1>
          <div class="mq-head-actions">${setup}${!MQ.live || summary.services?.length ? html`<a class="mq-btn mq-btn--ghost" href="${MQ.to('activity', null, { tab: 'processing' })}">${icon('activity', 'mq-icon--sm')}All runs</a>` : ''}</div></header>
        ${desktop ? html`<section class="pg-status" role="status" aria-label="Processing status"></section>` : ''}
        <div id="tabs"></div><div id="view"></div></div>`);
      const view = $('#view', root);
      const workerOf = id => workers.find(w => w.id === id) || workers[0];
      const pages = new Map();
      const setupPage = MQ.processingSetup;
      let flowRead, revision = 0;
      function responseFor(id) {
        if (!pages.has(id)) pages.set(id, setupPage.get(`/processing/workers/${encodeURIComponent(id)}`));
        return pages.get(id);
      }
      const workerPage = async id => {
        if (!MQ.live) return null;
        const r = await responseFor(id);
        return r.ok && r.data?.service?.id === id && Array.isArray(r.data.nodes) ? r.data : null;
      };
      async function overview(tab, current) {
        const host = $('.pg-status',root);
        const w = workerOf(MQ.hash.get('worker'));
        host.textContent = 'Checking processing…';
        const [response, list] = w && MQ.live ? await Promise.all([
          responseFor(w.id), flowRead ||= setupPage.get('/processing/flows'),
        ]) : [];
        if (current !== revision) return;
        const setupTab = tab === 'setup';
        let [label, reason, flow] = setupPage.status(result,w,response,list,setupTab);
        if (flow) {
          const check = await setupPage.previewFlow(w,flow,list.data.controller.roots,response.data);
          if (current !== revision) return;
          if (check.issue) { label = 'Needs setup'; reason = check.issue; }
        }
        const tone = label === 'Off' ? 'mute' : label === 'Ready' ? 'ok' : label === 'Connection unavailable' ? 'bad' : 'warn';
        host.innerHTML = String(html`<strong class="mq-state" data-tone="${tone}"><span class="mq-dot"></span>${label}</strong>
          <p>${reason}${summary.open?.length && label !== 'Ready' ? ' Keep existing runs in view. Check their status before retrying.' : ''}</p>
          ${!setupTab ? html`<a href="#tab=setup" class="mq-link">Setup and guide</a>` : ''}
          <button type="button" class="mq-btn mq-btn--sm" data-recheck>Recheck</button>`);
        $('[data-recheck]',host).onclick = () => location.reload();
        if (!setupTab) return;
        const p = response?.ok && response.data?.service?.id === w?.id && Array.isArray(response.data.nodes) ? response.data : null;
        const flows = list?.ok && Array.isArray(list.data?.flows) ? list.data.flows : [];
        const roots = list?.ok && Array.isArray(list.data?.controller?.roots) ? list.data.controller.roots : [];
        view.innerHTML = String(setupPage.guide(w,p,flows,roots));
        setupPage.bind(view,w,flows,roots,p,issue => {
          if (current !== revision || label !== 'Ready') return;
          const flag = $('strong',host);
          flag.dataset.tone = issue ? 'warn' : tone;
          flag.lastChild.textContent = issue ? 'Needs setup' : label;
          $('p',host).textContent = issue || reason;
        });
      }

      /* ---------------------------------------------------------- runs */
      function runs() {
        if (desktop && !summary.services?.length && !summary.open?.length && !summary.recent?.length) {
          view.innerHTML = String(MQ.empty(result ? 'No runs yet' : 'Runs unavailable', result ? 'Runs appear here when a worker processes a file.' : 'Check the connection and reload Processing.', 'refresh'));
          return;
        }
        runTables([...(summary.open || []), ...(summary.recent || [])], false);
      }

      async function history() {
        const mine = revision;
        const recent = summary.recent || [];
        const r = MQ.live ? await setupPage.get('/processing/runs?state=closed&limit=100') : null;
        if (mine !== revision) return;
        if ([401,403].includes(r?.status)) {
          view.innerHTML = String(MQ.empty('History access denied', 'Ask the owner for Processing access.'));
          return;
        }
        const available = r?.ok && Array.isArray(r.data?.runs);
        runTables(available ? r.data.runs : recent, true, MQ.live && !available);
      }

      function runTables(records, closed, unavailable) {
        const rows = records.map(P().normalize);
        view.innerHTML = String(html`<div class="mq-proc-services">${(summary.services || []).map(s => html`<span>${MQ.stateDot(s.state === 'ok' ? 'available' : s.state === 'warn' ? 'requested' : 'failed', s.name)}<span>${MQ.join([s.version, s.detail], ' · ')}</span></span>`)}</div><div id="pr-queue"></div><div id="runs"></div>`);
        if (closed) {
          $('.mq-proc-services',view).textContent = unavailable ? 'History unavailable. Showing the latest known results.' :
            'Recent completed and failed runs. Open a run to inspect steps and verification.';
        } else queue($('#pr-queue', view));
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
        const locked = desktop && !MQ.permits('processing','singularr','queue');
        const key = { hand: 'hand', rule: 'rule', batch: 'batch' };
        host.innerHTML = String(html`<section class="pr-card"><header><b>Queue</b><small>${MQ.join([`${q.inAll} in the worker at most`, q.settings.paused ? 'Paused' : ''], ' · ')}</small>
          <button type="button" class="mq-btn mq-btn--sm" data-pause-all="${q.settings.paused ? '0' : '1'}">${q.settings.paused ? 'Resume' : 'Pause'}</button></header>
          ${MQ.kv([...q.classes.map(c => [CLASS_WORDS[c.class] || c.class, html`${MQ.join([`${c.inTdarr} of ${c.limit} in the worker`, c.queued.length ? `${c.queued.length} queued` : '', c.paused ? 'Paused' : ''], ' · ')} <button type="button" class="mq-btn mq-btn--sm mq-btn--ghost" data-pause="${key[c.class]}" data-to="${c.paused ? '0' : '1'}">${c.paused ? 'Resume' : 'Pause'}</button>`]),
            ...(q.retained?.files ? [['Replaced originals', MQ.join([`${fmt.num(q.retained.files)} ${q.retained.files === 1 ? 'file' : 'files'}`, fmt.size(q.retained.bytes), q.retained.keep ? `Kept ${P().span(q.retained.keep)}` : 'Kept until a time is set'], ' · ')]] : []),
            ...(q.kept?.runs ? [['Kept outputs', MQ.join([`${fmt.num(q.kept.runs)} ${q.kept.runs === 1 ? 'run' : 'runs'}`, fmt.size(q.kept.bytes)], ' · ')]] : [])])}</section>`);
        if (locked) {
          for (const button of $$('button',host)) { button.disabled = true; button.dataset.tip = 'Needs Processing queue access'; }
          return;
        }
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
      /* The processing controller's flows (js/flows.js): the table, or a flow's page as a state of this tab
         (#tab=flows&flow=<key>, its tab after `part`, its selected step after `item`). */
      const flowsCtx = { here: () => shownTab === 'flows', workspace: ws };
      async function flows() {
        const key = MQ.hash.get('flow');
        view.onclick = null;
        if (key) await MQ.flows.page(view, key, flowsCtx); else await MQ.flows.list(view, flowsCtx);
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
        const mine = revision;
        const page = await workerPage(w.id);
        if (mine !== revision) return;
        if (!page) { view.innerHTML = String(MQ.empty(MQ.live ? "Couldn't load worker" : 'Not available', '', 'alert')); return; }
        const can = action => may(page, action) && (!desktop || MQ.permits('processing', w.id, action)); const name = w.name;
        const node = n => html`<div class="pr-node" data-node="${n.id}">
          <div class="pr-node-head"><b>${n.name}</b>${n.paused ? MQ.badge('attention', 'Paused') : ''}<span class="mq-spacer"></span>${btn(n.paused ? 'Resume' : 'Pause', `data-pause="${n.paused ? '0' : '1'}"`, can('pause'), name)}</div>
          <div class="pr-limits">${KINDS.map(([k, label]) => html`<div class="pr-limit"><span>${label}</span><span class="pr-step">
            <button type="button" class="mq-btn mq-btn--sm mq-btn--icon" data-limit="${k}" data-to="${(n.limits?.[k] || 0) - 1}" aria-label="Fewer workers"${raw(can('limits') && (n.limits?.[k] || 0) > 0 ? '' : need(name))}>${icon('minus', 'mq-icon--sm')}</button>
            <b class="num">${n.limits?.[k] ?? 0}</b>
            <button type="button" class="mq-btn mq-btn--sm mq-btn--icon" data-limit="${k}" data-to="${(n.limits?.[k] || 0) + 1}" aria-label="More workers"${raw(can('limits') ? '' : need(name))}>${icon('plus', 'mq-icon--sm')}</button></span></div>`)}</div>
          <div class="pr-busy">${(n.workers || []).length ? n.workers.map(b => html`<div class="pr-busy-row"><span><code>${b.file ? b.file.split(/[\\/]/).pop() : ''}</code> <span class="pr-meta">${MQ.join([b.status, b.kind], ' · ')}</span></span>
            <span>${MQ.progress(b.percent || 0, 'proc')}</span>${btn('Cancel file', `data-cancel="${MQ.esc(b.id || '')}" data-job="${MQ.esc(b.job || '')}"`, can('cancel') && b.id, name)}</div>`) : html`<span class="pr-meta">No worker busy</span>`}</div></div>`;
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
          pages.delete(w.id);
          if (desktop) overview(shownTab, ++revision);
          worker();
        };
      }

      /* ----------------------------------------------------- libraries */
      async function libraries() {
        const w = workerOf(MQ.hash.get('worker'));
        if (!w) { view.innerHTML = String(MQ.empty('No libraries')); return; }
        const mine = revision;
        const page = await workerPage(w.id);
        if (mine !== revision) return;
        const can = action => may(page, action) && (!desktop || MQ.permits('processing', w.id, action)); const name = w.name;
        if (desktop && MQ.live && !page) {
          view.innerHTML = String(MQ.empty('Worker libraries unavailable','Check your Processing access and the worker connection.'));
          return;
        }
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
            { key: 'scan', label: '', sort: false, td: 'c-actions', render: l => (ofFlow(l) ? '' : btn('Scan', `data-scan="${MQ.esc(l.id)}"`, can('scan'), name)) },
          ] });
        const at = id => `/processing/workers/${encodeURIComponent(w.id)}/libraries/${encodeURIComponent(id)}`;
        /* A control shows the server's state on any no; a follow that ended says nothing. What it shows is what the
           change asked once it took place (`keep`), the state before every change on a no (`undo`): never what the
           control happens to show when an answer comes. */
        const done = (r, word, keep, undo) => {
          if (!r) return;
          if (!r.ok) { failed(r, `Couldn't ${word}`); undo(); return; }
          keep(); MQ.toast('Saved', 'ok'); pages.delete(w.id);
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
      /* Singularr's own flows come first in a rule's target: a rule on one queues runs of it. */
      let ownFlows = [];
      const targetFlows = id => (id === OWN ? ownFlows.map(f => ({ id: f.key, label: f.name })) : flowsFor(id));
      let lastRuleRun = null;
      function receipt(run) {
        const total = reasons => Object.values(reasons).reduce((sum, n) => sum + n, 0);
        const details = (label, reasons) => {
          if (!reasons || !total(reasons)) return '';
          const counts = Object.entries(reasons).map(([why, n]) => `${why} (${fmt.num(n)})`);
          return html`<div class="pr-meta">${label} · ${counts.join(' · ')}</div>`;
        };
        const summary = MQ.join([
          `${fmt.num(run.matched)} matched`, `${fmt.num(run.logged)} checked`, `${fmt.num(run.sent)} queued`,
          run.skipped && `${fmt.num(total(run.skipped))} skipped`, run.held && `${fmt.num(total(run.held))} held`,
          run.left ? `about ${fmt.num(run.left)} left to check` : 'Sweep complete',
        ], ' · ');
        return html`<section class="mq-panel pr-receipt" aria-label="Last rule run">
          <strong>${run.name}</strong><div role="status">${summary}
            ${details('Skipped', run.skipped)}${details('Held', run.held)}
          </div>
          <button type="button" class="mq-btn mq-btn--sm" data-log="${run.id}">View rule log</button>
        </section>`;
      }
      /* When a rule runs. A library rule keeps a number of files open and goes on by itself. */
      const WHEN = { import: 'On import', request: 'On request', library: 'Through the library' };
      const AT_ONCE = { least: 1, most: 40, first: 5 };
      const atOnceValid = n => Number.isInteger(n) && n >= AT_ONCE.least && n <= AT_ONCE.most;
      const progress = r => {
        const at = r.library;
        if (r.when !== 'library' || !at) return '';
        const held = Object.entries(at.held || {});
        const line = !r.enabled ? `${fmt.num(r.atOnce)} at the same time` : MQ.join([
          `${fmt.num(at.open)} of ${fmt.num(r.atOnce)} open`,
          at.waits ? `Waiting: ${at.waits}` : at.left ? `about ${fmt.num(at.left)} left` : at.ended ? `Library checked ${fmt.rel(at.ended)}` : '',
        ], ' · ');
        return html`<span class="pr-meta" data-library>${line}</span>
          ${r.enabled && held.length ? html`<details class="pr-meta"><summary>${MQ.plural(held.reduce((n, [, k]) => n + k, 0), 'file')} not started</summary><ul>${held.map(([why, n]) => html`<li>${why}: ${fmt.num(n)}</li>`)}</ul></details>` : ''}`;
      };
      async function rules() {
        const [list, own] = MQ.live ? await Promise.all([MQ.api('/processing/rules'), MQ.api('/processing/flows')]) : [null, null];
        ownFlows = own?.flows || [];
        if (shownTab !== 'rules') return;
        const all = list?.rules || [];
        if (lastRuleRun && !all.some(r => r.id === lastRuleRun.id && r.version === lastRuleRun.version)) lastRuleRun = null;
        const editRules = !desktop || MQ.permits('processing',OWN,'rules');
        const denied = ' aria-disabled="true" data-tip="Needs Processing rules access"';
        const grant = r => r.canRun ?? may((ws.integrations || []).find(i => i.id === r.service), 'send');
        const card = r => html`<article class="pr-card" data-rule="${r.id}"><header><b>${r.name}</b>${r.enabled ? MQ.badge('available', 'On') : html`<span class="mq-badge" data-tone="mute">Off</span>`}</header><div>
          <span class="pr-meta">${MQ.join([WHEN[r.when] || r.when, `${r.serviceName}, ${r.flowLabel}`, `version ${r.version}`], ' · ')}</span>
          ${progress(r)}
          <div class="pr-chips">${conditionChips(r.conditions, ws).map(([f, v]) => html`<span class="pr-chip">${chipText(f, v, ws)}</span>`)}${preserved(r.conditions)}</div>
          <span class="pr-meta">${MQ.join(Object.entries(r.counts || {}).filter(([, n]) => n).map(([k, n]) => `${fmt.num(n)} ${(OUTCOME[outcomeOf(r, k)] || [k])[0].toLowerCase()}`), ' · ') || 'No matches'}</span>
          <div class="mq-row"><button type="button" class="mq-btn mq-btn--sm" data-edit="${r.id}"${raw(editRules ? '' : denied)}>Edit</button><button type="button" class="mq-btn mq-btn--sm mq-btn--ghost" data-log="${r.id}">View log</button>${r.when === 'request' && r.enabled ? html`<button type="button" class="mq-btn mq-btn--sm mq-btn--ghost" data-run="${r.id}"${raw(grant(r) ? '' : ` aria-disabled="true" data-tip="${r.service === OWN ? 'Run access is required for this rule' : 'Send access is required for this rule'}"`)}>${lastRuleRun?.id === r.id && lastRuleRun.left ? 'Run next batch' : 'Run now'}</button>` : ''}</div></div></article>`;
        view.innerHTML = String(html`<div class="mq-toolbar"><span class="mq-spacer"></span><button type="button" class="mq-btn mq-btn--primary" data-add${raw(!editRules ? denied : MQ.live && (ownFlows.length || services.length) ? '' : ` aria-disabled="true" data-tip="Not available"`)}>${icon('plus', 'mq-icon--sm')}Add rule</button></div>
          ${!editRules ? html`<p class="muted">Editing requires Processing rules access. You can still view the log.</p>` : ''}
          ${lastRuleRun ? receipt(lastRuleRun) : ''}
          ${all.length ? html`<div class="pr-cards">${all.map(card)}</div>` : MQ.empty('No rules')}`);
        view.onclick = async e => {
          const t = e.target.closest('button'); if (!t || t.getAttribute('aria-disabled') === 'true') return;
          if (t.hasAttribute('data-add')) editor(null);
          else if (t.dataset.edit) editor(all.find(r => String(r.id) === t.dataset.edit));
          else if (t.dataset.log) {
            const rule = all.find(r => String(r.id) === t.dataset.log);
            if (rule) log(rule);
          }
          else if (t.dataset.run) {
            const rule = all.find(r => String(r.id) === t.dataset.run);
            if (!rule || t.disabled) return;
            const label = t.textContent;
            t.disabled = true;
            t.textContent = 'Evaluating…';
            try {
              const r = await MQ.send('POST', `/processing/rules/${rule.id}/run`);
              if (!r.ok) { failed(r, "Couldn't run rule"); return; }
              lastRuleRun = { ...r.data, id: rule.id, name: rule.name, version: rule.version };
              if (shownTab === 'rules') await rules();
            } finally {
              t.disabled = false;
              t.textContent = label;
            }
          }
        };
      }

      /* A rule's log in a drawer: what it sent and would have sent, next to what the service did. */
      async function log(rule, before = '') {
        const d = MQ.drawer({ title: rule.name, label: rule.name, wide: true,
          sub: WHEN[rule.when] || rule.when,
          body: html`<div role="status">Loading log…</div>` });
        const body = $('.mq-drawer-body', d.el);
        const query = before ? `?before=${encodeURIComponent(before)}` : '';
        const page = await MQ.api(`/processing/rules/${rule.id}/log${query}`);
        if (MQ.drawer.current !== d || !d.el.isConnected || shownTab !== 'rules') return;
        if (!Array.isArray(page?.entries)) {
          body.innerHTML = String(html`<p role="alert">Couldn't load this part of the rule log.</p>
            <button type="button" class="mq-btn" data-reload-log>Retry</button>`);
          $('[data-reload-log]', body).onclick = () => log(rule, before);
          return;
        }
        const entries = page.entries;
        body.innerHTML = String(html`<div id="pr-log"></div><div class="mq-row pr-log-nav">
          ${before ? html`<button type="button" class="mq-btn mq-btn--sm" data-log-newest>Newest entries</button>` : ''}
          ${page.nextBefore ? html`<button type="button" class="mq-btn mq-btn--sm" data-log-older>Older entries</button>` : ''}</div>`);
        /* A send not confirmed holds its file: the row offers Mark not sent alone. Marked, the file is free and the
           row offers Send: the send dialog, a click each time. It opens with the whole title record: its line of the
           file's last run shows. A title that does not load opens nothing. */
        d.el.addEventListener('click', async e => {
          if (e.target.closest('[data-log-newest], [data-log-older]')) {
            const next = e.target.closest('[data-log-older]') ? page.nextBefore : '';
            await log(rule, next);
            return;
          }
          const retry = e.target.closest('[data-retry-import]');
          if (retry && !retry.disabled) {
            const receipt = retry.dataset.retryImport;
            if (!entries.some(x => x.retryEntry === receipt)) return;
            retry.disabled = true;
            retry.textContent = 'Checking…';
            const r = await MQ.send('POST', `/processing/rules/${rule.id}/log/${encodeURIComponent(receipt)}/retry`);
            if (!r.ok) {
              retry.disabled = false;
              retry.textContent = 'Retry import';
              const message = r.status === 409 && typeof r.data?.detail === 'string'
                ? r.data.detail : "Couldn't retry the import. Refresh the log before trying again.";
              MQ.toast(message, 'bad');
              return;
            }
            MQ.toast('Import queued', 'ok');
            if (MQ.drawer.current === d && shownTab === 'rules') await log(rule);
            if (shownTab === 'rules') await rules();
            return;
          }
          const n = e.target.closest('[data-notsent]');
          if (n) { MQ.notSent(n.dataset.notsent, () => log(rule), 'Rules can send this file again.'); return; }
          const b = e.target.closest('[data-resend]'); if (!b) return;
          const x = entries.find(y => y.path === b.dataset.resend); if (!x) return;
          const t = x.title?.id ? await MQ.title(x.title.id).catch(() => null) : null;
          if (!t) { MQ.toast("Couldn't load title", 'bad'); return; }
          const held = (t.library?.editions || []).flatMap(ed => ed.files || []).find(file => file.fileName === x.file);
          MQ.proc.send(t, held || { fileName: x.file });
        });
        MQ.table($('#pr-log', d.el), { id: 'pr-log-entries', rows: entries, toolbar: false, pageSize: 0, empty: { title: 'No matches' },
          columns: [
            { key: 'at', label: 'Date', type: 'rel', always: true, cls: 'c-dim' },
            { key: 'file', label: 'File', cls: 'c-wrap', render: x => html`<span class="mq-cell-two"><b>${x.title?.title || x.file}</b>${x.retryEntry && x.path ? html`<small class="mono pr-log-path">${x.path}</small>` : x.title?.title ? html`<small class="mono">${x.file}</small>` : ''}</span>` },
            { key: 'outcome', label: 'Status', cls: 'c-wrap', render: x => html`<span class="pr-log-result">${outcome(x.attention ? 'unconfirmed' : outcomeOf(rule, x.outcome))}${x.detail ? html` <span class="pr-meta">${x.detail}</span>` : ''}${x.retryEntry && rule.enabled && rule.canRun && rule.when === 'import' && rule.service === OWN ? html` <button type="button" class="mq-btn mq-btn--sm" data-retry-import="${x.retryEntry}">Retry import</button>` : ''}${x.attention && x.act ? html` <button type="button" class="mq-btn mq-btn--sm" data-notsent="${x.act}">Mark not sent</button>` : ''}${x.markedNotSent ? html` <button type="button" class="mq-btn mq-btn--sm" data-resend="${x.path}">Send</button>` : ''}</span>` },
            { key: 'serviceDid', label: 'Service run', render: x => (x.serviceDid ? html`<span class="mq-cell-two"><b>${x.serviceDid.flow}</b><small>${MQ.join([P().word({ state: x.serviceDid.state }), x.serviceDid.trigger], ' · ')}</small></span>` : html`<span class="faint">None</span>`) },
            { key: 'evidence', label: 'Why', cls: 'hide-md c-dim c-wrap' },
          ] });
      }

      /* The editor: name, when, flow, conditions as chips with the live match count beside them. */
      function editor(rule) {
        const svc0 = rule?.service || (ownFlows.length ? OWN : services[0]?.id) || '';
        let draft = { name: rule?.name || '', enabled: !!rule?.enabled, when: rule?.when || 'import', atOnce: rule?.atOnce ?? AT_ONCE.first, service: svc0, flow: rule?.flow || targetFlows(svc0)[0]?.id || '', conditions: rule?.conditions ? JSON.parse(JSON.stringify(rule.conditions)) : { file: {} } };
        let editing = null;
        const dlg = MQ.dialog({ title: rule ? 'Edit rule' : 'Add rule', wide: true, body: html`<div class="pr-editor" id="pr-ed"></div>`,
          foot: html`${rule ? html`<button type="button" class="mq-btn mq-btn--danger" data-delete>Delete rule</button>` : ''}<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-save>Save</button>` });
        const host = $('#pr-ed', dlg.el);
        let timer = 0;
        let revision = 0;
        const effect = () => {
          const flow = targetFlows(draft.service).find(f => f.id === draft.flow);
          const target = $('#pr-effect', host);
          const action = draft.service === OWN ? 'queue' : 'send';
          const next = draft.when === 'request' ? 'Save, then Run now' : draft.when === 'library' ? 'Save to start' : 'Save for new imports';
          target.textContent = flow ? [(draft.enabled ? fmt.cap(action) : 'Would ' + action) + ' eligible files', flow.label || flow.id,
            draft.enabled ? next : 'Off · Turn on to run'].join(' · ') : 'Select a flow';
        };
        const count = () => {
          const current = ++revision;
          clearTimeout(timer);
          const slot = $('#pr-matches', host);
          if (!slot) return;
          effect();
          const demand = $('[data-field="minDemand"] input', host);
          const most = $('[data-at-once]', host);
          const crowded = !!most && !atOnceValid(most.valueAsNumber);
          if (most) most.setAttribute('aria-invalid', String(crowded));
          const invalid = !!demand && !demand.validity.valid;
          // Keep the previous condition until a valid edit or an explicit removal.
          for (const button of dlg.el.querySelectorAll('[data-save], [data-done], [data-addc], [data-open], [data-drop]')) {
            button.disabled = (invalid && button.dataset.drop !== 'minDemand') || (crowded && button.hasAttribute('data-save'));
          }
          if (demand) demand.setAttribute('aria-invalid', String(invalid));
          if (invalid) {
            slot.textContent = 'Enter a whole number from 1 to 4,294,967,295';
            return;
          }
          if (!meaningful(draft.conditions)) {
            slot.textContent = 'Add a condition to preview matching files.';
            return;
          }
          slot.textContent = 'Checking library…';
          timer = setTimeout(async () => {
            if (!slot.isConnected) return;
            const r = await MQ.send('POST', '/processing/rules/preview', { conditions: draft.conditions });
            if (current !== revision || !slot.isConnected) return;
            if (!r.ok) {
              slot.innerHTML = String(html`<span role="alert">${r.data?.detail || "Couldn't load preview"}</span> <button type="button" class="mq-btn mq-btn--sm" data-retry-preview>Retry</button>`);
              return;
            }
            const { count: total, files = [] } = r.data;
            if (!total) { slot.textContent = 'No library files match these conditions.'; return; }
            slot.innerHTML = String(html`<b class="pr-count" role="status">${MQ.plural(total, 'matching file')}</b>
              <details class="pr-preview"><summary>${files.length < total ? `Inspect first ${fmt.num(files.length)} files` : 'Inspect matching files'}</summary>
              <ul class="pr-matches">${files.map(f => html`<li><strong>${f.title?.title || f.file}</strong>
                <small>${MQ.join([f.title?.kind === 'movie' ? 'Movie' : f.title?.kind === 'show' ? 'Show' : '', f.library, f.size ? fmt.size(f.size) : ''], ' · ')}</small>
                <code>${f.file}</code><span>${f.evidence}</span></li>`)}</ul></details>`);
          }, 300);
        };
        const fieldEditor = f => {
          const v = get(draft.conditions, f);
          if (f.flag) return html`<div class="pr-options"><button type="button" class="mq-chip" data-flagv="true" aria-pressed="${v === true}">${f.label}</button><button type="button" class="mq-chip" data-flagv="false" aria-pressed="${v === false}">${f.not || `Not ${f.label.toLowerCase()}`}</button></div>`;
          if (f.key === 'minDemand') return html`<input class="mq-input" type="number" min="1" max="4294967295" step="1" required data-num value="${v ?? ''}" aria-label="${f.label}" aria-describedby="pr-demand-help">
            <small id="pr-demand-help">Reports per title in the last 7 days</small>
            <button type="button" class="mq-btn mq-btn--sm" data-drop="minDemand">Remove demand condition</button>`;
          if (f.number) return html`<input class="mq-input" type="number" min="0" step="0.1" data-num value="${v ?? ''}" aria-label="${f.label}">`;
          if (f.words) return html`<input class="mq-input" data-words value="${(v || []).join(', ')}" aria-label="${f.label}" placeholder="Comma separated">`;
          const options = f.libraries ? (ws.libraries || []).map(l => [l.id, l.name]) : f.options;
          return html`<div class="pr-options">${options.map(([id, label]) => html`<button type="button" class="mq-chip" data-opt="${id}" aria-pressed="${(v || []).includes(id)}">${label}</button>`)}</div>`;
        };
        const paint = () => {
          const chips = conditionChips(draft.conditions, ws);
          const svcFlows = targetFlows(draft.service);
          const targets = [...(ownFlows.length ? [{ id: OWN, name: 'Singularr' }] : []), ...services];
          host.innerHTML = String(html`
            <label>Name<input class="mq-input" data-name value="${draft.name}" maxlength="120"></label>
            <label>Runs<select class="mq-select" data-when><option value="import"${raw(draft.when === 'import' ? ' selected' : '')}>On import</option><option value="request"${raw(draft.when === 'request' ? ' selected' : '')}>On request</option><option value="library"${raw(draft.when === 'library' ? ' selected' : '')}>Through the library</option></select></label>
            ${draft.when === 'library' ? html`<div><label>At the same time<input class="mq-input" type="number" min="${AT_ONCE.least}" max="${AT_ONCE.most}" step="1" required data-at-once value="${draft.atOnce ?? ''}" aria-describedby="pr-at-once-help"></label>
              <small id="pr-at-once-help">1 to 40 files. The next one starts when one is done.</small></div>` : ''}
            <label>Flow<select class="mq-select" data-flow>${targets.map(s => html`<optgroup label="${s.name}">${targetFlows(s.id).map(f => html`<option value="${s.id}|${f.id}"${raw(s.id === draft.service && f.id === draft.flow ? ' selected' : '')}>${f.label || f.id}</option>`)}</optgroup>`)}</select></label>
            <label class="mq-row"><input type="checkbox" class="mq-switch" data-on${raw(draft.enabled ? ' checked' : '')}><span>On</span></label>
            <div><b>Conditions</b><div class="pr-chips">${chips.map(([f, v]) => html`<span class="pr-chip"><button type="button" class="mq-link" data-open="${f.key}">${chipText(f, v, ws)}</button><button type="button" data-drop="${f.key}" aria-label="Remove condition">${icon('x', 'mq-icon--sm')}</button></span>`)}${preserved(draft.conditions)}
              <button type="button" class="mq-btn mq-btn--sm mq-btn--ghost" data-addc>${icon('plus', 'mq-icon--sm')}Add condition</button></div></div>
            ${editing ? html`<div class="pr-field" data-field="${editing.key}"><b>${editing.label}</b>${fieldEditor(editing)}<div class="mq-row"><button type="button" class="mq-btn mq-btn--sm" data-done>Done</button></div></div>` : ''}
            <section aria-label="Rule preview"><b>Rule preview</b><div id="pr-effect"></div><div id="pr-matches" aria-live="polite"></div></section>`);
          if (!svcFlows.length && draft.service) draft.flow = '';
          count();
        };
        dlg.el.addEventListener('input', e => {
          if (e.target.matches('[data-name]')) draft.name = e.target.value;
          if (e.target.matches('[data-at-once]')) {
            const n = e.target.valueAsNumber;
            if (atOnceValid(n)) draft.atOnce = n;
            count();
          }
          const f = editing; if (!f) return;
          if (e.target.matches('[data-num]')) {
            const n = e.target.valueAsNumber;
            if (f.key !== 'minDemand' || e.target.validity.valid) {
              draft.conditions = put(draft.conditions, f, Number.isFinite(n) ? n : null);
            }
            count();
          }
          if (e.target.matches('[data-words]')) { draft.conditions = put(draft.conditions, f, e.target.value.split(',').map(s => s.trim()).filter(Boolean)); count(); }
        });
        dlg.el.addEventListener('change', e => {
          if (e.target.matches('[data-when]')) {
            draft.when = e.target.value;
            paint();
            $('[data-when]', host).focus();
            return;
          }
          if (e.target.matches('[data-on]')) draft.enabled = e.target.checked;
          if (e.target.matches('[data-flow]')) { const [s, f] = e.target.value.split('|'); draft.service = s; draft.flow = f; }
          effect();
        });
        dlg.el.addEventListener('click', async e => {
          const t = e.target.closest('button'); if (!t) return;
          if (t.disabled) return;
          if (t.hasAttribute('data-retry-preview')) { count(); return; }
          if (t.hasAttribute('data-addc')) {
            MQ.menu(t, FIELDS.filter(f => get(draft.conditions, f) == null).map(f => ({ label: f.label, onClick: () => { editing = f; paint(); } })));
          } else if (t.dataset.open) { editing = fieldOf(t.dataset.open); paint(); }
          else if (t.dataset.drop) { draft.conditions = put(draft.conditions, fieldOf(t.dataset.drop), null); if (editing?.key === t.dataset.drop) editing = null; paint(); }
          else if (t.dataset.opt && editing) { const cur = get(draft.conditions, editing) || []; draft.conditions = put(draft.conditions, editing, cur.includes(t.dataset.opt) ? cur.filter(x => x !== t.dataset.opt) : [...cur, t.dataset.opt]); paint(); }
          else if (t.dataset.flagv && editing) { draft.conditions = put(draft.conditions, editing, t.dataset.flagv === 'true'); paint(); }
          else if (t.hasAttribute('data-done')) { editing = null; paint(); }
          else if (t.hasAttribute('data-save')) {
            const r = await MQ.send(rule ? 'PUT' : 'POST', rule ? `/processing/rules/${rule.id}` : '/processing/rules', { ...draft, atOnce: draft.when === 'library' ? draft.atOnce : undefined });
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

      let selectedWorker = MQ.hash.get('worker');
      addEventListener('mq:hash', () => {
        const choice = MQ.hash.get('worker');
        if (choice === selectedWorker) return;
        selectedWorker = choice;
        if (desktop && workers.length > 1 && ['worker','libraries','setup'].includes(shownTab)) {
          view.replaceChildren();
          overview(shownTab, ++revision);
          TABS[shownTab]();
        }
      });
      const TABS = { runs, flows, worker, libraries, rules, history, setup: () => {} };
      MQ.tabs.mount($('#tabs', root), [
        { id: 'runs', label: desktop ? 'Queue' : 'Runs', count: summary.counts?.open || 0, tone: summary.counts?.stuck ? 'warn' : '' },
        ...(desktop ? [{id:'setup', label:'Setup and guide'}] : [{id:'flows', label:'Flows'}]),
        { id: 'worker', label: desktop ? 'Nodes' : 'Worker' },
        { id: 'libraries', label: 'Libraries' },
        ...(desktop ? [{id:'flows', label:'Flows'}] : []),
        { id: 'rules', label: 'Rules' },
        ...(desktop ? [{id:'history', label:'History'}] : []),
      ], tab => {
        shownTab = tab;
        view.onclick = null;
        view.onchange = null;
        view.replaceChildren();
        revision++;
        if (desktop) overview(tab, revision);
        TABS[tab]();
      });
    },
  });
})();
