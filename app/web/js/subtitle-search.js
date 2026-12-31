/* The subtitles a library wants, and the search for those it lacks. Off, a trial that downloads nothing, or on; which
   languages; which tracks inside a video count; the minimum score and the subtitles per day; whether their timing is
   checked against the sound, whether a Whisper service makes those nobody offers or an AI service translates them, and
   how long a weak one is replaced. Then what is missing and what each search came to, and one video searched by hand:
   every subtitle offered, with its score and why it was left out, and the owner's choice, or one made by such a
   service. The owner's, on Subtitles.
   Nothing is saved before Save. */
(() => {
  'use strict';
  const { $, $$, html, raw, fmt } = MQ;
  const MODES = [['off', 'Off', 'No automatic searches'], ['trial', 'Trial', 'Records its choices, downloads nothing'],
    ['on', 'On', 'Downloads its choices beside the videos']];
  const FORMS = [['full', 'Full dialogue'], ['sdh', 'SDH'], ['forced', 'Forced only']];
  const EMBEDDED = [['any', 'Count them'], ['text', 'Count text tracks'], ['none', 'Ignore them']];
  const TIMING = [[true, 'Check and correct'], [false, 'Leave as found']];
  const WHISPER = [['off', 'Off'], ['transcribe', 'In the language spoken'], ['translate', 'Also translate into English']];
  const AI = [[false, 'Off'], [true, 'On']];
  /* The services that make a subtitle, by the source of what they made: how one is asked, and the words for it. */
  const MAKERS = {
    whisper: { ask: 'Make with Whisper', path: 'make', now: 'Making', done: 'Made with Whisper', made: 'made', make: 'make',
      can: d => d.whisperNeeds == null && d.canMake === true },
    ai: { ask: 'Translate with AI', path: 'translate', now: 'Translating', done: 'Translated with AI', made: 'translated', make: 'translate',
      can: d => d.aiNeeds == null && d.canTranslate === true },
  };
  MQ.subtitleMakers = MAKERS;
  const SHOW = [['missing', 'Missing'], ['trial', 'Trial choice'], ['taken', 'Added'], ['nothing', 'No match'],
    ['error', 'Failed'], ['unclear', 'Not read']];
  const OUTCOME = { taken: ['Downloaded', 'ok'], trial: ['Trial choice', 'info'], nothing: ['No match', 'mute'], error: ['Failed', 'bad'] };
  const LIMITS = { least: [0, 100], dailyLimit: [1, 1000], upgradeDays: [0, 90] };
  const PROVIDER = 'OpenSubtitles.com';
  const lang = code => MQ.subtitleLanguageName(code);
  const words = w => lang(w.language) + ({ sdh: ' · SDH', forced: ' · Forced only' }[w.form] || '');
  const same = (a, b) => a.length === b.length && a.every((w, n) => w.language === b[n].language && w.form === b[n].form);
  const pick = (value, now, label) => html`<option value="${value}"${raw(String(value) === String(now) ? ' selected' : '')}>${label}</option>`;
  const languages = now => MQ.subtitleLanguages(now).map(([code, name]) => pick(code, now, name));
  const forms = now => FORMS.map(([id, label]) => pick(id, now, label));
  const part = r => (r.season == null ? r.edition || '' : r.episodes.map(n => fmt.ep(r.season, n)).join(', '));
  /* What the sound said about a subtitle's timing. */
  const timed = (is, note) => ({ right: 'Timing matches the sound', moved: note, other_cut: 'Timed for another cut', unsure: `Timing not checked: ${note || 'no match'}` }[is] || '');
  MQ.subtitleTimed = timed;
  const said = (r, fallback) => r.data?.detail || r.data?.title || fallback;
  const settings = html`<a class="mq-link" href="${MQ.to('settings', null, { tab: 'integrations' })}">Open Integrations</a>`;

  /* ---------------------------------------------------------------------------------------- by hand */
  /* of: { library, video or copy, language, form, make }. done(act, maker) runs once one was asked for: a download, or
     one made by a service. make: the services that are there to do that; left out, they are asked for. */
  MQ.subtitleFinder = (host, of, done = () => {}) => {
    let asked = 0;
    host.innerHTML = String(html`<form class="sf-form" aria-label="Find subtitles">
        <div class="mq-field"><label for="sf-language">Language</label><select class="mq-select" id="sf-language" name="language">${languages(of.language || 'en')}</select></div>
        <div class="mq-field"><label for="sf-form">Type</label><select class="mq-select" id="sf-form" name="form">${forms(of.form || 'full')}</select></div>
        <button type="submit" class="mq-btn mq-btn--primary">Search</button>
        ${Object.entries(MAKERS).map(([id, m]) => html`<button type="button" class="mq-btn" data-sf-make="${id}" hidden>${m.ask}</button>`)}</form>
      <div data-sf-found role="region" aria-label="Subtitles found"></div>`);
    const form = $('form', host), found = $('[data-sf-found]', host), go = $('[type="submit"]', form), making = $$('[data-sf-make]', form);
    let can = of.make;
    /* Only what is said can be made: not the signs alone, and not a description of the sounds. */
    const offerMaking = () => making.forEach(b => { b.hidden = !can?.includes(b.dataset.sfMake) || form.elements.form.value !== 'full'; });
    offerMaking();
    if (can === undefined) MQ.send('GET', '/acquire/subtitles/schedules').then(r => { can = MQ.subtitleMakes(r.data); offerMaking(); });
    const want = () => ({ language: form.elements.language.value, form: form.elements.form.value });
    let video = null, wanted = null;

    const flags = o => [o.sdh && 'SDH', o.forced && 'Forced', o.machine && 'Translated by a machine', o.trusted && 'Trusted uploader',
      o.downloads ? `${fmt.num(o.downloads)} downloads` : ''].filter(Boolean).join(' · ');
    const offer = o => html`<tr><td><span class="sf-release">${o.release || 'Release not named'}</span><small>${flags(o)}</small></td>
      <td data-label="Score"><b>${o.score}</b><small>${o.parts.map(p => `${p.label} ${p.points > 0 ? '+' : ''}${p.points}`).join(' · ')}</small></td>
      <td>${o.why || ''}</td>
      <td><button type="button" class="mq-btn mq-btn--sm" data-sf-take="${o.file}"${raw(o.takeable ? '' : ' disabled')} aria-label="Download ${o.release || 'subtitle ' + o.file}">Download</button></td></tr>`;
    async function search() {
      const seq = ++asked;
      go.disabled = true;
      found.innerHTML = String(html`<div class="mq-loading" role="status">Searching</div>`);
      wanted = want();
      const r = await MQ.send('POST', '/acquire/subtitles/search', { library: of.library, ...(of.video ? { video: of.video } : { copy: of.copy }), ...wanted });
      if (seq !== asked || !host.isConnected) return;
      go.disabled = false;
      if (!r.ok) { found.innerHTML = String(html`<p role="alert">${said(r, "Couldn't search")}</p>`); return; }
      video = r.data.video;
      const about = [r.data.seconds ? fmt.dur(r.data.seconds / 60) : '', r.data.fps ? `${+r.data.fps.toFixed(3)} fps` : ''].filter(Boolean).join(' · ');
      found.innerHTML = String(html`<p class="ss-counts">Compared with <span class="sf-release">${r.data.release}</span>${about ? ' · ' + about : ''}</p>
        ${r.data.offers.length ? html`<div class="ss-table ss-table--offers"><table aria-label="Subtitles found">
          <thead><tr><th>Release</th><th>Score</th><th>Left out for</th><th></th></tr></thead>
          <tbody>${r.data.offers.map(offer)}</tbody></table></div>` : html`<p>No subtitles found</p>`}`);
    }
    async function take(button) {
      const buttons = $$('[data-sf-take]', found).filter(b => !b.disabled);
      buttons.forEach(b => { b.disabled = true; });
      const r = await MQ.send('POST', '/acquire/subtitles/take', { library: of.library, video, ...wanted, file: button.dataset.sfTake });
      if (!host.isConnected) return;
      if (!r.ok) {
        buttons.forEach(b => { b.disabled = false; });
        MQ.toast(said(r, "Couldn't download the subtitle"), 'bad');
        return;
      }
      button.textContent = 'Downloading';
      done(r.data.act);
    }
    async function make(button) {
      const id = button.dataset.sfMake, m = MAKERS[id];
      button.disabled = true;
      const r = await MQ.send('POST', '/acquire/subtitles/' + m.path, { library: of.library, ...(of.video ? { video: of.video } : { copy: of.copy }), ...want() });
      if (!host.isConnected) return;
      if (!r.ok) { button.disabled = false; MQ.toast(said(r, `Couldn't ${m.make} the subtitle`), 'bad'); return; }
      done(r.data.act, id);
    }
    making.forEach(b => b.addEventListener('click', () => make(b)));
    form.addEventListener('submit', e => { e.preventDefault(); search(); });
    form.addEventListener('input', () => { asked++; [go, ...making].forEach(b => { b.disabled = false; }); found.replaceChildren(); offerMaking(); });
    found.addEventListener('click', e => { const b = e.target.closest('[data-sf-take]'); if (b) take(b); });
    if (of.now) search();
  };
  /* The services that are set and may make subtitles, where the placement worker may write them. */
  MQ.subtitleMakes = d => (d?.canWrite === true ? Object.keys(MAKERS).filter(id => MAKERS[id].can(d)) : []);
  /* How a download ended, read until it does. It is written a moment later, by the placement worker. One made by a
     service takes up to about as long as the video: it is read less often, for six hours. */
  MQ.subtitleTaken = async (act, here, made) => {
    for (let n = 0; n < (made ? 2160 : 60); n++) {
      await new Promise(next => setTimeout(next, made && n ? 10_000 : 2000));
      if (!here()) return null;
      const r = await MQ.send('GET', '/acts/' + encodeURIComponent(act));
      if (r.ok && r.data?.state === 'confirmed') return { ok: true };
      if (r.ok && ['failed', 'cancelled'].includes(r.data?.state)) return { ok: false, why: r.data.error || (made ? 'Not made' : 'Not downloaded') };
    }
    return { ok: false, why: 'Still waiting' };
  };

  /* -------------------------------------------------------------------------------- the library's settings */
  MQ.subtitleSearch = (host, library) => {
    let data = null, wanted = [], generation = 0, reads = 0, timer = 0;
    const open = { show: 'missing', q: '', page: 1 };
    const here = () => host.isConnected;
    const row = () => data?.libraries.find(l => l.library === library);

    function counts(l) {
      const c = l.counts;
      const read = c.videos ? `${fmt.num(c.read)} of ${fmt.num(c.videos)} videos read` : 'No video files yet';
      return [l.mode === 'off' && !l.revision ? '' : read, MQ.plural(c.missing, 'missing', 'missing'),
        c.waiting ? `${fmt.num(c.waiting)} not searched` : '', c.unclear ? `${fmt.num(c.unclear)} not known` : '',
        c.trial ? MQ.plural(c.trial, 'trial choice') : '', c.taken ? `${fmt.num(c.taken)} added in 7 d` : '',
        c.made ? `${fmt.num(c.made)} made with Whisper` : '', c.translated ? `${fmt.num(c.translated)} translated with AI` : '', c.moved ? `${fmt.num(c.moved)} retimed` : '', c.working ? `${fmt.num(c.working)} in progress` : '',
        l.mode === 'on' ? `${fmt.num(c.downloads)} of ${fmt.num(l.dailyLimit)} in 24 h` : '',
        l.passedAt ? `Last run ${fmt.rel(l.passedAt)}` : ''].filter(Boolean).join(' · ');
    }
    function account(p) {
      if (p.needs) return '';
      if (p.remaining == null) return `${PROVIDER} · Downloads left not read`;
      return [PROVIDER, `${fmt.num(p.remaining)}${p.allowed ? ' of ' + fmt.num(p.allowed) : ''} downloads left`,
        p.resetsAt ? `Resets ${fmt.datetime(p.resetsAt)}` : ''].filter(Boolean).join(' · ');
    }
    /* The owner connects a service in Settings. */
    const connect = type => (MQ.caller?.kind === 'owner' ? html`<a class="mq-link" href="${MQ.to('settings', null, { tab: 'integrations', configure: type })}">Connect</a>` : '');
    function problems(l) {
      const p = data.provider, stop = (state, text, link) => html`<p class="ss-problem" role="status">${MQ.stateDot('failed', state)} ${text} ${link ? settings : ''}</p>`;
      return html`${!l.linked ? html`<p class="ss-problem" role="status">${MQ.stateDot('failed', 'Not searching')} No linked media server library
          <a class="mq-link" href="${MQ.to('settings', null, { tab: 'libraries' })}">Library settings</a></p>` : ''}
        ${p.needs ? stop('Not connected', html`Searching needs ${PROVIDER}. ${connect('opensubtitles')}`) : ''}
        ${!p.needs && !data.canDownload ? stop('Not downloading', `Downloads from ${PROVIDER} are read-only.`, true) : ''}
        ${l.whisper !== 'off' && data.whisperNeeds ? stop('Not connected', html`Making subtitles needs a Whisper service. ${connect('whisper')}`) : ''}
        ${l.whisper !== 'off' && !data.whisperNeeds && !data.canMake ? stop('Not making', 'Whisper may not make subtitles.', true) : ''}
        ${l.ai && data.aiNeeds ? stop('Not connected', html`Translating needs an AI service. ${connect('ai')}`) : ''}
        ${l.ai && !data.aiNeeds && !data.canTranslate ? stop('Not translating', 'The AI service may not translate subtitles.', true) : ''}
        ${!data.canWrite ? stop('Not writing', 'The placement worker may not write subtitles.', true) : ''}
        ${p.problem ? stop('Paused', p.problem + (p.holdUntil ? ` · Until ${fmt.datetime(p.holdUntil)}` : '')) : ''}
        ${l.problem && l.mode !== 'off' && ![p.problem].includes(l.problem) ? stop('Not searching', l.problem) : ''}`;
    }
    const chips = () => (wanted.length ? wanted.map((w, n) => html`<li><span>${words(w)}</span><button type="button" class="mq-btn mq-btn--ghost mq-btn--icon" data-sw-drop="${n}" aria-label="Remove ${words(w)}">${MQ.icon('x')}</button></li>`)
      : html`<li class="muted">No languages chosen</li>`);
    function draw() {
      const l = row();
      if (!l) { host.innerHTML = String(MQ.empty('Library not found', 'Choose another library.', 'subtitles')); return; }
      wanted = l.wanted.map(w => ({ ...w }));
      const field = (key, label, input, small) => html`<div class="mq-field"><label for="sw-${key}">${label}</label>${input}<small>${small}</small></div>`;
      host.innerHTML = String(html`<form class="mq-panel ss-library sw-form" aria-label="Automatic search">
          <div class="ss-head"><h2>Automatic search</h2>
            <div class="mq-seg" role="group" aria-label="Automatic search">${MODES.map(([v, label]) => html`<button type="button" data-sw-mode="${v}" aria-pressed="${v === l.mode}">${label}</button>`)}</div>
            <small data-sw-says>${MODES.find(m => m[0] === l.mode)[2]}</small></div>
          <div class="sw-wants"><h3 id="sw-wants">Every video should have</h3><ul aria-labelledby="sw-wants" data-sw-wants>${chips()}</ul>
            <div class="sf-form"><div class="mq-field"><label for="sw-language">Language</label><select class="mq-select" id="sw-language" data-sw-language>${languages('en')}</select></div>
              <div class="mq-field"><label for="sw-type">Type</label><select class="mq-select" id="sw-type" data-sw-type>${forms('full')}</select></div>
              <button type="button" class="mq-btn" data-sw-add>Add</button></div></div>
          <div class="ss-fields">
            ${field('embedded', 'Tracks inside the video', html`<select class="mq-input" id="sw-embedded" name="embedded">${EMBEDDED.map(([v, label]) => pick(v, l.embedded, label))}</select>`, 'PGS and VobSub are pictures')}
            ${field('least', 'Minimum score', html`<input class="mq-input" id="sw-least" name="least" type="number" inputmode="numeric" min="0" max="100" required value="${l.least}">`, 'Out of 100')}
            ${field('limit', 'Subtitles per day', html`<input class="mq-input" id="sw-limit" name="dailyLimit" type="number" inputmode="numeric" min="1" max="1000" required value="${l.dailyLimit}">`, 'In any 24 hours')}
            ${field('machine', 'Machine translations', html`<select class="mq-input" id="sw-machine" name="machine">${pick(false, l.machine, 'Leave out')}${pick(true, l.machine, 'Allow')}</select>`, 'As marked by the provider')}
            ${field('timing', 'Timing', html`<select class="mq-input" id="sw-timing" name="timing">${TIMING.map(([v, label]) => pick(v, l.timing, label))}</select>`, "Compared with the video's sound")}
            ${field('upgrade', 'Replace weak ones for', html`<input class="mq-input" id="sw-upgrade" name="upgradeDays" type="number" inputmode="numeric" min="0" max="90" required value="${l.upgradeDays}">`, 'Days. 0 keeps the first one')}
            ${field('whisper', 'Make with Whisper', html`<select class="mq-input" id="sw-whisper" name="whisper">${WHISPER.map(([v, label]) => pick(v, l.whisper, label))}</select>`, 'Missing ones, after two searches')}
            ${field('ai', 'Translate with AI', html`<select class="mq-input" id="sw-ai" name="ai">${AI.map(([v, label]) => pick(v, l.ai, label))}</select>`, 'Missing ones, from another text subtitle')}
          </div>
          <p class="ss-counts">${counts(l)}</p>
          <p class="ss-counts">${account(data.provider)}</p>
          ${problems(l)}
          <div class="ss-actions"><button type="submit" class="mq-btn mq-btn--primary" disabled>Save</button></div></form>
        <section class="mq-panel sw-list" data-sw-list aria-label="Search results"${raw(l.revision ? '' : ' hidden')}></section>`);
      if (l.revision) { frame(); results(); }
    }
    const draft = form => ({ mode: $('[data-sw-mode][aria-pressed="true"]', form).dataset.swMode, wanted,
      embedded: form.elements.embedded.value, least: Number(form.elements.least.value), machine: form.elements.machine.value === 'true',
      dailyLimit: Number(form.elements.dailyLimit.value), timing: form.elements.timing.value === 'true',
      whisper: form.elements.whisper.value, ai: form.elements.ai.value === 'true', upgradeDays: Number(form.elements.upgradeDays.value) });
    function changed() {
      const form = $('.sw-form', host), l = row(), to = draft(form);
      $('[type="submit"]', form).disabled = !Object.keys(to).some(k => (k === 'wanted' ? !same(to.wanted, l.wanted) : to[k] !== l[k]));
    }
    function wants() { $('[data-sw-wants]', host).innerHTML = String(html`${chips()}`); changed(); }
    async function save() {
      const form = $('.sw-form', host), l = row(), to = draft(form);
      for (const [key, [least, most]] of Object.entries(LIMITS)) {
        if (!Number.isInteger(to[key]) || to[key] < least || to[key] > most) { form.elements[key].reportValidity(); form.elements[key].focus(); return; }
      }
      if (to.mode !== 'off' && !to.wanted.length) { MQ.toast('Add a language first', 'bad'); $('[data-sw-language]', form).focus(); return; }
      if (to.mode === 'on' && l.mode !== 'on' && !await MQ.ask('Save these settings?', `Subtitles are ${to.whisper === 'off' && !to.ai ? 'downloaded' : 'downloaded or made'} and written beside the videos in ${l.name}, up to ${to.dailyLimit} a day`, 'Save')) return;
      $('[type="submit"]', form).disabled = true;
      const r = await MQ.send('PUT', '/acquire/subtitles/schedules/' + encodeURIComponent(library), { revision: l.revision, ...to });
      if (!here()) return;
      if (!r.ok) {
        const stale = r.status === 409 && r.data?.title === 'Settings changed';
        MQ.toast(stale ? 'Changed elsewhere. Current settings loaded' : said(r, "Couldn't save the settings"), 'bad');
        if (stale) load(); else changed();
        return;
      }
      data.libraries[data.libraries.indexOf(l)] = r.data;
      draw();
      $('[data-sw-mode][aria-pressed="true"]', host).focus();
      MQ.toast(to.mode === l.mode ? 'Settings saved' : `Automatic search: ${MODES.find(m => m[0] === r.data.mode)[1]}`, 'ok');
    }

    /* ------------------------------------------------------------------------------------- the list */
    function frame() {
      $('[data-sw-list]', host).innerHTML = String(html`<div class="sub-bar"><div class="mq-row ss-chips" role="group" aria-label="Result">${SHOW.map(([v, label]) =>
          html`<button type="button" class="mq-chip" data-sw-show="${v}" aria-pressed="${v === open.show}">${label}</button>`)}</div>
        <form data-search class="mq-row"><input type="search" class="mq-input" aria-label="Title or file" placeholder="Find a title" value="${open.q}"><button class="mq-btn">Find</button></form></div>
        <div data-sw-rows></div>`);
    }
    function result(r) {
      const at = m => (r.parts ? `${m.now}, part ${Math.min(r.part + 1, r.parts)} of ${r.parts}` : m.now);
      const by = MAKERS[r.source], working = { timing: 'Checking the timing', making: at(MAKERS.whisper), translating: at(MAKERS.ai) };
      const [label, tone] = r.open ? [working[r.open] || 'Downloading', 'info']
        : r.outcome === 'taken' && by ? [by.done, 'ok'] : OUTCOME[r.outcome] || ['Not searched', 'mute'];
      const o = by ? null : r.offer;
      return html`<tr><td><strong>${r.title}</strong><small>${part(r)}</small><small class="sf-release" title="${r.file}">${r.file}</small></td>
        <td data-label="Subtitle">${r.language ? words(r) : 'Not known'}</td>
        <td><span class="mq-state" data-tone="${r.language ? tone : 'warn'}"><span class="mq-dot"></span>${r.language ? label : 'Not read'}</span>
          ${o && r.outcome !== 'error' ? html`<small class="sf-release">${o.release}</small><small>Score ${o.score}${o.machine ? ' · Translated by a machine' : ''}</small>` : ''}
          ${r.outcome === 'taken' && r.timing && !by ? html`<small>${timed(r.timing, r.timingNote)}</small>` : ''}
          ${r.better && !r.open ? html`<small>Looking for a better one</small>` : ''}
          ${r.reason && r.outcome !== 'trial' ? html`<small>${r.reason}</small>` : ''}</td>
        <td>${r.searchedAt ? html`<span title="${fmt.datetime(r.searchedAt)}">${fmt.rel(r.searchedAt)}</span>` : ''}
          ${r.nextAt && !r.open ? html`<small>Next from ${fmt.datetime(r.nextAt)}</small>` : ''}</td>
        <td><button type="button" class="mq-btn mq-btn--sm" data-sw-find="${r.video}" data-language="${r.language || 'en'}" data-form="${r.form || 'full'}"${raw(r.open ? ' disabled' : '')}
          aria-label="Search for ${r.title} ${part(r)}">Search</button></td></tr>`;
    }
    async function results() {
      const seq = ++reads;
      clearTimeout(timer);
      const rows = () => $('[data-sw-rows]', host);
      if (!rows().childElementCount) rows().innerHTML = String(html`<div class="mq-loading" role="status">Loading</div>`);
      const query = new URLSearchParams({ show: open.show, page: open.page });
      if (open.q) query.set('q', open.q);
      const r = await MQ.send('GET', `/acquire/subtitles/schedules/${encodeURIComponent(library)}/results?${query}`);
      if (seq !== reads || !here() || !rows()) return;
      if (!r.ok || !Array.isArray(r.data?.rows)) {
        rows().innerHTML = String(html`<p role="status">Couldn't load results <button type="button" class="mq-link" data-sw-again>Retry</button></p>`);
        return;
      }
      const page = r.data;
      rows().innerHTML = String(html`${page.rows.length ? html`<div class="ss-table ss-table--subtitles"><table aria-label="Subtitles">
          <thead><tr><th>${row().kind === 'show' ? 'Episode' : 'Movie'}</th><th>Subtitle</th><th>Last search</th><th>Searched</th><th></th></tr></thead>
          <tbody>${page.rows.map(result)}</tbody></table></div>` : html`<p>${open.q ? 'No matches' : 'No results'}</p>`}
        ${page.page > 1 || page.more ? html`<div class="mq-toolbar">
          ${page.page > 1 ? html`<button type="button" class="mq-btn mq-btn--sm" data-sw-page="${page.page - 1}">Previous</button>` : ''}
          <span role="status">Page ${page.page}</span>
          ${page.more ? html`<button type="button" class="mq-btn mq-btn--sm" data-sw-page="${page.page + 1}">Next</button>` : ''}</div>` : ''}`);
      page.rows.forEach(x => { $$(`[data-sw-find="${CSS.escape(x.video)}"]`, rows()).forEach(b => { b.row = x; }); });
      if (page.rows.some(x => x.open)) timer = setTimeout(() => here() && results(), 5000);
    }
    function find(button) {
      const r = button.row;
      const dialog = MQ.dialog({ title: `Subtitles for ${r.title}`, wide: true,
        body: html`<p class="ss-counts sf-of">${[part(r), r.file].filter(Boolean).join(' · ')}</p><div data-sf></div>` });
      MQ.subtitleFinder($('[data-sf]', dialog.el), { library, video: r.video, language: button.dataset.language, form: button.dataset.form, now: true, make: MQ.subtitleMakes(data) }, async (act, maker) => {
        const m = MAKERS[maker];
        dialog.close();
        MQ.toast(m ? `${m.now} the subtitle. The list shows how far it is` : 'Download requested', 'ok');
        results();
        const end = await MQ.subtitleTaken(act, here, m);
        if (!end) return;
        MQ.toast(end.ok ? `Subtitle ${m ? m.made : 'downloaded'} for ${r.title}` : `${r.title}: ${end.why}`, end.ok ? 'ok' : 'bad');
        results();
      });
    }

    async function load() {
      const seq = ++generation;
      const r = await MQ.send('GET', '/acquire/subtitles/schedules');
      if (seq !== generation || !here()) return;
      if (!r.ok || !Array.isArray(r.data?.libraries) || !r.data.provider) {
        host.innerHTML = String(html`<p role="status">Couldn't load automatic search <button type="button" class="mq-link" data-sw-load>Retry</button></p>`);
        return;
      }
      data = r.data;
      draw();
    }
    host.onclick = e => {
      const b = e.target.closest('button');
      if (!b) return;
      if (b.dataset.swMode) {
        $$('[data-sw-mode]', host).forEach(x => x.setAttribute('aria-pressed', String(x === b)));
        $('[data-sw-says]', host).textContent = MODES.find(m => m[0] === b.dataset.swMode)[2];
        changed();
      } else if ('swAdd' in b.dataset) {
        const to = { language: $('[data-sw-language]', host).value, form: $('[data-sw-type]', host).value };
        if (wanted.some(w => w.language === to.language && w.form === to.form)) { MQ.toast(`${words(to)} is already on the list`); return; }
        if (wanted.length === 10) { MQ.toast('Up to 10 subtitles for each video', 'bad'); return; }
        wanted.push(to);
        wants();
      } else if (b.dataset.swDrop) { wanted.splice(Number(b.dataset.swDrop), 1); wants(); $('[data-sw-language]', host).focus(); }
      else if (b.dataset.swShow) {
        Object.assign(open, { show: b.dataset.swShow, page: 1 });
        $$('[data-sw-show]', host).forEach(x => x.setAttribute('aria-pressed', String(x === b)));
        results();
      } else if (b.dataset.swPage) { open.page = Number(b.dataset.swPage); results(); }
      else if (b.dataset.swFind) find(b);
      else if ('swAgain' in b.dataset) results();
      else if ('swLoad' in b.dataset) load();
    };
    host.oninput = e => { if (e.target.name) changed(); };
    host.onsubmit = e => {
      e.preventDefault();
      if ('search' in e.target.dataset) { Object.assign(open, { q: $('input', e.target).value.trim(), page: 1 }); results(); } else save();
    };
    host.innerHTML = String(html`<div class="mq-loading" role="status">Loading</div>`);
    load();
  };
})();
