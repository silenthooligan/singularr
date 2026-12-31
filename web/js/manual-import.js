/* A finished download imported by hand, from Downloads, or files of a folder, from Import files: what it is (a library
   Singularr manages, the title and, for a show, the season), then what each of its videos is. The second step also matches the files of an import that could
   not be told by itself. The server shows each file's new name and the decision on it before anything is written, and
   takes only the answer it showed. The owner's. */
(() => {
  'use strict';
  const { $, $$, html, raw, fmt } = MQ;
  const OUTCOME = { place: ['Ready', 'ok'], replace: ['Replacement', 'warn'], not_needed: ['Not needed', 'mute'], refused: ['Refused', 'bad'], waits: ['Waiting', 'warn'] };
  const dot = ([label, tone]) => html`<span class="mq-state" data-tone="${tone}"><span class="mq-dot"></span>${label}</span>`;
  const libraries = () => (MQ.workspace?.libraries || []).filter(l => ['movie', 'show'].includes(l.kind) && l.management === 'native' && l.ownerDefined);
  const option = (value, now, label) => html`<option value="${value}"${raw(String(value) === String(now) ? ' selected' : '')}>${label}</option>`;
  const seasonName = n => (n === 0 ? 'Specials' : `Season ${n}`);
  const tmdbOf = id => Number(/^(?:movie|show)-(\d+)$/.exec(id || '')?.[1]) || null;

  /** Why a download of the queue cannot be imported by hand now, or null when it can. */
  function blocked(q) {
    if (!MQ.live || MQ.caller?.kind !== 'owner') return 'Owner only';
    if (!libraries().length) return 'Needs a Singularr library';
    if (q.progress < 100) return 'Download not finished';
    if (q.import && !q.import.closedAt) return 'Import under way';
    if (q.managerId && q.stage === 'importing') return `In the ${q.manager || 'manager'} queue`;
    return null;
  }

  /** `download`: a row of the queue; `folder`: files of a folder ({files, name, size, kind, title, tmdbId, season, library, method,
      origin}); `importId`: an import whose files need a match. `done`: called once something changed. */
  function open({ download = null, folder = null, importId = null, done = () => {} }) {
    if (folder) {
      download = { release: folder.name, size: folder.size, kind: folder.kind, nativeLibraryId: folder.library,
        title: { title: folder.title, id: folder.tmdbId ? `${folder.kind}-${folder.tmdbId}` : '' }, episode: { season: folder.season } };
    }
    const st = { id: importId, view: null, choices: null, picks: new Map(), review: null, sending: false,
      library: null, title: null, season: null, words: '' };
    let closed = false, seq = 0, timer = 0;
    const dlg = MQ.dialog({
      title: 'Import manually', wide: true, canClose: () => !st.sending,
      body: html`<div class="mi" data-manual-import></div>`,
      foot: html`<button type="button" class="mq-btn" data-close>Close</button><button type="button" class="mq-btn" data-mi-back hidden>Change title</button>
        <span class="mq-spacer" role="status" data-mi-note></span><button type="button" class="mq-btn mq-btn--primary" data-mi-go disabled>Read files</button>`,
      onClose: () => { closed = true; clearTimeout(timer); },
    });
    const host = $('[data-manual-import]', dlg.el), go = $('[data-mi-go]', dlg.el), back = $('[data-mi-back]', dlg.el), note = $('[data-mi-note]', dlg.el);
    const stale = mine => closed || mine !== seq;
    const said = (r, fallback) => r.data?.detail || r.data?.title || fallback;
    const busy = on => {
      st.sending = on;
      go.toggleAttribute('aria-busy', on);
      if (on) { go.disabled = true; back.disabled = true; } else back.disabled = false;
    };

    /* ------------------------------------------------------------ what it is */
    const library = () => libraries().find(l => l.id === st.library);
    function askTitle() {
      const libs = libraries();
      const first = libs.find(l => l.id === download.nativeLibraryId) || libs.find(l => l.kind === download.kind) || libs[0];
      st.library ??= first.id;
      st.words ||= download.title.title;
      st.season ??= download.episode?.season ?? download.pack?.season ?? null;
      back.hidden = true;
      note.textContent = '';
      go.textContent = 'Read files';
      host.innerHTML = String(html`<p class="mi-release"><code>${download.release}</code><small>${fmt.size(download.size)}</small></p>
        <div class="mi-form"><label class="mq-field"><span class="mq-label">Library</span><select class="mq-select" data-mi-library>${libs.map(l => option(l.id, st.library, MQ.choiceName(l, libs)))}</select></label>
          <label class="mq-field"><span class="mq-label">Title</span><input class="mq-input" type="search" data-mi-words value="${st.words}" autocomplete="off"></label>
          <label class="mq-field" data-mi-seasons hidden><span class="mq-label">Season</span><select class="mq-select" data-mi-season></select></label></div>
        <div data-mi-titles aria-live="polite"></div><p role="alert" data-mi-alert></p>`);
      search();
    }
    function ready() {
      go.disabled = st.sending || !st.title || (library().kind === 'show' && st.season == null);
    }
    /* The titles the words find, of the library's kind; the download's own title is picked when it is one of them. */
    async function search() {
      const mine = ++seq, box = $('[data-mi-titles]', host);
      ready();
      const words = st.words.trim();
      if (!words) { box.replaceChildren(); return; }
      box.setAttribute('aria-busy', 'true');
      let r = null;
      try { r = await MQ.fetchJson('/search?q=' + encodeURIComponent(words), { tries: 1 }); } catch { /* Said below. */ }
      if (stale(mine) || !box.isConnected) return;
      box.removeAttribute('aria-busy');
      if (!r) { box.innerHTML = String(html`<p role="alert">Couldn't search titles <button type="button" class="mq-link" data-mi-search>Retry</button></p>`); return; }
      const seen = new Set(), kind = library().kind;
      const found = [...(r.library || []), ...(r.titles || [])].filter(t => t.kind === kind && tmdbOf(t.id) && !seen.has(t.id) && seen.add(t.id)).slice(0, 12);
      const known = found.find(t => t.id === (st.title?.id || download.title.id));
      st.title = known || null;
      box.innerHTML = String(found.length ? html`<fieldset class="mi-titles"><legend class="sr">Title</legend>${found.map(t => html`<label><input type="radio" name="mi-title" value="${t.id}"${raw(t === known ? ' checked' : '')}>
          ${MQ.art(t.poster, 'w92', '')}<span><b>${t.title}</b><small>${[t.year, t.kind === 'show' ? 'Show' : 'Movie'].filter(Boolean).join(' · ')}</small></span></label>`)}</fieldset>` : html`<p>No results</p>`);
      st.found = found;
      seasons();
      ready();
    }
    async function seasons() {
      const field = $('[data-mi-seasons]', host);
      field.hidden = library().kind !== 'show' || !st.title;
      if (field.hidden) return;
      const title = st.title, pick = $('[data-mi-season]', host);
      let record = null;
      if (!title.seasons) { try { record = await MQ.fetchJson('/metadata/titles/show/' + tmdbOf(title.id), { tries: 1 }); } catch { /* The numbers below. */ } }
      if (closed || st.title !== title || !field.isConnected) return;
      title.seasons ||= (record?.seasons || []).map(s => s.number).filter(Number.isInteger);
      const numbers = title.seasons;
      if (!numbers.includes(st.season)) st.season = numbers.length === 1 ? numbers[0] : null;
      pick.innerHTML = String(html`${st.season == null ? html`<option value="">Choose a season</option>` : ''}${numbers.map(n => option(n, st.season, seasonName(n)))}`);
      if (!numbers.length) $('[data-mi-alert]', host).textContent = 'No seasons found';
      ready();
    }
    async function start() {
      const alert = $('[data-mi-alert]', host);
      alert.textContent = '';
      busy(true);
      const what = { library: st.library, tmdbId: tmdbOf(st.title.id), ...(library().kind === 'show' ? { season: st.season } : {}) };
      const r = folder
        ? await MQ.send('POST', '/imports/folder', { files: folder.files, ...what, ...(folder.method ? { method: folder.method } : {}), ...(folder.origin ? { origin: folder.origin } : {}) })
        : await MQ.send('POST', '/imports', { client: download.clientId, downloadId: download.id.replace(/^q-/, ''), ...what });
      busy(false);
      if (closed) return;
      if (!r.ok || !Number.isSafeInteger(r.data?.id)) { alert.textContent = said(r, "Couldn't start the import"); ready(); return; }
      st.id = r.data.id;
      done();
      files();
    }

    /* ------------------------------------------------------- what each file is */
    /* The import is read by the server's own pass: followed until it takes a match, or says why it does not. */
    async function files() {
      const mine = ++seq;
      clearTimeout(timer);
      back.hidden = true;
      go.textContent = 'Import';
      go.disabled = true;
      note.textContent = '';
      if (!st.view) host.innerHTML = '<div class="mq-loading" role="status">Reading files</div>';
      let view = null;
      try { view = await MQ.fetchJson('/imports/' + st.id, { tries: 1 }); } catch { /* Read again below. */ }
      if (stale(mine)) return;
      st.view = view || st.view;
      if (view?.actions.includes('match')) { match(mine); return; }
      if (view?.closedAt || view?.state === 'placing' || view?.state === 'placed') {
        host.innerHTML = String(MQ.callout(view.status, view.reason || '', view.state === 'refused' || view.state === 'failed' ? 'bad' : 'info'));
        back.hidden = !download || !view.closedAt;
        return;
      }
      if (view) host.innerHTML = String(html`<div class="mq-loading" role="status">Reading files${view.reason ? html`<small>${view.reason}</small>` : ''}</div>`);
      timer = setTimeout(files, view?.reason ? 5000 : 1500);
    }
    async function match(mine) {
      const r = await MQ.send('GET', `/imports/${st.id}/match`);
      if (stale(mine)) return;
      if (!r.ok) {
        host.innerHTML = String(html`<p role="alert">${said(r, "Couldn't load files")} <button type="button" class="mq-link" data-mi-again>Retry</button></p>`);
        return;
      }
      const before = st.picks;
      st.choices = r.data;
      st.picks = new Map(r.data.files.map(f => [f.ordinal, before.get(f.ordinal) || { on: f.suggested || r.data.files.length === 1, episodes: [...f.episodes], edition: f.edition, accept: false }]));
      st.review = null;
      draw();
      preview();
    }
    const picked = () => st.choices.files.filter(f => st.picks.get(f.ordinal).on);
    const complete = f => st.choices.kind === 'movie' || st.picks.get(f.ordinal).episodes.length > 0;
    function what(f) {
      const c = st.choices, p = st.picks.get(f.ordinal);
      if (c.kind === 'movie') {
        return html`<select class="mq-select" data-mi-edition aria-label="Edition of ${f.name}">${c.editions.map(e => option(e.key, p.edition, e.label))}</select>`;
      }
      const first = p.episodes[0] ?? '', last = p.episodes.at(-1) ?? '';
      const name = e => `${fmt.ep(c.season, e.number)}${e.title ? ' ' + e.title : ''}`;
      const at = c.episodes.findIndex(e => e.number === first);
      return html`<div class="mi-span"><select class="mq-select" data-mi-first aria-label="Episode of ${f.name}">${first === '' ? html`<option value="">Choose an episode</option>` : ''}${c.episodes.map(e => option(e.number, first, name(e)))}</select>
        ${first !== '' && c.episodes.length > at + 1 ? html`<select class="mq-select" data-mi-last aria-label="Last episode of ${f.name}">${c.episodes.slice(at).map((e, i) => option(e.number, last, i ? 'to ' + fmt.ep(c.season, e.number).replace(/^S\d+/, '') : '1 episode'))}</select>` : ''}</div>`;
    }
    function outcome(f) {
      const p = st.picks.get(f.ordinal), m = st.review?.files.find(x => x.ordinal === f.ordinal);
      if (!p.on) return f.reason && !f.suggested ? html`<small>${f.reason}</small>` : '';
      if (!complete(f)) return html`<small>Episode required</small>`;
      if (!m) return '';
      return html`${dot(OUTCOME[m.outcome] || [m.outcome, 'mute'])}${m.decision && m.decision !== m.reason ? html`<small>${m.decision}</small>` : ''}${m.reason ? html`<small>${m.reason}</small>` : ''}
        ${m.acceptable || p.accept ? html`<label class="mi-accept"><input type="checkbox" data-mi-accept${raw(p.accept ? ' checked' : '')} aria-label="Import ${f.name} anyway"><span>Import anyway</span></label>` : ''}
        ${m.target ? html`<small class="mi-name"><span>New name</span> <code>${m.target}</code></small>` : ''}`;
    }
    function row(f) {
      const p = st.picks.get(f.ordinal);
      const facts = [f.size ? fmt.size(f.size) : '', f.seconds ? fmt.dur(f.seconds / 60) : ''].filter(Boolean).join(' · ');
      return html`<tr data-mi-file="${f.ordinal}"><td><input type="checkbox" data-mi-on aria-label="${f.name}"${raw(p.on ? ' checked' : '')}></td>
        <td>${f.name}<small>${facts}</small></td><td data-mi-what>${what(f)}</td><td data-mi-outcome aria-live="polite">${outcome(f)}</td></tr>`;
    }
    function draw() {
      const c = st.choices, v = st.view;
      back.hidden = !(download && v.byHand && !v.closedAt);
      host.innerHTML = String(html`<p class="mi-title"><b>${c.title}${c.year ? ` (${c.year})` : ''}</b><small>${[c.season == null ? '' : seasonName(c.season), v.library.name, download?.release || v.release].filter(Boolean).join(' · ')}</small></p>
        <div class="mi-files" tabindex="0" role="region" aria-label="Files"><table><thead><tr><th><span class="sr">Import</span></th><th>File</th><th>${c.kind === 'movie' ? 'Edition' : 'Episode'}</th><th>Result</th></tr></thead>
          <tbody>${c.files.map(row)}</tbody></table></div><p role="alert" data-mi-alert></p>`);
      foot();
    }
    function results() {
      for (const f of st.choices.files) $(`[data-mi-file="${f.ordinal}"] [data-mi-outcome]`, host).innerHTML = String(outcome(f));
      foot();
    }
    function foot() {
      const n = picked().length, r = st.review;
      const swap = r?.ready && r.files[0]?.outcome === 'replace';
      go.textContent = swap ? 'Continue' : n ? `Import ${MQ.plural(n, 'file')}` : 'Import';
      go.disabled = st.sending || !r?.ready;
      const open = r && !r.ready ? r.files.filter(f => f.outcome !== 'place') : [];
      note.textContent = swap ? 'Replacement needs a review next'
        : open.some(f => f.outcome === 'replace') ? 'Import a replacement by itself'
          : open.length ? `${MQ.plural(open.length, 'file')} not ready` : '';
    }
    const body = () => ({ revision: st.choices.revision, files: picked().map(f => {
      const p = st.picks.get(f.ordinal);
      return { ordinal: f.ordinal, ...(st.choices.kind === 'movie' ? { edition: p.edition } : { episodes: p.episodes }), accept: p.accept };
    }) });
    /* What the match would do, asked again after every change. The answer on screen is the one sent back. */
    function preview() {
      const mine = ++seq;
      clearTimeout(timer);
      st.review = null;
      results();
      const alert = $('[data-mi-alert]', host);
      alert.textContent = '';
      if (!picked().length || !picked().every(complete)) return;
      note.textContent = 'Checking';
      timer = setTimeout(async () => {
        const r = await MQ.send('POST', `/imports/${st.id}/match`, body());
        if (stale(mine)) return;
        if (r.ok && Array.isArray(r.data?.files)) { st.review = r.data; results(); return; }
        note.textContent = '';
        alert.innerHTML = String(html`${said(r, "Couldn't check the files")} <button type="button" class="mq-link" data-mi-again>Read again</button>`);
      }, 250);
    }
    async function confirm() {
      const n = picked().length, swap = st.review.files[0]?.outcome === 'replace';
      busy(true);
      const r = await MQ.send('POST', `/imports/${st.id}/match`, { ...body(), confirm: st.review });
      busy(false);
      if (closed) return;
      if (r.ok && r.data?.queued) {
        dlg.close();
        MQ.toast(swap ? 'Replacement ready for review' : `Importing ${MQ.plural(n, 'file')}`, 'ok');
        done();
        return;
      }
      st.review = null;
      results();
      $('[data-mi-alert]', host).innerHTML = String(html`${said(r, folder || st.view?.fromFolder ? "Couldn't confirm the import. Check Import files." : "Couldn't confirm the import. Check Downloads.")} <button type="button" class="mq-link" data-mi-again>Read again</button>`);
    }
    /* Another title is another import: this one is canceled first. Nothing was written for it. */
    async function restart() {
      if (st.view && !st.view.closedAt) {
        busy(true);
        const r = await MQ.send('POST', `/imports/${st.id}/cancel?revision=${st.view.revision}`);
        busy(false);
        if (closed) return;
        if (!r.ok) { MQ.toast(said(r, "Couldn't cancel the import"), 'bad'); files(); return; }
        done();
      }
      Object.assign(st, { id: null, view: null, choices: null, review: null });
      st.picks.clear();
      askTitle();
    }

    host.addEventListener('input', e => {
      if (!e.target.matches('[data-mi-words]')) return;
      st.words = e.target.value;
      clearTimeout(timer);
      timer = setTimeout(search, 250);
    });
    host.addEventListener('change', e => {
      const x = e.target;
      if (x.matches('[data-mi-library]')) {
        const kind = library().kind;
        st.library = x.value;
        if (library().kind !== kind) { st.title = null; search(); }
        return;
      }
      if (x.name === 'mi-title') { st.title = st.found.find(t => t.id === x.value); seasons(); ready(); return; }
      if (x.matches('[data-mi-season]')) { st.season = x.value === '' ? null : Number(x.value); ready(); return; }
      const tr = x.closest('[data-mi-file]');
      if (!tr) return;
      const f = st.choices.files.find(y => y.ordinal === Number(tr.dataset.miFile)), p = st.picks.get(f.ordinal);
      const between = (a, b) => st.choices.episodes.map(y => y.number).filter(n => n >= a && n <= b);
      if (x.matches('[data-mi-on]')) p.on = x.checked;
      else if (x.matches('[data-mi-accept]')) p.accept = x.checked;
      else {
        p.on = true;
        p.accept = false;
        if (x.matches('[data-mi-edition]')) p.edition = x.value;
        else if (x.matches('[data-mi-first]')) p.episodes = x.value === '' ? [] : [Number(x.value)];
        else if (x.matches('[data-mi-last]')) p.episodes = between(p.episodes[0], Number(x.value));
        $('[data-mi-on]', tr).checked = true;
        if (!x.matches('[data-mi-edition]')) {
          const again = x.matches('[data-mi-last]') ? '[data-mi-last]' : '[data-mi-first]';
          $('[data-mi-what]', tr).innerHTML = String(what(f));
          $(again, tr)?.focus();
        }
      }
      preview();
    });
    host.addEventListener('click', e => {
      if (e.target.closest('[data-mi-search]')) search();
      else if (e.target.closest('[data-mi-again]')) { st.view = null; files(); }
    });
    go.addEventListener('click', () => (st.id ? confirm() : start()));
    back.addEventListener('click', restart);
    if (st.id) files(); else askTitle();
    return dlg;
  }

  MQ.manualImport = { open, blocked };
})();
