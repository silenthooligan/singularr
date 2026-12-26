/* Quality profiles (docs/profiles.md): the cards, and a profile as five compact answers with the
   live ranking beside it. Reads GET /api/v1/profiles; saves with PUT /api/v1/profiles/<id> (POST for
   a new one); ranks with POST /api/v1/profiles/preview as the person edits. MQ.profiles.draw(view, ctx)
   is called by pages/rules.js, whose ctx carries the records, whether they can be changed, and reload(). */
(() => {
  'use strict';
  const { html, raw, icon, fmt, $, $$ } = MQ;
  const wide = () => matchMedia('(min-width: 901px)').matches;
  const managers = () => (MQ.workspace?.integrations || []).filter(i => ['radarr', 'sonarr'].includes(i.type));
  const equal = (a, b) => a.replace(/[A-Z]/g, c => c.toLowerCase()) === b.replace(/[A-Z]/g, c => c.toLowerCase());
  function mappedName(value) {
    const [id, ...name] = value.split(':');
    const manager = managers().find(m => equal(m.id, id));
    return wide() ? [manager?.name, id, name.join(':')].filter(Boolean).join(' · ') : name.join(':') || value;
  }

  const STANCES = ['prefer', 'allow', 'avoid', 'block'];
  const STANCE = { prefer: 'Prefer', allow: 'Allow', avoid: 'Avoid', block: 'Block' };
  const KIND = { movie: 'Movies', show: 'Shows' };
  const clone = v => JSON.parse(JSON.stringify(v));
  /* Where each group of options sits in a profile. */
  const AT = {
    range: p => p.picture.range, codec: p => p.picture.codec, formats: p => p.sound.formats, channels: p => p.sound.channels,
    languages: p => p.sound.languages, release: p => p.more.release, editions: p => p.more.editions,
  };

  /** A control that cannot act: disabled, its tooltip says what it needs. */
  const off = (label, tip, o = {}) => html`<button type="button" class="mq-btn${o.primary ? ' mq-btn--primary' : ''}${o.sm ? ' mq-btn--sm' : ''}" aria-disabled="true" data-tip="${tip}">${o.icon ? icon(o.icon, 'mq-icon--sm') : ''}${label}</button>`;
  const needs = ctx => (!MQ.live ? 'Not available' : ctx.source?.settingEnv && ctx.source?.kind === 'file' ? `Fixed by ${ctx.source.settingEnv}` : 'Needs import');

  /* A score-only example. The server's release preview also checks eligibility,
     quality, evidence and the held file before giving an upgrade decision. */
  const sample = {
    name: 'Worked example', compiled: { minScore: 0, upgradeStep: 25, cutoff: 200, cutoffQuality: 'Bluray-1080p',
      ladder: [['Bluray-1080p'], ['WEBDL-1080p', 'WEBRip-1080p']],
      points: [{ label: 'Preferred release group', points: 100 }, { label: 'Surround audio', points: 15 }] },
  };
  function scoring(view, ctx) {
    const all = ctx.profiles.profiles || [];
    const requested = MQ.hash.get('scoring');
    const linked = all.find(p => p.id === requested);
    view.innerHTML = String(html`<div class="rl-guide">
      <div class="rl-toolbar"><label for="score-profile">Quality profile</label>
        <select class="mq-select" id="score-profile"><option value="">Worked example</option>
          ${all.map(p => html`<option value="${p.id}">${p.name} · ${KIND[p.target?.kind] || 'Movies'}</option>`)}</select>
        <span data-open-profile></span></div>
      ${requested && !linked ? html`<p class="mq-section-note">This file’s profile is unavailable here. Choose a profile to explore or use the example.</p>` : ''}
      <div data-score-body></div>
      <section class="rl-map">
        <div><h3><a class="mq-link" href="#tab=profiles">Quality profiles</a></h3><p>Set accepted qualities and their order. Prefer adds points, Avoid subtracts them and Block can rule out a release. Allow is neutral.</p></div>
        <div><h3><a class="mq-link" href="#tab=guides&amp;kind=custom_format">Custom formats</a></h3><p>A rule matches a feature like surround audio. Add guide formats to a profile or reuse them in Advanced rules. The profile assigns their points.</p></div>
        <div><h3><a class="mq-link" href="#tab=lists">Lists</a></h3><p>Group release teams or streaming services once. Rank a list in each profile to give matches weight. Editing members affects every profile using it.</p></div>
      </section>
      <p class="mq-section-note">In Connected, Radarr and Sonarr report their own format labels. A profile mapping selects Singularr’s local rules by name. Change manager cutoffs in that app under Settings → Profiles. In Native, Singularr uses its own rules for release decisions.</p>
    </div>`);
    const picker = $('#score-profile', view);
    picker.value = linked?.id || '';
    const body = $('[data-score-body]', view);
    const action = $('[data-open-profile]', view);
    let version = 0;
    const show = async () => {
      const read = ++version;
      const id = picker.value;
      action.innerHTML = id ? String(html`<a class="mq-btn" href="${MQ.to('rules', null, {profile:id})}">Compare releases ${icon('right', 'mq-icon--sm')}</a>`) : '';
      body.textContent = 'Loading profile…';
      const p = !id ? sample : MQ.live ? await MQ.api('/profiles/' + encodeURIComponent(id)) : all.find(x => x.id === id);
      if (read !== version) return;
      const c = p?.compiled;
      if (!c || (id && p.id !== id)) { body.textContent = 'Scoring settings unavailable. Choose the worked example to try the calculation.'; return; }
      const held = MQ.hash.get('held');
      const fromFile = id && id === requested && held != null && /^-?\d+$/.test(held) && Number(held) >= -2147483648 && Number(held) <= 2147483647;
      const current = fromFile ? Number(held) : 115;
      const target = score => Math.min(2147483647, score + c.upgradeStep);
      const points = c.points || [];
      const row = x => html`<li><span>${x.label}</span><b class="num">${x.points > 0 ? '+' : ''}${fmt.num(x.points)}</b></li>`;
      body.innerHTML = String(html`<section class="mq-panel rl-math">
        <div><h2>Would the score improve enough?</h2>
          <p>${fromFile ? 'Starting with your file’s score.' : 'Try example scores.'} Assume both releases have the same quality rank and pass the other rules.</p>
          <div class="rl-try">
            <label>Current file<input class="mq-input" data-score-held type="number" min="-2147483648" max="2147483647" required value="${current}"></label>
            <label>Candidate<input class="mq-input" data-score-new type="number" min="-2147483648" max="2147483647" required value="${Math.max(c.minScore, target(current))}"></label>
            <output aria-live="polite"></output>
          </div>
          <dl class="rl-thresholds">
            <div><dt>Minimum score</dt><dd>${fmt.num(c.minScore)}</dd><dd>Lowest eligible score</dd></div>
            <div><dt>Upgrade step</dt><dd>${fmt.num(c.upgradeStep)}</dd><dd>Gain needed at the same rank</dd></div>
            <div><dt>Score cutoff</dt><dd>${c.cutoff == null ? 'None' : fmt.num(c.cutoff)}</dd><dd>Stops same-rank upgrades</dd></div>
          </dl>
        </div>
        <aside><h3>Quality comes first</h3>
          <ol>${(c.ladder || []).map(step => html`<li>${step.join(' / ')}</li>`)}</ol>
          <p>Higher ranks win over more points. A lower rank loses. ${c.cutoffQuality && c.cutoff != null ? `Further quality upgrades stop at ${c.cutoffQuality} or better with a score of at least ${fmt.num(c.cutoff)}.` : 'Reaching a score cutoff alone still allows a higher rank.'}</p>
        </aside></section>
        <section class="mq-panel rl-weights"><h3>${id ? 'Points for matching rules' : 'How the example gets +115'}</h3>
          <p>${id ? 'Only rules that match contribute. Open Compare releases and paste two release names to see which rules actually score.' : 'Both rules match this example file. Add their points together to get its current score.'}</p>
          <ul>${points.slice(0,6).map(row)}</ul>
          ${points.length > 6 ? html`<details><summary>Show ${fmt.num(points.length-6)} more rules</summary><ul>${points.slice(6).map(row)}</ul></details>` : ''}
          ${!points.length ? 'No weighted rules in this profile.' : ''}
        </section>`);
      const a = $('[data-score-held]', body);
      const b = $('[data-score-new]', body);
      const out = $('output', body);
      const calculate = () => {
        if (!a.validity.valid || !b.validity.valid) { out.textContent = 'Enter two whole numbers.'; return; }
        const file = a.valueAsNumber;
        const candidate = b.valueAsNumber;
        const next = target(file);
        const gain = candidate - file;
        const stop = c.cutoff != null && file >= c.cutoff;
        const result = stop ? 'File meets the score cutoff' : candidate < c.minScore ? 'Below the minimum' :
          candidate < next ? 'Below the upgrade step' : 'Passes the score check';
        const reason = stop ? 'The same rank cannot upgrade.' :
          `Needs ${fmt.num(Math.max(c.minScore, next))}. ${gain < 0 ? 'Loss' : 'Gain'} of ${MQ.plural(Math.abs(gain), 'point')}.`;
        out.innerHTML = String(html`<b>${result}</b><span>${reason}</span>`);
      };
      a.oninput = b.oninput = calculate;
      calculate();
    };
    picker.onchange = show;
    show();
  }

  /* ============================================================ the cards */
  function cards(view, ctx) {
    const all = ctx.profiles.profiles || [];
    const card = p => html`<article class="mq-panel rl-card" tabindex="0" role="button" data-open="${p.id}" aria-label="${p.name}">
      <div class="mq-panel-head"><h3>${p.name}</h3><span class="mq-tag">${MQ.plural(p.titles || 0, 'title')}</span></div>
      <div class="mq-panel-body"><p class="rl-summary">${p.summary || ''}</p>
      ${(p.managerProfiles || []).length ? html`<div class="rl-managers">${p.managerProfiles.map(m => html`<span class="mq-tag mono">${mappedName(m)}</span>`)}</div>` : ''}</div></article>`;
    const block = kind => {
      const ps = all.filter(p => (p.target?.kind || 'movie') === kind);
      return ps.length ? html`<section class="rl-block"><h2 class="rl-block-title">${KIND[kind]}</h2><div class="rl-cards">${ps.map(card)}</div></section>` : '';
    };
    view.innerHTML = String(html`<div class="rl-toolbar">${matchMedia('(min-width: 901px)').matches ? html`<a class="mq-btn" href="#tab=scoring">Try a score comparison ${icon('right', 'mq-icon--sm')}</a>` : ''}<span class="mq-spacer"></span>${ctx.editable ? html`<a class="mq-btn" href="#tab=guides&amp;kind=quality_profile">Add from TRaSH Guides</a>` : ''}${ctx.editable
      ? html`<button type="button" class="mq-btn mq-btn--primary" data-new>${icon('plus', 'mq-icon--sm')}New profile</button>`
      : off('New profile', needs(ctx), { icon: 'plus', primary: true })}</div>
      ${(MQ.workspace?.integrations || []).some(i => ['radarr', 'sonarr'].includes(i.type) && i.configured !== false) ? html`<p class="mq-section-note" data-profile-owner>Saved in Singularr for release scoring. A manager profile mapping matches by name. Edit the original quality and cutoff in the manager under Settings → Profiles. <a class="mq-link" href="${MQ.to('settings', null, { tab: 'integrations' })}">Check manager access</a></p>` : ''}
      ${all.length ? html`${block('movie')}${block('show')}` : MQ.empty('No quality profiles', '', 'rules')}`);
    view.onclick = e => {
      if (e.target.closest('[data-new]')) { create(ctx); return; }
      const c = e.target.closest('[data-open]'); if (c) MQ.hash.set({ profile: c.dataset.open });
    };
    view.onkeydown = e => { const c = e.target.closest?.('[data-open]'); if (c && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); c.click(); } };
  }

  /* A new profile: a name and a kind; the rest are the defaults the server fills in. */
  function create(ctx) {
    const dlg = MQ.dialog({
      title: 'New quality profile',
      body: html`<div class="rl-form"><div class="mq-field"><label for="np-name">Name</label><input class="mq-input" id="np-name" autofocus placeholder="Movies, 1080p"></div>
        <div class="mq-field"><span class="mq-label">Kind</span><div id="np-kind"></div></div>
        <div class="mq-field"><span class="mq-label">Resolution</span><div id="np-res"></div></div><p class="rl-error" id="np-error" hidden></p></div>`,
      foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-make>Add profile</button>`,
    });
    const kind = MQ.seg([{ id: 'movie', label: 'Movies' }, { id: 'show', label: 'Shows' }], 'movie', () => {}, 'Kind');
    const res = MQ.seg(['720p', '1080p', '2160p'].map(r => ({ id: r, label: r })), '1080p', () => {}, 'Resolution');
    $('#np-kind', dlg.el).append(kind); $('#np-res', dlg.el).append(res);
    $('[data-make]', dlg.el).addEventListener('click', async () => {
      const name = $('#np-name', dlg.el).value.trim();
      const err = $('#np-error', dlg.el);
      if (!name) { err.hidden = false; err.textContent = 'Name required'; return; }
      const r = await MQ.send('POST', '/profiles', { name, target: { kind: kind.dataset.value, resolution: res.dataset.value } });
      if (!r.ok) { err.hidden = false; err.textContent = r.data?.detail || "Couldn't add the profile"; return; }
      dlg.close();
      await ctx.reload();
      MQ.toast('Profile added', 'ok');
      MQ.hash.set({ profile: r.data.id });
    });
  }

  /* ============================================================ the editor */
  /* This is the order returned by the draft ranking. Only the server can say
     whether the release would replace the matching file. */
  function orderOf(a, b) {
    if (!b) return [a.accepted ? 'Release accepted' : 'Release excluded', a.why || ''];
    if (!a.accepted && !b.accepted) return ['Both releases excluded', ''];
    const winner = n => `Release ${n} ranks first`;
    if (a.accepted !== b.accepted) {
      const excluded = a.accepted ? b : a;
      return [winner(a.accepted ? 1 : 2), `Release ${excluded.input} excluded. ${excluded.why}`];
    }
    if (a.rank !== b.rank) {
      const [first, second] = a.rank < b.rank ? [a, b] : [b, a];
      return [winner(first.input), `Quality step ${first.rank + 1} outranks step ${second.rank + 1}. Scores break ties.`];
    }
    if (a.score !== b.score) {
      const gap = Math.abs(a.score - b.score);
      const best = a.score > b.score ? a : b;
      const other = best === a ? b : a;
      const delta = new Map();
      for (const row of [best, other]) {
        for (const rule of row.reasons || []) {
          const sign = row === best ? 1 : -1;
          delta.set(rule.text, (delta.get(rule.text) || 0) + sign * rule.points);
        }
      }
      const lead = [...delta].filter(([, points]) => points > 0).sort((x, y) => y[1] - x[1])[0];
      const why = lead ? ` Biggest difference from ${lead[0]} (+${fmt.num(lead[1])}).` : '';
      return [winner(best.input), `Same quality step. ${MQ.plural(gap, 'point')} ahead.${why}`];
    }
    return ['Releases tied', 'Same quality step and score'];
  }

  function comparison(data) {
    const pair = data.ranking.filter(x => x.input === 1 || x.input === 2).sort((a, b) => a.input - b.input);
    const c = data.compiled;
    if (!c) return '';
    const steps = c.ladder || [];
    const limits = [c.cutoffQuality, c.cutoff != null ? MQ.plural(c.cutoff, 'point') : null].filter(Boolean);
    const preferences = (c.points || []).filter(x => x.points > 0).slice(0, 3);
    const criteria = html`<details class="rl-criteria"${raw(pair.length ? '' : ' open')}>
      <summary>Quality and upgrade rules</summary>
      <div class="rl-criteria-body">
        <div><b>Accepted qualities</b><ol>${steps.map(step => html`<li>${step.join(' / ')}</li>`)}</ol></div>
        <div>${preferences.length ? html`<b>Top preferences</b><span>${preferences.map(x => x.label).join(', ')}</span>` : ''}
          <b>Minimum score</b><span>${fmt.num(c.minScore)}</span>
          <b>Upgrade step</b><span>${MQ.plural(c.upgradeStep, 'point')}</span>
          <b>Upgrade until</b><span>${limits.join(' and ') || 'No cutoff'}</span></div>
      </div></details>`;
    if (!pair.length) return criteria;
    const [headline, difference] = orderOf(...pair);
    const decision = { upgrade: 'Would upgrade', keep: 'Keep current file', unknown: 'Upgrade uncertain' };
    const candidate = x => {
      const current = x.current;
      return html`<div class="rl-contender" data-input="${x.input}">
        <div class="rl-pair-label"><b>Pasted release ${x.input}</b><span class="num">${MQ.plural(x.score, 'point')}</span></div>
        <span class="mono rl-pair-name">${x.name}</span>
        ${x.accepted ? html`<span>${x.quality} · Step ${x.rank + 1}</span>` : html`<span class="rl-why">${x.why}</span>`}
        ${current ? html`<div class="rl-current">
          <b>${decision[current.decision]}</b><span>${current.reason}</span>
          ${current.file ? html`<span class="muted">Current file</span><span class="mono rl-pair-name">${current.file}</span>` : ''}
        </div>` : ''}
        ${x.reasons?.length || current?.detail ? html`<details class="rl-breakdown">
          <summary>Score and reasons</summary>
          ${current?.detail ? html`<p>${current.detail}</p>` : ''}
          ${(x.reasons || []).map(y => html`<div><span>${y.text}</span><b class="num" data-stance="${y.stance}">${y.points > 0 ? '+' : ''}${fmt.num(y.points)}</b></div>`)}
        </details>` : ''}
      </div>`;
    };
    return html`<div class="rl-result"><h3>${headline}</h3>${difference ? html`<p>${difference}</p>` : ''}</div>
      <div class="rl-pair">${pair.map(candidate)}</div>
      ${!pair[0].current ? html`<p class="rl-current-hint">Choose a title to check the current file.</p>` : ''}
      ${criteria}`;
  }

  function editor(view, ctx, saved) {
    const opts = ctx.profiles.options || {};
    const groupOf = id => (opts.groups || []).find(g => g.id === id) || { id, label: id, choices: [] };
    const labelOf = (group, key) => groupOf(group).choices.find(c => c.key === key)?.label || key;
    const srcLabel = key => (opts.sources || []).find(s => s.key === key)?.label || key;
    const listOf = id => (ctx.lists?.lists || ctx.profiles.lists || []).find(l => l.id === id);
    const ruleOf = id => (ctx.profiles.rules || []).find(r => r.id === id);
    let draft = clone(saved);
    let dirty = false;
    const editable = ctx.editable;

    view.innerHTML = String(html`<div class="rl-editor">
      <div class="rl-edit-head">
        <a class="mq-link rl-back" href="#">${icon('left', 'mq-icon--sm')}Quality profiles</a>
        <input class="mq-input rl-name" data-f="name" aria-label="Name" value="${draft.name}"${raw(editable ? '' : ' readonly')}>
        <span class="mq-spacer"></span>
        ${editable ? html`<button type="button" class="mq-btn" data-guide-formats>Add guide formats</button>` : ''}
        <span class="rl-dirty" hidden>Unsaved changes</span>
        ${editable ? html`<button type="button" class="mq-btn mq-btn--ghost mq-btn--icon" data-menu aria-label="More actions" data-tip="More actions">${icon('more')}</button>
          <button type="button" class="mq-btn" data-discard>Discard</button><button type="button" class="mq-btn mq-btn--primary" data-save>Save</button>`
          : off('Save', needs(ctx), { primary: true })}
      </div>
      <div class="rl-problem"></div>
      <p class="rl-summary rl-edit-summary"></p>
      <div class="rl-edit-grid">
        <div class="rl-answers">
          <section class="mq-panel rl-compare" aria-label="Release comparison" aria-live="polite"></section>
          <section class="mq-panel rl-q" data-q="target"></section>
          <section class="mq-panel rl-q" data-q="picture"></section>
          <section class="mq-panel rl-q" data-q="sound"></section>
          <section class="mq-panel rl-q" data-q="lists"></section>
          <section class="mq-panel rl-q" data-q="size"></section>
          <details class="mq-panel rl-q rl-more" data-q="more"></details>
          <details class="mq-panel rl-q rl-more" data-q="numbers"></details>
        </div>
        <aside class="mq-panel rl-live">
          <div class="mq-panel-head"><h3>Ranking</h3><span class="rl-live-state muted"></span></div>
          <div class="mq-panel-body rl-live-inputs">
            <div class="mq-field"><label for="pv-title">Title</label><input class="mq-input" id="pv-title" placeholder="movie-603" spellcheck="false"></div>
            <div class="mq-field"><label for="pv-names">Release names</label><textarea class="mq-textarea mono" id="pv-names" placeholder="One per line. Compare the first two." rows="3" spellcheck="false"></textarea></div>
          </div>
          <ol class="rl-ranking"></ol>
        </aside>
      </div></div>`);
    const root = $('.rl-editor', view);
    const q = name => $(`[data-q="${name}"]`, root);
    const ro = editable ? '' : ' aria-disabled="true"';

    const touch = () => {
      dirty = true;
      $('.rl-dirty', root).hidden = false;
      $('.rl-edit-summary', root).textContent = '';
      lastCompiled = null;
      paintNumbers(null);
      schedule();
    };

    /* ---------------------------------------------------------- chips with four stances */
    const chip = (group, p) => html`<button type="button" class="rl-chip" data-chip="${group}:${p.key}" data-stance="${p.stance}"${raw(editable ? ' draggable="true"' : '')}${raw(ro)}
      data-tip="${STANCE[p.stance]}${p.required ? ', required' : ''}${p.points != null ? `, ${p.points} points` : ''}">${labelOf(group, p.key)}${p.required ? html`<span class="rl-req" aria-label="Required">${icon('check', 'mq-icon--sm')}</span>` : ''}</button>`;
    const row = (group, label) => html`<div class="rl-row"><span class="rl-row-label">${label || groupOf(group).label}</span><div class="rl-chips" data-row="${group}">${AT[group](draft).map(p => chip(group, p))}</div></div>`;

    function stanceMenu(button) {
      const [group, key] = button.dataset.chip.split(':');
      const pick = AT[group](draft).find(p => p.key === key); if (!pick) return;
      MQ.menu(button, [
        ...STANCES.map(s => ({ label: STANCE[s], checked: pick.stance === s, onClick: () => { pick.stance = s; delete pick.points; if (s !== 'prefer') delete pick.required; paintSection(group); touch(); } })),
        ...(pick.stance === 'prefer' && ['range', 'codec', 'formats', 'channels', 'languages'].includes(group) ? ['-', { label: 'Required', checked: !!pick.required, onClick: () => { pick.required = !pick.required; paintSection(group); touch(); } }] : []),
      ]);
    }
    /* Moving a pick within its group: the earlier, the stronger. Fixed points give way to the position. */
    function movePick(group, key, before) {
      const list = AT[group](draft); const from = list.findIndex(p => p.key === key); if (from < 0) return;
      const [p] = list.splice(from, 1);
      let to = before == null ? list.length : list.findIndex(x => x.key === before);
      if (to < 0) to = list.length;
      list.splice(to, 0, p);
      list.forEach(x => delete x.points);
      paintSection(group); touch();
      $(`[data-chip="${group}:${key}"]`, root)?.focus();
    }

    /* ---------------------------------------------------------- 1. target */
    // Offer assignments actually seen on titles. A missing name alone cannot prove a deletion.
    let reads;
    const inspect = wide() && MQ.live && MQ.caller?.kind === 'owner' && managers().length;
    function showMappings() {
      const pane = $('[data-mappings]', root);
      if (!pane) return;
      const links = draft.managerProfiles || [];
      const prior = saved.managerProfiles || [];
      const older = prior.filter(m => !links.includes(m));
      const added = links.filter(m => !prior.includes(m));
      const status = m => {
        const [id, ...name] = m.split(':');
        if (!name.join(':')) return 'Use instance ID followed by a colon and a profile name.';
        const manager = managers().find(i => equal(i.id, id));
        if (!manager || manager.configured === false) return 'Manager unavailable. Check Services.';
        if (!inspect) return 'Assignment unverified.';
        if (!Array.isArray(reads)) return reads === null ? 'Could not read assignments.' : 'Checking…';
        const row = reads.find(i => i.manager === manager.id);
        if (!row) return 'No read for this instance.';
        if (row.pending) return 'Sync in progress. Reopen after it finishes.';
        if (row.ok === false || row.failedShows) return 'Read incomplete. Retry sync in Services.';
        if (!row.lastTitlesAt) return 'No completed title sync.';
        if (!row.profiles.some(p => equal(p, name.join(':')))) return 'No assignment seen. Check for a rename or an unused profile.';
        const other = (ctx.profiles.profiles || []).find(p => p.id !== saved.id && p.managerProfiles?.some(v => equal(m, v)));
        return other ? `Also mapped in ${other.name}. Check which rule was used in interactive search.`
          : `Assigned on titles · ${fmt.datetime(row.lastTitlesAt)}`;
      };
      const choices = (reads || []).filter(r => r.lastTitlesAt && r.ok && !r.pending && !r.failedShows && r.kind === draft.target.kind)
        .flatMap(r => r.profiles.map(p => r.manager + ':' + p)).filter(m => !links.some(l => equal(l, m)));
      pane.innerHTML = String(html`<p>Mappings select a local rule by instance and profile name. Save changes Singularr only. In the manager, open Settings → Profiles to change quality or cutoff.</p>
        ${links.length ? links.map(m => html`<div><strong>${mappedName(m)}</strong><span>${status(m)}</span></div>`)
          : 'No manager profile mapped to this rule.'}
        ${added.length || older.length ? html`<p role="status">After saving · ${[...older.map(m => 'Remove ' + mappedName(m)), ...added.map(m => 'Add ' + mappedName(m))].join(' / ')}</p>` : ''}
        ${editable && choices.length ? html`<label>Seen on titles <select class="mq-select" data-assign>
          <option value="">Choose a profile to map…</option>
          ${choices.map(m => html`<option value="${m}">${mappedName(m)}</option>`)}</select></label>` : ''}
        ${inspect && !links.length && !choices.length ? html`<p>${reads === undefined ? 'Checking assignments…' : 'No verified assignments available. Check the last title sync in Services.'}</p>` : ''}`);
      $('[data-assign]', pane)?.addEventListener('change', e => {
        if (!e.target.value) return;
        draft.managerProfiles = [...links, e.target.value];
        paintTarget(); touch();
        $('[data-manage]', root)?.focus();
      });
    }

    function paintTarget() {
      const t = draft.target;
      const fixedLadder = draft.scores?.ladder;
      const steps = t.sources || [];
      const acceptAt = steps.findIndex(s => s.includes(t.acceptFrom));
      const strip = html`<div class="rl-strip" role="list" aria-label="Sources, best first">${steps.map((step, i) => html`${i ? html`<button type="button" class="rl-join" data-join="${i}"${raw(ro)} data-tip="Rank together" aria-label="Rank ${srcLabel(steps[i - 1][0])} and ${srcLabel(step[0])} together">${icon('right', 'mq-icon--sm')}</button>` : ''}<span class="rl-step${i > acceptAt ? ' rl-step--below' : ''}" role="listitem">${step.map(s => html`<button type="button" class="rl-src" data-src="${s}"${raw(editable ? ' draggable="true"' : '')}${raw(ro)}>${srcLabel(s)}${s === t.stopAt ? html`<span class="rl-mark" data-tip="Stop at">${icon('flag', 'mq-icon--sm')}</span>` : ''}</button>`)}</span>`)}</div>`;
      const flat = steps.flat();
      const select = (f, value, none) => html`<select class="mq-select rl-sel" data-f="${f}"${raw(editable ? '' : ' disabled')}>${none ? html`<option value=""${raw(value ? '' : ' selected')}>${none}</option>` : ''}${flat.map(s => html`<option value="${s}"${raw(s === value ? ' selected' : '')}>${srcLabel(s)}</option>`)}</select>`;
      q('target').innerHTML = String(html`<div class="mq-panel-head"><h3>Target</h3></div><div class="mq-panel-body rl-qbody">
        ${fixedLadder ? html`<div class="rl-row"><span class="rl-row-label">Quality ladder</span><ol aria-label="Qualities, best first">${fixedLadder.map(step => html`<li>${step.join(' / ')}</li>`)}</ol></div>
        <div class="rl-row"><span class="rl-row-label">Stop at</span><span>${draft.scores.cutoffQuality || 'Top quality'}</span>
        ${editable ? html`<button type="button" class="mq-btn mq-btn--sm" data-release-ladder>Customize quality ladder</button>` : ''}</div>` : html`<div class="rl-row"><span class="rl-row-label">Kind</span><div class="rl-segs" data-seg="kind"></div><span class="rl-row-label rl-row-label--inline">Resolution</span><div class="rl-segs" data-seg="resolution"></div></div>
        <div class="rl-row"><span class="rl-row-label">Sources</span>${strip}</div>
        <div class="rl-row"><span class="rl-row-label">Accept from</span>${select('acceptFrom', t.acceptFrom)}<span class="rl-row-label rl-row-label--inline">Stop at</span>${select('stopAt', t.stopAt, 'Top of the strip')}</div>`}
        <div class="rl-row"><span class="rl-row-label">Manager profiles</span><div class="rl-managers">${(draft.managerProfiles || []).map(m => html`<span class="mq-tag mono">${m}${editable ? html`<button type="button" class="rl-x" data-unmanage="${m}" aria-label="Remove ${m}">${icon('x', 'mq-icon--sm')}</button>` : ''}</span>`)}
          ${editable ? html`<input class="mq-input rl-add" data-manage placeholder="radarr:HD-1080p" aria-label="Add a manager profile" spellcheck="false">` : ''}</div></div>
        ${wide() && (managers().length || draft.managerProfiles?.length || saved.managerProfiles?.length) ? html`<section class="rl-maps" data-mappings></section>` : ''}
      </div>`);
      showMappings();
      const segs = { kind: [{ id: 'movie', label: 'Movies' }, { id: 'show', label: 'Shows' }], resolution: (opts.resolutions || ['720p', '1080p', '2160p']).map(r => ({ id: r, label: r })) };
      if (fixedLadder) return;
      for (const [f, choices] of Object.entries(segs)) {
        const el = MQ.seg(choices, t[f], v => { t[f] = v; showMappings(); touch(); }, f === 'kind' ? 'Kind' : 'Resolution');
        if (!editable) $$('button', el).forEach(b => b.setAttribute('aria-disabled', 'true'));
        $(`[data-seg="${f}"]`, q('target')).append(el);
      }
    }
    /* Moving a source along the strip; a source moved alone is a step of its own. */
    function moveSource(src, before) {
      const t = draft.target;
      const steps = t.sources.map(s => s.filter(x => x !== src)).filter(s => s.length);
      let at = before == null ? steps.length : steps.findIndex(s => s.includes(before));
      if (at < 0) at = steps.length;
      steps.splice(at, 0, [src]);
      t.sources = steps;
      keepMarkers(); paintTarget(); touch();
      $(`[data-src="${src}"]`, root)?.focus();
    }
    /* Accept from stays on the strip, and Stop at at or above it. */
    function keepMarkers() {
      const t = draft.target; const steps = t.sources;
      const at = s => steps.findIndex(x => x.includes(s));
      if (at(t.acceptFrom) < 0) t.acceptFrom = steps[steps.length - 1][0];
      if (t.stopAt && (at(t.stopAt) < 0 || at(t.stopAt) > at(t.acceptFrom))) t.stopAt = null;
    }

    /* ---------------------------------------------------------- 2, 3. picture and sound */
    const paintPicture = () => { q('picture').innerHTML = String(html`<div class="mq-panel-head"><h3>Picture</h3></div><div class="mq-panel-body rl-qbody">${row('range')}${row('codec')}</div>`); };
    const paintSound = () => { q('sound').innerHTML = String(html`<div class="mq-panel-head"><h3>Sound</h3></div><div class="mq-panel-body rl-qbody">${row('formats', 'Format')}${row('channels')}${row('languages')}</div>`); };

    /* ---------------------------------------------------------- 4. release groups and services */
    function paintLists() {
      const ranked = draft.lists.ranked || [];
      const placeOf = key => { const prefer = ranked.filter(x => x.stance === 'prefer'); const i = prefer.findIndex(x => x.key === key); return i < 0 ? '' : String(i + 1); };
      const line = p => {
        const l = listOf(p.key) || { name: p.key, kind: 'group' };
        const seg = html`<div class="mq-seg rl-mini" role="group" aria-label="${l.name}">${STANCES.map(s => html`<button type="button" data-list-stance="${p.key}:${s}" aria-pressed="${p.stance === s}"${raw(ro)}>${STANCE[s]}</button>`)}</div>`;
        const members = typeof l.members === 'number' ? l.members : (l.members || []).length;
        return html`<li class="rl-list" data-list="${p.key}" data-stance="${p.stance}"${raw(editable ? ' draggable="true" tabindex="0"' : '')} data-tip="${p.points != null ? `${p.points} points` : ''}">
          <span class="rl-list-place">${placeOf(p.key)}</span><span class="rl-list-name"><b>${l.name}</b><small>${l.kind === 'service' ? 'Streaming services' : 'Release groups'}, ${MQ.plural(members, 'member')}</small></span>${seg}</li>`;
      };
      q('lists').innerHTML = String(html`<div class="mq-panel-head"><h3>Release groups and services</h3></div><div class="mq-panel-body rl-qbody">
        ${ranked.length ? html`<ol class="rl-lists">${ranked.map(line)}</ol>` : html`<p class="muted">No lists</p>`}
        <div class="rl-row"><span class="rl-row-label">No list</span><div class="rl-segs" data-seg="unlisted"></div><span class="rl-row-label rl-row-label--inline">Lower list wins</span><div class="rl-segs" data-seg="crossing"></div></div>
      </div>`);
      const segs = {
        unlisted: [['allow', 'Allow'], ['avoid', 'Avoid'], ['block', 'Block']],
        crossing: [['never', 'Never'], ['clearlyBetter', 'When clearly better']],
      };
      for (const [f, choices] of Object.entries(segs)) {
        const el = MQ.seg(choices.map(([id, label]) => ({ id, label })), draft.lists[f] || choices[0][0], v => { draft.lists[f] = v; touch(); }, f === 'unlisted' ? 'No list' : 'Lower list wins');
        if (!editable) $$('button', el).forEach(b => b.setAttribute('aria-disabled', 'true'));
        $(`[data-seg="${f}"]`, q('lists')).append(el);
      }
    }
    /* Lists in rank order; a list moved among the preferred ones takes the place, and fixed points give way. */
    function moveList(key, before) {
      const list = draft.lists.ranked; const from = list.findIndex(x => x.key === key); if (from < 0) return;
      const [p] = list.splice(from, 1);
      let to = before == null ? list.length : list.findIndex(x => x.key === before);
      if (to < 0) to = list.length;
      list.splice(to, 0, p);
      list.forEach(x => delete x.points);
      paintLists(); touch();
      $(`[data-list="${key}"]`, root)?.focus();
    }

    /* ---------------------------------------------------------- 5. size and upgrades */
    function paintSize() {
      const s = draft.size || (draft.size = {});
      const hours = draft.target.kind === 'show' ? '1 h episode' : '2 h movie';
      q('size').innerHTML = String(html`<div class="mq-panel-head"><h3>Size and upgrades</h3></div><div class="mq-panel-body rl-qbody">
        <div class="rl-row"><span class="rl-row-label">Size per hour</span><div class="rl-range" data-tip="Read for a ${hours}">
          <input type="range" min="0" max="60" step="0.5" value="${s.minPerHour ?? 0}" data-f="minPerHour" aria-label="Smallest"${raw(editable ? '' : ' disabled')}>
          <input type="range" min="0" max="60" step="0.5" value="${s.maxPerHour ?? 60}" data-f="maxPerHour" aria-label="Largest"${raw(editable ? '' : ' disabled')}></div>
          <span class="rl-range-text num"></span></div>
        <div class="rl-row"><span class="rl-row-label">Upgrade until</span><span class="rl-until"></span></div>
        <div class="rl-row"><span class="rl-row-label">Upgrade when</span><div class="rl-segs" data-seg="when"></div></div>
        <div class="rl-row"><span class="rl-row-label">Smaller file wins a tie</span><input type="checkbox" class="mq-switch" data-f="smallerWinsTie"${raw(s.smallerWinsTie ? ' checked' : '')}${raw(editable ? '' : ' disabled')} aria-label="Smaller file wins a tie"></div>
      </div>`);
      const el = MQ.seg([{ id: 'any', label: 'Any better release' }, { id: 'clearlyBetter', label: 'Clearly better' }], draft.upgrades?.when || 'any', v => { (draft.upgrades || (draft.upgrades = {})).when = v; touch(); }, 'Upgrade when');
      if (!editable) $$('button', el).forEach(b => b.setAttribute('aria-disabled', 'true'));
      $('[data-seg="when"]', q('size')).append(el);
      paintSizeText();
    }
    function paintSizeText() {
      const s = draft.size || {};
      const a = s.minPerHour || 0; const b = s.maxPerHour;
      $('.rl-range-text', root).textContent = !a && b == null ? 'Any' : b == null ? `${a} GB and up` : `${a} to ${b} GB`;
      const t = draft.target;
      $('.rl-until', root).textContent = draft.scores?.ladder ? (draft.scores.cutoffQuality || 'Top quality') : t.stopAt ? `${srcLabel(t.stopAt)}${(draft.lists.ranked || []).some(x => x.stance === 'prefer') ? ', top list' : ''}` : 'Top of the strip';
    }

    /* ---------------------------------------------------------- more, and the numbers */
    function paintMore() {
      const was = q('more').open;
      const rules = draft.more.rules || [];
      q('more').innerHTML = String(html`<summary class="mq-panel-head"><h3>More</h3><span class="muted">${MQ.plural((draft.more.release || []).concat(draft.more.editions || []).filter(p => p.stance !== 'allow').length, 'answer')}</span></summary>
        <div class="mq-panel-body rl-qbody">${row('release')}${row('editions')}
        <div class="rl-row rl-row--top"><span class="rl-row-label">Advanced rules</span>${rules.length ? html`<ul class="rl-rules">${rules.map(p => { const r = ruleOf(p.key) || { name: p.key }; return html`<li><span class="rl-rule-name">${r.name}${p.points != null ? html`<small class="muted"> · ${fmt.num(p.points)} points</small>` : ''}</span><div class="mq-seg rl-mini" role="group" aria-label="${r.name}">${STANCES.map(s => html`<button type="button" data-rule-stance="${p.key}:${s}" aria-pressed="${p.stance === s}"${raw(ro)}>${STANCE[s]}</button>`)}</div></li>`; })}</ul>` : html`<span class="muted">None</span>`}</div></div>`);
      q('more').open = was;
    }
    function paintNumbers(compiled) {
      const was = q('numbers').open;
      const sc = draft.scores || {};
      const fixed = ['minimum', 'upgradeStep', 'cutoff'].filter(k => sc[k] != null);
      const pinned = Object.values(AT).flatMap(f => f(draft)).concat(draft.lists.ranked || [], draft.more.rules || []).filter(p => p.points != null).length;
      const c = compiled || null;
      q('numbers').innerHTML = String(html`<summary class="mq-panel-head"><h3>Numbers</h3>${fixed.length || pinned ? html`<span class="mq-tag">Fixed</span>` : ''}</summary>
        <div class="mq-panel-body rl-qbody">
          ${fixed.length || pinned ? html`<div class="rl-row"><span class="rl-row-label">Fixed</span><span>${[fixed.length ? `minimum ${sc.minimum ?? ''}, upgrade step ${sc.upgradeStep ?? ''}, cutoff ${sc.cutoff ?? ''}` : '', pinned ? MQ.plural(pinned, 'answer') : ''].filter(Boolean).join('; ')}</span>
            ${editable ? html`<button type="button" class="mq-btn mq-btn--sm" data-unfix>Rank by position</button>` : ''}</div>` : ''}
          ${c ? MQ.kv([['Ladder', (c.ladder || []).map(s => s.join(' = ')).join(', ')], ['Minimum score', fmt.num(c.minScore)], ['Upgrade step', fmt.num(c.upgradeStep)], ['Cutoff', c.cutoff == null ? 'None' : fmt.num(c.cutoff)], ['Cutoff quality', c.cutoffQuality || 'None']]) : html`<p class="muted">Not loaded</p>`}
          ${c?.points?.length ? html`<table class="mq-trace rl-points"><tbody>${c.points.map(x => html`<tr><td data-sign="${x.points > 0 ? '+' : x.points < 0 ? '-' : '0'}">${x.points > 0 ? '+' : ''}${fmt.num(x.points)}</td><td>${x.label}</td></tr>`)}</tbody></table>` : ''}
        </div>`);
      q('numbers').open = was;
    }

    const PAINT = { target: paintTarget, picture: paintPicture, sound: paintSound, lists: paintLists, size: paintSize, more: paintMore };
    const SECTION = { range: 'picture', codec: 'picture', formats: 'sound', channels: 'sound', languages: 'sound', release: 'more', editions: 'more' };
    const paintSection = group => PAINT[SECTION[group] || group]();
    const paintAll = () => { Object.values(PAINT).forEach(f => f()); paintNumbers(lastCompiled); $('.rl-edit-summary', root).textContent = saved.summary || ''; };

    /* ---------------------------------------------------------- the live ranking */
    const pair = $('.rl-compare', root);
    const list = $('.rl-ranking', root);
    const state = $('.rl-live-state', root);
    let lastCompiled = saved.compiled || null;
    let timer = null; let asked = 0; let pending;
    const schedule = () => {
      // The old answer is stale on input, even during the debounce interval.
      ++asked;
      pending?.abort();
      clearTimeout(timer);
      pair.replaceChildren();
      list.replaceChildren();
      state.textContent = 'Ranking';
      timer = setTimeout(preview, 350);
    };
    async function preview() {
      if (!MQ.live) { list.innerHTML = String(MQ.empty('Not available', '', 'wand')); return; }
      const n = ++asked;
      pending = new AbortController();
      state.textContent = 'Ranking';
      const names = $('#pv-names', root).value.split('\n').map(s => s.trim()).filter(Boolean);
      const title = $('#pv-title', root).value.trim();
      const r = await MQ.send('POST', '/profiles/preview', { profile: draft, releases: names, title: title || null, limit: 12 }, pending.signal);
      if (n !== asked || !root.isConnected) return;
      pending = null;
      if (!r.ok) {
        state.textContent = '';
        const missing = title && (r.status === 404 || r.status === 409);
        const heading = r.status === 409 ? 'Multiple matching titles' : 'Title not found';
        const action = missing && names.length ? 'Compare without title' : 'Retry';
        list.innerHTML = String(html`<li>${MQ.callout(missing ? heading : "Couldn't rank releases", r.data?.detail || '', 'bad')}
          <button type="button" class="mq-btn mq-btn--sm" data-retry-preview>${action}</button></li>`);
        $('[data-retry-preview]', list).onclick = () => {
          if (missing && names.length) $('#pv-title', root).value = '';
          schedule();
        };
        return;
      }
      lastCompiled = r.data.compiled; paintNumbers(lastCompiled);
      $('.rl-edit-summary', root).textContent = r.data.summary || '';
      state.textContent = MQ.plural((r.data.ranking || []).length, 'release');
      pair.innerHTML = String(comparison(r.data));
      list.innerHTML = String(html`${(r.data.ranking || []).map((x, i) => html`<li class="rl-ranked" data-ok="${x.accepted ? 1 : 0}">
        <span class="rl-ranked-n num">${x.accepted ? i + 1 : ''}</span>
        <div class="rl-ranked-main"><span class="muted">${x.from === 'given' ? `Pasted release ${x.input}` : r.data.sample ? 'Sample file' : 'Current file'}</span>
          <span class="rl-ranked-name mono">${x.file || x.name}</span>
          <div class="rl-reasons">${(x.reasons || []).map(y => html`<span class="rl-reason" data-stance="${y.stance}">${y.text} <b>${y.points > 0 ? '+' : ''}${fmt.num(y.points)}</b></span>`)}</div></div>
        <span class="rl-ranked-score num">${x.accepted ? fmt.num(x.score) : html`<span class="rl-why">${x.why || ''}</span>`}</span></li>`)}`);
      if (!(r.data.ranking || []).length) list.innerHTML = String(MQ.empty('No releases', '', 'wand'));
    }
    $('#pv-names', root).addEventListener('input', schedule);
    $('#pv-title', root).addEventListener('input', schedule);

    /* ---------------------------------------------------------- the person's actions */
    root.addEventListener('click', e => {
      if (e.target.closest('[data-guide-formats]')) {
        if (dirty) { MQ.toast('Save or discard your profile changes first.', 'info'); return; }
        MQ.hash.set({tab:'guides', kind:'custom_format', app:draft.target.kind === 'show' ? 'sonarr' : 'radarr', destination:saved.id, profile:null}); return;
      }
      const t = e.target;
      if (t.closest('.rl-back')) { e.preventDefault(); leave(); return; }
      if (!editable) return;
      const c = t.closest('[data-chip]'); if (c) { stanceMenu(c); return; }
      const ls = t.closest('[data-list-stance]');
      if (ls) { const [key, s] = ls.dataset.listStance.split(':'); const p = draft.lists.ranked.find(x => x.key === key); if (p && p.stance !== s) { p.stance = s; delete p.points; paintLists(); touch(); } return; }
      const rs = t.closest('[data-rule-stance]');
      if (rs) { const [key, s] = rs.dataset.ruleStance.split(':'); const p = draft.more.rules.find(x => x.key === key); if (p && p.stance !== s) { p.stance = s; delete p.points; paintMore(); touch(); } return; }
      const j = t.closest('[data-join]');
      if (j) {
        const i = Number(j.dataset.join); const steps = draft.target.sources;
        steps.splice(i - 1, 2, steps[i - 1].concat(steps[i]));
        keepMarkers(); paintTarget(); touch(); return;
      }
      const src = t.closest('[data-src]');
      if (src) {
        /* A source in a step with others is split off when pressed, so steps can be undone. */
        const steps = draft.target.sources; const i = steps.findIndex(s => s.includes(src.dataset.src));
        if (i >= 0 && steps[i].length > 1) { steps[i] = steps[i].filter(x => x !== src.dataset.src); steps.splice(i + 1, 0, [src.dataset.src]); keepMarkers(); paintTarget(); touch(); }
        return;
      }
      const un = t.closest('[data-unmanage]');
      if (un) { draft.managerProfiles = (draft.managerProfiles || []).filter(m => m !== un.dataset.unmanage); paintTarget(); touch(); return; }
      if (t.closest('[data-release-ladder]')) {
        delete draft.scores.ladder; delete draft.scores.cutoffQuality;
        paintTarget(); paintNumbers(); touch(); return;
      }
      if (t.closest('[data-unfix]')) {
        delete draft.scores?.minimum; delete draft.scores?.upgradeStep; delete draft.scores?.cutoff;
        Object.values(AT).flatMap(f => f(draft)).concat(draft.lists.ranked || [], draft.more.rules || []).forEach(p => delete p.points);
        paintAll(); touch(); return;
      }
      if (t.closest('[data-save]')) { save(); return; }
      if (t.closest('[data-discard]')) { draft = clone(saved); lastCompiled = saved.compiled || null; dirty = false; $('.rl-dirty', root).hidden = true; $('.rl-name', root).value = draft.name; paintAll(); schedule(); return; }
      const m = t.closest('[data-menu]');
      if (m) {
        MQ.menu(m, [
          { label: 'Duplicate', icon: 'copy', onClick: () => duplicate() },
          { label: 'Delete profile', icon: 'trash', tone: 'bad', onClick: () => remove() },
        ], { align: 'end' });
      }
    });
    root.addEventListener('change', e => {
      const f = e.target.dataset?.f; if (!f || !editable) return;
      const t = draft.target;
      if (f === 'acceptFrom') { t.acceptFrom = e.target.value; keepMarkers(); paintTarget(); paintSizeText(); touch(); }
      else if (f === 'stopAt') { t.stopAt = e.target.value || null; keepMarkers(); paintTarget(); paintSizeText(); touch(); }
      else if (f === 'smallerWinsTie') { draft.size.smallerWinsTie = e.target.checked; touch(); }
    });
    root.addEventListener('input', e => {
      const f = e.target.dataset?.f; if (!f || !editable) return;
      if (f === 'name') { draft.name = e.target.value; touch(); }
      if (f === 'minPerHour' || f === 'maxPerHour') {
        const s = draft.size; const v = Number(e.target.value);
        if (f === 'minPerHour') { if (v > 0) s.minPerHour = v; else delete s.minPerHour; if (s.maxPerHour != null && v > s.maxPerHour) { s.maxPerHour = v; $('[data-f="maxPerHour"]', root).value = v; } }
        else { if (v < 60) s.maxPerHour = v; else delete s.maxPerHour; if ((s.minPerHour || 0) > v) { s.minPerHour = v; $('[data-f="minPerHour"]', root).value = v; } }
        paintSizeText(); touch();
      }
    });
    root.addEventListener('keydown', e => {
      if (e.target.matches?.('[data-manage]') && e.key === 'Enter') {
        const v = e.target.value.trim(); if (!v) return;
        draft.managerProfiles = [...new Set([...(draft.managerProfiles || []), v])]; paintTarget(); touch();
        $('[data-manage]', root)?.focus(); return;
      }
      if (!editable || !e.altKey) return;
      /* Alt with an arrow moves the focused chip, source or list: the keyboard's way to drag. */
      const back = e.key === 'ArrowLeft' || e.key === 'ArrowUp'; const fwd = e.key === 'ArrowRight' || e.key === 'ArrowDown';
      if (!back && !fwd) return;
      const c = e.target.closest('[data-chip]'); const s = e.target.closest('[data-src]'); const l = e.target.closest('[data-list]');
      if (c) {
        e.preventDefault(); const [group, key] = c.dataset.chip.split(':'); const list = AT[group](draft); const i = list.findIndex(p => p.key === key);
        if (back && i > 0) movePick(group, key, list[i - 1].key); if (fwd && i < list.length - 1) movePick(group, key, list[i + 2]?.key ?? null);
      } else if (s) {
        e.preventDefault(); const flat = draft.target.sources.flat(); const i = flat.indexOf(s.dataset.src);
        if (back && i > 0) moveSource(s.dataset.src, flat[i - 1]); if (fwd && i < flat.length - 1) moveSource(s.dataset.src, flat[i + 2] ?? null);
      } else if (l) {
        e.preventDefault(); const list = draft.lists.ranked; const i = list.findIndex(x => x.key === l.dataset.list);
        if (back && i > 0) moveList(l.dataset.list, list[i - 1].key); if (fwd && i < list.length - 1) moveList(l.dataset.list, list[i + 2]?.key ?? null);
      }
    });
    /* Dragging: a chip within its row, a source along the strip, a list up and down. */
    let dragged = null;
    root.addEventListener('dragstart', e => {
      const el = e.target.closest('[data-chip], [data-src], [data-list]'); if (!el || !editable) return;
      dragged = el; el.classList.add('is-dragged'); e.dataTransfer.effectAllowed = 'move'; e.dataTransfer.setData('text/plain', el.textContent.trim());
    });
    root.addEventListener('dragend', () => { dragged?.classList.remove('is-dragged'); dragged = null; $$('.is-over', root).forEach(x => x.classList.remove('is-over')); });
    const target = e => {
      if (!dragged) return null;
      const sel = dragged.dataset.chip ? `[data-chip^="${dragged.dataset.chip.split(':')[0]}:"]` : dragged.dataset.src ? '[data-src]' : '[data-list]';
      return e.target.closest(sel);
    };
    root.addEventListener('dragover', e => { const t = target(e); if (t && t !== dragged) { e.preventDefault(); $$('.is-over', root).forEach(x => x.classList.remove('is-over')); t.classList.add('is-over'); } });
    root.addEventListener('drop', e => {
      const t = target(e); if (!t || t === dragged) return; e.preventDefault();
      if (dragged.dataset.chip) { const [group, key] = dragged.dataset.chip.split(':'); movePick(group, key, t.dataset.chip.split(':')[1]); }
      else if (dragged.dataset.src) moveSource(dragged.dataset.src, t.dataset.src);
      else moveList(dragged.dataset.list, t.dataset.list);
    });

    async function save() {
      const problem = $('.rl-problem', root);
      problem.innerHTML = '';
      const r = await MQ.send('PUT', `/profiles/${encodeURIComponent(saved.id)}`, draft);
      if (!r.ok) { problem.innerHTML = String(MQ.callout("Couldn't save", r.data?.detail || '', 'bad')); return; }
      dirty = false; $('.rl-dirty', root).hidden = true;
      saved = r.data; draft = clone(saved); lastCompiled = saved.compiled || null;
      await ctx.reload();
      MQ.toast('Saved', 'ok');
      paintAll(); schedule();
    }
    async function duplicate() {
      const r = await MQ.send('POST', `/profiles/${encodeURIComponent(saved.id)}/duplicate`);
      if (!r.ok) { MQ.toast(r.data?.detail || "Couldn't duplicate", 'bad'); return; }
      await ctx.reload(); MQ.hash.set({ profile: r.data.id });
    }
    function remove() {
      const dlg = MQ.dialog({
        title: 'Delete this quality profile?',
        body: html`<p>${saved.name}</p>`,
        foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--danger" data-go>Delete profile</button>`,
      });
      $('[data-go]', dlg.el).addEventListener('click', async () => {
        const r = await MQ.send('DELETE', `/profiles/${encodeURIComponent(saved.id)}`);
        dlg.close();
        if (!r.ok) { MQ.toast(r.data?.detail || "Couldn't delete", 'bad'); return; }
        await ctx.reload(); dirty = false; MQ.hash.set({ profile: null });
      });
    }
    function leave() {
      if (!dirty) { MQ.hash.set({ profile: null }); return; }
      const dlg = MQ.dialog({
        title: 'Discard changes?', body: html`<p>${draft.name}</p>`,
        foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--danger" data-go>Discard</button>`,
      });
      $('[data-go]', dlg.el).addEventListener('click', () => { dirty = false; dlg.close(); MQ.hash.set({ profile: null }); });
    }

    paintAll();
    if (inspect) MQ.fetchJson('/setup/managers', { tries: 1, timeout: 8000 })
      .then(rows => { reads = Array.isArray(rows) ? rows : null; }, () => { reads = null; })
      .then(() => { if (root.isConnected) showMappings(); });
    preview();
    return { dirty: () => dirty };
  }

  let open = null;
  function reviewGuides({selected, a, k, revision, scoreSet, rules, onSaved}) {
    const media = a === 'radarr' ? 'movie' : 'show';
    const formats = k === 'custom_format';
    const eligible = (rules.profiles.profiles || []).filter(p => p.target?.kind === media);
    const requested = MQ.hash.get('destination');
    const payload = { revision, app: a, kind: k, keys: selected.map(r => r.key), scoreSet };
    const dialog = MQ.dialog({
      title: formats ? 'Add guide formats' : 'Add guide quality profiles',
      body: html`<div class="rl-form">${formats ? html`<label class="mq-field">Add to<select class="mq-select" data-destination>
        <option value="">Reusable rules only</option>${eligible.map(p => html`<option value="${p.id}"${raw(p.id === requested ? ' selected' : '')}>${p.name}</option>`)}</select></label>` : ''}
        <div data-report role="status" aria-live="polite"></div></div>`,
      foot: html`<button type="button" class="mq-btn" data-close>Cancel</button><span class="mq-spacer"></span>
        <button type="button" class="mq-btn mq-btn--primary" data-apply disabled>Add to Singularr</button>`
    });
    const report = $('[data-report]', dialog.el), go = $('[data-apply]', dialog.el);
    const dest = $('[data-destination]', dialog.el);
    let version = null, serial = 0;
    async function preview() {
      const n = ++serial;
      version = null; go.disabled = true; report.textContent = 'Checking selection…';
      payload.profile = dest?.value || null;
      const r = await MQ.send('POST', '/profiles/guide-import', payload);
      if (n !== serial || !dialog.el.isConnected) return;
      if (!r.ok) { report.textContent = r.data?.detail || 'Could not preview this selection.'; return; }
      version = r.data.version;
      report.innerHTML = String(html`<ul class="rl-guide-report">${r.data.items.map(item => html`<li><b>${item.name}</b><span>${!item.changed ? 'Already added' : formats ? (item.points == null ? 'Unscored' : `${item.points} points`) : MQ.plural(item.formats, 'format')}</span></li>`)}</ul>`);
      go.disabled = !r.data.changed;
      go.textContent = r.data.changed ? `Add ${MQ.plural(r.data.changed, formats ? 'format' : 'profile')}` : 'Already added';
    }
    dest?.addEventListener('change', preview);
    go.addEventListener('click', async () => {
      if (go.disabled || version === null) return;
      go.disabled = true; if (dest) dest.disabled = true;
      const r = await MQ.send('POST', '/profiles/guide-import', { ...payload, apply: true, policyVersion: version });
      if (!r.ok) {
        if (dest) dest.disabled = false;
        report.textContent = r.data?.detail || 'Could not save the selection.';
        const retry = document.createElement('button'); retry.type = 'button'; retry.className = 'mq-btn'; retry.textContent = 'Review again';
        retry.onclick = preview; report.append(' ', retry); return;
      }
      dialog.close(); await rules.reload();
      MQ.toast(`Added ${MQ.plural(r.data.changed, formats ? 'guide format' : 'guide profile')}`, 'ok');
      if (formats && payload.profile) MQ.hash.set({tab:'profiles', profile:payload.profile, destination:null});
      else if (!formats) MQ.hash.set({tab:'profiles', profile:null, destination:null});
      else onSaved();
    });
    preview();
  }
  MQ.profiles = {
    reviewGuides, scoring,
    /** Draws the cards, or the editor of the profile the address names (#profile=<id>). */
    async draw(view, ctx) {
      const id = MQ.hash.get('profile');
      const p = id && (ctx.profiles.profiles || []).find(x => x.id === id);
      if (!p) { open = null; cards(view, ctx); return; }
      /* The numbers on request: the profile's own record carries what it compiles to. */
      let full = p;
      if (MQ.live) { const one = await MQ.api(`/profiles/${encodeURIComponent(id)}`); if (one) full = one; }
      if (!view.isConnected || MQ.hash.get('profile') !== id) return;
      open = editor(view, ctx, full);
    },
    /** True while an editor holds changes not saved. */
    dirty: () => !!open?.dirty(),
  };
})();
