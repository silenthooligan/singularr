/* A title's files in a library Singularr manages, on its title page: read from the disk, then renamed to the naming
   convention or deleted, the picked ones together. A subtitle or an artwork file with a video's name goes with it.
   A movie's file can be given another edition: its name then says it, and it is kept as that edition from then on.
   A show's file can be given the episodes it holds, where its name says fewer: its length can say which.
   In a library with several folders the title's folder can move to another one, with everything in it.
   Below, what was changed, each with the way back. The owner's. Nothing moves before the button in the footer, and
   the server refuses a file that is not as it was shown. */
(() => {
  'use strict';
  const { $, $$, html, raw, fmt } = MQ;
  const STATE = { waiting: ['Waiting', 'info'], failed: ['Failed', 'bad'], restoring: ['Restoring', 'info'], restored: ['Restored', 'ok'], removed: ['Removed for good', 'mute'], lost: ['Cannot be restored', 'bad'] };
  const DONE = { rename: ['Renamed', 'ok'], delete: ['Deleted', 'warn'], move: ['Moved', 'ok'] };
  const BACK = { rename: 'Undo rename', move: 'Undo move', delete: 'Restore' };
  const open = c => c.state === 'waiting' || c.state === 'restoring';
  const dot = ([label, tone]) => html`<span class="mq-state" data-tone="${tone}"><span class="mq-dot"></span>${label}</span>`;
  /* What follows the video's own name: `.en.srt`, `-poster.jpg`. */
  const ends = f => f.companions.map(c => c.name.slice(f.name.replace(/\.[^.]*$/, '').length)).join(', ');
  /* Episodes as a name has them: `S01E01-E03` for those in a row. */
  const row = (season, list) => {
    const last = list[list.length - 1];
    return list.length > 1 && last - list[0] === list.length - 1 ? `${fmt.ep(season, list[0])}-${fmt.ep(season, last).replace(/^S\d+/, '')}` : list.map(e => fmt.ep(season, e)).join(', ');
  };
  MQ.episodeSpan = (season, { first, last }) => row(season, Array.from({ length: last - first + 1 }, (_, i) => first + i));
  const part = f => (f.season == null ? f.edition || '' : row(f.season, f.episodes));

  /* The edition a change gave a file; the name may have said it already. */
  const given = f => (f?.corrected ? (f.corrected.to.key === f.corrected.from.key ? `${f.corrected.to.label} confirmed` : `${f.corrected.to.label} instead of ${f.corrected.from.label}`) : '');
  const sameName = f => f.corrected && (!f.to || f.to === f.name);
  const NEW = ':new';

  /** What a change did, in the columns of a list: `changes` rows of the API. */
  MQ.fileChange = c => {
    const first = c.files[0];
    return { state: dot(STATE[c.state] || (c.files.length === 1 && c.action === 'rename' && first.corrected ? ['Edition set', 'ok'] : DONE[c.action]) || [c.state, 'mute']),
      what: c.action === 'move' ? html`${first?.to || ''}<small>From ${first?.name || ''}</small>` : c.files.length > 1 ? html`${MQ.plural(c.files.length, 'file')}<small>${first.name} and ${fmt.num(c.files.length - 1)} more</small>`
        : html`${first?.name || ''}${given(first) ? html`<small>${given(first)}</small>` : ''}${first?.to && !sameName(first) ? html`<small>New name: ${first.to}</small>` : ''}`,
      until: c.goesAt ? `Kept until ${fmt.datetime(c.goesAt)}` : c.action === 'delete' && c.state === 'done' && !c.problem ? 'Kept' : '',
      back: c.state === 'done' ? BACK[c.action] || '' : '' };
  };

  /** `holds`: the episodes a file of the season is opened with, as its length has them. */
  MQ.titleFiles = ({ kind, tmdb, title, library, season = null, libraries, editions = [], holds = null }) => {
    const show = kind === 'show';
    const st = { library: libraries.some(l => l.id === library) ? library : libraries[0].id, season, action: 'rename', to: '', picked: new Set(), view: null, changes: [], stop: true, sending: false,
      /* What is chosen for one file: {path, value: an edition's key or a name, was: the key before}, or {path, episodes: {first, last}}. */
      given: null, naming: null };
    let reads = 0, timer = 0, closed = false;
    const dlg = MQ.dialog({
      title: `Files · ${title}`, wide: true, canClose: () => !st.sending,
      body: html`<div class="tf" data-title-files></div>`,
      foot: html`<button type="button" class="mq-btn" data-close>Close</button><button type="button" class="mq-btn mq-btn--primary" data-tf-go disabled>Rename</button>`,
      onClose: () => { closed = true; clearTimeout(timer); },
    });
    const host = $('[data-title-files]', dlg.el), go = $('[data-tf-go]', dlg.el);
    const path = (rest = '') => `/acquire/libraries/${encodeURIComponent(st.library)}/files${rest}`;
    const able = f => (st.action === 'rename' ? f.status === 'changed' : !f.kept);
    const moving = () => st.action === 'move';
    const movable = () => Boolean(st.view?.folder && !st.view.problem && st.view.folders?.length);
    const allowed = () => (moving() ? st.view.canMove : st.action === 'rename' ? st.view.canRename : st.view.canDelete);
    const picked = () => (st.view?.files || []).filter(f => st.picked.has(f.path));

    /* A rename starts with every file it would change; a deletion with none. What is chosen for a file is that file's change alone. */
    function pick() {
      st.picked = new Set(st.action === 'rename' ? st.view.files.filter(f => able(f) && (!st.given || st.given.path === f.path)).map(f => f.path) : []);
    }
    /* A movie's file and the edition it is of: another one can be chosen, or one by a name of its own. */
    function edition(f) {
      const known = new Map(editions.map(e => [e.key, e.label]));
      if (f.editionKey && f.edition) known.set(f.editionKey, f.edition);
      const now = st.given?.path === f.path || f.edition ? f.editionKey : '';
      const option = (value, label) => html`<option value="${value}"${raw(value === now ? ' selected' : '')}>${label}</option>`;
      const off = f.offBy ? html`<small class="tf-off">${MQ.offBy(f.offBy)}</small>` : '';
      if (st.naming === f.path) return html`<form class="tf-edition" data-tf-name="${f.path}"><input class="mq-input" name="edition" maxlength="60" required aria-label="Edition name" placeholder="Edition name" autocomplete="off">
        <button type="submit" class="mq-btn mq-btn--sm">Use</button><button type="button" class="mq-btn mq-btn--sm mq-btn--ghost" data-tf-unname>Cancel</button></form>`;
      return html`<label class="tf-edition">Edition <select class="mq-select" data-tf-edition="${f.path}" aria-label="Edition of ${f.name}">${f.edition ? '' : option('', 'Not in the name')}${[...known].map(([k, label]) => option(k, label))}${option(NEW, 'Another edition…')}</select></label>${off}
        ${f.madeFrom ? html`<small>From its release: ${f.madeFrom}</small>` : f.byLength ? html`<small>Its length is this edition’s</small>` : ''}`;
    }
    /* The episodes a show's file holds: what its length says, another choice, or the way back to its name's. */
    const numbered = f => f.season ?? st.view.season;
    function episodes(f) {
      const season = numbered(f), listed = st.view.episodes || [];
      const choice = (name, label, now) => html`<label>${label} <select class="mq-select" name="${name}" aria-label="${name === 'first' ? 'First' : 'Last'} episode">${listed.map(n => html`<option value="${n}"${raw(n === now ? ' selected' : '')}>${fmt.ep(season, n)}</option>`)}</select></label>`;
      if (st.naming === f.path) {
        const now = f.likely || { first: f.episodes[0], last: f.episodes[f.episodes.length - 1] };
        return html`<form class="tf-edition" data-tf-holds="${f.path}">${choice('first', 'Episodes', now.first)}${choice('last', 'to', now.last)}
          <button type="submit" class="mq-btn mq-btn--sm">Use</button><button type="button" class="mq-btn mq-btn--sm mq-btn--ghost" data-tf-unname>Cancel</button></form>`;
      }
      if (st.given?.path === f.path) return html`<div class="tf-edition"><button type="button" class="mq-link" data-tf-asnamed>Keep the episodes in its name</button></div>`;
      return f.likely ? html`<div class="tf-edition"><span class="tf-off">Runs as long as ${MQ.episodeSpan(season, f.likely)}</span>
        <button type="button" class="mq-btn mq-btn--sm" data-tf-likely="${f.path}">Use these episodes</button></div>` : '';
    }
    function file(f) {
      const can = able(f) && allowed();
      const why = st.action === 'rename' ? (f.status === 'changed' ? '' : f.reason || '') : f.kept || '';
      const word = st.action === 'rename' ? { changed: '', unchanged: 'Unchanged', conflict: 'Conflict', skipped: 'Skipped' }[f.status] : f.kept ? 'Kept' : '';
      const with_ = ends(f), naming = st.action === 'rename' && allowed(), choose = !show && naming && f.status !== 'skipped';
      /* A file nobody can read a number from gets one here too. */
      const holds_ = show && naming && st.view.episodes?.length && numbered(f) != null && (f.status !== 'skipped' || st.given?.path === f.path || !f.episodes.length);
      const change = holds_ && st.naming !== f.path ? html` · <button type="button" class="mq-link" data-tf-episodes="${f.path}" aria-label="Change episodes of ${f.name}">${f.episodes.length ? 'Change episodes' : 'Set episodes'}</button>` : '';
      return html`<tr${raw(able(f) ? '' : ' data-held')}><td><input type="checkbox" data-tf-pick="${f.path}" aria-label="${f.name}"${raw(st.picked.has(f.path) ? ' checked' : '')}${raw(can ? '' : ' disabled')}></td>
        <td><small>${MQ.join([choose ? '' : part(f), fmt.size(f.size)].filter(Boolean), ' · ')}${change}</small>${f.name}${with_ ? html`<small>With ${with_}</small>` : ''}${choose ? edition(f) : holds_ ? episodes(f) : ''}</td>
        ${st.action === 'rename' ? html`<td data-label="New name">${(f.status === 'changed' || f.status === 'conflict') && f.proposed !== f.name ? f.proposed : ''}</td>` : ''}
        <td>${word ? html`<b>${word}</b>` : ''}${why ? html`<small>${why}</small>` : ''}</td></tr>`;
    }
    function list() {
      const v = st.view;
      if (v.problem) return html`<p role="alert">${v.problem}</p>`;
      if (!v.files.length) return html`<p>No files</p>`;
      return html`<div class="tf-list" tabindex="0" role="region" aria-label="Files"><table>
        <thead><tr><th><input type="checkbox" data-tf-all aria-label="Select all"></th><th>File</th>${st.action === 'rename' ? html`<th>New name</th>` : ''}<th>Status</th></tr></thead>
        <tbody>${v.files.map(file)}</tbody></table></div>
        ${v.others ? html`<p class="muted">${MQ.plural(v.others, 'other file')} in the folder ${v.others === 1 ? 'stays' : 'stay'}</p>` : ''}`;
    }
    /* Where the title's folder can go. */
    function places() {
      const v = st.view;
      return html`<div class="tf-move"><label>Move to <select class="mq-select" data-tf-to${raw(allowed() && !v.folderKept ? '' : ' disabled')}>${v.folders.map(f => html`<option value="${f}"${raw(f === st.to ? ' selected' : '')}>${f}</option>`)}</select></label>
        ${v.folderKept ? html`<p role="status"><b>Cannot move now</b> ${v.folderKept}</p>` : html`<p class="muted">Everything in the folder moves along</p>`}</div>`;
    }
    function rules() {
      const v = st.view;
      if (!allowed()) return html`<p class="tf-access" role="status">${dot(['Read-only', 'warn'])} Needs write access to ${moving() ? 'move folders' : `${st.action} files`}
        <a class="mq-link" href="${MQ.to('settings', null, { tab: 'integrations' })}">Open Integrations</a></p>`;
      if (st.action !== 'delete' || !v.files.length) return '';
      return html`${v.files.some(f => f.monitored) ? html`<label class="tf-stop"><input type="checkbox" data-tf-stop${raw(st.stop ? ' checked' : '')}><span>${show ? 'Unmonitor these episodes' : 'Unmonitor this movie'}<small>Otherwise searched for again</small></span></label>` : ''}
        <p>${v.keepDays ? `Can be restored for ${MQ.plural(v.keepDays, 'day')}, then removed for good` : 'Can be restored. Disk space is not freed without a retention time'}
          <a class="mq-link" href="${MQ.to('activity', null, { tab: 'wanted' })}">Retention</a></p>`;
    }
    function change(c) {
      const row = MQ.fileChange(c);
      return html`<li><div>${row.state}<small title="${fmt.datetime(c.askedAt)}">${fmt.rel(c.askedAt)}</small></div>
        <div>${row.what}${row.until ? html`<small>${row.until}</small>` : ''}${c.stopped && c.state === 'done' ? html`<small>Unmonitored</small>` : ''}${c.problem ? html`<small class="tf-problem">${c.problem}</small>` : ''}</div>
        ${row.back ? html`<button type="button" class="mq-btn mq-btn--sm" data-tf-back="${c.id}" aria-label="${row.back} ${c.files[0]?.name || ''}">${row.back}</button>` : ''}</li>`;
    }
    function changes() {
      const box = $('[data-tf-changes]', host);
      if (box) box.innerHTML = String(st.changes.length ? html`<h3>Changes</h3><ul>${st.changes.map(change)}</ul>` : '');
    }
    /* The footer's button: what it does, to how many files. */
    function count() {
      go.classList.toggle('mq-btn--danger', st.action === 'delete');
      go.classList.toggle('mq-btn--primary', st.action !== 'delete');
      if (moving()) {
        go.textContent = 'Move folder';
        go.disabled = st.sending || !allowed() || Boolean(st.view.folderKept) || !st.to;
        return;
      }
      const files = picked(), n = files.length;
      const verb = st.action === 'rename' ? 'Rename' : 'Delete';
      if (st.given?.value && n === 1 && files[0].path === st.given.path && files[0].proposed === files[0].name) go.textContent = 'Set edition';
      else go.textContent = n ? `${verb} ${MQ.plural(n, 'file')}${st.action === 'delete' ? `, ${fmt.size(files.reduce((sum, f) => sum + f.size + f.companions.reduce((s, c) => s + c.size, 0), 0))}` : ''}` : verb;
      go.disabled = !n || st.sending || !allowed();
      const all = $('[data-tf-all]', host), can = $$('[data-tf-pick]:not(:disabled)', host).length;
      if (all) { all.checked = n > 0 && n === can; all.indeterminate = n > 0 && n < can; all.disabled = !can; }
      const stop = $('.tf-stop', host);
      if (stop) stop.hidden = !files.some(f => f.monitored);
    }
    function body() {
      $('[data-tf-body]', host).innerHTML = String(html`${moving() ? places() : list()}${rules()}`);
      count();
    }
    function draw() {
      const v = st.view;
      const actions = [['rename', 'Rename'], ['delete', 'Delete'], ...(movable() ? [['move', 'Move']] : [])];
      const option = (value, now, label) => html`<option value="${value}"${raw(String(value) === String(now) ? ' selected' : '')}>${label}</option>`;
      host.innerHTML = String(html`<div class="tf-bar">
          <div class="mq-seg" role="group" aria-label="Action">${actions.map(([a, label]) => html`<button type="button" data-tf-action="${a}" aria-pressed="${a === st.action}">${label}</button>`)}</div>
          ${libraries.length > 1 ? html`<label>Library <select class="mq-select" data-tf-library>${libraries.map(l => option(l.id, st.library, MQ.choiceName(l, libraries)))}</select></label>` : ''}
          ${v.seasons.length > 1 ? html`<label>Season <select class="mq-select" data-tf-season>${v.seasons.map(n => option(n, v.season, n === 0 ? 'Specials' : `Season ${n}`))}</select></label>` : ''}
          <button type="button" class="mq-btn mq-btn--sm" data-tf-refresh>Refresh</button></div>
        ${v.folder ? html`<p class="tf-folder"><code>${v.folder}</code></p>` : ''}
        <div data-tf-body></div><section class="tf-changes" data-tf-changes aria-label="Changes"></section>`);
      body();
      changes();
    }

    async function past() {
      const r = await MQ.fetchJson(path(`/changes?kind=${kind}&tmdb=${tmdb}`), { tries: 1 });
      if (!Array.isArray(r?.rows)) throw new Error('Incomplete answer');
      return r.rows;
    }
    /* While the worker has something to do, the list is read again; the files too once it is done. */
    function watch() {
      clearTimeout(timer);
      if (closed || !st.changes.some(open)) return;
      timer = setTimeout(async () => {
        const seq = reads;
        let rows = null;
        try { rows = await past(); } catch { /* Read again at the next turn. */ }
        if (closed || seq !== reads) return;
        if (rows) {
          const settled = st.changes.some(c => open(c) && !rows.some(r => r.id === c.id && open(r)));
          st.changes = rows;
          if (settled) { load({ quiet: true }); return; }
          changes();
        }
        watch();
      }, 2000);
    }
    async function load({ quiet = false } = {}) {
      const seq = ++reads;
      clearTimeout(timer);
      host.setAttribute('aria-busy', 'true');
      go.disabled = true;
      if (!quiet || !st.view) host.innerHTML = '<div class="mq-loading" role="status">Loading</div>';
      const query = new URLSearchParams({ kind, tmdb });
      if (show && st.season != null) query.set('season', st.season);
      if (st.given) query.set('file', st.given.path);
      if (st.given?.value) query.set('edition', st.given.value);
      if (st.given?.episodes) { query.set('firstEpisode', st.given.episodes.first); query.set('lastEpisode', st.given.episodes.last); }
      const [r, rows] = await Promise.all([MQ.send('GET', path(`?${query}`)), past().catch(() => null)]);
      if (closed || seq !== reads) return;
      host.removeAttribute('aria-busy');
      if (!r.ok && st.given) {
        /* The name says no edition, or the file is gone: as it was, with why. */
        MQ.toast(r.data?.detail || (st.given.episodes ? "Couldn't use these episodes" : "Couldn't set this edition"), 'bad');
        st.given = null;
        load({ quiet: true });
        return;
      }
      if (!r.ok || !Array.isArray(r.data?.files)) {
        st.view = null;
        host.innerHTML = String(html`<p role="alert">${r.data?.detail || "Couldn't load files"} <button type="button" class="mq-link" data-tf-refresh>Retry</button></p>`);
        return;
      }
      st.view = r.data;
      st.season = r.data.season;
      const long = holds && st.view.files.find(f => f.likely?.first === holds.first && f.likely.last === holds.last);
      holds = null;
      if (long && !st.given) { st.given = { path: long.path, episodes: long.likely }; load({ quiet: true }); return; }
      if (moving() && !movable()) st.action = 'rename';
      if (!st.view.folders?.includes(st.to)) st.to = st.view.folders?.[0] || '';
      st.changes = rows || st.changes;
      const focus = host.contains(document.activeElement) || !quiet ? document.activeElement?.dataset?.tfAction : null;
      pick();
      draw();
      if (focus) $(`[data-tf-action="${focus}"]`, host).focus();
      watch();
    }
    async function send() {
      const chosen = f => (st.given?.path !== f.path ? {} : st.given.episodes ? { episodes: st.given.episodes } : { edition: st.given.value });
      const files = moving() ? [] : picked().map(f => ({ path: f.path, review: f.review, ...(st.action === 'rename' ? chosen(f) : {}) }));
      if ((!files.length && !moving()) || st.sending) return;
      const { action } = st;
      const what = action === 'move' ? { folder: st.view.folder, to: st.to } : { files, ...(action === 'delete' ? { stopLooking: st.stop } : {}) };
      st.sending = true;
      go.disabled = true;
      go.setAttribute('aria-busy', 'true');
      const r = await MQ.send('POST', path('/changes'), { kind, tmdb, season: st.view.season, action, ...what });
      st.sending = false;
      go.removeAttribute('aria-busy');
      const doing = action === 'move' ? 'Moving the folder' : st.given && files.length === 1 && files[0].edition ? 'Setting the edition' : `${action === 'rename' ? 'Renaming' : 'Deleting'} ${MQ.plural(files.length, 'file')}`;
      MQ.toast(r.ok ? doing : r.data?.detail || r.data?.title || `Couldn't ${action} the ${action === 'move' ? 'folder' : 'files'}`, r.ok ? 'ok' : 'bad');
      st.given = null;
      if (!closed) load({ quiet: true });
    }
    async function back(button) {
      button.disabled = true;
      const r = await MQ.send('POST', `/acquire/file-changes/${encodeURIComponent(button.dataset.tfBack)}/undo`);
      if (!r.ok) MQ.toast(r.data?.detail || r.data?.title || "Couldn't restore the files", 'bad');
      if (!closed) load({ quiet: true });
    }

    host.addEventListener('click', e => {
      const b = e.target.closest('button');
      if (!b) return;
      if (b.dataset.tfAction) {
        st.action = b.dataset.tfAction;
        st.naming = null;
        $$('[data-tf-action]', host).forEach(x => x.setAttribute('aria-pressed', String(x === b)));
        pick();
        body();
      } else if ('tfRefresh' in b.dataset) { st.given = st.naming = null; load(); }
      else if ('tfUnname' in b.dataset) { const path = st.naming; st.naming = null; body(); (show ? focusEpisodes : focusEdition)(path); }
      else if (b.dataset.tfEpisodes) { st.naming = b.dataset.tfEpisodes; body(); $('[data-tf-holds] select', host).focus(); }
      else if (b.dataset.tfLikely) hold(b.dataset.tfLikely, st.view.files.find(f => f.path === b.dataset.tfLikely).likely);
      else if ('tfAsnamed' in b.dataset) hold(st.given.path, null);
      else if (b.dataset.tfBack) back(b);
    });
    const focusEdition = path => $$('[data-tf-edition]', host).find(x => x.dataset.tfEdition === path)?.focus();
    const focusEpisodes = path => $$('[data-tf-episodes]', host).find(x => x.dataset.tfEpisodes === path)?.focus();
    /* The episodes a file holds, as the next review shows it; without them, as its name has it. */
    async function hold(path, episodes) {
      st.naming = null;
      st.given = episodes && { path, episodes };
      await load({ quiet: true });
      if (!closed) focusEpisodes(path);
    }
    async function give(path, value) {
      const f = st.view.files.find(x => x.path === path), was = st.given?.path === path ? st.given.was : f.edition ? f.editionKey : '';
      st.naming = null;
      st.given = !value || value === was ? null : { path, value, was };
      await load({ quiet: true });
      if (!closed) focusEdition(path);
    }
    host.addEventListener('submit', e => {
      const span = e.target.closest('[data-tf-holds]');
      if (span) {
        e.preventDefault();
        const first = Number(span.elements.first.value), last = Number(span.elements.last.value);
        hold(span.dataset.tfHolds, { first: Math.min(first, last), last: Math.max(first, last) });
        return;
      }
      const form = e.target.closest('[data-tf-name]');
      if (!form) return;
      e.preventDefault();
      const name = form.elements.edition.value.trim();
      if (name) give(form.dataset.tfName, name);
    });
    host.addEventListener('keydown', e => {
      if (e.key !== 'Escape' || !e.target.closest('[data-tf-name], [data-tf-holds]')) return;
      e.preventDefault(); e.stopPropagation();
      $('[data-tf-unname]', host).click();
    });
    host.addEventListener('change', e => {
      const x = e.target;
      if (x.matches('[data-tf-edition]')) {
        if (x.value !== NEW) { give(x.dataset.tfEdition, x.value); return; }
        st.naming = x.dataset.tfEdition;
        body();
        $('[data-tf-name] input', host).focus();
        return;
      }
      if (x.matches('[data-tf-pick]')) { if (x.checked) st.picked.add(x.dataset.tfPick); else st.picked.delete(x.dataset.tfPick); count(); }
      else if (x.matches('[data-tf-all]')) {
        $$('[data-tf-pick]:not(:disabled)', host).forEach(c => { c.checked = x.checked; if (x.checked) st.picked.add(c.dataset.tfPick); else st.picked.delete(c.dataset.tfPick); });
        count();
      } else if (x.matches('[data-tf-stop]')) st.stop = x.checked;
      else if (x.matches('[data-tf-to]')) st.to = x.value;
      else if (x.matches('[data-tf-library]')) { Object.assign(st, { library: x.value, season: null, changes: [], given: null, naming: null }); load(); }
      else if (x.matches('[data-tf-season]')) { Object.assign(st, { season: Number(x.value), given: null, naming: null }); load(); }
    });
    go.addEventListener('click', send);
    load();
  };
})();
