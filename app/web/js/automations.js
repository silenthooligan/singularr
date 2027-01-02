/* Automations: everything Singularr starts by itself, on one page. Each library's searches, lists, subtitles and
   cleanup, the processing rules, and what becomes of downloads: when it works, what it does, whether it is on, on trial
   or off, what it did last and what keeps it from working. Reads what each part's own page reads; a row opens its page.
   A processing rule turns on and off here. */
(() => {
  'use strict';
  const { $, html, raw, fmt } = MQ;
  const MODE = { on: ['ok', 'On'], trial: ['info', 'Trial'], off: ['mute', 'Off'] };
  const SHOW = [['all', 'All'], ['on', 'On'], ['trial', 'Trial'], ['off', 'Off'], ['attention', 'Needs attention']];
  const WHEN = { import: 'On import', request: 'On request', library: 'Through the library' };
  const some = parts => parts.filter(Boolean).join(' · ');
  const share = (n, of) => `${fmt.num(n)} of ${fmt.num(of)} in 24 h`;
  const work = (page, workspace, library) => MQ.to(page, { workspace, library });

  /* Each part: where it is read, and its rows. `state` is the switch; `problem` why it does nothing. */
  const PARTS = [
    { path: '/acquire/schedules', name: 'Automatic search', rows: d => d.libraries.flatMap(l => {
      const c = l.counts, href = MQ.to('activity', null, { tab: 'wanted' }), missing = c.missing ? `${fmt.num(c.missing)} missing` : 'Nothing missing';
      const none = l.mode !== 'off' && l.liveSource === 'none' ? 'No live source' : '';
      return [
        { name: 'Missing titles', library: l.name, when: 'New releases, then a search', does: 'Downloads the best release',
          state: l.mode, last: l.passedAt, result: some([missing, l.mode === 'trial' && c.trial ? `${fmt.num(c.trial)} chosen` : '', c.taken ? `${fmt.num(c.taken)} sent in 7 days` : '', share(c.live, l.dailyLimit)]), problem: l.problem || none, href },
        { name: 'Better files', library: l.name, when: 'New releases, then a search', does: l.replaceMode === 'auto' ? 'Replaces the file, keeps the original' : 'Asks before replacing',
          state: l.upgrades ? l.mode : 'off', last: l.upgrades ? l.passedAt : null, result: some([l.upgrades ? `${fmt.num(c.upgrades)} below target` : '', c.held ? `${fmt.num(c.held)} waiting` : '', l.replaceMode === 'auto' ? share(c.replaced, l.replaceLimit) : '']),
          problem: l.replaceMode === 'auto' && l.upgrades && l.mode === 'on' && !d.canReplace ? 'The placement worker may not replace files' : '', href },
      ];
    }) },
    { path: '/acquire/title-lists', name: 'Import lists', rows: d => d.libraries.map(l => ({ name: 'Import lists', library: l.name, when: 'When a list changes', does: 'Adds titles to the library',
      state: l.mode, last: l.passedAt, result: some([MQ.plural(l.lists.length, 'list'), l.waiting ? `${fmt.num(l.waiting)} waiting` : '', share(l.today, l.dailyLimit)]),
      problem: l.problem || l.lists.find(x => x.problem)?.problem || '', href: work('library', 'lists', l.library) })) },
    { path: '/acquire/subtitles/schedules', name: 'Subtitles', rows: d => d.libraries.map(l => ({ name: 'Missing subtitles', library: l.name, when: 'New files, then a search',
      does: ['Downloads', l.whisper && 'makes', l.ai && 'translates'].filter(Boolean).join(', ') + ' subtitles', state: l.mode, last: l.passedAt,
      result: some([`${fmt.num(l.counts.missing)} missing`, l.counts.taken ? `${fmt.num(l.counts.taken)} added in 7 days` : '']), problem: l.problem || '',
      href: MQ.to('library', { workspace: 'subtitles', library: l.library }, { tab: 'search' }) })) },
    { path: '/processing/rules', name: 'Processing rules', rows: d => d.rules.map(r => {
      const c = r.counts || {}, at = r.library, bad = (c.failed || 0) + (c.refused || 0);
      return { name: r.name, library: '', when: WHEN[r.when] || r.when, does: `${r.flowLabel}, ${r.serviceName}`, state: r.enabled ? 'on' : 'off', last: r.lastMatch,
        result: some([at && r.enabled ? `${fmt.num(at.open)} of ${fmt.num(r.atOnce)} open` : '', c.queued || c.sent ? `${fmt.num((c.queued || 0) + (c.sent || 0))} started` : 'Nothing started', bad ? `${fmt.num(bad)} failed` : '']),
        problem: r.enabled ? at?.waits || (r.canRun ? '' : 'The processor may not take files') : '', href: MQ.to('processing', null, { tab: 'rules' }), rule: r };
    }) },
    { path: '/acquire/retention', name: 'Cleanup', rows: d => d.libraries.map(l => ({ name: 'Watched and unplayed titles', library: l.name, when: some([l.watchedDays != null ? `${MQ.plural(l.watchedDays, 'day')} after watching` : '', l.unplayedDays ? `${MQ.plural(l.unplayedDays, 'day')} unplayed` : '']) || 'No reason chosen',
      does: `Removes files after ${MQ.plural(l.noticeDays, 'day')} on the list`, state: l.mode, last: l.passedAt,
      result: some([l.counts.leaving ? `${fmt.num(l.counts.leaving)} on the list` : 'Nothing on the list', share(l.counts.today, l.dailyLimit)]), problem: l.problem || '', href: work('library', 'cleanup', l.library) })) },
    { path: '/settings', name: 'Downloads', rows: d => {
      const fields = d.sections.flatMap(s => s.groups).find(g => g.id === 'downloads')?.fields || [];
      const value = key => fields.find(f => f.key === `integrations.downloads.${key}`)?.value;
      const row = (key, name, when, does) => ({ name, library: '', when, does, state: value(key) ? 'on' : 'off', last: null, result: '', problem: '', href: MQ.to('settings', null, { tab: 'integrations', role: 'downloads' }) });
      return fields.length ? [row('giveUp', 'Stuck downloads', `${MQ.plural(value('giveUpHours'), 'hour')} without progress`, 'Removes it, searches again'),
        row('removeFailed', 'Failed downloads', 'After the new search', 'Removes it with its files'),
        row('removeFinished', 'Finished downloads', 'Imported and seeded', 'Removes it with its files')] : [];
    } },
  ];

  /* How another tool starts a rule: the call, and the key it needs. */
  function outside(rule) {
    const address = `${location.origin}/api/v1/processing/rules/${rule.id}/run`;
    const call = `curl -X POST -H "Authorization: Bearer $SINGULARR_KEY" ${address}`;
    MQ.dialog({ title: `Start ${rule.name}`, body: html`<div class="au-start"><p>Any tool that can send a web request can start this rule.</p>
        <ol><li>Create a key with <strong>Processing</strong>: rules, runs and ${rule.serviceName}</li><li>Send this call</li></ol><pre><code>${call}</code></pre>
        <p class="muted">It starts up to 50 matching files. The answer counts what matched, started and waits.</p></div>`,
      foot: html`<button type="button" class="mq-btn" data-copy="${call}" data-copied="Call">${MQ.icon('copy', 'mq-icon--sm')}Copy call</button><span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Close</button>
        <a class="mq-btn mq-btn--primary" href="${MQ.to('settings', null, { tab: 'api' })}">Create key</a>` });
  }

  /* On or off: the rule is read again first, so a change saved meanwhile stays. */
  async function turn(id, on) {
    const now = await MQ.send('GET', `/processing/rules/${id}`);
    if (!now.ok) return now;
    const { name, when, atOnce, service, flow, conditions } = now.data;
    return MQ.send('PUT', `/processing/rules/${id}`, { name, when, service, flow, conditions, enabled: on, atOnce: when === 'library' ? atOnce : undefined });
  }

  MQ.automationsWorkspace = async root => {
    let parts = [], show = MQ.hash.get('show') || 'all', timer = 0;
    const tone = r => (r.problem && r.state !== 'off' ? 'attention' : r.state);
    const all = () => parts.flatMap(p => p.rows || []);
    const matching = r => show === 'all' || (show === 'attention' ? tone(r) === 'attention' : r.state === show);
    const dot = r => { const [t, label] = MODE[r.state] || ['mute', r.state]; return html`<span class="mq-state" data-tone="${tone(r) === 'attention' ? 'warn' : t}"><span class="mq-dot"></span>${label}</span>`; };
    const line = (r, id) => html`<tr data-state="${r.state}"><td><a class="mq-link" href="${r.href}">${r.name}</a>${r.library ? html`<small>${r.library}</small>` : ''}</td>
      <td data-label="State">${dot(r)}</td><td data-label="When">${r.when}<small>${r.does}</small></td>
      <td data-label="Lately">${r.problem && r.state !== 'off' ? html`<span class="au-problem">${r.problem}</span>` : ''}${r.result}${r.last ? html`<small title="${fmt.datetime(r.last)}">${fmt.rel(r.last)}</small>` : ''}</td>
      <td class="au-do">${r.rule ? html`<button type="button" class="mq-btn mq-btn--sm" data-au-turn="${id}" aria-label="Turn ${r.rule.enabled ? 'off' : 'on'} ${r.name}">Turn ${r.rule.enabled ? 'off' : 'on'}</button>` : ''}${r.rule?.enabled && r.rule.when === 'request'
        ? html`<button type="button" class="mq-btn mq-btn--sm" data-au-start="${id}" aria-label="API call for ${r.name}">API call</button>` : ''}</td></tr>`;
    function draw() {
      const rows = all(), counted = Object.fromEntries(SHOW.map(([k]) => [k, k === 'all' ? rows.length : rows.filter(r => (k === 'attention' ? tone(r) === 'attention' : r.state === k)).length]));
      const listed = parts.map(p => ({ ...p, shown: (p.rows || []).filter(matching) })).filter(p => p.shown.length || p.failed);
      $('[data-au-body]', root).innerHTML = String(html`<div class="au-show" role="group" aria-label="Show">${SHOW.filter(([k]) => k !== 'attention' || counted.attention || show === k).map(([k, label]) =>
          html`<button type="button" class="mq-chip" data-au-show="${k}" aria-pressed="${k === show}">${label} <small>${fmt.num(counted[k])}</small></button>`)}</div>
        ${listed.length ? listed.map(p => html`<section class="mq-panel au-part" aria-label="${p.name}"><h2>${p.name}</h2>${p.failed ? html`<p role="alert">Couldn't load this part</p>`
          : html`<div class="ss-table au-table"><table aria-label="${p.name}"><thead><tr><th>Automation</th><th>State</th><th>When</th><th>Lately</th><th><span class="sr">Actions</span></th></tr></thead><tbody>${p.shown.map(r => line(r, rows.indexOf(r)))}</tbody></table></div>`}</section>`)
          : MQ.empty(show === 'all' ? 'No automations' : 'None in this state', '', 'refresh')}`);
    }
    /* Every part by itself: one that does not answer leaves the others. */
    async function load() {
      clearTimeout(timer);
      const read = await Promise.all(PARTS.map(async p => {
        const r = await MQ.send('GET', p.path);
        try { return { name: p.name, rows: r.ok ? p.rows(r.data) : null, failed: !r.ok }; } catch { return { name: p.name, rows: null, failed: true }; }
      }));
      if (!root.isConnected) return;
      parts = read;
      const held = root.contains(document.activeElement) ? document.activeElement : null;
      const again = held?.dataset.auShow ? `[data-au-show="${held.dataset.auShow}"]` : held?.dataset.auTurn ? `[data-au-turn="${held.dataset.auTurn}"]` : '';
      draw();
      if (again) $(again, root)?.focus();
      timer = setTimeout(() => (document.hidden ? document.addEventListener('visibilitychange', load, { once: true }) : load()), 60000);
    }
    root.innerHTML = String(html`<div class="mq-wrap au-work">${MQ.head({ title: 'Automations', actions: html`<a class="mq-btn" href="${MQ.to('settings', null, { tab: 'api' })}">API keys</a><a class="mq-btn mq-btn--primary" href="${MQ.to('processing', null, { tab: 'rules' })}">Processing rules</a>` })}
      <div data-au-body><div class="mq-loading" role="status">Loading</div></div></div>`);
    async function change(button, rule) {
      const on = !rule.enabled;
      button.disabled = true;
      const r = await turn(rule.id, on);
      button.disabled = false;
      if (!r.ok) { MQ.toast(typeof r.data?.detail === 'string' ? r.data.detail : "Couldn't change the rule", 'bad'); return; }
      MQ.toast(`${rule.name} is ${on ? 'on' : 'off'}`, 'ok');
      button.focus();
      await load();
    }
    root.addEventListener('click', e => {
      const b = e.target.closest('button');
      if (b?.dataset.auShow) { show = b.dataset.auShow; MQ.hash.set({ show: show === 'all' ? null : show }); draw(); $(`[data-au-show="${show}"]`, root).focus(); }
      else if (b?.dataset.auStart) outside(all()[Number(b.dataset.auStart)].rule);
      else if (b?.dataset.auTurn) change(b, all()[Number(b.dataset.auTurn)].rule);
    });
    await load();
  };
})();
