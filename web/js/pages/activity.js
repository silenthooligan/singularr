/* Activity: Queue, History, Wanted and, where a processing service is read, Processing. Movies and
   shows are told apart: each kind is a block of its own with its own heading, summary and columns.
   The switch at the top (All, Movies, Shows) is the same state as the sidebar's sub-pages; with one
   kind chosen, that kind fills the page. A row opens the drawer with the whole story. */
(() => {
  'use strict';
  const { html, raw, icon, fmt, $, $$ } = MQ;

  /* A row's status: Needs attention, Waiting while its import stops where nothing is the owner's to do (it still counts
     under Importing), else its stage. */
  const stageOf = q => (q.attention ? 'attention' : q.import?.expected ? 'waiting' : q.stage);
  const TONE = { searching: 'info', grabbed: 'info', downloading: 'info', importing: 'info', processing: 'proc', seeding: 'ok', completed: 'ok', attention: 'bad', failed: 'bad', unassigned: 'warn',
    examined: 'info', decided: 'info', named: 'info', placing: 'info', placed: 'ok', waiting: 'mute', refused: 'bad', canceled: 'mute', declined: 'mute' };
  /* No longer in motion: a torrent that seeds, a usenet download its client is done with, a download whose import
     was refused. */
  const done = q => ['seeding', 'completed', 'failed', 'refused'].includes(q.stage);
  const EVENT = { grabbed: ['Grabbed', 'info'], imported: ['Imported', 'ok'], upgraded: ['Upgraded', 'ok'], processed: ['Processed', 'proc'], failed: ['Failed', 'bad'], removed: ['Removed', 'mute'] };
  const epLine = x => (x.episode ? html`<span class="mq-cell-two"><b class="mq-coord">${fmt.ep(x.episode.season, x.episode.number)}</b><small>${x.episode.title || ''}</small></span>` : x.pack ? html`<span class="mq-cell-two"><b style="font-weight:550">Season ${x.pack.season}</b><small>Full season</small></span>` : '');
  const epText = x => (x.episode ? `${fmt.ep(x.episode.season, x.episode.number)} ${x.episode.title || ''}` : x.pack ? `Season ${x.pack.season}` : '');
  /* A removal is about one copy of a download. Keep the normal stage and any import reason intact. */
  const downloadKey = q => JSON.stringify([q.id, q.instance, q.client, q.added]);
  const submitting = new Set();
  const removalOf = q => submitting.size && submitting.has(downloadKey(q)) ? 'pending' : q.removal;
  const locked = q => ['pending', 'unconfirmed'].includes(removalOf(q));
  const REMOVAL = {
    pending: ['Removing', 'info', 'Waiting for the manager to confirm removal.'],
    unconfirmed: ['Removal unconfirmed', 'warn', 'Check the manager to see if the download was removed.'],
    failed: ['Removal failed', 'bad', 'The manager did not remove this download. Check the queue before trying again.'],
    cancelled: ['Removal canceled', 'mute', 'The removal was canceled.'],
    stillListed: ['Still in client', 'warn', 'The manager removed its entry, but the download client still lists this download.'],
  };
  const removal = q => REMOVAL[removalOf(q)];
  const more = q => html`<button class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-queue-actions aria-label="More actions"${raw(locked(q) ? ' disabled' : '')}>${icon('more')}</button>`;
  const kindOf = q => (q.kind === 'show' ? 'show' : 'movie');

  /* What is asked of a download's manager: asked first, said in a toast, and the queue read again (the page sets
     reread). */
  let reread = () => {};
  let currentDownload = () => null;
  let updateRemoval = () => {};
  let queueVersion = 0;
  /* A menu or confirmation can outlive its row. Recheck the current copy before sending. */
  function actionable(q) {
    const row = currentDownload(q);
    if (!row || row.manager !== q.manager || row.managerId !== q.managerId || row.clientId !== q.clientId
        || row.deliveryAct !== q.deliveryAct || row.import?.id !== q.import?.id) {
      MQ.toast('This download changed. Check the queue.', 'warn');
      return false;
    }
    if (locked(row)) { MQ.toast(removal(row)[2], 'info'); return false; }
    return true;
  }
  /* An act that outlasts the route's wait: followed until it rests, then answered as the route would. The reads end
     with `el`, what shows the act: a drawer, the page's view. */
  async function rested(r, el) {
    const unclear = { ok:false, data:{ detail:"Couldn't confirm the request. Check " + MQ.downloadsLabel() + "." } };
    if (r.status !== 202) {
      if (!r.ok) return r;
      const receipts = r.data?.sent ?? [r.data];
      return Array.isArray(receipts) && receipts.length && receipts.every(MQ.managerReceipt) ? r : unclear;
    }
    MQ.toast('Waiting for manager', 'info');
    const shown = el || document.querySelector('main.mq-page');
    const acts = Array.isArray(r.data?.acts) ? r.data.acts : [r.data];
    if (!acts.length || !acts.every(a => Number.isSafeInteger(a?.id) && a.id > 0)) return unclear;
    const ends = await Promise.all(acts.map(a => MQ.follow(a.id, () => !!shown?.isConnected)));
    const answers = ends.filter(Boolean).map(MQ.actAnswer);
    if (answers.length !== acts.length) return { ok: false, data: { detail: 'Still awaiting confirmation.' } };
    const failed = answers.find(a => !a.ok);
    if (failed) return failed;
    if (!answers.every(a => MQ.managerReceipt(a.data))) return unclear;
    return answers.length === 1 ? answers[0] : { ok:true, data:{ acts:answers.map(a => a.data) } };
  }
  function chooseMovieFile(options) {
    return new Promise(resolve => {
      const only = options.length === 1 && !options[0].unavailableReason;
      const dialog = MQ.dialog({
        title: 'Choose a movie file to import',
        body: html`<fieldset class="mq-import-choices"><legend>File and edition</legend>${options.map((o, i) => html`
          <label><input type="radio" name="movie-import-file" value="${i}" ${raw(o.unavailableReason ? 'disabled' : only ? 'checked' : '')}>
            <span><b>${o.edition}</b><small>${o.fileName}</small>
            <small>${[o.sizeBytes ? fmt.size(o.sizeBytes) : '', o.unavailableReason || (o.replaces ? 'Replaces ' + o.replaces + ' in this manager' : 'First file in this manager')].filter(Boolean).join(' · ')}</small></span></label>`)}</fieldset>`,
        foot: html`<button class="mq-btn" data-close>Cancel</button><button class="mq-btn mq-btn--primary" data-import-file ${raw(only ? '' : 'disabled')}>Import selected file</button>`,
        onClose: () => resolve(null),
      });
      const go = dialog.el.querySelector('[data-import-file]');
      dialog.el.addEventListener('change', () => { go.disabled = !dialog.el.querySelector('input:checked'); });
      go.onclick = () => {
        const picked = options[Number(dialog.el.querySelector('input:checked').value)];
        if (picked && !picked.unavailableReason) { resolve(picked.selection); dialog.close(); }
      };
    });
  }

  async function importAnyway(q, d) {
    if (!actionable(q)) return;
    const base = `/activity/queue/${encodeURIComponent(q.id)}/import`;
    let url = base;
    if (kindOf(q) === 'movie') {
      const result = await MQ.send('GET', base + '-options');
      if (!result.ok || !Array.isArray(result.data) || !result.data.length) {
        MQ.toast(result.data?.detail || 'No movie files available to import.', 'warn'); return;
      }
      const token = await chooseMovieFile(result.data);
      if (!token) return;
      url += '?selection=' + encodeURIComponent(token);
    } else if (!(await MQ.ask('Import this download anyway?', 'Replaces the file in the library', 'Import anyway'))) return;
    if (!actionable(q)) return;
    const r = await rested(await MQ.send('POST', url), d?.el);
    if (!r.ok) { MQ.toast(r.data?.detail || r.data?.title || "Couldn't import", 'bad'); return; }
    MQ.toast(`${r.data?.state === 'confirmed' ? 'Imported by' : 'Import requested from'} ${q.manager || 'the manager'}`, 'ok');
    d?.close(); reread();
  }
  async function removeDownload(q, blocklist, d) {
    if (!actionable(q)) return;
    const asked = blocklist
      ? await MQ.ask('Remove and blocklist this download?', 'Its release is not grabbed again', 'Remove and blocklist', { danger: true })
      : await MQ.ask('Remove this download?', 'Removes it from the queue and the download client', 'Remove', { danger: true });
    if (!asked || !actionable(q)) return;
    d?.close();
    const key = downloadKey(q);
    submitting.add(key);
    updateRemoval(q);
    const instance = q.instance ? '&instance=' + encodeURIComponent(q.instance) : '';
    const r = await MQ.send('DELETE', `/activity/queue/${encodeURIComponent(q.id)}?blocklist=${blocklist}${instance}`);
    submitting.delete(key);
    /* Queue reads follow the same outbox record through reloads. Never repeat the DELETE to poll it. */
    const waiting = r.status === 202 && Number.isSafeInteger(r.data?.id) && r.data.id > 0;
    if (waiting || (r.ok && MQ.managerReceipt(r.data))) {
      const gone = !waiting && r.data.state === 'confirmed';
      updateRemoval(q, gone ? 'confirmed' : 'pending');
      MQ.toast(gone ? (blocklist ? 'Removed and blocklisted' : 'Removed') : 'Removal requested', gone ? 'ok' : 'info');
    } else {
      const uncertain = r.ok || !r.status || r.status === 504 || r.data?.code === 'singularr.unconfirmed';
      updateRemoval(q, uncertain ? 'unconfirmed' : null);
      MQ.toast(r.data?.detail || r.data?.title || "Couldn't confirm removal. Check the queue.", 'bad');
    }
  }
  /* The actions of a download's drawer and menu: Import anyway for a download its manager refused, and Remove with or
     without blocklist for one a manager owns. Each acts while Singularr may act on the manager. */
  const queueActs = q => {
    const kind = kindOf(q);
    if (!q.manager) return html`${MQ.act('Remove', { icon: 'x', needs: 'manager', kind, action: 'remove' })}${MQ.act('Remove and blocklist', { icon: 'shield', needs: 'manager', kind, action: 'remove' })}`;
    return html`${q.refusal ? MQ.actBtn('Import anyway', { icon: 'download', primary: true, needs: 'manager', kind, action: 'import', data: 'data-qimport' }) : ''}${MQ.actBtn('Remove', { icon: 'x', needs: 'manager', kind, action: 'remove', data: 'data-qremove="0"' })}${MQ.actBtn('Remove and blocklist', { icon: 'shield', needs: 'manager', kind, action: 'remove', data: 'data-qremove="1"' })}`;
  };
  /* The custom formats and scores a manager compared when it refused an import. */
  const refusalFacts = r => {
    const side = x => (x ? MQ.join([x.score != null ? fmt.num(x.score) : '', (x.formats || []).join(', ')], ' · ') : '');
    return r.new || r.held ? html`<h4>Custom formats</h4>${MQ.kv([['Release', side(r.new)], ['File in the library', side(r.held)]])}` : '';
  };

  /* ------------------------------------------------------------------ import */
  /* The Singularr import of a download: where it stands, each file to import with its match, its decision and its target
     name, the files set aside, and the owner's Retry, Cancel import and Use current settings; while it waits for
     the media server, Scan again (with write access to it) and Check again. */
  const KIND = { video: 'Video', sample: 'Sample', extra: 'Extra', subtitle: 'Subtitle', archive: 'Archive', disc: 'Disc image', executable: 'Executable',
    incomplete: 'Incomplete', other: 'Other', link: 'Link', special: 'Special file' };
  const IMPORT_TONE = { Importing: 'info', Waiting: 'warn', Refused: 'bad', Failed: 'bad', Imported: 'ok', Declined: 'mute', Canceled: 'mute' };
  /* An import's tone: neutral where it waits for nothing the owner can do. */
  const importTone = imp => (imp.expected ? 'mute' : IMPORT_TONE[imp.status] || 'mute');
  const dot = (word, tone) => html`<span class="mq-state" data-tone="${tone}"><span class="mq-dot"></span>${word}</span>`;
  const setAside = f => ['skipped', 'not_needed'].includes(f.state);
  /* A file's state and its own reason: refused, waiting, placing or placed, else as its import stands. The import's own
     wait is said once, at the top of the drawer. */
  const fileState = (f, imp) => {
    if (f.state === 'refused') return ['Refused', 'bad', f.reason];
    if (f.state === 'unmatched') return ['Waiting', 'warn', f.reason || 'Needs a match'];
    if (f.state === 'placed') return ['Placed', 'ok', ''];
    if (f.state === 'in_server') return [f.result || MQ.inServer(), 'ok', ''];
    if (f.state === 'placing') return f.reason ? ['Failed', 'bad', f.reason] : ['Placing', 'info', ''];
    if (f.reason) return ['Waiting', f.expected ? 'mute' : 'warn', f.reason];
    if (imp.status === 'Waiting') return ['Waiting', importTone(imp), ''];
    return ['Refused', 'Failed', 'Canceled', 'Declined'].includes(imp.status) ? [imp.status, IMPORT_TONE[imp.status], ''] : ['Importing', 'info', ''];
  };
  const episodes = f => (f.episodes?.length ? f.episodes.map(n => fmt.ep(f.season, n)).join(', ') : '');
  const path = (label, value) => html`<div class="mq-file-name ac-import-target"><span>${label}</span><code>${value}</code></div>`;
  /* A file the placement worker places: from the download to its slot, and once placed the worker's receipt (the bytes and
     their SHA-256). */
  const placement = f => html`${path('Source', f.source)}${path('Destination', f.destination)}${f.receipt
    ? path('Receipt', `${fmt.size(f.receipt.bytes)} · SHA-256 ${f.receipt.sha256.slice(0, 16)}${f.placedAt ? ` · ${fmt.datetime(f.placedAt)}` : ''}`) : ''}${f.inServerAt
    ? path(f.result || MQ.inServer(), `${f.plexEdition ? `Edition ${f.plexEdition} · ` : ''}${fmt.datetime(f.inServerAt)}`) : ''}`;
  const importLocation = f => {
    if (f.mode && f.destination) return placement(f);
    if (f.state === 'named' && f.destination) return path('Planned destination', f.destination);
    return f.target ? path('Target name', f.target) : '';
  };
  const importFile = (f, imp, history) => {
    const [word, tone, why] = fileState(f, imp);
    const d = f.decision;
    const facts = [['Size', f.size != null ? fmt.size(f.size) : '', ''], [imp.kind === 'show' ? 'Episode' : 'Edition', imp.kind === 'show' ? episodes(f) : f.edition || '', ''],
      ['Decision', d ? d.label : '', f.confirmed ? 'Import anyway' : d && d.score != null ? `Score ${fmt.num(d.score)}` : ''], ['Import mode', f.mode || '', '']].filter(x => x[1]);
    return html`<article class="mq-file ac-import-file" data-import-file="${f.ordinal}" data-file-state="${f.state}">
      <div class="mq-file-head"><div class="mq-file-id"><b>${KIND[f.kind] || f.kind}</b>${dot(word, tone)}</div></div>
      <div class="mq-file-name">${icon('file', 'mq-icon--sm')}<code>${f.name}</code></div>
      ${facts.length ? html`<dl class="mq-facts-row">${facts.map(x => html`<div class="mq-fact"><dt>${x[0]}</dt><dd><b>${x[1]}</b><small>${x[2]}</small></dd></div>`)}</dl>` : ''}
      ${importLocation(f)}
      ${f.mode === 'Replace' && MQ.caller?.kind === 'owner' ? html`${path('Previous path', d?.replaced?.path)}
        <div data-recovery="${f.ordinal}" role="status">Checking recovery details…</div>` : ''}
      ${!history && MQ.caller?.kind === 'owner' && imp.wait === 'upgrade_held' && f.reason === 'Upgrade held' && matchMedia('(min-width: 901px)').matches
        ? d?.replaced ? html`${path('Current file', d.replaced.path)}
          <button type="button" class="mq-btn mq-btn--sm" data-review-upgrade="${f.ordinal}">Review replacement</button>`
          : html`<p>Keep the current file. Singularr needs one matching movie cut or exact episode to offer replacement.</p>` : ''}
      ${why ? html`<p class="ac-import-why" data-tone="${tone}">${why}</p>` : ''}
      ${!history && imp.notReplaced && f.reason === 'Upgrade held' ? html`<p class="ac-import-why" data-tone="warn">Not replaced automatically: ${imp.notReplaced}</p>` : ''}
    </article>`;
  };
  /* The text subtitles of a download: which were written beside the video, and why another was not. */
  const subtitles = list => {
    if (!list.length) return '';
    const out = list.filter(s => s.state === 'left_out').length;
    return html`<details class="mq-why ac-import-aside" data-subtitles><summary>${MQ.plural(list.length, 'subtitle')}${out ? `, ${out === list.length ? 'all' : fmt.num(out)} left out` : ''}</summary>
      <ul>${list.map(s => html`<li><code>${s.name}</code><small>${MQ.writtenSubtitle(s)}</small></li>`)}</ul></details>`;
  };
  const importSection = (q, imp, history = false) => {
    const placed = imp.files.filter(f => !setAside(f));
    const aside = imp.files.filter(setAside);
    const changed = !history && imp.actions.includes('use-current');
    const revision = Number.isSafeInteger(imp.library.revision) && Number.isSafeInteger(imp.library.current)
      ? `Using revision ${imp.library.revision}. Current revision ${imp.library.current}.` : '';
    return html`<h4>Import</h4>
      ${MQ.kv([['Status', html`${dot(imp.status, importTone(imp))}${imp.expected && imp.reason ? html`<small class="ac-import-reason">${imp.reason}</small>` : ''}`], ['Library', imp.library.name], ['Quality profile', q.profile]])}
      ${changed ? html`<div class="ac-import-note">${MQ.callout('Library changed', revision, 'info', html`<button type="button" class="mq-btn mq-btn--sm" data-import-act="use-current">Use current settings</button>`)}</div>` : ''}
      ${placed.length ? html`<div class="mq-files ac-import-files">${placed.map(f => importFile(f, imp, history))}</div>` : ''}
      ${aside.length ? html`<details class="mq-why ac-import-aside"><summary>${MQ.plural(aside.length, 'file set aside', 'files set aside')}</summary>
        <ul>${aside.map(f => html`<li><code>${f.name}</code><small>${f.reason || KIND[f.kind] || f.kind}</small></li>`)}</ul></details>` : ''}
      ${subtitles(imp.subtitles || [])}`;
  };
  const IMPORT_ACT = { match: ['Match files', 'check'], retry: ['Retry', 'refresh', 'Retry requested'], cancel: ['Cancel import', 'x', 'Import canceled'],
    scan: ['Scan again', 'refresh', 'Scan requested'], check: ['Check again', 'search', 'Checking the media server'] };
  /* Match files leads where the owner has to say what the files are. Retry leads where the import stopped on something the owner can change; in motion, or at a stop that needs nothing of
     the owner, it only asks for a look. */
  const importButtons = imp => MQ.join(['match', 'scan', 'check', 'retry', 'cancel'].filter(a => imp.actions.includes(a) && (a !== 'match' || MQ.caller?.kind === 'owner'))
    .map(a => (a === 'scan'
      ? MQ.actBtn(IMPORT_ACT.scan[0], { icon: IMPORT_ACT.scan[1], primary: true, needs: 'mediaServer', action: 'scan', data: 'data-import-act="scan"' })
      : html`<button type="button" class="mq-btn${a === 'match' || (a === 'retry' && imp.reason && !imp.expected && !imp.actions.includes('match')) ? ' mq-btn--primary' : ''}" data-import-act="${a}">${icon(IMPORT_ACT[a][1], 'mq-icon--sm')}${IMPORT_ACT[a][0]}</button>`)));
  async function reviewUpgrade(q, button, drawer) {
    if (!actionable(q) || MQ.caller?.kind !== 'owner') return;
    const ordinal = Number(button.dataset.reviewUpgrade);
    const url = `/imports/${encodeURIComponent(q.import.id)}/upgrade`;
    button.disabled = true;
    const result = await MQ.send('POST', url, {ordinal});
    button.disabled = false;
    if (!button.isConnected) return;
    if (!result.ok) { MQ.toast(result.data?.detail || 'Could not verify the upgrade', 'bad'); return; }
    const review = result.data;
    let sending = false;
    const dialog = MQ.dialog({title:'Review replacement', canClose:() => !sending,
      body:html`<div class="mq-stack">
        <h4>${review.title} · ${review.season != null ? episodes(review) : review.edition || 'Movie'}</h4>
        ${MQ.kv([['Library', q.import.library.name], ['Profile', review.profile], ['Upgrade', review.reason]])}
        ${path(`Current · ${fmt.size(review.original.size)}`, review.original.path)}
        ${path(`Incoming · ${fmt.size(review.bytes)}`, review.source)}
        ${path('After replacement', review.destination)}
        <p>Singularr verifies the new file and keeps the original. <b>Replaced files</b> on Wanted can bring it back.</p>
        <p role="alert"></p></div>`,
      foot:html`<button class="mq-btn" type="button" data-close>Cancel</button><button class="mq-btn mq-btn--primary" type="button" data-replace>Replace and keep original</button>`});
    const confirm = dialog.el.querySelector('[data-replace]');
    confirm.addEventListener('click', async () => {
      if (!actionable(q) || !button.isConnected) { dialog.close(); return; }
      sending = true;
      dialog.el.querySelectorAll('button').forEach(b => { b.disabled = true; });
      confirm.textContent = 'Verifying files…';
      const r = await MQ.send('POST', url, {ordinal, confirm:review});
      if (!r.ok || !r.data?.queued) {
        const refused = [400, 401, 403, 404, 409].includes(r.status);
        const latest = await MQ.api(`/imports/${encodeURIComponent(q.import.id)}`);
        const current = latest?.files?.find(f => f.ordinal === ordinal);
        const message = refused ? (r.data?.detail || 'Replacement refused.') :
          'Confirmation was interrupted. The replacement may still be running. Check the import before trying again.';
        const alert = dialog.el.querySelector('[role="alert"]');
        alert.textContent = message + (current ? ` Current status · ${current.result || current.reason || latest.status}` : '');
        if (current?.recoveryFolder) alert.append(document.createTextNode(` · Recovery folder · ${current.recoveryFolder}`));
        sending = false;
        confirm.hidden = true;
        dialog.el.querySelectorAll('[data-close]').forEach(b => { b.disabled = false; });
        dialog.el.querySelector('footer [data-close]').textContent = 'Close';
        drawer.close();
        reread();
        return;
      }
      sending = false;
      dialog.close(); drawer.close(); reread();
      MQ.toast('Replacement queued. Check the import for its receipt.', 'ok');
    });
  }
  /* An import by hand, or the match of one whose files could not be told. */
  function manualImport(q, d) {
    if (!actionable(q)) return;
    const matching = q.import?.actions.includes('match');
    d?.close();
    MQ.manualImport.open({ download: matching && !q.import.byHand ? null : q, importId: matching ? q.import.id : null, done: () => reread() });
  }
  const changingImports = new Set();
  const importUrl = (imp, action) => '/imports/' + encodeURIComponent(imp.id) + '/' + action
    + (['retry','cancel'].includes(action) && Number.isSafeInteger(imp.revision) ? '?revision=' + imp.revision : '');
  async function importAct(q, act, d) {
    if (act === 'match') { manualImport(q, d); return; }
    if (!actionable(q) || !q.import?.actions.includes(act) || changingImports.has(q.import.id)) return;
    const latest = currentDownload(q).import;
    if (latest.updatedAt !== q.import.updatedAt || !latest.actions.includes(act)) {
      MQ.toast('This import changed. Open its details again.', 'warn');
      return;
    }
    changingImports.add(q.import.id);
    let r;
    try { r = await MQ.send('POST', importUrl(q.import,act)); }
    finally { changingImports.delete(q.import.id); }
    if (!r.ok) { MQ.toast(r.data?.title || r.data?.detail || "Couldn't change the import", 'bad'); return; }
    MQ.toast(act === 'use-current' ? 'Current settings in use' : IMPORT_ACT[act][2], 'ok');
    const current = d?.el.isConnected && MQ.drawer.current === d;
    if (current) d.close();
    reread();
    if (q.deliveryAct && MQ.delivery?.enabled()) {
      refreshHistory();
      if (current) deliveryDrawer(q.deliveryAct);
    }
  }

  /* ------------------------------------------------------------------- queue */
  function queueColumns(kind) {
    return [
      { key: 'title', label: kind === 'show' ? 'Show' : 'Movie', always: true, value: r => r.title.title, width: kind === 'show' ? '26%' : '34%',
        render: r => MQ.titleCell(r.title, r.release, r.attention ? { note: r.attention.reason, noteTone: r.stage === 'unassigned' ? 'warn' : '' }
          : r.import?.expected && r.import.reason ? { note: r.import.reason, noteTone: 'mute' } : { mono: true }) },
      kind === 'show' && { key: 'episode', label: 'Episode', width: '17%', m: 'sub', value: r => epText(r), sortValue: r => (r.episode ? r.episode.season * 1000 + r.episode.number : r.pack ? r.pack.season * 1000 : 0), render: epLine },
      kind === 'movie' && { key: 'edition', label: 'Edition', cls: 'hide-lg', value: r => r.edition || 'Theatrical', render: r => (r.edition && r.edition !== 'Theatrical' ? r.edition : html`<span class="faint">Theatrical</span>`) },
      { key: 'quality', label: 'Quality', value: r => `${r.resolution || ''} ${r.source || ''}`, sortValue: r => r.resolution || 0, render: r => MQ.quality(r) },
      { key: 'stage', label: 'Status', value: r => removal(r)?.[0] || MQ.state(stageOf(r)).label,
        render: r => { const status = removal(r); return status ? dot(status[0], status[1]) : MQ.stateDot(stageOf(r)); } },
      { key: 'progress', label: 'Progress', type: 'progress', live: true, width: '150px', value: r => r.progress, render: r => MQ.progress(r.progress, TONE[stageOf(r)]) },
      { key: 'size', label: 'Size', type: 'size' },
      { key: 'speed', label: 'Speed', align: 'end', live: true, cls: 'hide-lg', value: r => r.speed || 0, render: r => (r.speed ? fmt.speed(r.speed) : '') },
      { key: 'eta', label: 'Time left', align: 'end', live: true, value: r => (r.eta == null ? null : r.eta), render: r => fmt.eta(r.eta) },
      { key: 'indexer', label: 'Indexer', cls: 'hide-xl c-dim' },
      { key: 'client', label: 'Download client', optional: true, cls: 'c-dim' },
      { key: 'group', label: 'Release group', optional: true, cls: 'c-dim' },
      { key: 'score', label: 'Score', type: 'num', optional: true },
      { key: 'profile', label: 'Quality profile', optional: true, cls: 'c-dim' },
      { key: 'added', label: 'Added', type: 'rel', cls: 'hide-md c-dim' },
      { key: 'actions', label: '', sort: false, always: true, m: 'sub', td: 'c-actions', render: more },
    ].filter(Boolean);
  }
  function showRecovery(host,item) {
    for (const line of host.querySelectorAll('[data-recovery]')) {
      const f = item?.files?.find(file => file.ordinal === Number(line.dataset.recovery));
      const folder = f?.recoveryFolder;
      if (!folder) { line.textContent = 'Recovery details unavailable. Check the placement worker.'; continue; }
      line.innerHTML = String(html`${path('Recovery ID', folder.split('/').pop())}
        ${f.receipt ? html`${path('Original kept at', folder + '/original')}${path('Receipt', f.receipt.sha256)}`
          : html`${path('Recovery folder to check', folder)}<small>Placement unconfirmed. Check the previous path and this folder.</small>`}`);
    }
  }
  function serviceStatus(q) {
    const service = id => MQ.workspace?.integrations?.find(i => i.id === id);
    const manager = service(q.managerId);
    const client = service(q.clientId);
    const target = [manager,client].find(i => i?.state === 'down') || manager || client;
    const id = target?.id || q.managerId || q.clientId;
    if (!id) return '';
    const stamp = target?.lastCheck || q.reportedAt;
    const offline = target?.state === 'down';
    const step = offline ? 'Check the connection before retrying.' : q.stage === 'unassigned'
      ? 'Check the client category and library mapping.' : q.attention ? 'Check the service and its path mapping.' : 'Follow progress here.';
    return html`<section class="dl-summary"><header><strong>${MQ.delivery.service(id,target?.name)}${offline ? ' · Offline' : ''}</strong>
      <small>${stamp ? fmt.datetime(stamp) : 'No report yet'}</small></header><p>${step}</p></section>`;
  }
  function queueDrawer(q) {
    if (!actionable(q)) return;
    const st = stageOf(q);
    const status = removal(q);
    const kind = q.kind === 'show' ? 'show' : 'movie';
    const t = q.title;
    const imp = q.import;
    const d = MQ.drawer({
      wide: !!imp,
      title: html`${t.title}${t.year ? html` <span class="muted" style="font-weight:400">${t.year}</span>` : ''}`,
      label: t.title,
      sub: MQ.join([q.kind === 'show' ? epText(q) : q.edition && q.edition !== 'Theatrical' ? q.edition : 'Movie', MQ.quality(q)], raw(' · ')),
      art: MQ.art(t.poster, 'w154', t.title),
      head: html`<div class="mq-row" style="margin-top:6px">${MQ.badge(st)}${q.request || q.managerId ? html`<a class="mq-tag" href="${MQ.to('requests',null,{kind:q.kind,q:t.title})}">Requests for title</a>` : ''}<a class="mq-link" style="font-size:13px" href="${MQ.link(t.id)}">Open title</a></div>`,
      body: html`
        ${status ? MQ.callout(status[0], status[2], status[1]) : ''}
        ${q.attention ? html`<div style="margin-top:14px">${MQ.callout(q.attention.reason, html`${q.attention.fix || ''} ${q.attention.since ? html`<span class="nowrap">Since ${fmt.rel(q.attention.since)}</span>` : ''}`, q.stage === 'unassigned' ? 'warn' : 'bad')}${q.attention.message ? html`<details class="mq-why"><summary>Details</summary><code>${q.attention.message}</code></details>` : ''}</div>` : ''}
        ${q.refusal ? refusalFacts(q.refusal) : ''}
        ${MQ.delivery?.enabled() ? html`<div data-job>${q.deliveryAct ? 'Reading delivery…' : serviceStatus(q)}</div>` : ''}
        ${imp ? importSection(q, imp) : ''}
        <h4>Progress</h4>
        <div class="mq-stack">${raw(String(MQ.progress(q.progress, TONE[st])).replace('mq-progress"', 'mq-progress mq-progress--lg"'))}
        ${MQ.kv([['Downloaded', `${fmt.size(q.done ?? (q.size * q.progress) / 100)} of ${fmt.size(q.size)}`], ['Speed', q.speed ? fmt.speed(q.speed) : ''], ['Time left', fmt.eta(q.eta)], ['Peers', q.seeds != null ? `${q.seeds} seeds, ${q.peers ?? 0} peers` : ''], ['Added', fmt.datetime(q.added)]])}</div>
        ${MQ.storageCheck.available() && Number.isSafeInteger(q.size) && q.size > 0 ? html`<a class="mq-link" data-storage-size href="${MQ.to('activity', null, {tab:'storage', requiredBytes:q.size})}">Check storage for this download</a>` : ''}
        <h4>Release</h4>
        <code class="mq-code mq-code--wrap">${q.release}</code>
        <div style="margin-top:12px">${MQ.kv([['Quality', MQ.quality(q)], ['Video', [q.codec, q.hdr].filter(Boolean).join(', ')], ['Release group', q.group], ['Indexer', q.indexer], ['Download client', q.client], ['Manager', q.manager], ['Quality profile', q.profile]])}</div>
        ${q.trace?.length ? html`<h4>Score</h4>${MQ.trace(q.trace, q.score)}` : ''}
        ${q.timeline?.length ? html`<h4>Timeline</h4><ol class="mq-timeline">${q.timeline.map(e => html`<li><time>${fmt.datetime(e.at)}</time><div data-tone="${TONE[e.stage] || (e.stage === 'requested' ? 'warn' : 'mute')}"><b>${MQ.state(e.stage).label}</b><p>${e.detail || ''}</p></div></li>`)}</ol>` : ''}`,
      foot: imp ? html`${importButtons(imp)}${queueActs(q)}`
        : html`${!q.managerId && !MQ.manualImport.blocked(q) ? html`<button type="button" class="mq-btn mq-btn--primary" data-manual>${icon('folder', 'mq-icon--sm')}Import manually</button>` : ''}${q.refusal ? '' : MQ.act(st === 'attention' ? 'Search again' : 'Pause', { icon: st === 'attention' ? 'refresh' : 'pause', primary: st === 'attention', needs: st === 'attention' ? 'manager' : 'downloads', kind })}${queueActs(q)}`,
      onClose: MQ.table.unmark,
    });
    if (q.deliveryAct) MQ.delivery?.attach($('[data-job]', d.el), {act:q.deliveryAct});
    if (imp && d.el.querySelector('[data-recovery]')) {
      MQ.api(`/imports/${encodeURIComponent(imp.id)}`).then(item => {
        if (!d.el.isConnected) return;
        showRecovery(d.el,item);
      });
    }
    d.el.addEventListener('click', e => {
      const upgrade = e.target.closest('[data-review-upgrade]');
      if (upgrade) { reviewUpgrade(q, upgrade, d); return; }
      const ia = e.target.closest('[data-import-act]'); if (ia) { importAct(q, ia.dataset.importAct, d); return; }
      if (e.target.closest('[data-storage-size]')) { d.close(); return; }
      if (e.target.closest('[data-qimport]')) { importAnyway(q, d); return; }
      if (e.target.closest('[data-manual]')) { manualImport(q, d); return; }
      const rm = e.target.closest('[data-qremove]'); if (rm) removeDownload(q, rm.dataset.qremove === '1', d);
    });
  }
  const rowMenu = (btn, q) => {
    if (!actionable(q)) return;
    const kind = kindOf(q);
    const canImport = !!q.manager && MQ.mayAct('manager', kind, 'import');
    const canRemove = !!q.manager && MQ.mayAct('manager', kind, 'remove');
    const matching = q.import?.actions.includes('match'), held = MQ.manualImport.blocked(q);
    const removeTip = canRemove ? undefined : MQ.needTip('manager', kind, 'remove');
    return MQ.menu(btn, [
      { label: 'Open details', icon: 'panel', onClick: () => queueDrawer(q) }, { label: 'Open title', icon: kind, href: MQ.link(q.title.id) }, '-',
      { label: 'Pause', icon: 'pause', disabled: true, tip: MQ.needTip('downloads') }, { label: 'Search again', icon: 'refresh', disabled: true, tip: MQ.needTip('manager', kind) },
      q.refusal ? { label: 'Import anyway', icon: 'download', disabled: !canImport, tip: canImport ? undefined : MQ.needTip('manager', kind, 'import'), onClick: () => importAnyway(q) } : null,
      q.refusal && held && !matching ? null : { label: matching ? 'Match files' : 'Import manually', icon: 'folder', disabled: !matching && !!held, tip: matching ? undefined : held || undefined, onClick: () => manualImport(q) }, '-',
      { label: 'Remove', icon: 'x', tone: 'bad', disabled: !canRemove, tip: removeTip, onClick: () => removeDownload(q, false) }, { label: 'Remove and blocklist', icon: 'shield', tone: 'bad', disabled: !canRemove, tip: removeTip, onClick: () => removeDownload(q, true) },
    ].filter(Boolean), { align: 'end' });
  };

  /* ----------------------------------------------------------------- history */
  // History remains useful when the client has removed the job. Re-read the
  // exact attempt and import before offering any existing recovery action.
  async function deliveryDrawer(act) {
    if (!MQ.delivery.enabled() || !Number.isSafeInteger(act) || act < 1) return;
    const drawer = MQ.drawer({wide:true, title:'Delivery details', sub:'Download history',
      body:html`<div data-attempt role="status">Reading delivery…</div>`,
      foot:html`<span data-recovery-actions class="mq-row"></span><button class="mq-btn" type="button" data-refresh-delivery>Refresh status</button>
        <span class="mq-spacer"></span><button class="mq-btn" type="button" data-close>Close</button>`,
      onClose:() => { MQ.table.unmark(); if (MQ.hash.get('delivery') === String(act)) MQ.hash.set({delivery:null}); }});
    drawer.el.dataset.attemptId = String(act);
    const host = $('[data-attempt]', drawer.el);
    const controls = $('[data-recovery-actions]', drawer.el);
    let busy = false, current = null;
    async function read() {
      const {items} = await MQ.delivery.page({act});
      const d = items[0];
      if (!d) throw new Error();
      const imp = d.importId ? await MQ.api('/imports/' + d.importId) : null;
      const valid = imp && imp.id === d.importId && imp.client === d.client && imp.downloadId === d.downloadId
        && imp.library?.id === d.libraryId && imp.release === d.release && imp.tmdbId === d.tmdbId
        && imp.kind === d.kind && imp.season === d.season && JSON.stringify(imp.episodes) === JSON.stringify(d.episodes);
      return {d, imp:valid ? imp : null};
    }
    async function refresh(message = '') {
      if (busy) return;
      busy = true;
      controls.replaceChildren();
      try {
        current = await read();
        if (!host.isConnected) return;
        const {d,imp} = current;
        const actions = !d.conflict && imp && imp.state === d.importState
          ? ['retry','cancel'].filter(a => imp.actions.includes(a)) : [];
        host.innerHTML = String(html`${message ? html`<p role="status" data-result>${message}</p>` : ''}
          <h3>${d.title}</h3>${MQ.delivery.summary(d,true)}
          ${d.importId && !imp ? html`<p>Couldn’t verify the current import. Refresh before taking action.</p>` : ''}
          ${actions.length ? html`<p class="dl-recovery" id="recovery-hint">${actions.includes('retry') ? 'Retry checks this import again and may place missing files. ' : ''}${actions.includes('cancel') ? 'Cancel stops this import. ' : ''}The download and placed files stay in place.</p>` : ''}
          ${imp ? html`<div class="dl-files">${importSection({profile:imp.profile}, imp, true)}</div>` : ''}`);
        controls.innerHTML = String(MQ.join(actions.map(a => html`<button class="mq-btn${a === 'retry' ? ' mq-btn--primary' : ''}" type="button"
          aria-describedby="recovery-hint" data-recover="${a}">${a === 'retry' ? 'Retry import' : IMPORT_ACT[a][0]}</button>`)));
        if (imp) showRecovery(host,imp);
      } catch { current = null; host.textContent = (message + ' Delivery details unavailable. Refresh to check the current state.').trim(); }
      finally { busy = false; }
    }
    drawer.el.addEventListener('click', async e => {
      if (busy) return;
      if (e.target.closest('[data-refresh-delivery]')) { refresh(); return; }
      const button = e.target.closest('[data-recover]');
      if (!button || !current?.imp) return;
      const action = button.dataset.recover;
      if (!['retry','cancel'].includes(action) || !current.imp.actions.includes(action) || changingImports.has(current.imp.id)) return;
      changingImports.add(current.imp.id);
      busy = true;
      controls.querySelectorAll('button').forEach(b => { b.disabled = true; });
      let message = 'The import changed. Check its current status.';
      try {
        const {imp, d} = await read();
        if (button.isConnected && MQ.delivery.enabled() && !d.conflict && imp && imp.id === current.imp.id
            && imp.state === d.importState && imp.revision === current.imp.revision && imp.updatedAt === current.imp.updatedAt && imp.actions.includes(action)) {
          const result = await MQ.send('POST', importUrl(imp,action));
          message = result.ok ? IMPORT_ACT[action][2]
            : result.data?.detail || 'No confirmation. Check status before trying again.';
          reread();
          refreshHistory();
        }
      } catch { message = 'No confirmation. Check status before trying again.'; }
      finally { changingImports.delete(current.imp.id); busy = false; if (host.isConnected) refresh(message); }
    });
    await refresh();
  }
  let refreshHistory = () => {};
  function historyColumns(kind) {
    return [
      { key: 'at', label: 'Date', type: 'rel', always: true, width: '96px', cls: 'c-dim', m: 'sub' },
      { key: 'title', label: kind === 'show' ? 'Show' : 'Movie', always: true, m: 'main', value: r => r.title.title, width: '26%', render: r => MQ.titleCell(r.title, r.group || '') },
      kind === 'show' && { key: 'episode', label: 'Episode', m: 'sub', value: r => epText(r), render: epLine },
      { key: 'event', label: 'Event', value: r => r.label || (EVENT[r.event] || [r.event])[0], render: r => { const e = r.delivery ? [r.label,r.tone] : EVENT[r.event] || [r.event, 'mute']; return html`<span class="mq-state" data-tone="${e[1]}"><span class="mq-dot"></span>${e[0]}</span>`; } },
      { key: 'quality', label: 'Quality', value: r => fmt.quality(r.quality), render: r => (r.from ? html`<span class="mq-inline" style="gap:5px"><span class="muted">${fmt.quality(r.from)}</span>${icon('right', 'mq-icon--sm')}<b style="font-weight:550">${fmt.quality(r.quality)}</b></span>` : fmt.quality(r.quality)) },
      { key: 'source', label: 'Source', cls: 'hide-lg c-dim' },
      { key: 'detail', label: 'Detail', cls: 'hide-md c-dim', sort: false },
      { key: 'size', label: 'Size', type: 'size', cls: 'hide-lg' },
    ].filter(Boolean);
  }
  function historyDrawer(h) {
    if (h.delivery) { MQ.hash.set({delivery:h.delivery.act}); return; }
    const e = EVENT[h.event] || [h.event, 'mute'];
    MQ.drawer({
      title: h.title.title, sub: MQ.join([h.kind === 'show' ? epText(h) : h.title.year, fmt.datetime(h.at)], raw(' · ')), art: MQ.art(h.title.poster, 'w154', h.title.title),
      head: html`<div class="mq-row" style="margin-top:6px"><span class="mq-badge" data-tone="${e[1]}">${e[0]}</span></div>`,
      body: html`<h4>Details</h4><p>${h.detail || ''}</p><div style="margin-top:12px">${MQ.kv([['Quality', h.from ? `${fmt.quality(h.from)} to ${fmt.quality(h.quality)}` : fmt.quality(h.quality)], ['Source', h.source], ['Release group', h.group], ['Size', fmt.size(h.size)], ['Date', fmt.datetime(h.at)]])}</div>`,
      foot: html`<a class="mq-btn" href="${MQ.to('journal', null, { q: h.title.title })}">${icon('journal', 'mq-icon--sm')}Open in Journal</a><span class="mq-spacer"></span><a class="mq-btn mq-btn--ghost" href="${MQ.link(h.title.id)}">Open title${icon('right', 'mq-icon--sm')}</a>`,
      onClose: MQ.table.unmark,
    });
  }

  /* ------------------------------------------------------------------ wanted */
  function movieBacklog(host) {
    let generation = 0, timer = null;
    const labels = { unmonitored: 'Monitoring off', missing: 'Missing', unreleased: 'Release pending',
      inPlex: 'Check server files', upgrade: 'Below target', available: 'Available' };
    function row(r, library) {
      const title = r.name || 'TMDB ' + r.tmdb;
      const href = MQ.to('title', { id: 'movie-' + r.tmdb, library }, { at: 'library' });
      const search = r.lastSearch;
      const action = search && (search.notSent || (search.queued ? 'Grab queued' : search.action === 'hold' ? 'Held' : 'Decision only'));
      return html`<tr>
        <td>${r.name ? html`<a class="mq-link" href="${href}">${title}</a>` : title}
          <small>${[r.year, 'TMDB ' + r.tmdb].filter(Boolean).join(' · ')}</small></td>
        <td><b>${labels[r.state] || 'Review'}</b><small>${r.reason || (r.monitored ? 'Monitored' : 'Kept in library')}</small>
          <small>${[r.digital && 'Digital ' + r.digital, r.physical && 'Disc ' + r.physical,
            !r.digital && !r.physical && r.theatrical && 'Theaters ' + r.theatrical].filter(Boolean).join(' · ')}</small></td>
        <td>${r.files.map(f => html`<div>${f.edition} · ${f.quality || 'Quality unknown'}
          <small>${f.score} points · Target ${r.cutoff} ${f.protections.length ? ' · Protected by ' + f.protections.join(', ') : ''}</small></div>`)}
          ${r.files.length ? '' : r.state === 'missing' ? 'No file listed' : 'No verified file score'}</td>
        <td>${search ? html`${action} · ${search.reason || 'Review the search'}
          <small>${search.edition || 'Any cut'} · ${fmt.datetime(search.at)}</small>` : 'No decision recorded'}</td>
      </tr>`;
    }
    async function load() {
      const seq = ++generation;
      const query = new URLSearchParams();
      const text = MQ.hash.get('q', '');
      if (text) query.set('q', text);
      const lib = MQ.hash.get('backlogLibrary');
      if (lib) query.set('library', lib);
      const page = MQ.hash.get('backlogPage');
      if (page) query.set('page', page);
      host.setAttribute('aria-busy', 'true');
      try {
        const result = await MQ.fetchJson('/acquire/backlog?' + query, { tries: 1 });
        if (seq !== generation || host.hidden) return;
        const current = result.libraries.find(l => l.id === result.library);
        host.innerHTML = String(html`<div class="mq-toolbar"><h2>Movies managed by Singularr</h2>
          ${current ? html`<select class="mq-input" aria-label="Singularr movie library">${result.libraries.map(l =>
            html`<option value="${l.id}">${l.name} · ${l.id}</option>`)}</select>
            ${current.profile ? html`<a class="mq-link" href="${MQ.to('rules', null, { tab: 'profiles', profile: current.profile })}">${current.profile}</a>` : 'No profile'}` : ''}
          <button type="button" class="mq-btn mq-btn--sm" data-repeat>Refresh</button></div>
          ${current ? html`<p>Open a title to review monitoring or search for a cut. A saved choice tracks the movie.</p>
            <details><summary>Check a movie list</summary>
              <p>Paste up to 100 TMDB movie IDs. Exclusions apply to this preview only. Nothing is added or saved.</p>
              <form class="mq-toolbar" data-preview-list>
                <label>Movie IDs <input class="mq-input" required name="proposed" maxlength="1500" placeholder="603, 604"></label>
                <label>Exclude IDs <input class="mq-input" name="exclude" maxlength="1500"></label>
                <button type="submit" class="mq-btn">Check list</button>
                <output role="status"></output>
              </form>
            </details>
            ${result.collectionGap ? html`<p role="status">Feed gap since ${fmt.datetime(result.collectionGap)}. Check indexer limits and use live search for missing titles.</p>` : ''}
            ${result.rows.length ? html`<table><thead><tr><th>Movie</th><th>Library status</th><th>File scores</th><th>Last automatic search</th></tr></thead>
              <tbody>${result.rows.map(r => row(r, current.id))}</tbody></table>` : html`<p>${text ? 'No matching choices.' : 'No saved monitoring choices. Open a movie to add it to this library.'}</p>`}
            <div class="mq-toolbar">
              ${result.page > 1 ? html`<button class="mq-btn mq-btn--sm" data-bpage="${result.page - 1}">Previous</button>` : ''}
              <span>Page ${result.page}</span>
              ${result.more ? html`<button class="mq-btn mq-btn--sm" data-bpage="${result.page + 1}">Next</button>` : ''}
            </div>` : html`<p>Choose a movie library in <a class="mq-link" href="${MQ.to('settings', null, { tab: 'libraries' })}">Settings → Libraries</a> to start monitoring.</p>`}`);
        if (current) {
          const form = $('[data-preview-list]', host);
          form.onsubmit = async event => {
            event.preventDefault();
            const output = $('output', form);
            const clean = field => form.elements.namedItem(field).value.trim().split(/[,\s]+/).filter(Boolean).join(',');
            const list = clean('proposed');
            const exclude = clean('exclude');
            const valid = ids => ids.split(',').length <= 100 && ids.split(',').every(id =>
              /^[1-9][0-9]{0,9}$/.test(id) && Number(id) <= 2147483647);
            if (!valid(list) || (exclude && !valid(exclude))) {
              output.textContent = 'Enter up to 100 numeric TMDB IDs in each field.';
              return;
            }
            const submit = $('button', form);
            submit.disabled = true;
            output.textContent = 'Checking list…';
            try {
              const params = new URLSearchParams({ library: current.id, list });
              if (exclude) params.set('exclude', exclude);
              const check = await MQ.fetchJson('/acquire/backlog?' + params, { tries: 1 });
              if (check.library !== current.id) throw Error();
              output.innerHTML = String(html`<ul>${check.list.map(t => html`<li>${t.title || 'TMDB'} · ${t.tmdb} · ${t.outcome}</li>`)}</ul>`);
            } catch {
              output.textContent = 'Cannot check this list. Check the library and enter up to 100 numeric IDs.';
            } finally { submit.disabled = false; }
          };
          const picker = $('select', host);
          picker.value = current.id;
          picker.onchange = () => MQ.hash.set({ backlogLibrary: picker.value, backlogPage: null });
        }
      } catch {
        if (seq === generation) host.innerHTML = String(html`<p>Movie backlog unavailable. Check the library and retry.</p><button type="button" class="mq-btn" data-repeat>Retry</button>`);
      } finally {
        if (seq === generation) host.removeAttribute('aria-busy');
      }
    }
    host.onclick = event => {
      const btn = event.target.closest('button');
      if (!btn) return;
      if (btn.dataset.bpage) MQ.hash.set({ backlogPage: btn.dataset.bpage });
      if ('repeat' in btn.dataset) {
        if (!$('select', host) && MQ.hash.get('backlogLibrary')) MQ.hash.set({ backlogPage: null, backlogLibrary: null });
        else load();
      }
    };
    let key;
    return visible => {
      host.hidden = !visible;
      const next = visible && JSON.stringify(['q', 'backlogLibrary', 'backlogPage'].map(k => MQ.hash.get(k)));
      if (key === next) return;
      key = next;
      clearTimeout(timer);
      generation++;
      if (!visible) return;
      host.textContent = 'Reading movies managed by Singularr…';
      timer = setTimeout(load, 160);
    };
  }

  function seriesBacklog(host) {
    const keys = { q: 'q', library: 'seriesLibrary', page: 'seriesPage', show: 'seriesChoice', season: 'seriesSeason' };
    const states = { unmonitored: 'Monitoring off', missing: 'Missing', unaired: 'Upcoming',
      unverified: 'Check server files', available: 'Available', upgrade: 'Below target' };
    const seasonLabel = n => n === 0 ? 'Specials' : 'Season ' + n;
    let timer, generation = 0, current;
    const reset = { seriesPage: null, seriesChoice: null, seriesSeason: null };
    async function load(params, seq) {
      try {
        const r = await MQ.fetchJson('/acquire/series-backlog?' + params, { tries: 1 });
        if (seq !== generation || host.hidden) return;
        const lib = r.libraries.find(l => l.id === r.library);
        const active = r.shows.find(t => t.tmdb === r.show);
        const chosen = r.seasons.find(s => s.number === r.season);
        const title = active && MQ.to('title', { id: 'show-' + active.tmdb, library: r.library }, { at: 'library', season: r.season == null ? null : String(r.season) });
        host.innerHTML = String(html`<div class="mq-toolbar"><h2>Series managed by Singularr</h2>
          ${lib ? html`<select class="mq-input" aria-label="Singularr series library" data-s-library>${r.libraries.map(l =>
            html`<option value="${l.id}">${l.name} · ${l.id}</option>`)}</select>
            ${lib.profile ? html`<a class="mq-link" href="${MQ.to('rules',null,{tab:'profiles',profile:lib.profile})}">${lib.profile}</a>` : 'No profile'}` : ''}
          <button class="mq-btn mq-btn--sm" data-s-refresh>Refresh</button></div>
          ${!lib ? html`<p>Choose a series library in <a class="mq-link" href="${MQ.to('settings', null, { tab: 'libraries' })}">Settings → Libraries</a> to start monitoring.</p>` : html`
          <div class="mq-toolbar">
            ${active ? html`<select class="mq-input" aria-label="Series" data-s-show>${r.shows.map(t =>
              html`<option value="${t.tmdb}">${t.name || 'Unknown series'} · TMDB ${t.tmdb}</option>`)}</select>
              ${chosen ? html`<select class="mq-input" aria-label="Season" data-s-season>${r.seasons.map(s =>
                html`<option value="${s.number}">${seasonLabel(s.number)} · ${s.monitored ? 'Monitored' : 'Off'}${s.airDate ? ' · ' + s.airDate : ''}</option>`)}</select>` : ''}
              ${active.name ? html`<a class="mq-link" href="${title}">Open series</a>` : ''}` : 'No series with saved choices on this page.'}
            ${r.page > 1 ? html`<button class="mq-btn mq-btn--sm" data-s-page="${r.page - 1}">Previous series</button>` : ''}
            ${r.more ? html`<button class="mq-btn mq-btn--sm" data-s-page="${r.page + 1}">Next series</button>` : ''}
          </div>
          ${active ? html`<p>${r.status || 'Schedule unknown'}${r.recordedAt ? ' · Season checked ' + fmt.datetime(r.recordedAt) : ''}
            ${r.reason ? '' : html` · <b>${r.verified} of ${r.episodes.length} episodes with verified files</b>`}</p>
            ${r.reason ? html`<p role="status">${r.reason} Review the calendar before searching. Saved overrides stay on their original slots.</p>`
              : html`<p>Open the series to adjust monitoring or search for missed episodes. Specials need their own choice.</p>`}
            ${r.episodes.length ? html`<details${MQ.raw(MQ.hash.get('kind') === 'show' ? ' open' : '')}>
              <summary>${seasonLabel(r.season)} · ${r.episodes.length} episodes</summary>
              <table aria-label="Season coverage"><thead><tr><th>Episode</th><th>Air date</th><th>Monitoring</th><th>Coverage</th></tr></thead>
              <tbody>${r.episodes.map(e => html`<tr><td><b>E${e.number}</b> ${e.title || 'Title unknown'}
                  ${e.savedId && e.savedId !== e.currentId ? html`<small>Saved TMDB ${e.savedId} · Current ${e.currentId || 'unknown'}</small>` : ''}</td>
                <td>${e.airDate || 'Unscheduled'}</td><td>${e.monitored ? 'On' : 'Off'}<small>${e.source}</small></td>
                <td>${states[e.state] || 'Review order'}<small>${e.copies ? e.copies + (e.copies === 1 ? ' file' : ' files') : e.reason || ''}</small></td></tr>`)}</tbody></table></details>` : ''}` : ''}`}`);
        for (const [key, value, change] of [
          ['library', r.library, id => ({ ...reset, seriesLibrary: id })],
          ['show', r.show, id => ({ seriesChoice: id, seriesSeason: null })],
          ['season', r.season, id => ({ seriesChoice: String(r.show), seriesSeason: id })],
        ]) {
          const select = $('[data-s-' + key + ']', host);
          if (!select) continue;
          select.value = String(value);
          select.onchange = () => MQ.hash.set(change(select.value));
        }
      } catch {
        if (seq === generation) host.innerHTML = String(html`<p>Series calendar unavailable. Check the library and try again.</p><button class="mq-btn" data-s-reset>Reset series view</button>`);
      } finally {
        if (seq === generation) host.removeAttribute('aria-busy');
      }
    }
    host.onclick = event => {
      const btn = event.target.closest('button');
      if (!btn) return;
      if (btn.dataset.sPage) MQ.hash.set({ ...reset, seriesPage: btn.dataset.sPage });
      else if ('sReset' in btn.dataset) { MQ.hash.set({ ...reset, seriesLibrary: null }); draw(true, true); }
      else if ('sRefresh' in btn.dataset) draw(true, true);
    };
    function draw(visible, force = false) {
      host.hidden = !visible;
      const params = new URLSearchParams();
      for (const [name, key] of Object.entries(keys)) {
        const value = MQ.hash.get(key);
        if (value) params.set(name, value);
      }
      const key = visible && params.toString() + ':' + MQ.hash.get('kind', 'all');
      if (key === current && !force) return;
      current = key;
      clearTimeout(timer);
      const seq = ++generation;
      if (!visible) return;
      host.textContent = 'Reading series managed by Singularr…';
      host.setAttribute('aria-busy', 'true');
      timer = setTimeout(() => load(params, seq), 160);
    }
    return draw;
  }

  function wantedColumns(kind) {
    return [
      { key: 'title', label: kind === 'show' ? 'Show' : 'Movie', always: true, value: r => r.title.title, width: '30%', render: r => MQ.titleCell(r.title, [r.edition, r.monitored === false && 'Unmonitored'].filter(Boolean).join(' · ')) },
      kind === 'show' && { key: 'episode', label: 'Episode', m: 'sub', value: r => epText(r), render: epLine },
      { key: 'why', label: 'Reason', m: 'side', value: r => (r.why === 'upgrade' ? 'Can be upgraded' : notOut(r) ? MQ.state(r.kind === 'show' ? 'unaired' : 'unreleased').label : 'Missing'), render: r => (r.why === 'upgrade' ? html`<span class="mq-state" data-tone="warn"><span class="mq-dot"></span>Can be upgraded</span>` : MQ.stateDot(notOut(r) ? (r.kind === 'show' ? 'unaired' : 'unreleased') : 'missing')) },
      { key: 'released', label: kind === 'show' ? 'Aired' : 'Released', type: 'date', cls: 'c-dim' },
      { key: 'have', label: 'Current', value: r => fmt.quality(r.have), render: r => fmt.quality(r.have) || html`<span class="faint">No file</span>` },
      { key: 'want', label: 'Cutoff', value: r => fmt.quality(r.want) },
      { key: 'profile', label: 'Quality profile', cls: 'hide-lg c-dim' },
      { key: 'lastSearch', label: 'Last search', type: 'rel', cls: 'hide-md c-dim' },
      { key: 'actions', label: '', sort: false, always: true, m: 'sub', td: 'c-actions', render: r => (notOut(r) || ownRow(r) ? '' : r.title?.id ? MQ.actBtn('Search', { sm: true, icon: 'search', needs: 'manager', kind, action: 'search', data: `data-wsearch="${r.id}"` }) : MQ.act('Search', { sm: true, icon: 'search', needs: 'manager', kind, action: 'search' })) },
    ].filter(Boolean);
  }
  /* ----------------------------------------------------------------- compare */
  /* What a manager would take beside what Singularr took, for the titles that moved here from it. */
  const RESULT = { same: ['Same release', 'ok'], equal: ['Same worth', 'ok'], better: ['Singularr better', 'ok'], lower: ['Manager better', 'warn'], manager: ['Manager only', 'warn'], singularr: ['Singularr only', 'info'] };
  const episodesOf = r => {
    if (r.season == null) return '';
    const n = r.episodes || [];
    const run = n.length > 1 && n.every((e, i) => !i || e === n[i - 1] + 1);
    return n.length === 1 ? fmt.ep(r.season, n[0]) : run ? `${fmt.ep(r.season, n[0])} to E${String(n.at(-1)).padStart(2, '0')}` : `Season ${r.season}, ${MQ.plural(n.length, 'episode')}`;
  };
  const resultState = r => { const w = RESULT[r.outcome] || [r.outcome, 'mute']; return html`<span class="mq-state" data-tone="${w[1]}"><span class="mq-dot"></span>${w[0]}</span>`; };
  const sideCell = (s, none) => (s ? html`<span class="mq-cell-two"><b style="font-weight:550">${MQ.join([fmt.quality(s.quality) || 'Quality unknown', `${fmt.num(s.score)} points`], ' · ')}</b><small title="${s.release}">${s.release}</small></span>` : html`<span class="faint">${none}</span>`);
  function comparedColumns(kind, name) {
    return [
      { key: 'at', label: 'Date', type: 'rel', always: true, width: '90px', cls: 'c-dim', m: 'hide' },
      { key: 'title', label: kind === 'show' ? 'Show' : 'Movie', always: true, m: 'main', value: r => r.title.title, width: '20%', render: r => MQ.titleCell(r.title, r.library) },
      kind === 'show' && { key: 'episode', label: 'Episodes', m: 'sub', value: r => (r.season || 0) * 10000 + (r.episodes?.[0] || 0), render: episodesOf },
      { key: 'outcome', label: 'Result', always: true, m: 'side', value: r => (RESULT[r.outcome] || [r.outcome])[0], render: resultState },
      { key: 'theirs', label: 'Manager', value: r => r.theirs?.score ?? null, render: r => sideCell(r.theirs, `Nothing from ${name(r.manager)}`), width: '24%' },
      { key: 'own', label: 'Singularr', value: r => r.own?.score ?? null, render: r => sideCell(r.own, 'Nothing'), width: '24%' },
      { key: 'why', label: 'Reason', cls: 'hide-lg c-dim', sort: false, value: r => r.why || '' },
    ].filter(Boolean);
  }
  function comparedDrawer(r, name) {
    const side = (label, s) => html`<h4>${label}</h4>${s ? MQ.kv([['Release', s.release], ['Quality', fmt.quality(s.quality)], ['Points', fmt.num(s.score)], ['Size', s.size ? fmt.size(s.size) : ''], ['Indexer', s.indexer], ['Date', fmt.datetime(s.at)], ['Taken', s.times > 1 ? MQ.plural(s.times, 'time') : '']]) : html`<p class="muted">Nothing taken</p>`}`;
    MQ.drawer({
      title: r.title.title, sub: MQ.join([episodesOf(r) || r.title.year, r.library], raw(' · ')), art: MQ.art(r.title.poster, 'w154', r.title.title),
      head: html`<div class="mq-row" style="margin-top:6px">${resultState(r)}</div>`,
      body: html`${r.why ? html`<h4>Reason</h4><p>${r.why}</p>` : ''}${side(name(r.manager), r.theirs)}${side('Singularr', r.own)}`,
      foot: html`<span class="mq-spacer"></span><a class="mq-btn mq-btn--ghost" href="${MQ.link(r.title.id)}">Open title${icon('right', 'mq-icon--sm')}</a>`,
      onClose: MQ.table.unmark,
    });
  }

  /* A row of a library Singularr manages: its own schedule searches, not a manager. */
  const ownRow = r => /^[hw]-singularr-/.test(r.id);
  /* A wanted title with a release or air date still ahead: there is nothing to search for yet. */
  const notOut = w => w.why !== 'upgrade' && !!w.released && new Date(w.released) > MQ.now;
  /* Ask the managers to search for wanted movies and episodes: at most 50 at a time, one command per manager. */
  async function searchWanted(rows) {
    const items = rows.filter(w => w.title?.id && !notOut(w) && !ownRow(w)).map(w => (w.episode ? { title: w.title.id, season: w.episode.season, episode: w.episode.number } : { title: w.title.id }));
    if (!items.length) { if (rows.some(ownRow)) MQ.toast('Singularr searches for these by schedule', 'warn'); return; }
    if (items.length > 50) { MQ.toast('At most 50 at a time', 'warn'); return; }
    const r = await rested(await MQ.send('POST', '/search', { items }));
    if (!r.ok) { MQ.toast(r.data?.detail || r.data?.title || "Couldn't search", 'bad'); return; }
    MQ.toast(`Search requested for ${MQ.plural(items.length, rows[0].kind === 'show' ? 'episode' : 'movie')}`, 'ok');
  }

  /* -------------------------------------------------------------------- page */
  const KINDS = [['movie', 'Movies'], ['show', 'Shows']];
  /* In the view of both kinds each block shows its first rows, so both are in sight; one kind alone shows everything. */
  const SHARED_ROWS = 10;

  MQ.page({
    id: 'activity', title: MQ.downloadsLabel(),
    async render(root) {
      /* The page does not wait for its records. Live, each tab reads its own part of the activity record (queue,
         history, wanted): the shown tab's first, the others after it, so a slow or failed part stays inside its tab
         with its own Retry. The demo reads its whole sample at once. */
      const live = MQ.live;
      const data = live ? { queue: [], history: [], wanted: [] } : await MQ.data('activity.json');
      /* What the processing services did and are doing: read when the installation has one. */
      const proc = MQ.proc ? await MQ.proc.summary() : null;
      /* Runs are read when their tab opens: the page does not wait for them. */
      const runs = [];
      let queueRead = !live;
      const headMeta = () => {
        const moving = data.queue.filter(q => !done(q)).length;
        const attention = data.queue.filter(q => q.attention).length;
        const speed = data.queue.reduce((n, q) => n + (q.speed || 0), 0);
        return MQ.join([queueRead ? `${moving} active` : '', queueRead && attention ? `${attention} need attention` : '', queueRead && speed ? fmt.speed(speed) : '', proc?.counts?.open ? `${proc.counts.open} processing` : ''], ', ');
      };
      root.innerHTML = String(html`<div class="mq-wrap">
        <header class="mq-head"><h1>${MQ.downloadsLabel()}<span class="mq-head-meta">${headMeta()}</span></h1>
          <div class="mq-head-actions"><button class="mq-btn mq-btn--ghost" data-jump-requests hidden>Viewer requests</button>${MQ.act('Search missing', { icon: 'search', needs: 'manager' })}${MQ.act('Pause all', { icon: 'pause', ghost: true, needs: 'downloads' })}</div></header>
        <div class="mq-kindbar" id="kind"></div>
        <div class="mq-tabrow mq-tabs--sticky"><div id="tabs"></div><div class="mq-inputwrap">${icon('search')}<input class="mq-input" type="search" id="q" placeholder="Filter by title, release, indexer" aria-label="Filter"></div></div>
        <section data-search-schedule aria-label="Automatic search" hidden></section>
        <section data-series-backlog aria-label="Singularr series backlog" hidden></section>
        <section data-movie-backlog aria-label="Singularr movie backlog" hidden></section>
        <div id="view"></div>
        <section class="ep-activity" data-viewer-requests aria-label="Viewer requests" hidden></section>
        <section class="ep-activity" data-episode-activity hidden></section></div>`);
      const view = $('#view', root);
      const nativeDesktop = live && MQ.caller?.kind === 'owner' && matchMedia('(min-width: 901px)').matches;
      const hasManagers = MQ.workspace?.integrations?.some(i => ['radarr','sonarr'].includes(i.type) && i.configured !== false);
      const showSchedule = live && MQ.caller?.kind === 'owner' ? MQ.searchSchedule($('[data-search-schedule]', root)) : () => {};
      const showSeries = seriesBacklog($('[data-series-backlog]', root));
      const showMovies = movieBacklog($('[data-movie-backlog]', root));
      const receipts = $('[data-viewer-requests]', root);
      const jump = $('[data-jump-requests]', root);
      jump.onclick = () => {
        const first = $('a,button', receipts);
        first?.focus({preventScroll:true});
        first?.scrollIntoView({block:'center'});
      };
      const size = 5;
      let selection = '', version = 0, timer, reading = false, refreshed = 0;
      let pages = { movie: 1, show: 1 };

      function receiptList(kind, result) {
        const count = result.window.counts.filter(c => c.kind === kind).reduce((n, c) => n + c.matched, 0);
        if (!count) return '';
        const label = kind === 'movie' ? 'Movie requests' : 'Show requests';
        const last = Math.ceil(count / size);
        const page = pages[kind] = Math.min(pages[kind], last);
        const items = new Map(result.requests.filter(r => /^connected-[1-9]\d*$/.test(r.id) && r.title?.kind === kind).map(r => [r.id, r]));
        const rows = result.window.order.map(id => items.get(id)).filter(Boolean);
        if (!rows.length) return '';
        return html`<section class="ep-activity" data-request-kind="${kind}">
          <div class="mq-panel">
          <div class="mq-panel-head"><span class="mq-kind-icon">${icon(kind)}</span><h3>${label}</h3><span class="mq-count">${fmt.num(count)}</span></div>
          <div class="mq-list">${rows.map(r => {
            const seasons = r.what?.seasons || [];
            const scope = seasons.length ? (seasons.length === 1 ? 'Season ' : 'Seasons ') + seasons.join(', ') : '';
            const title = MQ.join([r.title.title, scope], ' · ');
            const note = MQ.join([r.by.name, fmt.rel(r.at), r.rules?.[0]?.detail], ' · ');
            return html`<a class="mq-list-row" href="${MQ.to('requests', null, {kind, id:r.id})}">
              ${icon(kind)}<div><b title="${title}">${title}</b><small title="${note}">${note}</small></div>
              ${MQ.stateDot(r.status, r.note || 'Awaiting an update')}</a>`;
          })}</div></div>
          ${last > 1 ? html`<div class="ep-pages">
            <span role="status">Page ${page} of ${last}</span>
            ${page > 1 ? html`<button class="mq-btn mq-btn--sm" data-request-page="${page-1}" aria-label="Previous ${kind} requests">Previous</button>` : ''}
            ${page < last ? html`<button class="mq-btn mq-btn--sm" data-request-page="${page+1}" aria-label="Next ${kind} requests">Next</button>` : ''}
          </div>` : ''}
        </section>`;
      }

      function showReceipts(force = false, button = null) {
        if (!live || MQ.caller?.kind !== 'owner') return;
        const kind = MQ.hash.get('kind', 'all'), q = MQ.hash.get('q', '').trim();
        const next = draw.tab === 'queue' ? JSON.stringify([kind, q]) : '';
        if (!force && next === selection) return;
        if (next !== selection) {
          pages = { movie: 1, show: 1 };
          jump.hidden = receipts.hidden = true;
          selection = next;
        }
        const token = ++version;
        clearTimeout(timer);
        reading = false;
        if (!next) return;
        reading = true;
        const params = new URLSearchParams({view:'window', connected:true, q,
          movie_size:kind === 'show' ? 0 : size, show_size:kind === 'movie' ? 0 : size,
          movie_page:pages.movie, show_page:pages.show});
        timer = setTimeout(async () => {
          try {
            const result = await MQ.api('/requests?' + params);
            if (token !== version || !receipts.isConnected) return;
            if (force && !button && receipts.contains(document.activeElement)) return;
            const restore = button && document.activeElement === button;
            const section = button?.closest('[data-request-kind]')?.dataset.requestKind;
            if (!result?.window) throw new Error();
            const blocks = ['movie', 'show'].filter(k => kind === 'all' || k === kind).map(k => receiptList(k, result)).filter(Boolean);
            receipts.innerHTML = String(html`${blocks}`);
            jump.hidden = receipts.hidden = !blocks.length;
            const total = result.window.counts.filter(c => kind === 'all' || c.kind === kind).reduce((n, c) => n + c.matched, 0);
            jump.textContent = 'Viewer requests (' + fmt.num(total) + ')';
            if (restore) {
              const host = section && $('[data-request-kind="' + section + '"]', receipts);
              ($('a', host || receipts) || jump).focus();
            }
          } catch {
            if (token !== version) return;
            jump.hidden = receipts.hidden = false;
            jump.textContent = 'Viewer requests';
            receipts.innerHTML = String(html`<p role="status">Could not load viewer requests. <button class="mq-link" data-request-retry>Retry</button></p>`);
          } finally {
            if (token === version) { reading = false; refreshed = Date.now(); }
          }
        }, force ? 0 : 160);
      }
      receipts.onclick = e => {
        const button = e.target.closest('[data-request-page],[data-request-retry]');
        if (!button) return;
        if (button.dataset.requestPage) pages[button.closest('[data-request-kind]').dataset.requestKind] = Number(button.dataset.requestPage);
        showReceipts(true, button);
      };

      const episodePanel = $('[data-episode-activity]', root);
      let episodeTable = null, episodeInbox = null;
      if (MQ.episodes.enabled()) episodeInbox = MQ.episodes.list(updateEpisodes);
      function updateEpisodes() {
        if (!episodeTable) return;
        const words = MQ.hash.get('q', '').toLowerCase().split(/\s+/).filter(Boolean);
        episodeTable.update([...episodeInbox.rows.values()].filter(r =>
          words.every(w => (r.title.title + ' ' + r.code + ' ' + MQ.episodes.label(r.status)).toLowerCase().includes(w))));
        episodeInbox.controls($('[data-episode-pages]', episodePanel));
      }
      function showEpisodes(tab, kind) {
        episodePanel.hidden = !episodeInbox || tab !== 'queue' || kind === 'movie';
        if (episodePanel.hidden) return;
        if (episodeTable) { updateEpisodes(); return; }
        episodePanel.innerHTML = String(html`<div data-episode-table></div><div class="ep-pages" data-episode-pages></div>`);
        const href = r => MQ.to('requests', null, {kind:'show', id:r.id});
        episodeTable = MQ.table($('[data-episode-table]', episodePanel), {
          id:'activity-episode-intents', title:'Viewer episode requests', rows:[], toolbar:'mini', pageSize:10, sort:{key:'at',dir:'desc'},
          columns:[
            {key:'title',label:'Show',always:true,m:'main',value:r=>r.title.title,render:r=>html`<a class="mq-link" href="${href(r)}">${r.title.title}</a>`},
            {key:'episode',label:'Episode',m:'sub',value:r=>r.code},
            {key:'status',label:'Status',m:'side',value:r=>MQ.episodes.label(r.status),render:r=>MQ.episodes.badge(r.status)},
            {key:'at',label:'Requested',type:'rel',m:'hide'}
          ], empty:{title:'No matching viewer episode requests',icon:'show'}
        });
        episodeInbox.more();
      }
      const count = (n, one, many) => (n ? MQ.plural(n, one, many) : '');

      const SETS = {
        queue: {
          part: 'queue', rows: data.queue, dflt: 'motion', api: 'GET /api/v1/activity/queue',
          /* A chip with a fifth entry is shown only while it counts something: the done usenet downloads. */
          chips: [['motion', 'Active', q => !done(q)], ['downloading', 'Downloading', q => !q.attention && ['grabbed', 'downloading', 'searching'].includes(q.stage)], ['importing', 'Importing', q => !q.attention && q.stage === 'importing'],
            ['processing', 'Processing', q => !q.attention && q.stage === 'processing'], ['attention', 'Needs attention', q => !!q.attention, 'bad'], ['seeding', 'Seeding', q => q.stage === 'seeding'],
            ['completed', 'Completed', q => q.stage === 'completed', '', true], ['failed', 'Failed', q => q.stage === 'failed', 'bad', true]],
          columns: queueColumns, sort: { key: 'added', dir: 'desc' }, onRow: queueDrawer, search: q => `${q.title.title} ${q.release} ${epText(q)} ${q.indexer} ${q.client} ${q.group}`,
          summary: rows => { const sp = rows.reduce((n, q) => n + (q.speed || 0), 0); return [count(rows.filter(q => !q.attention && q.stage === 'downloading').length, 'downloading', 'downloading'), count(rows.filter(q => q.attention).length, 'needs attention', 'need attention'), sp ? fmt.speed(sp) : '']; },
          empty: { title: 'Queue is empty' },
        },
        history: {
          part: 'history', rows: data.history, dflt: 'all', api: 'GET /api/v1/activity/history',
          chips: [['all', 'All', () => true], ...(MQ.delivery?.enabled() ? [['native','Singularr',h => !!h.delivery || ownRow(h)]] : []), ...Object.entries(EVENT).map(([k, v]) => [k, v[0], h => h.event === k, k === 'failed' ? 'bad' : ''])],
          columns: historyColumns, sort: { key: 'at', dir: 'desc' }, onRow: historyDrawer, search: h => `${h.title.title} ${epText(h)} ${h.detail} ${h.source} ${h.quality} ${h.delivery?.downloadId || ''} ${h.label || ''}`, pageSize: 50,
          summary: rows => { const last = rows.reduce((m, h) => (h.at > m ? h.at : m), ''); return [last ? `last event ${fmt.rel(last)}` : '', count(rows.filter(h => h.event === 'failed').length, 'failed', 'failed')]; },
          empty: { title: 'No history' },
        },
        wanted: {
          part: 'wanted', rows: data.wanted, dflt: 'all', api: 'GET /api/v1/activity/wanted',
          chips: [['all', 'Wanted now', w => !notOut(w)], ['missing', 'Missing', w => w.why === 'missing' && !notOut(w)], ['upgrade', 'Can be upgraded', w => w.why === 'upgrade'], ['later', 'Not released', notOut]],
          columns: wantedColumns, sort: { key: 'released', dir: 'desc' }, search: w => `${w.title.title} ${epText(w)} ${w.profile}`, pageSize: 50, selectable: true,
          bulk: k => [{ label: 'Search', icon: 'search', needs: 'manager', kind: k, action: 'search', onClick: MQ.mayAct('manager', k, 'search') ? searchWanted : undefined }, { label: 'Unmonitor', icon: 'eyeoff', needs: 'manager', kind: k }],
          summary: rows => [count(rows.filter(w => w.why === 'missing' && !notOut(w)).length, 'missing', 'missing'), count(rows.filter(w => w.why === 'upgrade').length, 'can be upgraded', 'can be upgraded'), count(rows.filter(notOut).length, 'not released', 'not released')],
          empty: { title: 'Nothing wanted' },
        },
      };
      const moved = live && MQ.workspace?.counts?.moved;
      if (moved) {
        let from = [];
        const name = id => from.find(m => m.id === id)?.name || 'the manager';
        /* A manager whose history was not read for an hour may have taken more than is shown. */
        const late = m => !m.readAt || MQ.now - new Date(m.readAt) > 36e5;
        SETS.compared = {
          part: 'compared', rows: [], dflt: 'all', api: 'GET /api/v1/activity/compared',
          take(answer) {
            from = answer.managers || [];
            SETS.compared.head = html`<div class="mq-proc-services">${from.map(m => html`<span>${MQ.stateDot(late(m) ? 'requested' : 'available', m.name)}<span>${MQ.join([MQ.plural(m.titles, 'title'), m.readAt ? `history read ${fmt.rel(m.readAt)}` : 'history not read yet'], ' · ')}</span></span>`)}</div>
              ${answer.more ? html`<p class="muted" role="status">Newest ${fmt.num(answer.compared.length)} shown</p>` : ''}`;
          },
          chips: [['all', 'All', () => true], ...Object.entries(RESULT).map(([k, v]) => [k, v[0], r => r.outcome === k, v[1] === 'warn' ? 'warn' : ''])],
          columns: k => comparedColumns(k, name), sort: { key: 'at', dir: 'desc' }, pageSize: 50, onRow: r => comparedDrawer(r, name),
          search: r => `${r.title.title} ${episodesOf(r)} ${r.theirs?.release || ''} ${r.own?.release || ''} ${r.library}`,
          summary: rows => { const n = rows.reduce((sum, r) => sum + (r.episodes?.length || 1), 0); return [rows.length ? `${fmt.num(n)} compared` : '']; },
          empty: { title: 'Nothing to compare yet' },
        };
      }
      // The owner's desktop lists what these libraries miss above the managers' entries.
      if (nativeDesktop) SETS.wanted.elsewhere = /^w-singularr-/;
      if (proc) {
        const P = MQ.proc;
        const problem = r => ['failed', 'refused'].includes(r.state);
        const c = proc.counts || {};
        /* The page opens with the newest runs. The chips count what the server holds, and the rest of a view, or a
           search over every run, is asked of the server when the person wants it. */
        const have = new Map(runs.map(r => [r.id, r]));
        const STATES = { open: ['open'], stuck: ['stuck'], imported: ['imported'], problem: ['failed', 'refused'], all: [''] };
        const TEST = { open: P.isOpen, stuck: r => !!r.stuck, imported: r => r.state === 'imported', problem, all: () => true };
        const totals = { open: c.open || 0, stuck: c.stuck || 0, imported: c.imported || 0, problem: (c.failed || 0) + (c.refused || 0), all: c.total || 0 };
        const asked = new Set(); let loading = ''; let unanswered = '';
        const flowsByUse = (proc.flows || []).filter(f => f.runs > 0).sort((a, b) => b.runs - a.runs);
        SETS.processing = {
          rows: runs, dflt: (c.open || 0) > 0 ? 'open' : 'all', api: 'GET /api/v1/processing/runs?limit=100',
          async open() {
            for (const r of await P.runs({ state: 'open', limit: 100 })) if (!have.has(r.id)) { const n = P.normalize(r); have.set(r.id, n); runs.push(n); }
            for (const r of await P.runs({ limit: 100 })) if (!have.has(r.id)) { const n = P.normalize(r); have.set(r.id, n); runs.push(n); }
          },
          counts: MQ.live ? totals : null,
          more(chip, words, shown) {
            if (!MQ.live) return null;
            const key = `${chip}|${words}`; const loaded = runs.filter(TEST[chip]).length; const total = totals[chip] ?? loaded;
            if (loading === key) return { text: 'Loading' };
            if (unanswered === key) return { text: "Couldn't load runs", button: 'Retry' };
            if (loaded >= total || asked.has(key)) return null;
            return words ? { text: `${fmt.num(loaded)} of ${fmt.num(total)} loaded`, button: 'Search all' }
              : { text: `${fmt.num(shown)} of ${fmt.num(total)} loaded`, button: 'Load all' };
          },
          async load(chip, words) {
            const key = `${chip}|${words}`; loading = key; unanswered = ''; draw.pick?.();
            let ok = true;
            for (const st of STATES[chip]) {
              for (let offset = 0; ok && offset < 5000;) {
                const p = new URLSearchParams({ limit: '500', offset: String(offset) });
                if (st) p.set('state', st);
                if (words) p.set('q', words);
                const j = await MQ.api('/processing/runs?' + p);
                if (!j || !Array.isArray(j.runs)) { ok = false; break; }
                for (const r of j.runs) if (!have.has(r.id)) { const n = P.normalize(r); have.set(r.id, n); runs.push(n); }
                offset += j.runs.length;
                if (!j.runs.length || offset >= (j.total || 0)) break;
              }
            }
            loading = ''; if (ok) asked.add(key); else unanswered = key;
            draw.pick?.();
          },
          chips: [['open', 'Open', P.isOpen], ['stuck', 'Stuck', r => !!r.stuck, 'warn'], ['imported', 'Imported', r => r.state === 'imported'], ['problem', 'Failed or refused', problem, 'bad'], ['all', 'All', () => true]],
          columns: P.columns, sort: { key: 'at', dir: 'desc' }, pageSize: 50,
          onRow: r => P.drawer(r, { onClose: MQ.table.unmark }),
          search: r => `${r.title.title} ${r.source?.file || ''} ${r.result?.file || ''} ${r.flowLabel || r.flow} ${r.trigger?.label || ''} ${P.word(r)}`,
          summary: rows => { const saved = rows.reduce((n, r) => n + (r.saved > 0 ? r.saved : 0), 0); return [count(rows.filter(P.isOpen).length, 'open', 'open'), count(rows.filter(r => r.stuck).length, 'stuck', 'stuck'), saved ? `${fmt.size(saved)} saved` : '']; },
          empty: { title: 'No runs' },
          /* Over the tables: each service with its state, then what the runs add up to. */
          head: html`<div class="mq-row mb-3"><a class="mq-link" href="${MQ.to('processing')}">Open Processing</a></div><div class="mq-proc-services">${(proc.services || []).map(s => html`<span>${MQ.stateDot(s.state === 'ok' ? 'available' : s.state === 'warn' ? 'requested' : 'failed', s.name)}<span>${MQ.join([s.version, s.detail], ' · ')}</span>${(s.flows || s.libraries || []).length ? html`<button type="button" class="mq-link" data-worker="${s.id}">${MQ.join([(s.libraries || []).length ? MQ.plural(s.libraries.length, 'library', 'libraries') : '', (s.flows || []).length ? MQ.plural(s.flows.length, 'flow') : ''], ', ')}</button>` : ''}</span>`)}</div>
            <div class="mq-stats mb-5">
              <div class="mq-stat"${raw(c.stuck ? ' data-tone="warn"' : '')}><span class="mq-stat-label">Open</span><span class="mq-stat-value">${fmt.num(c.open || 0)}</span><span class="mq-stat-sub">${MQ.join([c.working ? `${c.working} working` : '', c.waiting ? `${c.waiting} waiting` : '', c.verifying ? `${c.verifying} verifying` : '', c.stuck ? `${c.stuck} stuck` : ''], ', ')}</span></div>
              <div class="mq-stat"><span class="mq-stat-label">Imported</span><span class="mq-stat-value">${fmt.num(c.imported || 0)}</span><span class="mq-stat-sub">${c.since ? `since ${fmt.date(c.since)}` : ''}</span></div>
              <div class="mq-stat"><span class="mq-stat-label">Saved</span><span class="mq-stat-value">${fmt.size(c.savedBytes || 0)}</span><span class="mq-stat-sub"></span></div>
              <div class="mq-stat"${raw((c.failed || 0) + (c.refused || 0) ? ' data-tone="bad"' : '')}><span class="mq-stat-label">Failed or refused</span><span class="mq-stat-value">${fmt.num((c.failed || 0) + (c.refused || 0))}</span><span class="mq-stat-sub">${MQ.join([c.failed ? `${c.failed} failed` : '', c.refused ? `${c.refused} refused` : ''], ', ')}</span></div>
              ${flowsByUse.slice(0, 2).map(f => html`<div class="mq-stat"><span class="mq-stat-label">${f.label || f.id}</span><span class="mq-stat-value">${fmt.num(f.runs || 0)}<small>runs</small></span><span class="mq-stat-sub">${MQ.join([f.savedPercent != null ? `${Math.abs(Math.round(f.savedPercent))}% ${f.savedPercent >= 0 ? 'smaller' : 'larger'}` : '', f.medianSeconds != null ? `about ${P.span(f.medianSeconds)} each` : ''], ', ')}</span></div>`)}
            </div>`,
        };
      }

      /* A part of the record: read when its tab is shown or after the shown tab's part, and again on Retry. */
      const WHAT = { queue: 'the queue', history: 'history', wanted: 'the wanted list', compared: 'the comparison' };
      /* After an act on a download, the queue is read again. */
      if (MQ.delivery?.enabled()) {
        const set = SETS.history;
        // The deliveries below name these releases and files, with their steps.
        set.elsewhere = /^h-singularr-(grab|file|failed)-/;
        let epoch = 0;
        const further = async () => {
          if (set.loadingMore === epoch) return;
          const started = epoch;
          set.loadingMore = started;
          try {
            const {items,total} = await MQ.delivery.page({}, set.next);
            if (started !== epoch) return;
            const ids = new Set(set.rows.map(r => r.id));
            set.rows.push(...items.map(MQ.delivery.row).filter(r => !ids.has(r.id)));
            set.remaining = items.length ? Math.max(0,total - set.next * 50) : 0;
            set.next++;
            set.failed = false;
          } catch { if (started === epoch) set.failed = true; }
          finally { if (started === epoch) set.loadingMore = null; }
        };
        set.load = async () => { await further(); if (draw.tab === 'history') draw('history'); };
        set.more = () => set.failed ? {text:'Singularr delivery history unavailable', button:'Try again'}
          : set.remaining ? {text:set.remaining + ' older Singularr deliveries',button:'Load older'} : null;
        set.start = async rows => {
          ++epoch;
          set.rows = rows;
          set.next = 1;
          await further();
        };
        refreshHistory = () => {
          ++epoch;
          if (set.pending) set.reload = true;
          else loadPart(set);
        };
      }
      reread = () => { if (live && !SETS.queue.pending) loadPart(SETS.queue); };
      for (const set of Object.values(SETS)) if (set.part) set.state = live ? 'idle' : 'ready';
      let tabsCtl = null;
      const countTabs = () => {
        if (!tabsCtl) return;
        if (SETS.queue.state === 'ready') tabsCtl.setCount('queue', data.queue.filter(q => !done(q)).length, data.queue.some(q => q.attention) ? 'bad' : '');
        if (SETS.wanted.state === 'ready' && !nativeDesktop) tabsCtl.setCount('wanted', data.wanted.filter(w => !notOut(w)).length);
      };
      currentDownload = q => data.queue.find(row => row.id === q.id && downloadKey(row) === downloadKey(q));
      function repaintQueue() {
        const m = $('.mq-head-meta', root);
        if (m) m.innerHTML = String(headMeta());
        countTabs();
        if (draw.tables) draw.pick?.();
      }
      updateRemoval = (q, state) => {
        queueVersion += 1;
        const row = currentDownload(q);
        if (!row) return;
        if (state === 'confirmed') data.queue.splice(data.queue.indexOf(row), 1);
        else if (state) row.removal = state;
        repaintQueue();
      };
      function loadPart(set) {
        if (set.pending) return set.pending;
        const version = set.part === 'queue' ? ++queueVersion : null;
        set.state = 'loading'; set.error = null;
        if (SETS[draw.tab] === set) draw(draw.tab);
        set.pending = (async () => {
          try {
            let rows;
            try {
              const answer = await MQ.fetchJson(`/activity/${set.part}`);
              rows = answer?.[set.part];
              if (!Array.isArray(rows)) throw Object.assign(new Error('Incomplete answer'), { kind: 'parse', url: `/api/v1/activity/${set.part}` });
              if (set.elsewhere) rows = rows.filter(r => !set.elsewhere.test(r.id));
              if (set.start) set.head = '';
              set.take?.(answer);
            } catch (error) {
              if (!set.start) throw error;
              rows = [];
              set.head = html`<p role="status">Manager history unavailable. <button class="mq-btn mq-btn--sm" data-reload-history>Try again</button></p>`;
            }
            if (set.start && !set.reload) await set.start(rows);
            // An import can start a reread before a simultaneous removal finishes.
            // Its older answer cannot restore a confirmed row or clear a pending one.
            if (version == null || version === queueVersion) {
              data[set.part] = rows;
              set.rows = rows;
            }
            set.state = 'ready';
            if (set.part === 'queue') { queueRead = true; const m = $('.mq-head-meta', root); if (m) m.innerHTML = String(headMeta()); }
          } catch (e) {
            console.error(e);
            set.state = 'error'; set.error = e;
          }
          set.pending = null;
          if (set.reload) {
            set.reload = false;
            return loadPart(set);
          }
          countTabs();
          if (SETS[draw.tab] === set) draw(draw.tab);
        })();
        return set.pending;
      }

      const q = $('#q', root);
      q.oninput = () => MQ.hash.set({ q: q.value.trim() || null, backlogPage: null, seriesPage: null, seriesChoice: null, seriesSeason: null });
      function syncSearch() {
        const words = MQ.hash.get('q', '');
        if (words !== q.value.trim()) q.value = words;
      }
      function kinds(kind, count = () => null) {
        $('#kind', root).replaceChildren(MQ.seg([
          { id: 'all', label: 'All', count: count('all') },
          ...KINDS.map(([id, label]) => ({id, label, icon:id, count:count(id)})),
        ], kind, v => MQ.hash.set({ kind: v === 'all' ? null : v }), 'Type'));
      }
      function pickRequests() {
        syncSearch();
        if (!episodePanel.hidden) updateEpisodes();
        showReceipts();
      }

      function draw(tab) {
        const set = SETS[tab];
        const kind = MQ.hash.get('kind', 'all');
        syncSearch();
        showEpisodes(tab, kind);
        showReceipts();
        const backlog = nativeDesktop && tab === 'wanted';
        showSchedule(tab === 'wanted' ? kind : null);
        const showBacklogs = () => {
          showMovies(backlog && kind !== 'show');
          showSeries(backlog && kind !== 'movie');
        };
        showBacklogs();
        view.hidden = backlog && !hasManagers;
        q.parentElement.hidden = tab === 'storage';
        $('#kind', root).hidden = tab === 'storage';
        if (view.hidden) {
          draw.tables = null; draw.kind = kind;
          draw.pick = () => { syncSearch(); showBacklogs(); };
          kinds(kind);
          return;
        }
        const storage = tab === 'storage';
        if (storage) {
          draw.tables = null; draw.pick = null; draw.kind = kind;
          view.onclick = null;
          if (!$('.sc-panel', view)) MQ.storageCheck.mount(view, Number(MQ.hash.get('requiredBytes')));
          return;
        }
        /* A part not read yet is asked for now; while it is on its way, or when it failed, the tab says so. */
        if (set.part && set.state !== 'ready') {
          draw.tables = null; draw.pick = null; draw.kind = kind;
          if (nativeDesktop && tab === 'wanted') {
            kinds(kind);
            draw.pick = () => { syncSearch(); showBacklogs(); };
          }
          if (set.state === 'idle') { loadPart(set); return; }
          if (tab === 'queue' && live && MQ.caller?.kind === 'owner') {
            kinds(kind);
            draw.pick = pickRequests;
          } else if (!draw.pick) $('#kind', root).replaceChildren();
          view.innerHTML = String(set.state === 'error' ? MQ.failed(set.error, WHAT[set.part]) : html`<div class="mq-loading" role="status">Loading</div>`);
          view.onclick = e => { if (e.target.closest('[data-retry]:not([data-signin])')) loadPart(set); };
          return;
        }
        view.innerHTML = String(html`${set.head || ''}<div class="mq-toolbar"><span id="chips" class="mq-row" style="gap:6px"></span><button type="button" class="mq-btn mq-btn--ghost mq-btn--sm" id="clear" hidden>${icon('x', 'mq-icon--sm')}Clear filters</button></div><div id="tables"></div><div class="mq-more" id="more" hidden></div>`);
        if (set.open && !set.opened) { set.opened = true; set.open().then(() => draw.pick?.()); }
        const tables = {};
        for (const [k, label] of KINDS) {
          if (kind !== 'all' && kind !== k) continue;
          /* One kind alone is one long list, drawn as it scrolls; a list whose rows are picked (Wanted) keeps its pages,
             so "Select all on this page" picks a page, as many as Search takes at a time. */
          tables[k] = MQ.table($('#tables', view), {
            id: `${tab}-${k}`, toolbar: 'mini', rows: [], columns: set.columns(k), sort: set.sort,
            transitionId: tab === 'queue' ? downloadKey : undefined,
            title: html`<span class="mq-kind-icon">${icon(k)}</span>${label}`,
            extra: html`<span class="mq-kind-meta" data-meta></span>${kind === 'all' ? html`<a class="mq-link mq-kind-only" href="#kind=${k}" data-only="${k}">View all</a>` : ''}`,
            pageSize: kind === 'all' ? SHARED_ROWS : set.pageSize ?? 0, virtual: kind !== 'all' && !set.selectable,
            onRow: set.onRow, selectable: set.selectable, bulk: typeof set.bulk === 'function' ? set.bulk(k) : set.bulk, sticky: 'tabs', api: set.api, empty: set.empty,
          });
          tables[k].el.classList.add('mq-kind');
          tables[k].el.dataset.kind = k;
        }
        const pick = () => {
          pickRequests();
          const chip = set.chips.find(c => c[0] === MQ.hash.get('state')) || set.chips.find(c => c[0] === set.dflt);
          const words = q.value.trim().toLowerCase().split(/\s+/).filter(Boolean);
          const base = set.rows.filter(r => !words.length || words.every(w => set.search(r).toLowerCase().includes(w)));
          const by = k => base.filter(r => r.kind === k);
          /* The kind switch and the chips, with counts for the current search. */
          kinds(kind, nativeDesktop && tab === 'wanted' ? undefined : k => (k === 'all' ? base : by(k)).filter(chip[2]).length);
          const inKind = kind === 'all' ? base : by(kind);
          /* A set that knows the server's totals shows them, as long as nothing narrows the view to what is loaded. */
          const whole = set.counts && !words.length && kind === 'all';
          $('#chips', view).innerHTML = String(MQ.join(set.chips.map(c => { const n = whole ? set.counts[c[0]] ?? inKind.filter(c[2]).length : inKind.filter(c[2]).length; if (c[4] && !n && c !== chip) return ''; return html`<button class="mq-chip" data-chip="${c[0]}" aria-pressed="${c === chip}">${c[3] && n ? html`<span class="mq-dot" data-tone="${c[3]}"></span>` : ''}${c[1]}<small>${n}</small></button>`; })));
          for (const k of Object.keys(tables)) {
            const rows = by(k).filter(chip[2]);
            tables[k].update(rows);
            const meta = $('[data-meta]', tables[k].el);
            if (meta) meta.textContent = set.summary(rows).filter(Boolean).join(' · ');
          }
          $('#clear', view).hidden = !(words.length || MQ.hash.get('state') || kind !== 'all');
          const more = $('#more', view);
          const note = set.more ? set.more(chip[0], words.join(' '), base.filter(chip[2]).length) : null;
          more.hidden = !note;
          if (note) { more.dataset.view = chip[0]; more.dataset.words = words.join(' '); more.innerHTML = String(html`<span>${note.text}</span>${note.button ? html`<button class="mq-btn mq-btn--sm" data-load>${note.button}</button>` : ''}`); }
        };
        view.onclick = e => {
          if (e.target.closest('[data-reload-history]')) { refreshHistory(); return; }
          const c = e.target.closest('[data-chip]'); if (c) { MQ.hash.set({ state: c.dataset.chip === set.dflt ? null : c.dataset.chip }); return; }
          if (e.target.closest('#clear')) { q.value = ''; MQ.hash.set({ q: null, state: null, kind: null, seriesPage: null, seriesChoice: null, seriesSeason: null, backlogPage: null }); return; }
          const only = e.target.closest('[data-only]'); if (only) { e.preventDefault(); MQ.hash.set({ kind: only.dataset.only }); scrollTo({ top: 0 }); return; }
          const wk = e.target.closest('[data-worker]'); if (wk && proc) { const sv = (proc.services || []).find(x => x.id === wk.dataset.worker); if (sv) MQ.proc.workerDrawer(sv); return; }
          const load = e.target.closest('[data-load]'); if (load && set.load) { const m = load.closest('#more'); set.load(m.dataset.view, m.dataset.words); return; }
          const ws = e.target.closest('[data-wsearch]'); if (ws) { const w = data.wanted.find(x => x.id === ws.dataset.wsearch); if (w) searchWanted([w]); return; }
          const m = e.target.closest('[data-queue-actions]'); if (m) { const tr = m.closest('tr'); const k = m.closest('[data-table]').dataset.kind; rowMenu(m, tables[k].visible()[tr.dataset.i]); }
        };
        draw.pick = () => { showBacklogs(); pick(); };
        draw.kind = kind;
        draw.tables = tab === 'queue' ? tables : null;
        pick();
      }
      /* The kind decides which blocks exist and how many rows each shows, so a change of kind draws the tab again. */
      addEventListener('mq:hash', () => { if (!draw.tab) return; MQ.hash.get('kind', 'all') !== draw.kind ? draw(draw.tab) : draw.pick?.(); });

      /* The queue moves while the page is open. With a server behind the page it is read again every few
         seconds; in the demo the downloads advance on their own. Either way only the live cells are redrawn. */
      const still = matchMedia('(prefers-reduced-motion: reduce)').matches;
      if (MQ.live) {
        /* One reading at a time, only while the queue is on screen and the page is visible. The pace follows the
           link: the next reading waits four times as long as the last one took, between 10 and 60 seconds. */
        if (MQ.caller?.kind === 'owner') {
          setInterval(() => {
            if (draw.tab === 'queue' && !document.hidden && !reading && Date.now() - refreshed >= 30000 &&
                !receipts.contains(document.activeElement)) showReceipts(true);
          }, 15000);
        }
        let pace = 10000;
        const tick = async () => {
          if (draw.tables && !document.hidden && SETS.queue.state === 'ready') {
            const t0 = performance.now();
            const version = queueVersion;
            const fresh = await MQ.api('/activity/queue');
            pace = Math.min(60000, Math.max(10000, (performance.now() - t0) * 4));
            if (version === queueVersion && Array.isArray(fresh?.queue)) {
              data.queue.splice(0, data.queue.length, ...fresh.queue);
              repaintQueue();
            }
          }
          setTimeout(tick, pace);
        };
        setTimeout(tick, pace);
      } else if (!still) {
        setInterval(() => {
          if (!draw.tables || document.hidden) return;
          for (const q of data.queue) {
            if (q.attention || q.stage !== 'downloading' || !q.speed || !q.size || q.progress >= 99.5) continue;
            q.speed = Math.max(2e5, q.speed * (0.94 + Math.random() * 0.12));
            q.progress = Math.min(99.5, q.progress + (q.speed * 2 * 100) / q.size);
            q.done = (q.size * q.progress) / 100; q.eta = Math.max(1, (q.size - q.done) / q.speed);
            draw.tables[q.kind]?.patch(q);
          }
        }, 2000);
      }
      /* Live, the Queue count starts from the workspace's and the Wanted count arrives with its part. */
      const wsc = MQ.workspace?.counts || {};
      tabsCtl = MQ.tabs.mount($('#tabs', root), [
        { id: 'queue', label: 'Queue', count: live ? wsc.queue ?? null : data.queue.filter(q => !done(q)).length, tone: (live ? wsc.attention : data.queue.some(q => q.attention)) ? 'bad' : '' },
        { id: 'history', label: matchMedia('(min-width: 901px)').matches ? 'Download history' : 'History' },
        { id: 'wanted', label: 'Wanted', count: live ? null : data.wanted.filter(w => !notOut(w)).length },
        moved && { id: 'compared', label: 'Compare' },
        MQ.storageCheck.available() && { id: 'storage', label: 'Storage' },
        proc && { id: 'processing', label: 'Processing', count: proc.counts?.open || 0, tone: proc.counts?.stuck ? 'warn' : '' },
      ].filter(Boolean), tab => { if (draw.tab) MQ.hash.set({ state: null }); draw.tab = tab; draw(tab); });
      // A link from a queue drawer changes only the hash on the live page.
      function followDelivery() {
        const wanted = MQ.hash.get('delivery');
        const drawer = MQ.drawer.current;
        if (MQ.hash.get('tab') !== 'history' || !/^[1-9]\d*$/.test(wanted) || !MQ.delivery?.enabled()) {
          if (drawer?.el.dataset.attemptId) drawer.close();
          return;
        }
        if (drawer?.el.dataset.attemptId !== wanted) deliveryDrawer(Number(wanted));
      }
      addEventListener('mq:hash', followDelivery);
      followDelivery();
      /* After the shown tab's part, the others are read in turn: a later tab then opens at once, and Wanted shows its count. */
      if (live) {
        (async () => {
          if (SETS[draw.tab]?.pending) await SETS[draw.tab].pending;
          for (const id of ['queue', 'history', 'wanted']) if (SETS[id].state === 'idle') await loadPart(SETS[id]);
        })();
      }
    },
  });
})();
