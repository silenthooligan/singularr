// Copy of web/js/request.js. Edit the original and run web/tools/sync_portal.py.
/* Singularr web client, the request dialog. A request names exactly what is wanted: a movie, whole seasons,
   or single episodes.
     MQ.request.open(record, opts)   the dialog. opts: targets ['HD', '4K'], preset {season: [numbers]},
                                     note (markup under the quality row: a limit, say), onSend(what, target, entry),
                                     edit: true (changes an existing request: nothing new is stored, onSend gets the choice)
     MQ.request.local()              what was asked for in this browser, newest first
     MQ.request.add(entry)           stores a request without the dialog (a collection's missing parts)
     MQ.request.cancel(id)           removes one stored here
     MQ.request.quick                optional (id, element): a face sets it to take over the plus on a poster
   The workspace hands off supported selections to the configured Plex Requests face for confirmation.
   The demo records its own requests in browser storage. */
(() => {
  'use strict';
  const { html, raw, icon, fmt, $, $$ } = MQ;
  const KEY = 'mq:demo:requests';
  const read = () => { if (MQ.live) return []; try { return JSON.parse(localStorage.getItem(KEY)) || []; } catch { return []; } };
  const write = list => { try { localStorage.setItem(KEY, JSON.stringify(list.slice(0, 60))); } catch { /* private mode */ } };
  const aired = e => !e.airDate || new Date(e.airDate) <= MQ.now;
  function portalPage(base, path) {
    try {
      const url = new URL(base);
      if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password || url.search || url.hash) return null;
      url.pathname = url.pathname.replace(/\/+$/, '') + '/' + path;
      return url.href;
    } catch { return null; }
  }
  MQ.request = {
    local: read,
    add(entry) { const e = { id: 'r-local-' + Date.now() + '-' + Math.floor(Math.random() * 1e4), at: new Date(MQ.now).toISOString(), status: MQ.face === 'portal' ? 'pending' : 'approved', by: { id: 'me', name: MQ.workspace?.user?.name || 'Owner' }, local: true, target: 'HD', ...entry }; write([e, ...read()]); return e; },
    cancel(id) { write(read().filter(r => r.id !== id)); },
    open(rec, opts = {}) {
      const targets = opts.targets || (MQ.face === 'portal' ? ['HD'] : ['HD', '4K']);
      let target = targets[0];
      const show = rec.kind === 'show';
      const unverified = !!rec.library?.nativeHoldings?.length && !rec.library.manager;
      /* Seasons with their episodes; a record without an episode list gets numbers from the counts. */
      const seasons = !show ? [] : (rec.seasons || []).filter(s => Number.isInteger(s.number) && s.number >= 0).map(s => {
        const held = new Set(s.inLibrary || []);
        const eps = s.episodes?.length ? s.episodes : Array.from({ length: s.total || s.episodeCount || 0 }, (_, i) => ({ number: i + 1, state: held.has(i + 1) ? 'available' : unverified ? 'unverified' : 'missing' }));
        return { known: Array.isArray(s.episodes) && s.episodes.length > 0, number: s.number, name: s.name || (s.number === 0 ? 'Specials' : `Season ${s.number}`), year: fmt.year(s.airDate), episodes: eps };
      }).filter(s => s.episodes.length);
      /* A show whose seasons are not known is asked for by a plain choice. */
      const blind = show && !seasons.length;
      let blindPick = 'all';
      /* In HD an episode can be picked when the library lacks it and nobody asked yet; in 4K only a 4K file counts as held. */
      const has = e => (target === '4K' ? e.file?.resolution >= 2160 : e.state === 'available');
      const open = e => (target === '4K' ? !has(e) : !e.state || ['missing', 'unaired', 'unverified'].includes(e.state));
      const lacks = e => open(e) && !['unaired', 'unverified'].includes(e.state) && aired(e);
      const fullSeason = (p, can) => can.length > 0 && p.size === can.length && can.every(e => p.has(e.number));
      const picked = new Map(seasons.map(s => [s.number, new Set()]));
      const expanded = new Set();
      const seasonSelection = new Set(opts.wholeSeasons || []);
      // All missing can be a subset, even when it touches one season.
      const explicitSeasons = new Set(seasonSelection);
      for (const [n, list] of Object.entries(opts.preset || {})) { const s = picked.get(Number(n)); if (s) { list.forEach(x => s.add(x)); expanded.add(Number(n)); } }

      const what = () => {
        if (!show) return { type: 'movie' };
        if (blind) return { type: 'seasons', seasons: [], scope: blindPick };
        const items = seasons.filter(s => picked.get(s.number).size).map(s => { const p = picked.get(s.number); return { season: s.number, episodes: s.number > 0 && p.size === s.episodes.length ? [] : [...p].sort((a, b) => a - b) }; });
        return items.every(i => !i.episodes.length) ? { type: 'seasons', seasons: items.map(i => i.season) } : { type: 'episodes', items };
      };
      const count = () => seasons.reduce((n, s) => n + picked.get(s.number).size, 0);
      function handoff() {
        if (opts.edit) return { note: 'Existing requests cannot be edited here.' };
        /* The site offers 4K only to accounts the request policies allow, so the note says what it needs. */
        const uhd = target === '4K';
        const format = uhd ? '?format=4k' : '';
        if (!Number.isSafeInteger(rec.tmdb) || rec.tmdb < 1) return { note: 'This title needs a verified TMDB ID before you can open it in Requests.' };
        let path = `movie/${rec.tmdb}`;
        let anchor = '';
        let subject = rec.title;
        if (show) {
          if (blind) return { note: 'Choose a listed season or episode to review in Requests.' };
          const choose = `Choose one ${target} season or one ${target} episode to review in Requests.`;
          if (seasonSelection.size) {
            const [number] = seasonSelection;
            const season = seasons.find(s => s.number === number);
            const selected = picked.get(number);
            if (seasonSelection.size !== 1 || !explicitSeasons.has(number) || !season ||
                !Number.isSafeInteger(number) || number < 1 || !count() || selected.size !== count() ||
                !fullSeason(selected, season.episodes.filter(open))) {
              return { note: choose };
            }
            path = `show/${rec.tmdb}`;
            anchor = uhd ? format : `?season=${number}`;
            subject = `${rec.title} Season ${number}`;
          } else {
            if (count() !== 1) return { note: choose };
            const season = seasons.find(s => picked.get(s.number).size);
            const [episode] = picked.get(season.number);
            if (!season.known) return { note: 'Open the season to verify this episode and its availability.' };
            if (!Number.isSafeInteger(season.number) || season.number < 0 || !Number.isSafeInteger(episode) || episode < 1
                || !season.episodes.some(e => e.number === episode && open(e))) {
              return { note: `This episode is unavailable to request in ${target}. Choose another listed episode.` };
            }
            path = `show/${rec.tmdb}/season/${season.number}`;
            subject = `${rec.title} ${fmt.ep(season.number, episode)}`;
            anchor = `${format}#episode-${episode}`;
          }
        } else if (rec.kind !== 'movie') {
          return { note: 'Requests supports movies, seasons and individual episodes here.' };
        } else anchor = format;
        const base = portalPage(MQ.workspace?.portal?.url, path);
        if (!base) return { note: 'The request site needs an address first: Requests → Request site.' };
        const signIn = 'If prompted to sign in with Plex, return here and open the link again.';
        const note = `Review ${subject} in ${target} and confirm in the new tab. ${uhd ? 'Your request policies must allow 4K for your account. ' : ''}${signIn}`;
        return { url: base + anchor, note };
      }
      /* The send button names the action and its scope. */
      const sendLabel = () => {
        if (opts.edit) return 'Save';
        if (!show) return 'Request this movie';
        const w = what();
        if (w.type === 'episodes') return count() === 1 ? 'Request this episode' : 'Request these episodes';
        if (blind) return w.scope === 'all' ? 'Request all seasons' : 'Request this season';
        const n = (w.seasons || []).length;
        return n === 1 ? 'Request this season' : n ? 'Request these seasons' : 'Request';
      };
      /* What was asked for, as the confirmation says it: ", season 2, episode 3". */
      const scopeWords = w => (!show ? '' : ', ' + MQ.what(w).split('; ').map(x => x.charAt(0).toLowerCase() + x.slice(1)).join('; '));

      const body = () => html`
        ${targets.length > 1 ? html`<div class="mq-row mb-3"><span class="mq-label">Quality</span><span id="rq-target"></span></div>` : ''}
        ${opts.note ? html`<div class="mb-3">${opts.note}</div>` : ''}
        ${!show ? html`<div class="mq-list-row" style="grid-template-columns:auto minmax(0,1fr);border:1px solid var(--line);border-radius:6px">${MQ.art(rec.poster, 'w92', '', 'mq-thumb', rec.posterHash)}<div><b>${rec.title} ${rec.year ? html`<span class="muted" style="font-weight:400">${rec.year}</span>` : ''}</b><small>${[rec.certification, fmt.dur(rec.runtime), (rec.genres || []).slice(0, 3).join(', ')].filter(Boolean).join(' · ')}</small></div></div>
          ${rec.library?.state === 'available' ? html`<p class="muted mt-3">In the library${target === '4K' ? '. Adds a 4K file' : ''}</p>` : ''}`
        : blind ? html`<div class="mq-rq-seasons">${[['all', 'All seasons', 'Includes new episodes'], ['first', 'First season', ''], ['latest', 'Latest season', 'Includes new episodes']].map(([k, t, d]) => html`<label class="mq-season mq-rq-choice"><input type="radio" name="rq-blind" value="${k}"${raw(blindPick === k ? ' checked' : '')}><span><b>${t}</b>${d ? html`<small>${d}</small>` : ''}</span></label>`)}</div>`
        : html`
        <div class="mq-row mb-3" style="gap:6px"><span class="mq-label" style="margin-inline-end:4px">Select</span>
          ${unverified ? '' : html`<button class="mq-chip" data-pick="missing">All missing</button>`}<button class="mq-chip" data-pick="latest">Latest season</button><button class="mq-chip" data-pick="first">First season</button><button class="mq-chip" data-pick="all">All seasons</button><button class="mq-chip" data-pick="none">Clear</button></div>
        <div class="mq-rq-seasons">${seasons.map(s => {
          const p = picked.get(s.number); const can = s.episodes.filter(open); const have = s.episodes.filter(has).length;
          const full = fullSeason(p, can);
          return html`<div class="mq-season" data-s="${s.number}"${raw(expanded.has(s.number) ? ' data-open="1"' : '')}>
            <div class="mq-season-head mq-rq-head" data-toggle>
              ${s.number === 0 ? '' : html`<input type="checkbox" class="mq-check" data-season aria-label="${s.name}"${raw(full ? ' checked' : '')}${raw(!can.length ? ' disabled' : '')}${raw(p.size && !full ? ' data-some="1"' : '')}>`}
              ${icon('right', 'mq-icon--sm mq-chev')}<h3><button type="button" data-expand aria-expanded="${String(expanded.has(s.number))}">${s.name}${s.year ? html` <span class="muted" style="font-weight:400">${s.year}</span>` : ''}</button></h3>
              <span class="muted" style="font-size:12px">${p.size ? html`<b style="color:var(--accent)">${p.size} selected</b> · ` : ''}${unverified ? 'Episode availability unverified' : have === s.episodes.length ? 'All in the library' : `${have} of ${s.episodes.length} in the library${target === '4K' ? ' in 4K' : ''}`}</span>
              ${unverified ? '' : MQ.stateDot(have === s.episodes.length ? 'available' : have ? 'partial' : 'missing', ' ')}</div>
            ${expanded.has(s.number) && MQ.live && !s.known ? html`<p class="muted">${s.failed ? html`Episode list unavailable. <button type="button" class="mq-link" data-retry>Retry</button>` : 'Loading episodes…'}</p>` : expanded.has(s.number) ? html`<div class="mq-rq-eps">${s.episodes.map(e => html`<label class="mq-rq-ep"${raw(!open(e) ? ' data-have="1"' : '')}><input type="checkbox" class="mq-check" data-ep="${e.number}"${raw(p.has(e.number) ? ' checked' : '')}${raw(!open(e) ? ' disabled' : '')}>
              <span class="mq-coord muted">E${String(e.number).padStart(2, '0')}</span><span class="mq-rq-ep-title">${e.title || `Episode ${e.number}`}</span><span class="muted">${fmt.date(e.airDate, true)}</span>${has(e) ? html`<span class="muted">In the library</span>` : e.state && e.state !== 'missing' && target !== '4K' ? MQ.stateDot(e.state) : html`<span></span>`}</label>`)}</div>` : ''}</div>`;
        })}</div>`}`;

      const summary = () => {
        if (!show) return `Movie, ${target}`;
        if (blind) return html`<b style="color:var(--text)">${MQ.what(what())}</b>, ${target}`;
        if (MQ.live && !seasonSelection.size && count() === 1) {
          const [season, eps] = [...picked].find(([, eps]) => eps.size);
          return `${fmt.ep(season, [...eps][0])}, ${target}`;
        }
        const n = count(); return n ? html`<b style="color:var(--text)">${MQ.what(what())}</b> · ${MQ.plural(n, 'episode')}, ${target}` : 'Select seasons or episodes';
      };
      const dlg = MQ.dialog({
        title: opts.edit ? `Edit request for ${rec.title}` : `Request ${rec.title}`, wide: show && !blind,
        body: html`<div id="rq-body"></div>`,
        foot: html`${MQ.live ? html`<p class="muted" id="rq-handoff-note" role="status"></p>` : ''}<span class="mq-spacer" id="rq-sum"></span><button class="mq-btn" data-close>${MQ.live ? 'Close' : 'Cancel'}</button>${MQ.live ? html`<a class="mq-btn mq-btn--primary" id="rq-review" target="_blank" rel="noopener noreferrer" referrerpolicy="no-referrer" hidden>Review in Requests ${icon('external', 'mq-icon--sm')}</a>` : html`<button class="mq-btn mq-btn--primary" id="rq-send">${icon('check', 'mq-icon--sm')}${sendLabel()}</button>`}`,
      });
      dlg.el.classList.add('mq-dialog--sheet');
      const root = $('#rq-body', dlg.el);
      const updateActions = () => {
        $('#rq-sum', dlg.el).innerHTML = String(summary());
        if (MQ.live) {
          const next = handoff();
          const link = $('#rq-review', dlg.el);
          if (next.url) link.href = next.url;
          else link.removeAttribute('href');
          link.hidden = !next.url;
          $('#rq-handoff-note', dlg.el).textContent = next.note;
        } else {
          $('#rq-send', dlg.el).disabled = show && !blind && !count();
          $('#rq-send', dlg.el).innerHTML = String(html`${icon('check', 'mq-icon--sm')}${sendLabel()}`);
        }
      };
      async function loadSeason(s) {
        if (!MQ.live || !Number.isSafeInteger(rec.tmdb) || !s || s.known || s.loading) return;
        s.loading = true;
        const showId = `show-${rec.tmdb}`;
        const data = await MQ.season(showId, s.number).catch(() => null);
        s.loading = false;
        if (data?.show === showId && data.number === s.number && Array.isArray(data.episodes)) {
          s.episodes = data.episodes;
          s.known = true;
        } else { s.failed = true; }
        if (dlg.el.isConnected) paint();
      }
      const paint = () => {
        const previous = document.activeElement;
        const focus = previous && root.contains(previous) ? ['data-v','data-pick','data-expand','data-ep','data-season','data-retry'].find(k => previous.hasAttribute(k)) : null;
        const group = focus && previous.closest('[data-s]')?.dataset.s;
        const y = $('.mq-dialog-body', dlg.el).scrollTop;
        root.innerHTML = String(body());
        $$('[data-some]', root).forEach(c => (c.indeterminate = true));
        const tg = $('#rq-target', root); if (tg) tg.replaceWith(MQ.seg(targets.map(t => ({ id: t, label: t })), target, v => { target = v;
          if (!MQ.live) { picked.forEach(x => x.clear()); seasonSelection.clear(); explicitSeasons.clear(); }
          paint(); }, 'Quality'));
        updateActions();
        if (focus) {
          const place = group ? $('[data-s="' + CSS.escape(group) + '"]', root) : root;
          if (place) $('[' + focus + '="' + CSS.escape(previous.getAttribute(focus)) + '"]', place)?.focus({ preventScroll: true });
        }
        $('.mq-dialog-body', dlg.el).scrollTop = y;
      };
      root.addEventListener('change', e => { if (e.target.name === 'rq-blind') { blindPick = e.target.value; updateActions(); } });
      root.addEventListener('click', e => {
        const pick = e.target.closest('[data-pick]');
        if (pick) {
          picked.forEach(s => s.clear()); seasonSelection.clear(); explicitSeasons.clear();
          const fill = (s, test = open) => s.episodes.filter(test).forEach(x => picked.get(s.number).add(x.number));
          const k = pick.dataset.pick; const withOpen = seasons.filter(s => s.number > 0 && s.episodes.some(open));
          if (k === 'all') withOpen.forEach(s => fill(s));
          if (k === 'missing') withOpen.forEach(s => { fill(s, lacks); if (s.episodes.some(lacks)) expanded.add(s.number); });
          if (k === 'latest' && withOpen.length) fill(withOpen[withOpen.length - 1]);
          if (k === 'first' && withOpen.length) fill(withOpen[0]);
          if (k !== 'none') {
            for (const [n, selected] of picked) if (selected.size) {
              seasonSelection.add(n);
              if (k !== 'missing') explicitSeasons.add(n);
            }
            for (const s of seasons) if (expanded.has(s.number)) loadSeason(s);
          }
          paint(); return;
        }
        const box = e.target.closest('.mq-season[data-s]'); if (!box) return;
        const s = seasons.find(x => x.number === Number(box.dataset.s)); const p = picked.get(s.number);
        if (e.target.matches('[data-season]')) {
          const can = s.episodes.filter(open);
          if (fullSeason(p, can)) {
            p.clear(); seasonSelection.delete(s.number); explicitSeasons.delete(s.number);
          } else {
            // A previous quality may have allowed different episodes.
            p.clear();
            can.forEach(x => p.add(x.number)); seasonSelection.add(s.number); explicitSeasons.add(s.number);
          }
          paint(); return;
        }
        if (e.target.matches('[data-ep]')) {
          const n = Number(e.target.dataset.ep);
          seasonSelection.delete(s.number); explicitSeasons.delete(s.number);
          if (e.target.checked) p.add(n); else p.delete(n);
          paint(); return;
        }
        if (e.target.closest('[data-retry]')) { s.failed = false; loadSeason(s); paint(); return; }
        if (e.target.closest('[data-toggle]')) {
          if (expanded.has(s.number)) expanded.delete(s.number);
          else { expanded.add(s.number); loadSeason(s); }
          paint();
        }
      });
      $('#rq-send', dlg.el)?.addEventListener('click', () => {
        const w = what();
        const said = html`<b>${rec.title}</b>${show ? html`: ${MQ.what(w)}` : ''}, ${target}`;
        /* The portal confirms in the viewer's words; the workspace keeps its own. */
        const sent = MQ.face === 'portal'
          ? html`You requested <b>${rec.title}</b>${scopeWords(w)}${target === '4K' ? ' in 4K' : ''} <a class="mq-link" href="${MQ.to('requests')}">View requests</a>`
          : html`Request saved in this browser: ${said} <a class="mq-link" href="${MQ.to('requests')}">View requests</a>`;
        if (opts.edit) { dlg.close(); MQ.toast(html`Request updated: ${said}`, 'ok'); opts.onSend?.(w, target, null); return; }
        const entry = MQ.request.add({ title: { id: rec.id, kind: rec.kind, title: rec.title, year: rec.year, poster: rec.poster }, what: w, target });
        dlg.close();
        MQ.toast(sent, 'ok');
        opts.onSend?.(w, target, entry);
      });
      if (show && !expanded.size && seasons.length === 1) expanded.add(seasons[0].number);
      for (const s of seasons) if (expanded.has(s.number)) loadSeason(s);
      paint();
      return dlg;
    },
  };
})();
