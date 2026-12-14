/* Guides (.agent/topics/guides-import.md): the guide catalog, read. Movies hold Radarr's items, shows Sonarr's. One
   table per kind of item: custom formats, quality profiles, sizes, naming. A row opens the item. Reads
   GET /api/v1/guides, /guides/items and /guides/items/<app>/<kind>/<key>. POST /api/v1/guides/check asks for a
   check: its run is read at /guides/check/<run> until it ends. The demo reads data/guides.json: each route's
   answer in that route's shape.
   Every text of a guide is data: it is drawn as text. An address is a link only where the server marks
   it open. Every markup written here goes through the escaping tag: String(html`...`). A server test reads this
   file for both (api::guides). MQ.guides.draw(view) is called by pages/rules.js with a view of its own. */
(() => {
  'use strict';
  const { html, raw, esc, icon, fmt, $, $$ } = MQ;
  /* The fields this page reads of each answer, under the answer's name in the API description. A server test
     holds each name against the views, and every name read after a dot in this file against this list
     (api::guides). A column or a facet names its value with a function for that reason: its key alone names no read. */
  /* reads:begin */
  const READS = {
    "Guides": ["sources", "apps", "download", "canCheck", "canImport"],
    "GuideSource": ["label", "link", "revision", "revisedAt", "checkedAt", "lastError", "unread", "license"],
    "GuideLicense": ["name"],
    "GuideAppSummary": ["app", "scoreSets", "kinds"],
    "GuideKindCount": ["kind", "rows"],
    "GuideItems": ["items", "revision"],
    "GuideFormatRow": ["key", "name", "path", "summary", "groups", "scores", "profiles", "specifications", "status", "problem", "problemDetail"],
    "GuideProfileRow": ["key", "name", "path", "group", "ladder", "scoreSet", "formats", "status", "problem", "problemDetail"],
    "GuideSizeRow": ["key", "name", "path", "qualities", "status", "problem", "problemDetail"],
    "GuideNamingRow": ["key", "name", "path", "nameKind", "scheme", "template", "leftOut", "written", "status", "problem", "problemDetail"],
    "GuideFormat": ["name", "title", "path", "description", "specifications", "scores", "groups", "profiles", "excludes", "links", "status", "problem", "problemDetail", "revision"],
    "GuideSpecification": ["name", "kind", "required", "negate", "value"],
    "GuideScore": ["set", "points"],
    "GuideGroup": ["name", "description", "default", "required", "picked", "members", "profiles"],
    "GuideProfileUse": ["name", "via"],
    "GuideItemRef": ["name"],
    "GuideLink": ["kind", "url", "open"],
    "GuideProfile": ["name", "path", "description", "group", "scoreSet", "upgradeAllowed", "cutoff", "minFormatScore", "cutoffFormatScore", "minUpgradeFormatScore", "language", "steps", "formats", "groups", "sizeTable", "links", "status", "problem", "problemDetail", "revision"],
    "GuideStep": ["name", "allowed", "members"],
    "GuideFormatUse": ["name", "points", "known"],
    "GuideGroupUse": ["name", "default", "members"],
    "GuideSizeTableUse": ["key", "name"],
    "GuideSize": ["name", "path", "qualities", "links", "status", "problem", "problemDetail", "revision"],
    "GuideQualitySize": ["quality", "min", "preferred", "max", "minGbPerHour", "maxGbPerHour"],
    "GuideCheckStarted": ["run"],
    "GuideCheck": ["run", "state"]
  };
  /* reads:end */
  const APPS = [['radarr', 'Movies'], ['sonarr', 'Shows']];
  const KINDS = [['custom_format', 'Custom formats'], ['quality_profile', 'Quality profiles'], ['size_table', 'Sizes'], ['naming', 'Naming']];
  const ONE = { custom_format: 'Custom format', quality_profile: 'Quality profile', size_table: 'Size table' };
  const TABLE = { custom_format: 'cf', quality_profile: 'qp', size_table: 'sz', naming: 'nm' };
  const SPEC = {
    release_title: 'Release title', release_group: 'Release group', edition: 'Edition', source: 'Source', resolution: 'Resolution',
    quality_modifier: 'Quality modifier', indexer_flag: 'Indexer flag', release_type: 'Release type', language: 'Language', size: 'Size', year: 'Year',
  };
  const PATTERN = ['release_title', 'release_group', 'edition'];
  const NAME_KIND = {
    movie_folder: 'Movie folder', movie_file: 'Movie file', series_folder: 'Series folder', season_folder: 'Season folder',
    episode_file: 'Episode file', daily_episode_file: 'Daily episode file', anime_episode_file: 'Anime episode file',
  };
  const LINK = { source: 'Guide file', guide: 'Guide page', tests: 'Pattern tests' };
  const DEFAULT_SET = 'default';
  /* A check that has not ended. */
  const OPEN = ['queued', 'running'];
  /* The value of a row that is in no group. No name of a guide holds a control character: a group named Ungrouped
     is a group of its own. */
  const NONE = String.fromCharCode(1);
  const words = k => fmt.cap(String(k || '').split('_').join(' '));
  /* A word of the server's by its label here. A word this page does not know is shown as it is written. */
  const label = (map, k) => (Object.hasOwn(map, k) ? map[k] : words(k));
  const one = (list, v, first) => (list.some(x => x[0] === v) ? v : first);
  const here = () => MQ.hash.get('tab') === 'guides';
  const two = n => (n == null || n === '' ? '' : Number(n).toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 }));
  /* Why a file is refused: the words as text. What stands behind them (a place in the file, a bound) is the tooltip. */
  const why = r => (r.problem ? html`<small class="rl-g-why"${raw(r.problemDetail ? ` data-tip="${esc(r.problemDetail)}"` : '')}>${r.problem}</small>` : '');
  const status = r => (r.status === 'refused' ? html`<span class="rl-g-refused">${MQ.stateDot('failed', 'Refused')}${why(r)}</span>` : MQ.stateDot('available'));
  const statusFacet = { key: 'status', label: 'Status', value: r => r.status, labels: { available: 'Available', refused: 'Refused' } };
  /* A file that does not read has no name of its own: the file's name, its whole path under it. */
  const named = r => html`<b>${r.name}</b>${r.status === 'refused' ? html`<small class="rl-g-path">${r.path}</small>` : ''}`;

  /* The records: the routes where a server is behind the page, the sample's copy of each route's answer in the demo.
     A read that fails throws. Its place on the page shows the failure with its way on. */
  const gone = () => Object.assign(new Error('Not in the sample'), { kind: 'status', status: 404 });
  async function load() {
    if (MQ.live) return { guides: await MQ.fetchJson('/guides'), sample: null };
    const sample = await MQ.data('guides.json');
    if (!sample?.guides) throw gone();
    return { guides: sample.guides, sample };
  }
  async function rowsOf(st, app, kind) {
    if (MQ.live) return MQ.fetchJson(`/guides/items?app=${app}&kind=${kind}`);
    const page = st.sample?.items?.[app]?.[kind];
    if (!page) throw gone();
    return page;
  }
  async function itemOf(st, app, kind, key) {
    if (MQ.live) return MQ.fetchJson(`/guides/items/${app}/${kind}/${encodeURIComponent(key)}`);
    const d = st.sample?.item?.[app]?.[kind]?.[key];
    if (!d) throw gone();
    return d;
  }

  /* ---------------------------------------------------------------- the item, in the drawer */
  /* An address of the guide: a link where the server marks it open and it is an https address, text otherwise. */
  const link = l => (l.open === true && String(l.url || '').toLowerCase().startsWith('https://')
    ? html`<a class="mq-link" href="${l.url}" rel="noopener noreferrer" target="_blank">${label(LINK, l.kind)}</a>`
    : html`<span>${label(LINK, l.kind)} <code>${l.url}</code></span>`);
  const links = d => ((d.links || []).length ? html`<p class="rl-g-links">${d.links.map(link)}</p>` : '');
  const head = (title, count) => html`<h4>${title}${count == null ? '' : html` <span class="num">${fmt.num(count)}</span>`}</h4>`;
  const text = t => html`<p class="rl-g-text">${t}</p>`;
  /* A refused file: the reason in a few words and the file's path. Details opens what the reason is about. */
  const refused = d => (d.status === 'refused' ? html`${MQ.callout('Refused', d.problem || '', 'bad')}
    <p class="rl-g-file"><code>${d.path}</code></p>
    ${d.problemDetail ? html`<details class="rl-g-detail"><summary>Details</summary><code>${d.problemDetail}</code></details>` : ''}` : '');
  const chips = (list, tip) => html`<div class="rl-g-chips">${list.map(x => html`<span class="mq-tag"${raw(tip?.(x) ? ` data-tip="${esc(tip(x))}"` : '')}>${x.name}</span>`)}</div>`;
  /* A specification: its kind, the guide's name for it, its value where that says more than the name, its two marks. */
  const spec = s => html`<li><span class="rl-g-spec-kind">${label(SPEC, s.kind)}</span>
    <b class="rl-g-spec-name">${s.name || s.value}</b>
    <span class="rl-g-spec-value${PATTERN.includes(s.kind) ? ' mono' : ''}">${s.name && String(s.name).toLowerCase() !== String(s.value).toLowerCase() ? s.value : ''}</span>
    <span class="rl-g-spec-tags">${s.required ? html`<span class="mq-tag">Required</span>` : ''}${s.negate ? html`<span class="mq-tag">Excluded</span>` : ''}</span></li>`;
  const member = g => [g.default ? 'Default group' : '', g.required ? 'Required' : 'Optional', !g.required && g.picked ? 'Selected' : '', MQ.plural(g.members, 'custom format'), MQ.plural(g.profiles, 'quality profile')].filter(Boolean).join(' · ');

  function formatBody(d) {
    const specs = d.specifications || []; const scores = d.scores || []; const groups = d.groups || []; const profiles = d.profiles || []; const excludes = d.excludes || [];
    return html`${refused(d)}${d.description ? text(d.description) : ''}
      ${specs.length ? html`${head('Specifications', specs.length)}<ul class="rl-g-specs">${specs.map(spec)}</ul>` : ''}
      ${scores.length ? html`${head('Scores')}${MQ.kv(scores.map(s => [s.set, html`<span class="num">${fmt.num(s.points)}</span>`]))}` : ''}
      ${groups.length ? html`${head('Format groups', groups.length)}<ul class="rl-plain">${groups.map(g => html`<li><b>${g.name}</b><small>${member(g)}</small>${g.description ? html`<small class="rl-g-text">${g.description}</small>` : ''}</li>`)}</ul>` : ''}
      ${profiles.length ? html`${head('Quality profiles', profiles.length)}${chips(profiles, p => (p.via === 'group' ? 'By format group' : ''))}` : ''}
      ${excludes.length ? html`${head('Conflicts', excludes.length)}${chips(excludes)}` : ''}
      ${links(d)}`;
  }
  function profileBody(d) {
    const allowed = (d.steps || []).filter(s => s.allowed); const formats = d.formats || []; const groups = d.groups || [];
    return html`${refused(d)}${d.description ? text(d.description) : ''}
      ${d.status === 'refused' ? '' : html`<div class="rl-g-facts">${MQ.kv([
        ['Profile group', d.group], ['Upgrades', d.upgradeAllowed ? 'On' : 'Off'], ['Cutoff', d.cutoff], ['Minimum score', fmt.num(d.minFormatScore)],
        ['Cutoff score', fmt.num(d.cutoffFormatScore)], ['Minimum score increment', fmt.num(d.minUpgradeFormatScore)],
        ['Score set', d.scoreSet], ['Language', d.language], ['Size table', d.sizeTable ? d.sizeTable.name || d.sizeTable.key : null],
      ])}</div>`}
      ${allowed.length ? html`${head('Qualities', allowed.length)}<ol class="rl-g-steps">${allowed.map(s => html`<li><b>${s.name}</b>${(s.members || []).length ? html`<small>${s.members.join(', ')}</small>` : ''}</li>`)}</ol>` : ''}
      ${formats.length ? html`${head('Custom formats', formats.length)}<ul class="rl-g-scores">${formats.map(f => html`<li><span${raw(f.known === false ? ' class="muted" data-tip="Not in the catalog"' : '')}>${f.name}</span><span class="num">${f.points == null ? '' : fmt.num(f.points)}</span></li>`)}</ul>` : ''}
      ${groups.length ? html`${head('Format groups', groups.length)}<ul class="rl-plain">${groups.map(g => html`<li><b>${g.name}</b><small>${[g.default ? 'Default group' : '', MQ.plural(g.members, 'custom format')].filter(Boolean).join(' · ')}</small></li>`)}</ul>` : ''}
      ${links(d)}`;
  }
  function sizeBody(d) {
    const rows = d.qualities || [];
    return html`${refused(d)}
      ${rows.length ? html`<div class="mq-tablewrap rl-g-sizes"><table class="mq-table mq-table--nosticky" data-density="compact">
        <thead><tr><th rowspan="2">Quality</th><th colspan="3" class="c-center">MB per minute</th><th colspan="2" class="c-center">GB per hour</th></tr>
          <tr><th class="c-num">Minimum</th><th class="c-num">Preferred</th><th class="c-num">Maximum</th><th class="c-num">Minimum</th><th class="c-num">Maximum</th></tr></thead>
        <tbody>${rows.map(q => html`<tr><td>${q.quality}</td><td class="c-num">${two(q.min)}</td><td class="c-num">${two(q.preferred)}</td><td class="c-num">${two(q.max)}</td><td class="c-num">${two(q.minGbPerHour)}</td><td class="c-num">${two(q.maxGbPerHour)}</td></tr>`)}</tbody></table></div>` : ''}
      ${links(d)}`;
  }
  const BODY = { custom_format: formatBody, quality_profile: profileBody, size_table: sizeBody };

  /* ---------------------------------------------------------------- the tables */
  const nameCell = r => html`<span class="mq-cell-title"><span>${named(r)}${r.summary ? html`<small>${r.summary}</small>` : ''}</span></span>`;
  /* The first of a list written out, the others counted. The whole list is the cell's tooltip. */
  const firstOf = (list, show = 1) => (list.length ? html`<span${raw(list.length > show ? ` data-tip="${esc(list.join(', '))}"` : '')}>${list.slice(0, show).join(', ')}${list.length > show ? html` <small class="muted">+${list.length - show}</small>` : ''}</span>` : '');
  function tableOf(kind, rows, ctx) {
    const base = { id: TABLE[kind], rows, rowId: r => r.key, pageSize: 50, api: ctx.api, facets: [statusFacet], empty: { title: 'No items', icon: 'layers' } };
    if (ctx.canImport && ['custom_format', 'quality_profile'].includes(kind)) {
      base.selectable = true;
      base.bulk = [{ label: 'Add selected', icon: 'plus', primary: true, keepSelection: true, onClick: ctx.review }];
    }
    if (kind === 'custom_format') {
      /* A score set is a guide's word. It is looked up among the row's own sets alone. */
      const points = r => { const s = r.scores || {}; const set = ctx.set(); return Object.hasOwn(s, set) ? s[set] : Object.hasOwn(s, DEFAULT_SET) ? s[DEFAULT_SET] : null; };
      return {
        ...base, noun: 'custom format', onRow: ctx.open,
        search: r => [r.name, r.summary || '', ...(r.groups || [])].join(' '),
        facets: [{ key: 'group', label: 'Format group', value: r => ((r.groups || []).length ? r.groups : [NONE]), labels: { [NONE]: 'Ungrouped' } }, statusFacet],
        extra: html`<label class="mq-inline rl-g-set"><span>Score set</span><select class="mq-select" data-score-set>${ctx.sets.map(s => html`<option value="${s}"${raw(s === ctx.set() ? ' selected' : '')}>${s}</option>`)}</select></label>`,
        columns: [
          { key: 'name', label: 'Name', always: true, value: r => r.name, render: nameCell },
          { key: 'group', label: 'Format group', cls: 'hide-md', value: r => (r.groups || [])[0] || '', render: r => firstOf(r.groups || []) },
          { key: 'score', label: 'Score', type: 'num', value: points, render: r => { const p = points(r); return p == null ? '' : fmt.num(p); } },
          { key: 'profiles', label: 'Quality profiles', type: 'num', cls: 'hide-md', value: r => r.profiles },
          { key: 'specifications', label: 'Specifications', type: 'num', optional: true, value: r => r.specifications },
          { key: 'status', label: 'Status', value: r => r.status, render: status },
        ],
      };
    }
    if (kind === 'quality_profile') {
      return {
        ...base, noun: 'quality profile', onRow: ctx.open,
        search: r => [r.name, r.group || '', r.scoreSet || '', ...(r.ladder || [])].join(' '),
        facets: [{ key: 'group', label: 'Profile group', value: r => r.group || NONE, labels: { [NONE]: 'Ungrouped' } }, { key: 'scoreSet', label: 'Score set', value: r => r.scoreSet }, statusFacet],
        columns: [
          { key: 'name', label: 'Name', always: true, value: r => r.name, render: named },
          { key: 'group', label: 'Profile group', value: r => r.group },
          { key: 'ladder', label: 'Qualities', sort: false, cls: 'hide-md', td: 'c-wrap', value: r => (r.ladder || []).join(' '), render: r => firstOf(r.ladder || [], 3) },
          { key: 'scoreSet', label: 'Score set', value: r => r.scoreSet },
          { key: 'formats', label: 'Custom formats', type: 'num', value: r => r.formats },
          { key: 'status', label: 'Status', value: r => r.status, render: status },
        ],
      };
    }
    if (kind === 'size_table') {
      return {
        ...base, noun: 'size table', onRow: ctx.open,
        search: r => [r.name, r.status === 'refused' ? r.path : ''].join(' '),
        columns: [
          { key: 'name', label: 'Name', always: true, value: r => r.name, render: named },
          { key: 'qualities', label: 'Qualities', type: 'num', value: r => r.qualities },
          { key: 'status', label: 'Status', value: r => r.status, render: status },
        ],
      };
    }
    /* A naming file that does not read is one row without a kind of name: it is shown by the file's name. */
    const kindLabel = r => (r.nameKind ? label(NAME_KIND, r.nameKind) : '');
    return {
      ...base, noun: 'template', rowId: r => `${r.key}:${r.nameKind || ''}:${r.scheme}`,
      search: r => [kindLabel(r), r.name, r.scheme, r.template, r.written].join(' '),
      facets: [{ key: 'nameKind', label: 'Name kind', value: kindLabel }, statusFacet],
      columns: [
        { key: 'nameKind', label: 'Name kind', always: true, value: r => kindLabel(r) || r.name, render: r => (r.nameKind ? html`<b>${kindLabel(r)}</b>` : named(r)) },
        { key: 'scheme', label: 'Scheme', value: r => r.scheme, render: r => html`<code>${r.scheme}</code>` },
        { key: 'template', label: 'Template', sort: false, td: 'c-wrap', m: 'sub', value: r => r.template, render: r => html`<span class="mono">${r.template}</span>` },
        { key: 'leftOut', label: 'Left out', sort: false, cls: 'hide-md', td: 'c-wrap', value: r => (r.leftOut || []).join(' '), render: r => html`<span class="mono muted">${(r.leftOut || []).join(' ')}</span>` },
        { key: 'written', label: 'Guide template', sort: false, optional: true, td: 'c-wrap', value: r => r.written, render: r => html`<span class="mono">${r.written}</span>` },
        { key: 'status', label: 'Status', value: r => r.status, render: status },
      ],
    };
  }

  /* ---------------------------------------------------------------- the tab */
  async function draw(view, rules) {
    /* The view is this draw's own. An answer that comes after the person went on finds it off the page. */
    const on = () => view.isConnected && here();
    let st;
    try { st = await load(); } catch (e) {
      if (!on()) return;
      view.innerHTML = String(html`${MQ.failed(e, 'Guides')}`);
      view.onclick = ev => { if (ev.target.closest('[data-retry]')) draw(view, rules); };
      return;
    }
    if (!on()) return;
    view.onclick = null;
    const app = () => one(APPS, MQ.hash.get('app'), 'radarr');
    const kind = () => one(KINDS, MQ.hash.get('kind'), 'custom_format');
    const summary = a => (st.guides.apps || []).find(x => x.app === a) || { scoreSets: [], kinds: [] };
    const sets = a => ((summary(a).scoreSets || []).length ? summary(a).scoreSets : [DEFAULT_SET]);
    const set = () => { const s = MQ.hash.get('set'); return sets(app()).includes(s) ? s : sets(app())[0]; };
    const source = () => (st.guides.sources || [])[0] || {};
    view.innerHTML = String(html`<div class="rl-g"><div class="rl-g-head"><div class="rl-g-pick"><span class="rl-g-apps"></span><span class="rl-g-kinds"></span></div><div class="rl-g-source"></div></div>
      <p data-import-help class="muted"></p><div class="rl-g-table"></div><div class="rl-g-foot"></div></div>`);
    const box = $('.rl-g', view);
    const host = $('.rl-g-table', box);
    let busy = false;

    /* The source: its revision, the commit's date, the last check, why it failed. The button shows the check asked for now. */
    function paintSource() {
      const g = st.guides; const s = source();
      const off = busy ? 'Check running' : !MQ.live ? 'Not available' : !g.download ? 'Needs the guide catalog download' : !g.canCheck ? 'Not available' : '';
      $('.rl-g-source', box).innerHTML = String(html`<span class="rl-g-source-name"><b>${s.label || ''}</b>${s.revision ? html`<code data-tip="Revision">${String(s.revision).slice(0, 7)}</code>` : ''}</span>
        ${s.revisedAt ? html`<span class="muted mq-time" data-tip="Revision date">${fmt.date(s.revisedAt, true)}</span>` : ''}
        ${s.checkedAt ? html`<span class="muted">Checked <span class="mq-time">${fmt.datetime(s.checkedAt)}</span></span>` : ''}
        ${s.lastError ? html`<details class="rl-g-detail rl-g-failed"><summary>${MQ.badge('failed')}</summary><span>${s.lastError}</span></details>` : ''}
        ${s.unread ? html`<span class="muted">Unread keys <code>${s.unread}</code></span>` : ''}
        ${g.download ? '' : html`<span class="muted">Download off</span>`}
        <button type="button" class="mq-btn mq-btn--sm"${raw(off ? ` aria-disabled="true" data-tip="${esc(off)}"` : ' data-check')}>${icon('refresh', 'mq-icon--sm')}Check now</button>`);
      const license = s.license?.name;
      const credit = s.link && String(s.link).toLowerCase().startsWith('https://') ? html`<a href="${s.link}" rel="noopener noreferrer" target="_blank">${s.label}</a>` : html`${s.label}`;
      $('.rl-g-foot', box).innerHTML = String(html`${s.label ? html`<p class="rl-g-credit">${credit}${license ? `, ${license}` : ''}</p>` : ''}`);
    }

    function paintPick() {
      const counts = Object.fromEntries((summary(app()).kinds || []).map(k => [k.kind, k.rows]));
      /* The control a key pressed is drawn anew like the other: the focus goes to the button that took its place. */
      const at = document.activeElement; const slot = at?.closest?.('.rl-g-apps, .rl-g-kinds'); const pressed = at?.dataset?.v;
      /* Another manager has other groups and other score sets: those two choices end with it. */
      $('.rl-g-apps', box).replaceChildren(MQ.seg(APPS.map(([id, name]) => ({ id, label: name })), app(), v => MQ.hash.set({ app: v === 'radarr' ? null : v, set: null, 'cf.f.group': null, 'cf.page': null, 'qp.f.group': null, 'qp.f.scoreSet': null, 'qp.page': null, 'nm.f.nameKind': null }), 'Library kind'));
      $('.rl-g-kinds', box).replaceChildren(MQ.seg(KINDS.map(([id, name]) => ({ id, label: name, count: counts[id] })), kind(), v => MQ.hash.set({ kind: v === 'custom_format' ? null : v }), 'Kind'));
      if (slot && box.contains(slot)) $$('button', slot).find(b => b.dataset.v === pressed)?.focus();
    }

    /* The head read again. A read that fails leaves the head as it is. */
    async function readHead() {
      if (MQ.live) { try { st = { ...st, guides: await MQ.fetchJson('/guides') }; } catch { /* the head stays */ } }
      if (!on()) return;
      paintSource(); paintPick();
    }

    /* One table at a time: the kind's, for the manager chosen. `rev` is the revision its rows are of. */
    let shown = ''; let seq = 0; let rows = []; let rev; let failed = false;
    async function show() {
      const a = app(); const k = kind(); const n = ++seq;
      shown = `${a}:${k}`;
      MQ.drawer.current?.close();
      let page;
      try { page = await rowsOf(st, a, k); } catch (e) {
        if (n !== seq || !on()) return;
        rows = []; failed = true;
        host.innerHTML = String(html`${MQ.failed(e, KINDS.find(x => x[0] === k)[1].toLowerCase())}`);
        return;
      }
      if (n !== seq || !on()) return;
      rows = page.items || []; rev = page.revision ?? null; failed = false;
      /* Rows of another revision than the head names: a check replaced the catalog since the head was read. */
      if (MQ.live && rev !== (source().revision ?? null)) { await readHead(); if (n !== seq || !on()) return; }
      $('[data-import-help]', box).textContent = ['custom_format','quality_profile'].includes(k)
        ? st.guides.canImport && rules.editable ? 'Select one or more rows to add them to your rules or quality profiles.'
          : rules.source?.kind === 'file' ? 'The policy file is active. Import it under Rules to enable editing.' : 'Viewing guide definitions. Adding them requires permission to change quality profiles.'
        : '';
      host.replaceChildren();
      if (!rows.length && !source().revision) { host.innerHTML = String(html`${MQ.empty('Catalog not fetched', '', 'download')}`); return; }
      MQ.table(host, tableOf(k, rows, { canImport: st.guides.canImport && rules.editable, review, sets: sets(a), set, api: `GET /api/v1/guides/items?app=${a}&kind=${k}`, open }));
    }
    /* The head is read again. The table follows when the catalog is at another revision than the rows shown. */
    async function renew() {
      await readHead();
      if (on() && (failed || (MQ.live && (source().revision ?? null) !== rev))) await show();
    }
    function review(selected) {
      MQ.profiles.reviewGuides({ selected, a: app(), k: kind(), revision: rev, scoreSet: set(), rules,
        onSaved: () => { if (on()) show(); } });
    }
    const mark = key => { MQ.table.unmark(); const tr = $$('tbody tr', host).find(x => x.dataset.id === key); if (tr) tr.dataset.open = '1'; };

    /* The item a row opens. The answer is drawn for the row asked last, while its table is the one shown. */
    let asked = 0;
    async function open(row) {
      const a = app(); const k = kind(); const n = ++asked;
      const mine = () => n === asked && on() && app() === a && kind() === k;
      let d;
      try { d = await itemOf(st, a, k, row.key); } catch (e) {
        if (!mine()) return;
        /* No such item: a check may have replaced the catalog under the table. The head and the table are read again. */
        if (e?.status === 404 && MQ.live) {
          await readHead();
          if (mine()) await show();
          if (!mine()) return;
          if (!rows.some(r => r.key === row.key)) { MQ.toast('Catalog updated', 'info'); return; }
        }
        mark(row.key);
        const dr = MQ.drawer({ title: row.name, sub: ONE[k], wide: true, body: MQ.failed(e, `the ${ONE[k].toLowerCase()}`), onClose: () => MQ.table.unmark() });
        /* Retry reads the table again, then the item. */
        dr.el.addEventListener('click', async ev => {
          if (!ev.target.closest('[data-retry]')) return;
          dr.close();
          await renew();
          if (mine()) open(row);
        });
        return;
      }
      if (!mine()) return;
      if (MQ.live && (d.revision ?? null) !== rev) { await renew(); if (!mine()) return; }
      mark(row.key);
      const dr = MQ.drawer({
        title: d.name || row.name, sub: d.title && d.title !== d.name ? d.title : ONE[k],
        wide: true, body: BODY[k](d), onClose: () => MQ.table.unmark(),
        foot: st.guides.canImport && rules.editable && ['custom_format','quality_profile'].includes(k) ? html`<button class="mq-btn mq-btn--primary" data-add-guide>${icon('plus')}Add ${k === 'quality_profile' ? 'profile' : 'format'}</button>` : '',
      });
      $('[data-add-guide]', dr.el)?.addEventListener('click', () => { dr.close(); review([row]); });
    }

    /* A check is one run of the catalog's job, in the background. Its run is read until it ends: every 3 s, every
       15 s after two minutes. Then the head is read again, and the table when the revision moved. `say` tells the
       end of a check the person asked for here. */
    let following = null;
    async function followRun(run, say) {
      if (run == null || following === run) return;
      following = run; busy = true; paintSource();
      let ended = null;
      for (let n = 0, missed = 0; on() && following === run; n += 1) {
        await new Promise(done => setTimeout(done, n < 40 ? 3000 : 15000));
        if (!on() || following !== run) return;
        let c;
        try { c = await MQ.fetchJson(`/guides/check/${run}`, { tries: 1 }); } catch (e) {
          missed += 1;
          if (e?.kind === 'auth' || e?.status === 404 || missed > 20) break;
          continue;
        }
        missed = 0;
        if (!OPEN.includes(c.state)) { ended = c; break; }
      }
      if (!on() || following !== run) return;
      following = null; busy = false;
      await renew();
      if (on() && say && ended) MQ.toast(ended.state === 'done' ? 'Check completed' : 'Check failed', ended.state === 'done' ? 'ok' : 'bad');
    }
    async function check() {
      if (busy) return;
      busy = true; paintSource();
      const r = await MQ.send('POST', '/guides/check');
      if (!on()) return;
      busy = false;
      if (r.ok && r.data?.run != null) { MQ.toast('Check started', 'ok'); followRun(r.data.run, true); return; }
      if (r.status === 409) {
        /* Nothing started: a check is open already, or the catalog is not fetched. The open check is followed. */
        const c = await MQ.api('/guides/check');
        if (!on()) return;
        if (c && OPEN.includes(c.state)) { MQ.toast('Check running', 'ok'); followRun(c.run, true); return; }
        await readHead();
        return;
      }
      paintSource();
      MQ.toast("Couldn't start the check", 'bad');
    }
    box.addEventListener('click', e => { if (e.target.closest('[data-check]')) check(); });
    box.addEventListener('change', e => { if (e.target.matches('[data-score-set]')) MQ.hash.set({ set: e.target.value === sets(app())[0] ? null : e.target.value }); });
    host.addEventListener('click', e => { if (failed && e.target.closest('[data-retry]')) show(); });

    /* The address is the state: a change of the manager or the kind draws its table. The listener ends with the view. */
    const follow = () => {
      if (!view.isConnected) { removeEventListener('mq:hash', follow); return; }
      if (!here()) return;
      if (`${app()}:${kind()}` !== shown) { paintPick(); show(); return; }
      const select = $('[data-score-set]', box);
      if (select && select.value !== set()) select.value = set();
    };
    addEventListener('mq:hash', follow);
    paintSource(); paintPick(); show();
    /* A check that is open now, asked for elsewhere or by the schedule, shows on the button until it ends. */
    if (MQ.live) MQ.api('/guides/check').then(c => { if (c && OPEN.includes(c.state) && on()) followRun(c.run, false); });
  }

  MQ.guides = { draw, READS };
})();
