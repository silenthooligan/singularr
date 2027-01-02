/* Processing: what a processing service did to a file after its import, and the hand-off to it.

   A processing service rewrites files (a transcoder, or a bridge in front of one). Singularr reads its
   runs: one run is one file sent through one flow. A run is open (waiting, working, verifying) or
   closed (imported, failed, refused, cleared, staged again). The records are the server's
   (GET /api/v1/processing, /processing/runs, and `processing` on a title record); this file words
   and draws them the same way on every page.

   MQ.proc = { summary(), runs(query), isOpen(run), isDone(run), word(run), mark(run), change(run), span(seconds),
               sentence(run), drawer(run, opts), send(title, file), columns(kind), normalize(run) } */
(() => {
  'use strict';
  const { html, raw, icon, fmt, $, $$ } = MQ;

  /* A run's state in words, with its tone. */
  const STATES = {
    staged: ['Waiting', 'proc'], working: ['Working', 'proc'], verifying: ['Verifying', 'proc'],
    imported: ['Imported', 'ok'], failed: ['Failed', 'bad'], refused: ['Refused', 'bad'],
    pruned: ['Cleared', 'mute'], superseded: ['Superseded', 'mute'],
    /* The processing controller's own: queued in Singularr, waiting in the worker, handing back, closed. */
    queued: ['Queued', 'info'], waiting: ['Waiting', 'proc'], handing_back: ['Importing', 'proc'],
    checked: ['Tdarr check passed', 'ok'], placed: ['Completed', 'ok'], not_needed: ['Completed', 'mute'], cancelled: ['Canceled', 'mute'],
  };
  const OPEN = ['staged', 'working', 'verifying', 'queued', 'waiting', 'handing_back'];
  const isOpen = r => OPEN.includes(r.state);
  /* The result is in the library: a manager imported it, or Singularr placed it. */
  const isDone = r => r.state === 'imported' || r.state === 'placed';
  const flowHold = r => r?.state === 'staged' && (r.detail === 'Changed in Tdarr' || r.detail === 'Could not check the flow in Tdarr');
  const word = r => r.trial && r.state === 'checked' ? 'Completed' : flowHold(r) ? (r.detail === 'Changed in Tdarr' ? r.detail : 'Check pending') : (STATES[r.state] || [fmt.cap(r.state), 'mute'])[0];
  const tone = r => (flowHold(r) || r.stuck ? 'warn' : (STATES[r.state] || ['', 'mute'])[1]);

  /** Seconds in words: 45 s, 11 min, 1 h 5 min, 8 d. */
  const span = sec => {
    if (sec == null || sec === '') return '';
    const s = Math.max(0, Math.round(sec));
    if (s < 90) return `${s} s`;
    if (s < 5400) return `${Math.round(s / 60)} min`;
    if (s < 172800) { const h = Math.floor(s / 3600); const m = Math.round((s % 3600) / 60); return m ? `${h} h ${m} min` : `${h} h`; }
    return `${Math.round(s / 86400)} d`;
  };
  const sizeAfter = r => r.result?.size ?? r.output?.size ?? null;
  const percent = r => { const a = r.source?.size; const b = sizeAfter(r); return a && b ? Math.round((1 - b / a) * 100) : null; };
  /** "8.21 GB to 3.05 GB (63% smaller)", or '' while there is no output. */
  const change = r => {
    const a = r.source?.size; const b = sizeAfter(r); if (!a || !b) return '';
    const p = percent(r);
    return html`${fmt.size(a)} to ${fmt.size(b)}${p ? html` <span class="muted">(${Math.abs(p)}% ${p > 0 ? 'smaller' : 'larger'})</span>` : ''}`;
  };
  /** The state of a run as a mark: its dot and word, how far a worker is, and whether it is stuck. */
  const hold = r => r.inWorker?.state === 'held' ? fmt.holdUntil(r.inWorker.holdUntil) : '';
  const stuckText = r => hold(r) || r.stuckWhy || '';
  const mark = (r, showHold = true) => html`<span class="mq-proc-mark"><span class="mq-state" data-tone="${tone(r)}"><span class="mq-dot"></span>${word(r)}${r.worker?.percent != null ? html` <span class="num">${Math.round(r.worker.percent)}%</span>` : ''}</span>${r.stuck ? html`<span class="mq-badge" data-tone="warn" data-tip="Open ${span((MQ.now - new Date(r.at)) / 1000)}, no worker">Stuck</span>` : ''}${showHold && hold(r) ? html`<small class="mq-proc-warn">${hold(r)}</small>` : ''}</span>`;
  const flowOf = r => `${r.trial ? 'Trial · ' : ''}${r.flowLabel || r.flow || 'Processing'}`;

  /** One line about a run, for the line under a file. */
  function sentence(r) {
    const by = r.trigger?.label ? html` <span class="muted">· ${r.trigger.label}</span>` : '';
    if (isDone(r)) return html`<b>${flowOf(r)}</b>, ${fmt.date(r.finished || r.updated || r.at, true)}${change(r) ? html`: ${change(r)}` : ''}${r.took ? html`, ${span(r.took)}` : ''}${by}`;
    if (isOpen(r)) {
      const w = r.worker;
      return html`<b>${flowOf(r)}</b>: ${word(r).toLowerCase()} ${span((MQ.now - new Date(r.at)) / 1000)}${w?.percent != null ? html`, ${Math.round(w.percent)}%${w.eta ? html`, ${w.eta} left` : ''}` : ''}${by}${stuckText(r) ? html` <span class="mq-proc-warn">${stuckText(r)}</span>` : r.stuck ? html` <span class="mq-proc-warn">Stuck</span>` : ''}`;
    }
    return html`<b>${flowOf(r)}</b> ${word(r).toLowerCase()} ${fmt.date(r.finished || r.updated || r.at, true)}${r.detail ? html`: ${r.detail}` : ''}${by}`;
  }

  /* ----------------------------------------------------------------- the data */
  let cached;
  /* The last summary read, for words that need a service's name without waiting. */
  let known = {};
  /* A run stays when its service is gone from the settings: it then reads as an earlier service's, never by a raw id. */
  const OWN = { singularr: 'Singularr', tdarr: 'Tdarr' };
  const serviceName = (id, none = '') => !id ? none : known.services?.find(x => x.id === id)?.name || OWN[id] || 'Earlier service';
  /** The processing summary: services, workers, counts, flows, open and recent runs. null when the installation has no processing service (or its server does not read one yet). */
  const summary = (includeEmpty = false) => (cached ||= (MQ.live
    ? MQ.api('/processing').then(j => (Array.isArray(j?.services) ? j : null))
    : MQ.maybe('processing.json')).then(j => { known = j || {}; return j; }).catch(() => null))
    .then(j => (includeEmpty || !MQ.live || j?.services.length ? j : null));
  /** Runs, newest first. query: {state, flow, title, limit}. */
  async function runs(query = {}) {
    if (MQ.live) {
      const p = new URLSearchParams(Object.entries(query).filter(([, v]) => v != null && v !== ''));
      const j = await MQ.api('/processing/runs' + (p.size ? '?' + p : ''));
      return j?.runs || [];
    }
    const s = await summary(); if (!s) return [];
    let all = [...(s.open || []), ...(s.recent || [])].sort((a, b) => (a.at < b.at ? 1 : -1));
    if (query.title) all = all.filter(r => r.title?.id === query.title);
    if (query.flow) all = all.filter(r => r.flow === query.flow);
    if (query.state) all = all.filter(r => (query.state === 'open' ? isOpen(r) : query.state === 'closed' ? !isOpen(r) : r.state === query.state));
    return all;
  }
  /* A run as a table row: its kind (a show when it names an episode or its title is one) and a title to show even when it is linked to none. */
  const nameOf = r => r.source?.file || r.result?.file || r.id;
  const normalize = r => ({
    ...r,
    kind: r.title?.kind || (r.episode ? 'show' : 'movie'),
    title: r.title || { id: null, title: nameOf(r).replace(/\.[a-z0-9]{2,4}$/i, ''), poster: null, unlinked: true },
  });

  /* ---------------------------------------------------------------- the drawer */
  const fileBlock = (label, f, note) => (f ? html`<div class="mq-proc-file"><span>${label}</span><div><code>${f.file || ''}</code><small>${MQ.join([f.size ? fmt.size(f.size) : '', note], ' · ')}</small><small class="mono mq-proc-path">${f.path || ''}</small></div></div>` : '');
  /** A run, in full: what it was, what went in and what came out, each step the service recorded, and where the record comes from. */
  /* The worker's own words for a file, as a state with a tone. */
  const WORKER = { queued: ['Queued', 'proc'], working: ['Working', 'proc'], done: ['Done', 'ok'], failed: ['Failed', 'bad'], notRequired: ['Not needed', 'mute'], held: ['Held', 'warn'], absent: ['No record', 'warn'] };
  /** What the worker says about a run: its library, the flow that library runs (with its steps when the record
      carries them) and, for an open run, where the file stands there. */
  function inWorkerBlock(r) {
    const w = r.inWorker; if (!w || (!w.library && !w.flow && !w.state)) return '';
    const name = serviceName(w.service, 'Worker');
    const st = w.state ? WORKER[w.state] || [fmt.cap(w.state), 'mute'] : null;
    const steps = w.flow?.steps || [];
    return html`<h4>In ${name}</h4>
      ${MQ.kv([
        ['Library', w.library ? html`${w.library.name}${w.library.id ? html` <code class="mq-proc-id">${w.library.id}</code>` : ''}` : ''],
        ['Flow', w.flow ? html`${w.flow.name || w.flow.id}${w.flow.id && w.flow.name ? html` <code class="mq-proc-id">${w.flow.id}</code>` : ''}` : ''],
        ['File status', st ? html`<span class="mq-state" data-tone="${st[1]}"><span class="mq-dot"></span>${hold(r) || st[0]}</span>${w.words && w.words !== st[0] ? html` <span class="muted">${w.words}</span>` : ''}${w.checkedAt ? html` <span class="faint">checked ${fmt.rel(w.checkedAt)}</span>` : ''}` : ''],
      ])}
      ${w.flow?.about || steps.length ? html`<details class="mq-proc-steps"><summary>${MQ.join([w.flow?.about ? 'Description' : '', steps.length ? MQ.plural(steps.length, 'step') : ''], ' · ')}</summary>${w.flow?.about ? html`<p>${w.flow.about}</p>` : ''}${steps.length ? html`<ol>${steps.map(x => html`<li>${x}</li>`)}</ol>` : ''}</details>` : ''}`;
  }
  const message = r => r.detail && !(r.trial && r.state === 'checked') ? html`<div style="margin-top:14px">${runNote(r)}</div>` : '';
  const stuckNote = r => (r.stuck ? html`<div style="margin-top:14px">${MQ.callout(`Stuck ${span((MQ.now - new Date(r.at)) / 1000)}`, stuckText(r), 'warn')}</div>` : '');
  function runNote(r) {
    if (flowHold(r)) {
      const why = r.detail === 'Changed in Tdarr'
        ? 'This file will wait until the flow matches the applied version.'
        : 'Singularr could not check the flow in Tdarr. This file will wait for the next check.';
      return MQ.callout('Run held', why, 'warn', html`<span id="proc-flow-review"></span>`);
    }
    const title = r.state === 'refused' ? 'Refused' : r.state === 'failed' ? 'Failed' : 'Note';
    return MQ.callout(title, r.detail, isOpen(r) || tone(r) === 'ok' ? 'info' : 'bad');
  }
  function trialComparison(c) {
    const data = c?.comparison;
    if (!data) return MQ.callout('Trial', 'Comparison unavailable. Reopen the run to check again.', 'warn');
    const files = [data.source, data.current, data.output];
    const clock = seconds => {
      if (!(seconds > 0)) return 'Unknown';
      const n = Math.round(seconds);
      const two = v => String(v).padStart(2, '0');
      return `${Math.floor(n / 3600)}:${two(Math.floor(n / 60) % 60)}:${two(n % 60)}`;
    };
    const row = (label, value) => html`<tr><th scope="row">${label}</th>${files.map(f => html`<td>${value(f || {})}</td>`)}</tr>`;
    const passed = data.verified === true && c.run?.state === 'checked';
    const waiting = c?.run && isOpen(c.run);
    return html`<h4>Trial comparison</h4>
      <div class="mq-trial">
        <table aria-label="Trial comparison">
          <thead><tr><th scope="col">File</th><th scope="col">Source</th><th scope="col">Current file</th><th scope="col">Trial output</th></tr></thead>
          <tbody>
            ${row('Name', f => f.name || 'Unavailable')}
            ${row('Size', f => f.bytes != null ? html`<span class="num" data-tip="${f.bytes.toLocaleString()} bytes">${fmt.size(f.bytes)}</span>` : 'Unknown')}
            ${row('Duration', f => html`<span class="num">${clock(f.seconds)}</span>`)}
            ${row('Streams', f => f.streams?.length ? f.streams.map(s => html`<span>${s}</span>`) : 'Unknown')}
            ${row('Evidence', f => f.note || (f === data.source ? 'At staging' : 'At verification'))}
          </tbody>
        </table>
        <div class="mq-trial-status">
          <strong class="mq-state" data-tone="${passed ? 'ok' : waiting ? 'info' : 'warn'}"><span class="mq-dot"></span>${passed ? 'Verified' : waiting ? 'Pending' : 'Unverified'}</strong>
          <span>${data.reason || 'Verification evidence unavailable.'}</span>
        </div>
      </div>`;
  }

  function drawer(r, opts = {}) {
    // A list row may predate a retry or a completed verification. Render the whole
    // trial from one detail read, including its heading and available actions.
    if (r.trial && MQ.live && !r.controller) {
      let replaced = false;
      const pending = MQ.drawer({
        title: 'Trial', body: 'Loading trial comparison', wide: true,
        onClose: () => { if (!replaced) opts.onClose?.(); },
      });
      MQ.api('/processing/runs/' + encodeURIComponent(r.id)).then(full => {
        if (!pending.el.isConnected) return;
        if (full?.trial && full.controller) {
          replaced = true;
          drawer(full, opts);
        } else {
          $('.mq-drawer-body', pending.el).textContent = 'Trial details unavailable. Reopen the run to check again.';
        }
      });
      return pending;
    }
    let replacing = false;
    const svc = opts.service || known.services?.find(x => x.id === r.service);
    const before = r.source?.size; const after = sizeAfter(r);
    const p = percent(r);
    const bar = before && after ? html`<div class="mq-proc-bars" aria-hidden="true"><span style="--w:100%"></span><span data-after style="--w:${Math.max(2, Math.min(100, (100 * after) / before)).toFixed(1)}%"></span></div>` : '';
    const d = MQ.drawer({
      title: flowOf(r), label: flowOf(r), wide: true,
      sub: MQ.join([r.title && !r.title.unlinked ? r.title.title : '', r.episode ? fmt.ep(r.episode.season, r.episode.number) : '', fmt.datetime(r.at)], raw(' · ')),
      head: html`<div class="mq-row" style="margin-top:6px"><span id="proc-current">${mark(r, false)}</span>${r.title?.id ? html`<a class="mq-link" style="font-size:13px" href="${MQ.link(r.title.id)}">Open title</a>` : ''}</div>`,
      body: html`
        ${r.trial ? html`<div id="proc-trial">${r.controller ? trialComparison(r.controller) : 'Loading trial comparison'}</div>` : ''}
        <div id="proc-stuck">${stuckNote(r)}</div>
        <div id="proc-message">${message(r)}</div>
        ${r.worker ? html`<h4>Progress</h4><div class="mq-stack">${raw(String(MQ.progress(r.worker.percent || 0, 'proc')).replace('mq-progress"', 'mq-progress mq-progress--lg"'))}${MQ.kv([['Worker', MQ.join([r.worker.node, r.worker.kind], ' · ')], ['Speed', r.worker.fps ? `${Math.round(r.worker.fps)} fps` : ''], ['Time left', r.worker.eta], ['Status', r.worker.status]])}</div>` : ''}
        <h4>Run</h4>
        ${MQ.kv([
          ['Flow', html`${flowOf(r)}${r.flowLabel && r.flow && r.flowLabel !== r.flow ? html` <code class="mq-proc-id">${r.flow}</code>` : ''}`],
          ['Started by', r.trigger ? html`${r.trigger.label}${r.trigger.raw && r.trigger.kind !== 'other' && r.trigger.raw !== r.trigger.label ? html` <code class="mq-proc-id">${r.trigger.raw}</code>` : ''}` : ''],
          ['Started', fmt.datetime(r.at)], ['Finished', r.finished ? fmt.datetime(r.finished) : ''], ['Duration', r.took != null ? span(r.took) : ''],
          ['Size', change(r)],
        ])}
        ${bar}
        <div id="proc-inworker">${inWorkerBlock(r)}</div>
        <h4>Files</h4>
        <div class="mq-proc-files">
          ${fileBlock('Source', r.source, '')}
          ${fileBlock('Output', r.output && (!r.result || r.output.path !== r.result.path) ? r.output : null, '')}
          ${fileBlock('In the library', r.result, '')}
          ${(r.replaced || []).map(x => fileBlock('Replaced', x, x.stillThere ? 'On disk' : 'Removed'))}
        </div>
        ${r.events?.length ? html`<h4>Steps</h4><ol class="mq-timeline">${r.events.map(e => html`<li><time>${fmt.datetime(e.at)}</time><div data-tone="${e.event === 'failed' || e.event === 'refused' ? 'bad' : e.event === 'promoted' ? 'ok' : 'mute'}"><b>${fmt.cap(String(e.event || '').replace(/_/g, ' '))}</b><p>${MQ.join([e.actor, e.note], ' · ')}</p></div></li>`)}</ol>` : ''}
        <div id="proc-controller"></div>
        <h4>Record</h4>
        <p class="mq-proc-src">${MQ.join([svc?.name || serviceName(r.service), html`<code class="mq-proc-id">${String(r.id).split(':').slice(1).join(':') || r.id}</code>`], ' · ')}</p>`,
      foot: html`${MQ.live ? html`<a class="mq-btn" href="/api/v1/processing/runs/${encodeURIComponent(r.id)}" target="_blank" rel="noopener">${icon('api', 'mq-icon--sm')}Open API record</a>` : ''}<span class="mq-spacer"></span><a class="mq-btn mq-btn--ghost" href="${MQ.to('activity', null, { tab: 'processing' })}">All runs${icon('right', 'mq-icon--sm')}</a>`,
      onClose: () => { if (!replacing) opts.onClose?.(); },
    });
    if (r.trial && r.controller) {
      const ctl = $('#proc-controller', d.el);
      ctl.innerHTML = String(controllerBlock(r.controller));
      controllerActions(ctl, r, d, opts, () => {
        replacing = true;
        drawer({ trial: true, id: r.id }, opts);
      });
      return d;
    }
    /* A run from a list carries the worker's library and flow by name; the run's own record adds the flow's
       description and steps. */
    if (MQ.live && r.id) MQ.api('/processing/runs/' + encodeURIComponent(r.id)).then(full => {
      if (!full) return;
      /* The run can leave a hold between the list read and this reply. Draw its status together. */
      if (full.state && full.id === r.id) {
        $('#proc-current', d.el).innerHTML = String(mark(full, false));
        $('#proc-message', d.el).innerHTML = String(message(full));
      }
      const slot = $('#proc-inworker', d.el); if (slot && 'inWorker' in full) slot.innerHTML = String(inWorkerBlock(full));
      const review = $('#proc-flow-review', d.el);
      const run = full.controller?.run;
      if (review && flowHold(run) && run.flow) {
        review.innerHTML = String(html`<a class="mq-btn mq-btn--sm" href="${MQ.to('processing', null, { tab: 'flows', flow: run.flow, part: 'tdarr' })}">Review flow</a>`);
        review.addEventListener('click', () => d.close(), { once: true });
      }
      const note = $('#proc-stuck', d.el); if (note && 'stuck' in full) note.innerHTML = String(stuckNote(full));
      const ctl = $('#proc-controller', d.el); if (ctl && full.controller) { ctl.innerHTML = String(controllerBlock(full.controller)); controllerActions(ctl, full, d, opts); }
    });
    return d;
  }

  /* A run of the processing controller's: the plan's checks with the file's value and verdict, the steps with
     their times and evidence as the toolkit wrote it, the result; Retry after a failure, Cancel before the
     hand-back. */
  /* A step's state in the status words: a skipped step is Completed, with the note that says why. */
  const STEP_WORDS = { done: ['Completed', 'ok'], skipped: ['Completed', 'mute'], working: ['Working', 'proc'], waiting: ['Waiting', 'mute'], failed: ['Failed', 'bad'] };
  const stepWord = s => (STEP_WORDS[s.state] || [fmt.cap(s.state), 'mute']);
  const stepNote = s => {
    const { notes, reason } = s.evidence || {};
    if (s.state === 'skipped') return Array.isArray(notes) && typeof notes[0] === 'string' && notes[0] ? notes[0] : 'Skipped';
    return typeof reason === 'string' ? reason : '';
  };
  /* What an audio step was told of its tracks: each one's tag beside the language heard in it. */
  const speechBlock = heard => {
    const rows = (Array.isArray(heard) ? heard : []).filter(t => t && Number.isInteger(t.index)).map(t => [`Track ${t.index}`,
      MQ.join([!t.tagged || t.tagged === 'und' ? 'No language tag' : `Tagged ${fmt.lang(t.tagged)}`,
        !t.heard ? 'Not listened to' : t.heard === 'und' ? 'No language heard' : `${fmt.lang(t.heard)} heard`], ' · ')]);
    return rows.length ? MQ.kv(rows) : '';
  };
  const code = v => html`<pre class="mq-code">${JSON.stringify(v, null, 2)}</pre>`;
  /* The checks the hand-back made of a verify step's output (tracks agree, video coverage, size share), each with
     its verdict, its value and its bound, and why one failed. A share is written as a percentage, a tolerance in
     seconds. */
  const CHECK_WORDS = { tracks_agree: 'Track tolerance', video_coverage: 'Video coverage', size: 'Size' };
  const measure = (n, unit) => (n == null ? '' : unit === 'share' ? `${+(n * 100).toFixed(1)}%` : `${+Number(n).toFixed(2)} s`);
  const bound = (b, unit) => (b?.at_least != null && b?.at_most != null ? `${measure(b.at_least, unit)} to ${measure(b.at_most, unit)}`
    : b?.at_least != null ? `At least ${measure(b.at_least, unit)}` : b?.at_most != null ? `At most ${measure(b.at_most, unit)}` : '');
  const checksBlock = h => {
    if (!Array.isArray(h?.checks)) return '';
    const rows = h.checks.filter(c => c && typeof c.check === 'string' && Object.hasOwn(CHECK_WORDS, c.check)
      && typeof c.ok === 'boolean'
      && (c.unit === 'seconds' || c.unit === 'share')
      && (Number.isFinite(c.value) || (c.value === null && !c.ok))
      && typeof c.detail === 'string'
      && c.bound && typeof c.bound === 'object' && !Array.isArray(c.bound)
      && (c.bound?.at_least == null || Number.isFinite(c.bound.at_least))
      && (c.bound?.at_most == null || Number.isFinite(c.bound.at_most)));
    if (!rows.length) return '';
    return html`<div class="mq-proc-checks">${MQ.kv(rows.map(c => [
      CHECK_WORDS[c.check],
      html`${c.ok ? stateMark('Passed', 'ok') : stateMark('Failed', 'bad')} ${c.value == null ? html`<span class="faint">Not measured</span>` : html`<span class="num">${measure(c.value, c.unit)}</span>`} <span class="muted">${MQ.join([bound(c.bound, c.unit), c.ok ? '' : c.detail], ' · ')}</span>`,
    ]))}</div>`;
  };
  /* The name and release group, with the scores the manager gave each name tried: the hand-back's when the
     output's streams changed the planned name, else the plan's. */
  const TRIED = { chosen: 'Chosen', below: 'Lower score', not_scored: 'Not scored', last_resort: 'Last resort', only: 'Only release group' };
  function outputBlock(o, again) {
    const n = again || o?.naming; if (!o || (!o.name && !n)) return '';
    const name = again ? again.name : o.name; const group = again ? again.group : o.group;
    return html`<h4>Output</h4>${MQ.kv([
      ['Name', name ? html`<code>${name}</code>` : ''],
      ['Release group', group ? html`${group}${n?.why ? html` <span class="muted">${n.why}</span>` : ''}` : ''],
      ['Source score', n?.source?.score != null ? html`${n.source.score}${n.source.group ? html` <span class="muted">${n.source.group}</span>` : ''}` : ''],
    ])}${n?.tried?.length ? html`<details class="mq-proc-steps"><summary>Scores</summary>${MQ.kv(n.tried.map(t => [t.group || 'None', html`${t.score ?? ''} <span class="muted">${TRIED[t.verdict] || t.verdict}</span>`]))}</details>` : ''}`;
  }
  /* The import of the output: the identity check's verdict, the file the import made, the quality profile after it. */
  const IDENTITY = { match: 'Same file', match_content: 'Same content', imported: 'Imported', unreadable: 'Not readable', size_changed: 'Size changed', another_file: 'Another file', no_file: 'No file', unverified: 'Not verified' };
  const stateMark = (word, tone) => html`<span class="mq-state" data-tone="${tone}"><span class="mq-dot"></span>${word}</span>`;
  /* The profile change's end: done, failed, canceled, else on its way. */
  const afterMark = a => (a.done ? stateMark('Completed', 'ok') : a.state === 'returned' ? stateMark('Undone', 'mute') : a.state === 'failed' ? stateMark('Failed', 'bad') : a.state === 'cancelled' ? stateMark('Canceled', 'mute') : stateMark(a.state === 'unknown' ? 'Unconfirmed' : 'Awaiting confirmation', a.state === 'unknown' ? 'warn' : 'proc'));
  /* The original the placement worker keeps for a replaced file: its size, its release, or why it is held. */
  const originalKept = h => h.released?.held ? html`Kept <span class="muted">${h.released.held}</span>`
    : h.released ? html`Released${h.released.at ? html` <span class="muted">${fmt.datetime(h.released.at)}</span>` : ''}`
    : h.retained ? html`Kept <span class="muted">${fmt.size(h.retained.bytes)}</span>` : '';
  function handbackBlock(h) {
    if (!h || (!h.identity && !h.import && !h.placed && !h.kept && !h.retained)) return '';
    const id = h.identity; const imp = h.import; const file = imp?.file; const after = h.after;
    return html`<h4>Import</h4>${MQ.kv([
      ['Identity check', id ? html`${IDENTITY[id.verdict] || fmt.cap(id.verdict)}${id.detail ? html` <span class="muted">${id.detail}</span>` : ''}` : ''],
      ['File', imp ? (file ? html`${stateMark('Imported', 'ok')} <code>${file.name || ''}</code>${file.size ? html` <span class="muted">${fmt.size(file.size)}</span>` : ''}` : stateMark('Awaiting import', 'proc')) : ''],
      ['Import mode', imp?.mode ? fmt.cap(imp.mode) : ''],
      ['Quality profile', after ? html`${after.profile} ${afterMark(after)}` : ''],
      ['Suggested library root', after?.record?.suggested_root ? html`<code>${after.record.suggested_root}</code> <span class="muted">Move the title separately to use this folder.</span>` : ''],
      ['Placed', h.placed ? html`<code>${h.placed.path || ''}</code>` : ''],
      ['Kept in', h.kept?.folder ? html`<code>${h.kept.folder}</code>` : ''],
      ['Replaced original', originalKept(h)],
    ])}`;
  }
  function controllerBlock(c) {
    const restricted = MQ.live && matchMedia('(min-width: 901px)').matches &&
      !MQ.permits('processing','singularr','runs');
    const checks = c.plan?.checks || [];
    const steps = c.steps || [];
    return html`
      ${checks.length ? html`<h4>Plan</h4>${MQ.kv(checks.map(k => [k.reason || (k.what === 'grainy_when' ? 'Grain' : /by_condition$/.test(k.what) ? 'Settings by condition' : 'Check'), html`${fmt.cap(k.outcome)} <span class="muted">${k.value || ''}</span>`]))}` : ''}
      ${c.run?.trial ? '' : outputBlock(c.plan?.output, c.handback?.naming)}
      ${steps.length ? html`<h4>Steps <span class="mq-count">${steps.length}</span></h4><ol class="mq-timeline">${steps.map(s => html`<li><time>${s.ended ? fmt.datetime(s.ended) : s.started ? fmt.datetime(s.started) : ''}</time><div data-tone="${stepWord(s)[1]}"><b>${fmt.cap(String(s.kind).replace(/_/g, ' '))}</b><p>${MQ.join([stepWord(s)[0], s.started && s.ended ? span((new Date(s.ended) - new Date(s.started)) / 1000) : '', s.tdarrJob ? `Job ${s.tdarrJob}` : '', stepNote(s)], ' · ')}</p>${s.kind === 'verify' ? checksBlock(s.evidence?.handback) : ''}${s.kind === 'audio' ? speechBlock(s.evidence?.measured?.speech) : ''}${s.evidence ? html`<details class="mq-proc-steps"><summary>Evidence</summary>${code(s.evidence)}</details>` : ''}</div></li>`)}</ol>` : ''}
      ${c.result ? html`<details class="mq-proc-steps"><summary>Result</summary>${code(c.result)}</details>` : ''}
      ${c.run?.trial ? '' : handbackBlock(c.handback)}
      ${c.retryBlocked ? html`<p class="muted">${c.retryBlocked}. Retry is unavailable.</p>` : ''}
      ${c.canRemoveFiles ? html`<div class="mq-row" style="margin-top:12px"><button type="button" class="mq-btn mq-btn--sm" data-remove-files>${icon('trash', 'mq-icon--sm')}Remove files</button></div>` : c.run?.folderRemoved && (c.run.trial || ['failed', 'refused', 'cancelled'].includes(c.run.state)) ? html`<p class="muted">Files removed</p>` : ''}
      ${c.canRetry || c.canCancel ? restricted ? html`<p class="muted">Retry and cancellation require Processing runs access.</p>` : html`<div class="mq-row" style="margin-top:12px">${c.canRetry ? html`<button type="button" class="mq-btn mq-btn--sm" data-retry>${c.run?.trial ? 'Retry verification' : 'Retry'}</button>` : ''}${c.canCancel ? html`<button type="button" class="mq-btn mq-btn--sm" data-cancel>Cancel run</button>` : ''}</div>` : ''}`;
  }
  function controllerActions(el, run, d, opts, refreshTrial) {
    /* word: the toast's, or a function of the run as the answer gives it. */
    const again = async (path, word) => {
      const r = await MQ.send('POST', `/processing/runs/${encodeURIComponent(run.id)}/${path}`);
      if (refreshTrial && r.ok) {
        if (d.el.isConnected) refreshTrial();
        return;
      }
      if (r.ok) { MQ.toast(typeof word === 'function' ? word(r.data || {}) : word, 'ok'); d.close?.(); drawer(r.data && r.data.id ? { ...run, state: r.data.state, detail: r.data.detail } : run, opts); }
      else MQ.toast(r.data?.detail ? html`<span data-tip="${r.data.detail}">Couldn't ${path === 'remove-files' ? 'remove files' : `${path} run`}</span>` : `Couldn't ${path === 'remove-files' ? 'remove files' : `${path} run`}`, 'bad');
    };
    const retry = $('[data-retry]', el); if (retry) retry.addEventListener('click', () => again('retry', run.controller?.run?.trial ? 'Verifying trial' : ['import', 'after', 'confirm', 'verify'].includes(run.controller?.run?.failure) ? 'Importing' : 'Queued'));
    const remove = $('[data-remove-files]', el);
    if (remove) remove.addEventListener('click', () => MQ.ask(run.controller?.run?.trial ? 'Remove the trial files?' : 'Remove the files of this run?', `The library file stays.${run.controller?.run?.trial ? '' : ' This run cannot be retried afterwards.'}`, 'Remove files', { danger: true }).then(yes => { if (yes) again('remove-files', 'Removed'); }));
    const cancel = $('[data-cancel]', el);
    /* A run that closes at once is Canceled; one whose act settles first, or whose import went through, goes on. */
    if (cancel) cancel.addEventListener('click', () => MQ.ask('Cancel this run?', '', 'Cancel run', { danger: true }).then(yes => { if (yes) again('cancel', a => (a.state === 'cancelled' ? 'Canceled' : 'Cancel asked')); }));
  }

  /* ------------------------------------------------------------- the worker */
  /** A worker as it describes itself: what it has done in all, the flows it knows with their steps, and the
      libraries it watches, each with its folder and its flow. Read from the worker; nothing here is Singularr's. */
  function workerDrawer(sv) {
    const t = sv.totals || {}; const tb = t.tables || {};
    const flows = sv.flows || []; const libs = (sv.libraries || []).slice().sort((a, b) => (a.priority ?? 999) - (b.priority ?? 999));
    const used = id => libs.filter(l => l.flow?.id === id).length;
    const d = MQ.drawer({
      title: sv.name, label: sv.name, wide: true,
      sub: MQ.join([sv.version, sv.detail], raw(' · ')),
      body: html`
        ${sv.totals ? html`<h4>Totals</h4>${MQ.kv([
          ['Transcodes', t.transcodes != null ? fmt.num(t.transcodes) : ''], ['Health checks', t.healthChecks != null ? fmt.num(t.healthChecks) : ''],
          ['Saved', t.savedBytes ? fmt.size(t.savedBytes) : ''], ['Files', t.files != null ? fmt.num(t.files) : ''],
          ['Waiting', tb.queue != null ? MQ.join([`${fmt.num(tb.queue)} to transcode`, tb.healthQueue ? `${fmt.num(tb.healthQueue)} to check` : ''], ', ') : ''],
          ['Failed', tb.failed != null ? MQ.join([`${fmt.num(tb.failed)} transcodes`, tb.healthFailed ? `${fmt.num(tb.healthFailed)} health checks` : ''], ', ') : ''],
        ])}` : ''}
        ${flows.length ? html`<h4>Flows <span class="mq-count">${flows.length}</span></h4><div class="mq-proc-wflows">${flows.map(f => html`<details class="mq-proc-wflow"><summary><b>${f.name || f.id}</b><span>${MQ.join([MQ.plural((f.steps || []).length, 'step'), used(f.id) ? `${MQ.plural(used(f.id), 'library', 'libraries')}` : 'no libraries'], ' · ')}</span></summary>${f.about ? html`<p>${f.about}</p>` : ''}${(f.steps || []).length ? html`<ol>${f.steps.map(x => html`<li>${x}</li>`)}</ol>` : ''}<code class="mq-proc-id">${f.id}</code></details>`)}</div>` : ''}
        ${libs.length ? html`<h4>Libraries <span class="mq-count">${libs.length}</span></h4><div data-wlibs></div>` : ''}`,
    });
    const host = $('[data-wlibs]', d.el);
    if (host) MQ.table(host, {
      id: 'wlibs', rows: libs, toolbar: false, pageSize: 0, sticky: false,
      columns: [
        { key: 'name', label: 'Library', always: true, m: 'main', render: l => html`<span class="mq-cell-two"><b>${l.name}</b><small class="mono">${l.folder || ''}</small></span>` },
        { key: 'flow', label: 'Flow', m: 'sub', value: l => l.flow?.name || l.flow?.id || '', render: l => l.flow?.name || l.flow?.id || html`<span class="faint">None</span>` },
        { key: 'transcodes', label: 'Transcodes', align: 'end', width: '104px', m: 'hide', type: 'num' },
        { key: 'savedBytes', label: 'Saved', align: 'end', width: '96px', m: 'side', render: l => (l.savedBytes ? fmt.size(l.savedBytes) : '') },
      ],
    });
    return d;
  }

  /* ------------------------------------------------------------- the hand-off */
  /** What the send route answers for an act at rest, in its shape ({ok, status, data}): the answer the dialog
      shows. A file the service took brings its run once a read stored it. */
  async function answerOf(act, service) {
    const run = act.result?.confirmed?.run;
    if (act.state === 'confirmed' || act.state === 'sent') return { ok: true, status: 201, data: { act: act.id, run: run ? await MQ.api('/processing/runs/' + encodeURIComponent(run)) : null } };
    if (act.state === 'unknown') return { ok: false, status: 504, data: { code: 'singularr.unconfirmed', act: act.id, detail: `${service} gave no clear answer and may have taken the file.` } };
    const status = { access: 403, refused: 422, already_staged: 409, not_offered: 409, sync_off: 409, by_hand: 409 }[act.errorClass] || (act.state === 'cancelled' ? 409 : 502);
    /* The route's words: a refusal in the service's own words, on one line; every other failure one sentence. The
       act's own error stays on the act: it may name a host, a status or a path. */
    const said = MQ.said(act.result?.detail || act.result?.reason || '');
    const words = act.state === 'cancelled' ? 'The send was canceled.' : {
      refused: said ? `${service} refused the file: ${said}` : `${service} refused the file.`,
      failed: said ? `${service} failed to take the file: ${said}` : `${service} failed to take the file.`,
      not_found: `${service} cannot find the file at its manager's path.`, already_staged: `${service} already has this file in a queue.`,
      unauthorized: `${service} did not accept the API key.`, not_offered: `Sending not supported by ${service}.`, access: `Read-only on ${service}.`,
      sync_off: 'Integration sync is off.', by_hand: 'Marked not sent.', unavailable: `${service} is not configured.`, stranded: `Never sent to ${service}.`,
    }[act.errorClass];
    return { ok: false, status, data: { code: act.errorClass === 'already_staged' ? 'singularr.already_staged' : '', act: act.id, detail: words || `Could not reach ${service}.` } };
  }

  /* The demo's answers for the dialog, by title and file name (data/processing-options.json): the options of the
     worker the processing controller writes to, and the plans of its flows. */
  let samples;
  const sampleOf = (title, file) => (samples ||= MQ.maybe('processing-options.json')).then(all => all?.[`${title?.id}|${file?.fileName}`] || null);
  const same = (a, b) => JSON.stringify(a ?? null) === JSON.stringify(b ?? null);

  /** The hand-off of one file to processing: Singularr's own flows applied to the worker and the flows of the
      bridge, a group each, named by what runs it; for each flow whether it fits this file and, when it does not, why;
      for a flow of Singularr's, what its plan says. Sending is a change in another service: without write access
      the Send button is a control that cannot act. */
  // Runs are indexed by filename. If another copy has the same name,
  // keep the run on the title instead of attaching it to either copy.
  function fileRuns(title, file) {
    const name = file?.fileName;
    if (!name) return [];
    const matches = (title?.library?.editions || []).flatMap(e => e.files || []).filter(f => f.fileName === name);
    if (matches.length > 1 || (file?.copyId != null && (matches.length !== 1 || matches[0].copyId !== file.copyId))) return [];
    return (title?.processing?.runs || []).filter(r => r.id === file?.processing?.run || r.source?.file === name || r.result?.file === name);
  }

  async function send(title, file) {
    const s = await summary();
    if (!s) { MQ.toast("Couldn't load processing", 'bad'); return; }
    const svc = id => (s.services || []).find(x => x.id === id);
    /* What the server says about sending THIS file. The bridge: per flow whether it fits, what the service would do
       with it, which library and flow of the worker it lands in, and whether Singularr may send at all. The worker the
       processing controller writes to: Singularr's flows in force, each with the plan's verdict for the file and
       whether a run of it would start now (another worker answers with none). An older server has no such route: the
       dialog then shows the bridge's flows and says how one is started today. The demo reads its samples. */
    const asks = MQ.live && title?.id && file?.fileName;
    const selected = asks && file.copyId != null;
    if (selected && (!Number.isSafeInteger(file.copyId) || file.copyId < 1)) {
      MQ.toast('Reopen the title to select the library file again.', 'bad');
      return;
    }
    const source = { title: title?.id, file: file?.fileName, ...(selected ? { copyId: file.copyId } : {}) };
    const q = asks ? `/processing/options?title=${encodeURIComponent(source.title)}&file=${encodeURIComponent(source.file)}${selected ? '&copyId=' + source.copyId : ''}` : '';
    const workers = (s.services || []).filter(x => x.role === 'worker');
    const sample = MQ.live ? null : await sampleOf(title, file);
    /* A missing route on an older server can fall back to its flows. A refused
       library selection cannot. A bridge can still handle a file with no manager. */
    let refused = false;
    const readOptions = path => MQ.fetchJson(path).catch(error => {
      if (error?.status === 400) refused = true;
      return null;
    });
    const [opt, ...theirs] = asks
      ? await Promise.all([readOptions(q), ...workers.map(w => readOptions(`${q}&service=${encodeURIComponent(w.id)}`))])
      : [null, sample?.options || null];
    if ((refused || selected) && !opt && !theirs.some(Boolean)) {
      MQ.dialog({
        title: 'Send to processing',
        body: html`<p role="alert">Could not select one library file. Review the copies of this title and reopen the file you want to process.</p>`,
        foot: html`<button type="button" class="mq-btn" data-close>Close</button>`,
      });
      return;
    }
    const options = Array.isArray(opt?.options) ? opt.options : null;
    const mine = fileRuns(title, file);
    /* What the file is, in the names of every table (`media`); an answer without them gives its words. */
    const media = file?.media && (file.media.video || file.media.audio || file.media.range) ? file.media : { video: file?.codec, bitDepth: file?.bitDepth, range: file?.hdr, audio: file?.audio };
    /* Why a flow of the bridge does not fit this file, from what the service says the flow needs; '' when it fits. */
    const bridgeUnfit = f => {
      if (options) return f.fits === false ? f.unfit || 'Not for this file' : '';
      const n = f.needs; if (!n || !file) return '';
      if (n.minResolution && file.resolution && file.resolution < n.minResolution) return `Needs ${n.minResolution >= 2160 ? '4K' : n.minResolution + 'p'}, file is ${file.resolution}p`;
      if (n.notCodec?.length && file.codec && n.notCodec.includes(file.codec)) return `Already ${file.codec}`;
      return '';
    };
    /* A flow of Singularr's fits by its plan's verdict. */
    const unfit = f => (f.ctl ? (f.fits === false ? f.unfit || 'Not for this file' : '') : bridgeUnfit(f));
    /* The bridge's flows this installation uses come first, by how often they ran; then the ones it has not run; the
       ones that do not fit this file stand last. */
    const rank = f => (bridgeUnfit(f) ? 2 : f.runs ? 0 : 1);
    const tagOf = id => (s.flows || []).find(x => x.id === id || (x.modes || []).includes(id))?.tag;
    const svcName = opt?.service?.name || MQ.join((s.services || []).filter(x => x.role === 'bridge').map(x => x.name), ' and ') || 'Processing service';
    /* The groups: Singularr's flows on each worker that has some, then the bridge's. */
    const groups = theirs.filter(o => Array.isArray(o?.options) && o.options.length).map(o => ({
      name: o.service?.name || svc(o.service?.id)?.name || 'Worker',
      flows: o.options.map(f => ({ ...f, id: f.flow, service: o.service?.id, ctl: true, answer: o })),
    }));
    const bridge = options
      ? options.map(o => ({ ...o, id: o.flow, service: opt.service?.id, tag: tagOf(o.flow), answer: opt }))
      : selected ? [] : (s.flows || []).filter(f => svc(f.service)?.role !== 'worker').map(f => ({ ...f, answer: null })).sort((a, b) => rank(a) - rank(b) || (b.runs || 0) - (a.runs || 0));
    if (bridge.length) groups.push({ name: String(svcName) || 'Processing service', flows: bridge });
    const entries = groups.flatMap(g => g.flows);
    entries.forEach((f, i) => { f.key = String(i); });
    /* Why the service would not take the file now, although the flow fits it; '' when it would. A flow of Singularr's
       says why itself (an open run of the file, Apply, a queue root, write access). */
    const REFUSAL = { already_staged: 'Already queued', outside_roots: 'Outside service folders', no_mode: 'No queue for this flow', not_found: 'File not found', placement_worker: 'Needs the placement worker' };
    /* A queue that no library of the worker watches is a dead end: the service would stage the file and nothing
       would ever pick it up. Known only when a worker's libraries are read. */
    const watched = (s.services || []).some(x => x.role === 'worker' && (x.libraries || []).length);
    const held = f => {
      if (unfit(f)) return '';
      if (f.ctl) return f.wouldSend === false ? REFUSAL[f.reason] || f.why || 'Not accepted' : '';
      if (!options) return '';
      if (f.wouldSend === false) return REFUSAL[f.reason] || 'Not accepted';
      if (watched && f.queue && !f.worker) return 'No worker library for this flow';
      return '';
    };
    const open = f => !unfit(f) && !held(f);
    /* The first flow picked: a flow of Singularr's a run of would start, else the bridge's as before. */
    const ownFirst = entries.find(f => f.ctl && open(f));
    const bridgeFirst = entries.find(f => !f.ctl && open(f)) || entries.find(f => !f.ctl);
    let picked = (ownFirst || bridgeFirst || entries[0])?.key ?? null;
    const pick = () => entries.find(f => f.key === picked);
    /* Where the file goes in the worker: its library, the flow that library runs, and that flow's steps. */
    const landing = f => {
      const w = f.worker; if (!w || (!w.library && !w.flow)) return '';
      const steps = w.flow?.steps || [];
      return html`<small class="mq-proc-land">${icon('right', 'mq-icon--sm')}<span>${MQ.join([w.library?.name, w.flow?.name ? `flow ${w.flow.name}` : ''], ' · ')}</span></small>
        ${w.flow?.about || steps.length ? html`<details class="mq-proc-steps"><summary>${steps.length ? MQ.plural(steps.length, 'step') : 'Description'}</summary>${w.flow?.about ? html`<p>${w.flow.about}</p>` : ''}${steps.length ? html`<ol>${steps.map(x => html`<li>${x}</li>`)}</ol>` : ''}</details>` : ''}`;
    };
    const stats = f => (!f.runs ? 'No runs' : MQ.join([
      MQ.plural(f.runs || 0, 'run'),
      f.savedPercent != null ? `${Math.abs(Math.round(f.savedPercent))}% ${f.savedPercent >= 0 ? 'smaller' : 'larger'}` : '',
      f.medianSeconds != null ? `about ${span(f.medianSeconds)} each` : '',
      f.lastRun ? `last ${fmt.rel(f.lastRun)}` : '',
    ], ' · '));
    const how = f => (f?.tag ? html`Starts on tag <code>${f.tag}</code>` : '');
    /* The plan of a flow of Singularr's for this file, asked when the flow is picked and again when a setting changes:
       each check with the file's value and its verdict, the steps, the output's name and release group. Dual audio
       is a setting a person may choose for a run, where the flow's audio step sets the languages it keeps. */
    const duals = new Set();
    const dualOf = f => f.answer?.dualAudio;
    const settingsOf = f => (duals.has(f.key) && dualOf(f)?.length ? { audio: { languages: { original_and: dualOf(f) } } } : null);
    const offersDual = f => f.audio?.languages != null && dualOf(f)?.length && !same(f.audio.languages, { original_and: dualOf(f) });
    const plans = new Map();
    const planOf = f => {
      const settings = settingsOf(f);
      const k = `${f.key}|${JSON.stringify(settings)}`;
      if (!plans.has(k)) {
        const body = { ...source, flow: f.flow, service: f.service, ...(settings ? { settings } : {}) };
        plans.set(k, MQ.live
          ? MQ.send('POST', '/processing/plans', body).then(r => (r.ok && r.data ? r.data : { failed: true, detail: r.data?.detail || '' }))
          : Promise.resolve(sample?.plans?.[f.flow] || null));
      }
      return plans.get(k);
    };
    let planned = null;
    /* The plan in the row of its flow, one grid: each check with the file's value and its verdict, the steps, the
       output's name and release group with the scores behind them (as a run's drawer shows them), dual audio. */
    const planBlock = (f, p) => {
      if (!p) return '';
      if (p.failed) return MQ.callout("Couldn't load plan", p.detail, 'bad', html`<button type="button" class="mq-btn mq-btn--sm" data-replan>Retry</button>`);
      const plan = p.plan || {}; const o = plan.output || {}; const n = o.naming;
      /* The import of the output, when its manager may only be read: the run waits for it at the hand-back. */
      const manager = (MQ.workspace?.integrations || []).find(i => i.id === p.title?.manager?.integration);
      const importRead = o.to === 'manager' && (manager?.actions || []).some(a => a.id === 'import-file' && a.access !== 'act');
      return html`${MQ.kv([
        ...(plan.checks || []).map(k => [k.reason || (k.what === 'grainy_when' ? 'Grain' : /by_condition$/.test(k.what) ? 'Settings by condition' : 'Check'), html`${fmt.cap(k.outcome)} <span class="muted">${k.value || ''}</span>`]),
        ['Steps', (plan.steps || []).map(x => fmt.cap(String(x.kind).replace(/_/g, ' '))).join(' › ')],
        ['Name', o.name ? html`<code>${o.name}</code>` : ''],
        ['Release group', o.group ? html`${o.group}${n?.why ? html` <span class="muted">${n.why}</span>` : ''}` : ''],
        ['Source score', n?.source?.score != null ? html`${n.source.score}${n.source.group ? html` <span class="muted">${n.source.group}</span>` : ''}` : ''],
        offersDual(f) ? ['Dual audio', html`<label class="mq-proc-dual"><input type="checkbox" class="mq-check" data-dual${raw(duals.has(f.key) ? ' checked' : '')}><span>Original and ${fmt.langs(dualOf(f), 9)}</span></label>`] : null,
        importRead ? ['Import', html`<span class="mq-proc-unfit">Needs write access to ${manager.name}</span>`] : null,
      ])}${n?.tried?.length ? html`<details class="mq-proc-steps"><summary>Scores</summary>${MQ.kv(n.tried.map(t => [t.group || 'None', html`${t.score ?? ''} <span class="muted">${TRIED[t.verdict] || t.verdict}</span>`]))}</details>` : ''}${p.canRun === false && p.why ? html`<div class="mq-proc-planwhy">${MQ.callout(p.why, '', 'warn')}</div>` : ''}`;
    };
    /* Three cases for the foot: Singularr may send; it may only read (the server says what is missing); or the server
       is older, or the page is the demo, and nothing can be sent from here. */
    const mayGo = f => MQ.live && !!f?.answer?.canSend;
    const footNote = f => {
      const a = f?.answer;
      if (mayGo(f) && f.ctl) {
        const output = planned?.plan?.output;
        const destination = output?.to === 'check_only' ? 'Send checks the file without replacing it'
          : output?.to === 'folder' ? (output.remove_source ? 'Send places the output in a folder and removes the source' : 'Send places the output in a folder and keeps the source')
          : output?.to ? 'Send replaces the library file when processing completes' : 'Review the output before sending';
        return html`${icon('bolt', 'mq-icon--sm')}<span>${destination}</span>`;
      }
      if (mayGo(f)) return html`${icon('bolt', 'mq-icon--sm')}<span>${f.ctl && planned?.plan?.output?.to === 'folder' ? 'Places the output in a folder' : 'Replaces the file when processing completes'}</span>`;
      if (a && (MQ.live || a.why)) return html`${icon('lock', 'mq-icon--sm')}<span>${a.why || 'Read-only'}${a.service?.id && a.service.access !== 'act' ? html` <a class="mq-link" href="${MQ.to('settings', null, { tab: 'integrations', open: a.service.id })}">Integration settings</a>` : ''}</span>`;
      return html`${icon('eye', 'mq-icon--sm')}<span>Read-only</span>`;
    };
    /* What Send needs, as its tooltip says while it cannot act; '' when it can. */
    const offTip = f => {
      if (!MQ.live) return MQ.needTip('processing');
      if (!f) return 'Select a flow';
      const a = f.answer;
      if (!a?.canSend) return a?.service && a.service.access !== 'act' ? `Needs write access to ${a.service.name}` : a?.why || MQ.needTip('processing');
      if (!open(f)) return unfit(f) || held(f);
      if (f.ctl && planned && !planned.failed && planned.canRun === false) return planned.why || 'Not available';
      return '';
    };
    const row = f => {
      const no = unfit(f) || held(f);
      const line = f.ctl ? (f.steps || []).join(' › ') : f.about;
      return html`<label class="mq-proc-flow"${raw(no ? ' data-unfit="1"' : '')}><input type="radio" class="mq-radio" name="proc-flow" value="${f.key}"${raw(f.key === picked ? ' checked' : '')}${raw(no ? ' disabled' : '')}>
          <span><b>${f.label || f.id}</b>${line ? html`<small>${line}</small>` : ''}${unfit(f) ? html`<small class="mq-proc-unfit">${fmt.cap(unfit(f))}</small>` : html`<small class="mq-proc-stats">${stats(f)}</small>${held(f) ? html`<small class="mq-proc-unfit">${held(f)}${f.openRun ? html` <button type="button" class="mq-link" data-openrun="${f.openRun}">View run</button>` : ''}</small>` : ''}${landing(f)}`}${f.ctl ? html`<div class="mq-proc-plan" data-plan="${f.key}"></div>` : ''}</span></label>`;
    };
    /* In each group the flows that cannot be picked fold under one line at its end, their reasons inside: the dialog
       shows the flows that can run. The flow picked stays in view, a group of none that can run shows the line alone. */
    const folds = f => !!(unfit(f) || held(f)) && f.key !== picked;
    const group = (g, i) => {
      const folded = g.flows.filter(folds);
      return html`<section class="mq-proc-group" aria-labelledby="proc-g${i}"><h4 id="proc-g${i}">${g.name}</h4><div class="mq-proc-flows">${g.flows.filter(f => !folds(f)).map(row)}${folded.length ? html`<details class="mq-proc-more"><summary>${MQ.plural(folded.length, 'more flow')}</summary>${folded.map(row)}</details>` : ''}</div></section>`;
    };
    const dlg = MQ.dialog({
      title: 'Send to processing', wide: true,
      body: html`<div class="mq-proc-error" id="proc-error"></div>
        <div class="mq-proc-this"><span>File</span><div><code>${file?.fileName || title?.title || ''}</code><small>${MQ.join([file?.library, (file?.quality || file?.resolution || file?.source || file?.hdr) ? MQ.quality(file) : '', MQ.media.video(media), MQ.media.audio(media), fmt.size(file?.size)], ' · ')}</small></div></div>
        ${mine.length ? html`<div class="mq-proc-prior">${icon('clock', 'mq-icon--sm')}<span>${sentence(mine[0])}</span></div>` : ''}
        ${entries.length ? html`<div class="mq-proc-groups" role="radiogroup" aria-label="Flow">${groups.map(group)}</div>` : html`<h4>Flow</h4>${MQ.empty('No flows', '', 'refresh')}`}
        <p class="mq-proc-how" id="proc-how">${how(pick())}</p>
        <div class="mq-trial-action" hidden>
          <div><b>Keep a trial copy</b><p id="proc-trial-help">Encode and verify a separate copy in the run folder. The library stays unchanged. Trial files are kept indefinitely.</p></div>
          <button type="button" class="mq-btn" data-trial aria-describedby="proc-trial-help">Start trial</button>
        </div>`,
      foot: html`<span class="mq-proc-foot">${footNote(pick())}</span><span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Close</button><button type="button" class="mq-btn mq-btn--primary" data-send>${icon('refresh', 'mq-icon--sm')}Send</button>`,
    });
    /* The foot and Send follow the flow picked and its plan. */
    let starting = false;
    const sending = on => {
      starting = on;
      $('[data-trial]', dlg.el).disabled = on;
      $('[data-send]', dlg.el).disabled = on;
    };
    const canTrial = f => f?.ctl && planned?.canTrial === true && !offTip(f);
    const foot = () => {
      const f = pick();
      $('.mq-proc-foot', dlg.el).innerHTML = String(footNote(f));
      $('.mq-trial-action', dlg.el).hidden = !canTrial(f);
      const b = $('[data-send]', dlg.el); const tip = offTip(f);
      if (tip) { b.setAttribute('aria-disabled', 'true'); b.dataset.tip = tip; } else { b.removeAttribute('aria-disabled'); delete b.dataset.tip; }
    };
    /* A word about the send stands at the top of the dialog, brought into view. */
    const say = markup => {
      const el = $('#proc-error', dlg.el); el.innerHTML = String(markup);
      if (el.innerHTML) el.scrollIntoView({ block: 'nearest' });
    };
    /* A plan asked last is the one drawn: an answer that comes after another pick or another setting is dropped. */
    let asked = 0;
    const paintPlan = async () => {
      const f = pick(); const n = ++asked;
      planned = null;
      $$('[data-plan]', dlg.el).forEach(x => { x.innerHTML = ''; });
      const slot = f?.ctl && open(f) ? $(`[data-plan="${f.key}"]`, dlg.el) : null;
      if (!slot) { foot(); return; }
      slot.innerHTML = String(html`<small class="mq-proc-stats">Planning</small>`);
      foot();
      const p = await planOf(f);
      if (n !== asked || !dlg.el.isConnected) return;
      planned = p;
      slot.innerHTML = String(planBlock(f, p));
      foot();
    };
    foot();
    paintPlan();
    /* The flow picked stands in view: the bridge's, below the flows of Singularr's that cannot be picked. */
    $('.mq-proc-flow:has(input:checked)', dlg.el)?.scrollIntoView({ block: 'nearest' });
    dlg.el.addEventListener('change', e => {
      if (e.target.name === 'proc-flow') {
        picked = e.target.value;
        if (!starting) say('');
        $('#proc-how', dlg.el).innerHTML = String(how(pick()));
        paintPlan();
        return;
      }
      if (e.target.matches('[data-dual]')) {
        const f = pick(); if (!f) return;
        if (e.target.checked) duals.add(f.key); else duals.delete(f.key);
        paintPlan();
      }
    });
    dlg.el.addEventListener('click', async e => {
      if (e.target.closest('[data-replan]')) { plans.clear(); paintPlan(); return; }
      const o = e.target.closest('[data-openrun]'); if (!o) return;
      e.preventDefault();
      const run = await MQ.api('/processing/runs/' + encodeURIComponent(o.dataset.openrun));
      if (run) { dlg.close(); drawer(run); }
    });
    /* A run of Singularr's own: the controller's start route plans again and queues the run, or says why not. The
       toast and the run's drawer name the run once it is queued. */
    $('[data-trial]', dlg.el).addEventListener('click', e => {
      const f = pick();
      if (canTrial(f)) start(f, e.currentTarget, true);
    });
    async function start(f, btn, trial = false) {
      if (starting) return;
      sending(true);
      const label = btn.innerHTML;
      btn.disabled = true; btn.innerHTML = String(html`${icon('refresh', 'mq-icon--sm')}Sending`);
      const settings = settingsOf(f);
      const r = await MQ.send('POST', '/processing/runs', { ...source, flow: f.flow, service: f.service, ...(settings ? { settings } : {}), ...(trial ? { trial: true } : {}) });
      if (r.ok) {
        cached = null;
        dlg.close();
        MQ.toast(trial ? 'Trial queued' : `Queued for ${f.label || f.flow}`, 'ok');
        const id = r.data?.run?.id;
        const run = id ? await MQ.api('/processing/runs/' + encodeURIComponent(id)) : null;
        /* The page shows the file's new state when it is read again: after the run's drawer, or at once. */
        if (run) drawer(run, { onClose: () => location.reload() }); else setTimeout(() => location.reload(), 1200);
        return;
      }
      sending(false);
      btn.innerHTML = label;
      const run = typeof r.data?.run === 'string' ? r.data.run : null;
      say(MQ.callout(r.data?.title || "Couldn't send", r.data?.detail || '', 'bad', run ? html`<button type="button" class="mq-btn mq-btn--sm" data-openrun="${run}">View run</button>` : ''));
    }
    $('[data-send]', dlg.el).addEventListener('click', async e => {
      const f = pick();
      if (starting || !f || offTip(f)) return;
      if (f.ctl) { start(f, e.currentTarget); return; }
      const btn = e.currentTarget; const label = btn.innerHTML;
      sending(true);
      btn.disabled = true; btn.innerHTML = String(html`${icon('refresh', 'mq-icon--sm')}Sending`);
      let r = await MQ.send('POST', '/processing/runs', { ...source, flow: f.id, service: opt.service?.id });
      /* The service did not answer within the wait: the dialog follows the act until it rests, then shows what the
         route answers at rest. A closed dialog follows it no more. */
      if (r.status === 202) {
        cached = null;
        say(MQ.callout('Sending', '', 'info'));
        /* A sent act is read three more times for the read that stores its run. */
        const act = await MQ.follow(r.data?.id, () => dlg.el.isConnected, { settle: 3 });
        if (!act) return;
        say('');
        r = await answerOf(act, svcName);
      }
      if (r.ok) {
        cached = null;
        dlg.close();
        MQ.toast(`Accepted by ${f.label || f.id}`, 'ok');
        /* The page shows the file's new state when it is read again: after the run's drawer, or at once. */
        if (r.data?.run) drawer(r.data.run, { onClose: () => location.reload() }); else setTimeout(() => location.reload(), 1200);
        return;
      }
      btn.innerHTML = label;
      const code = String(r.data?.code || '');
      /* No clear answer: the service may have taken the file. The button stays off: a second send is no retry. The
         owner may mark it not sent. That frees the file for a new send. */
      if (code === 'singularr.unconfirmed') {
        const act = r.data?.act;
        say(html`${MQ.callout('Unconfirmed', r.data?.detail || '', 'warn')}${act ? html`<button type="button" class="mq-btn mq-btn--sm" data-notsent="${act}">Mark not sent</button>` : ''}`);
        $('[data-notsent]', dlg.el)?.addEventListener('click', () => MQ.notSent(act, () => { say(''); sending(false); }, 'Rules can send this file again.'));
        return;
      }
      sending(false);
      const what = r.status === 403 ? 'Needs write access' : code === 'singularr.already_staged' ? 'Already queued' : r.status === 422 ? `${svcName} refused the file` : "Couldn't send";
      say(MQ.callout(what, r.data?.detail || '', 'bad'));
    });
    return dlg;
  }

  /* ------------------------------------------------------------ table columns */
  const epCell = r => (r.episode ? html`<b class="mq-coord">${fmt.ep(r.episode.season, r.episode.number)}</b>` : '');
  /** The columns of a table of runs, for one kind ('movie' or 'show'), or for one title's own runs (kind null; opts.episode adds the episode). */
  function columns(kind, opts = {}) {
    return [
      { key: 'at', label: 'Started', type: 'rel', always: true, width: '104px', cls: 'c-dim', m: 'sub' },
      kind && { key: 'title', label: kind === 'show' ? 'Show' : 'Movie', always: true, m: 'main', width: '26%', value: r => r.title.title, render: r => (r.title.id ? MQ.titleCell(r.title, r.source?.file || '', { mono: true }) : html`<span class="mq-cell-title"><span class="mq-noart">${icon('file', 'mq-icon--sm')}</span><span><b>${r.title.title}</b><small class="faint">${r.title.unlinked ? 'Unmatched' : r.source?.file || ''}</small></span></span>`) },
      (kind === 'show' || opts.episode) && { key: 'episode', label: 'Episode', width: '90px', value: r => (r.episode ? r.episode.season * 1000 + r.episode.number : 0), render: epCell },
      { key: 'flow', label: 'Flow', m: kind ? 'sub' : 'main', value: r => flowOf(r), render: r => html`<b style="font-weight:550">${flowOf(r)}</b>` },
      { key: 'state', label: 'Status', m: 'side', value: r => word(r), stateValue: r => JSON.stringify([word(r), !!r.stuck, hold(r)]), sortValue: r => (r.stuck ? 0 : isOpen(r) ? 1 : ['failed', 'refused'].includes(r.state) ? 2 : 3), render: mark },
      { key: 'size', label: 'Size', sort: true, value: r => r.source?.size || 0, cls: 'hide-md', render: r => (change(r) || (r.source?.size ? fmt.size(r.source.size) : '')) },
      { key: 'saved', label: 'Saved', type: 'size', cls: 'hide-lg', value: r => (r.saved > 0 ? r.saved : null) },
      { key: 'took', label: 'Duration', align: 'end', cls: 'hide-md c-dim', value: r => r.took ?? null, render: r => (r.took != null ? span(r.took) : isOpen(r) ? html`<span class="faint">${span((MQ.now - new Date(r.at)) / 1000)} so far</span>` : '') },
      { key: 'trigger', label: 'Started by', cls: 'hide-lg c-dim', value: r => r.trigger?.label || '' },
      !kind && { key: 'file', label: 'File', cls: 'hide-lg c-dim', td: 'c-wrap', sort: false, value: r => r.result?.file || r.source?.file || '', render: r => html`<span class="mono" style="font-size:11.5px">${r.result?.file || r.source?.file || ''}</span>` },
    ].filter(Boolean);
  }

  MQ.proc = { summary, runs, isOpen, isDone, word, mark, change, span, percent, sentence, drawer, workerDrawer, send, fileRuns, columns, normalize, STATES, OPEN };
})();
