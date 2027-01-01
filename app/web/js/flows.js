/* The processing controller's flows (.agent/topics/processing-controller.md, sections 5 to 7, 15 and 16): the Flows
   table and a flow's page in four tabs.

   Steps is the editor, drawn from the form the server describes from the model (GET
   /api/v1/processing/flows/schema): the ordered steps on the left, Applies to first and Output last, with the
   steps the compiler adds fixed and dim, each step with where it runs (Singularr, Tdarr or the step runner);
   the selected item's settings on the right as one table, a row per setting and a column for All and for
   each height and kind; a blank cell takes the settings of the columns before it (All, then the height's,
   then the kind's, then the kind's at that height). An override by condition is a column of its own, headed
   by its condition; the first whose condition holds for a file is laid over every other. Save makes a new
   version (PUT); a refusal shows at its field. Runs lists the flow's runs (the runs routes) with the run's
   drawer. Tdarr is the flow in Tdarr: Apply, Show difference, Restore, Show JSON, Open in Tdarr, the
   libraries it replaces, and the comparison with the bridge's flows where the server compared them.
   History lists the versions, each compared with the current one and restored as a new version.

   While the flows folder is the source, the flows are pinned: read-only, with one action, Edit in Singularr
   (the folder's import, the owner's).

   MQ.flows = { list(view, ctx), page(view, key, ctx) }; ctx: { here() (the Flows tab is still shown),
   workspace } */
(() => {
  'use strict';
  const { html, raw, icon, fmt, $, $$ } = MQ;

  /* ------------------------------------------------------------ plain data */
  /** Who saved or applied: a person by address, an API key by its name (`key:<id>:<name>`), a file by its name. */
  const byWho = a => {
    const t = String(a || '');
    const key = /^key:(?:\d+(?:\+full)?:)?(.+)$/.exec(t);
    return key ? `${key[1]} (API key)` : t.replace(/^(user|file):/, '');
  };
  const clone = v => (v === undefined ? undefined : JSON.parse(JSON.stringify(v)));
  const canon = v => (Array.isArray(v) ? v.map(canon) : v && typeof v === 'object' ? Object.fromEntries(Object.keys(v).sort().map(k => [k, canon(v[k])])) : v);
  const same = (a, b) => JSON.stringify(canon(a ?? null)) === JSON.stringify(canon(b ?? null));
  const blank = v => v == null || v === '' || (Array.isArray(v) && !v.length) || (typeof v === 'object' && !Array.isArray(v) && !Object.keys(v).length);
  const at = (obj, path) => path.reduce((o, k) => (o == null ? undefined : o[k]), obj);
  /* A value written along a path, the objects on the way made. */
  const put = (obj, path, v) => { let o = obj; path.slice(0, -1).forEach(k => { if (!o[k] || typeof o[k] !== 'object') o[k] = {}; o = o[k]; }); o[path[path.length - 1]] = v; };
  /* A value taken away, and every object on the way that is left empty with it. */
  const drop = (obj, path) => {
    const chain = [obj]; let o = obj;
    for (const k of path.slice(0, -1)) { o = o?.[k]; if (!o || typeof o !== 'object') return; chain.push(o); }
    delete o[path[path.length - 1]];
    for (let i = chain.length - 1; i > 0; i -= 1) if (blank(chain[i])) delete chain[i - 1][path[i - 1]];
  };

  /* ------------------------------------------------------------ records */
  let formP = null;
  /** The form of every flow, read once. */
  const formRecord = () => (formP ||= (MQ.live ? MQ.api('/processing/flows/schema') : MQ.maybe('processing-flow-schema.json')).then(f => {
    if (!f) formP = null;
    return f;
  }));
  const listRecord = () => (MQ.live ? MQ.api('/processing/flows') : MQ.maybe('processing-flows.json'));
  /* A flow's own records, live; the sample set's one flow stands for every flow in the demo. */
  const flowRecord = (key, part, sample) => (MQ.live ? MQ.api(`/processing/flows/${encodeURIComponent(key)}${part}`) : MQ.maybe(sample));

  /* ------------------------------------------------------------ words */
  const TDARR = { missing: ['Missing', 'mute'], available: ['Available', 'ok'], degraded: ['Degraded', 'warn'], unknown: ['Offline', 'mute'] };
  const tdarrState = s => { const w = TDARR[s] || [fmt.cap(s || ''), 'mute']; return html`<span class="mq-state" data-tone="${w[1]}"><span class="mq-dot"></span>${w[0]}</span>`; };
  const rate = kbps => (kbps >= 1000 ? `${fmt.num(Math.round(kbps / 100) / 10)} Mb/s` : `${fmt.num(kbps)} kb/s`);
  const pct = v => `${fmt.num(Math.round(v * 1000) / 10)}%`;
  const gib = v => (v < 1 ? `${fmt.num(Math.round(v * 10240) / 10)} MiB` : `${fmt.num(Math.round(v * 100) / 100)} GiB`);
  const choiceOf = (f, v) => (f.choices || []).find(c => same(c.value, v));
  function numberWords(f, v) {
    if (typeof v !== 'number') return String(v);
    if (f.unit === 'kbps') return rate(v);
    if (f.unit === 'GiB') return gib(v);
    return f.unit ? `${fmt.num(v)} ${f.unit}` : fmt.num(v);
  }
  const fitsBare = (p, v) => (['number', 'share'].includes(p.type) ? typeof v === 'number' : p.type === 'words' ? Array.isArray(v) : typeof v === 'string');
  /** The form a one_of value takes. */
  function formOf(f, v) {
    const forms = f.forms || [];
    return forms.find(x => x.value !== undefined && same(x.value, v))
      || forms.find(x => x.bare && fitsBare(x.fields[0], v))
      || forms.find(x => !x.bare && x.value === undefined && v && typeof v === 'object' && !Array.isArray(v) && x.fields.some(p => p.key in v));
  }
  const partWords = (p, v) => (p.type === 'choice' || (p.type === 'share' && p.unit) ? words(p, v) : `${p.label.toLowerCase()} ${words(p, v)}`);
  function formWords(form, v) {
    if (form.value !== undefined) return form.label;
    if (form.bare) return words(form.fields[0], v);
    const set = form.fields.filter(p => v?.[p.key] != null);
    if (form.fields.length === 1 && set.length === 1) { const p = set[0]; return p.type === 'share' && p.unit ? words(p, v[p.key]) : `${form.label} ${words(p, v[p.key])}`; }
    if (form.fields.some(p => p.type === 'template')) return set.map(p => `${p.label}: ${words(p, v[p.key])}`).join('\n');
    return set.map((p, i) => `${i ? p.label.toLowerCase() : p.label} ${words(p, v[p.key])}`).join(', ');
  }
  /** A value of a field of the form, in the page's words. */
  function words(f, v) {
    if (v == null) return '';
    switch (f.type) {
      case 'choice': case 'flag': return choiceOf(f, v)?.label ?? String(v);
      case 'choices': return (v || []).map(x => choiceOf(f, x)?.label ?? String(x)).join(', ');
      case 'number': return numberWords(f, v);
      case 'share': return f.unit ? `${pct(v)} ${f.unit}` : pct(v);
      case 'text': case 'template': return String(v);
      case 'words': return (v || []).join(', ');
      case 'one_of': { const form = formOf(f, v); return form ? formWords(form, v) : JSON.stringify(v); }
      case 'parts': return (f.fields || []).filter(p => v[p.key] != null).map(p => partWords(p, v[p.key])).join(', ');
      case 'map': return Object.entries(v || {}).map(([k, x]) => `${k} ${numberWords({ unit: f.unit }, x)}`).join(', ');
      case 'list': return (v || []).map(x => (f.fields || []).map(p => words(p, x?.[p.key])).join(' ')).join(', ');
      case 'condition': return conditionWords(v);
      case 'groups': return (v || []).map(g => (typeof g === 'string' ? g : `${g.group} (${conditionWords(g.when, true).toLowerCase()})`)).join(', ');
      case 'range': return rangeWords(f, v);
      default: return typeof v === 'object' ? JSON.stringify(v) : String(v);
    }
  }
  function rangeWords(f, r) {
    const n = x => numberWords({ unit: f.unit === 'kbps' ? 'kbps' : '' }, x);
    const unit = f.unit && f.unit !== 'kbps' ? ` ${f.unit}` : '';
    if (r?.min != null && r?.max != null) return `${n(r.min)} to ${n(r.max)}${unit}`;
    if (r?.min != null) return `at least ${n(r.min)}${unit}`;
    if (r?.max != null) return `at most ${n(r.max)}${unit}`;
    return 'any';
  }

  /* ------------------------------------------------------------ conditions */
  /* A condition as rows of the form's fields: each with its value, "is" or "is not" (a policy field written
     under file.not), and what the rows cannot say, kept as it is (file.any, a file.not of several fields). */
  let FORM = null;
  const fieldOfKey = key => (FORM?.condition || []).find(f => f.key === key);
  function readCondition(c) {
    const rows = []; let kept = 0;
    const file = c?.file || {};
    for (const f of FORM?.condition || []) {
      const [outer, inner] = f.key.includes('.') ? f.key.split('.') : [null, f.key];
      const v = outer ? file[inner] : c?.[inner];
      if (v != null && !(Array.isArray(v) && !v.length)) rows.push({ field: f, value: v, not: false });
    }
    let negations = true;
    if (file.not) {
      const singles = Array.isArray(file.not.any) && Object.keys(file.not).length === 1 ? file.not.any : [file.not];
      const fits = singles.every(s => s && typeof s === 'object' && Object.keys(s).length === 1 && fieldOfKey(`file.${Object.keys(s)[0]}`)?.negate);
      if (fits) for (const s of singles) { const k = Object.keys(s)[0]; rows.push({ field: fieldOfKey(`file.${k}`), value: s[k], not: true }); }
      else { kept += 1; negations = false; }
    }
    if (Array.isArray(file.any) && file.any.length) kept += 1;
    return { rows, kept, negations };
  }
  /** The condition the rows say, with what they cannot say kept from `was`. */
  function writeCondition(rows, was) {
    const c = clone(was || {});
    const file = c.file || {};
    const read = readCondition(was);
    for (const f of FORM?.condition || []) {
      const [outer, inner] = f.key.includes('.') ? f.key.split('.') : [null, f.key];
      if (outer) delete file[inner]; else delete c[inner];
    }
    if (read.negations) delete file.not;
    const negated = [];
    for (const r of rows) {
      if (blank(r.value) && r.value !== false) continue;
      const [outer, inner] = r.field.key.includes('.') ? r.field.key.split('.') : [null, r.field.key];
      if (r.not && outer) negated.push({ [inner]: r.value });
      else if (outer) file[inner] = r.value;
      else c[inner] = r.value;
    }
    if (negated.length === 1) file.not = negated[0];
    else if (negated.length > 1) file.not = { any: negated };
    if (Object.keys(file).length) c.file = file; else delete c.file;
    return c;
  }
  const rowWords = (r, short) => {
    const v = words(r.field, r.value);
    if (r.field.type === 'flag') return v;
    if (short) return fmt.cap(`${r.not ? 'not ' : ''}${v}`);
    return `${r.field.label} ${r.not ? 'not ' : ''}${v}`;
  };
  /** A condition in words: "Video codec not HEVC"; short: "Not HEVC". An empty one is every file. */
  function conditionWords(c, short) {
    if (blank(c)) return 'Every file';
    const { rows, kept } = readCondition(c);
    const parts = rows.map(r => rowWords(r, short));
    if (kept) parts.push(MQ.plural(kept, 'more condition'));
    return fmt.cap(parts.join(', ')) || 'Every file';
  }

  /* ------------------------------------------------------------ the steps of a draft */
  const stepForm = kind => (FORM?.steps || []).find(s => s.kind === kind);
  /* ------------------------------------------------------------ where a step runs */
  const RUNS = { singularr: 'Singularr', tdarr: 'Tdarr', runner: 'Step runner' };
  const NEEDS_RUNNER = 'Needs the step runner';
  /** A move of the form holds for a value: one of its values, or with none, any value but its exceptions. */
  const holdsFor = (m, v) => v != null && (m.values?.length ? m.values.some(x => same(x, v)) : !(m.except || []).some(x => same(x, v)));
  /** The form lists heights before kinds, in the order Video::resolve applies them. */
  function inheritedColumns(col) {
    const chain = [{ label: 'All', path: [] }];
    if (col.height && col.kind) chain.push(...columnsOf().filter(c => (c.height === col.height && !c.kind) || (c.kind === col.kind && !c.height)));
    return chain;
  }
  /** As in Video::resolutions_by_height, even an empty movie or episode column at a height
      can combine two settings. Each condition overrides the result independently. */
  function videoSettings(step) {
    const places = [];
    for (const col of [{ path: [] }, ...columnsOf()]) {
      const base = col.path.length ? [...inheritedColumns(col), col].map(c => at(step, c.path)) : [step];
      places.push({ layers: base, height: col.height });
      for (const o of step.by_condition || []) places.push({ layers: [...base, o], height: col.height });
    }
    return places;
  }
  /** The last layer to set a field replaces that whole field, including a quality or cap. */
  function runsOf(step) {
    const sf = stepForm(step?.kind); if (!sf) return null;
    const places = sf.groups.some(g => !g.at && g.columns) ? videoSettings(step) : [{ layers: [step] }];
    const valueAt = (p, path) => at(p.layers.findLast(o => o?.[path[0]] != null), path);
    const holdsAt = (x, p) => holdsFor(x, valueAt(p, x.path)) && !(x.not_at_height && p.height === x.not_at_height)
      && (!x.with || x.with.values.some(v => same(v, valueAt(p, [x.with.key]))));
    const m = (sf.moves || []).find(x => places.some(p => holdsAt(x, p)));
    return m ? m.runs : sf.runs;
  }
  /** Where it runs, in words: a step of the step runner on an installation without it needs it. */
  const runsWords = (runs, all) => (runs === 'runner' && all?.controller?.runner === false ? [NEEDS_RUNNER, 'warn'] : [RUNS[runs] || '', 'mute']);
  /** Whether a step, or one of its overrides, confirms a language by speech. */
  const hears = v => !!v && typeof v === 'object' && (v.asr === true || Object.values(v).some(hears));
  /** The steps a run goes through, as the compiler adds them: join after the last step that makes video,
      audio or subtitles, when video and audio are made apart or the step runner makes a part, then Result,
      then Place when the node places the output (Flow::run_steps). Each: {kind, label, own (the flow's step
      index) or added}. Without a toolkit launcher, a flow whose own steps all run on Tdarr or in Singularr is
      Tdarr's own plugins' (the native form, Flow::native): one command makes video and audio, so its join
      runs on Tdarr. */
  function runSteps(flow, all) {
    const own = (flow.steps || []).map((s, i) => ({ kind: s.kind, label: stepForm(s.kind)?.label || fmt.cap(s.kind), index: i, runs: runsOf(s) }));
    const makes = s => stepForm(s.kind)?.makes;
    /* Placement is Singularr's placement worker. */
    const added = k => { const a = (FORM?.added || []).find(x => x.kind === k); return { kind: k, label: a?.label || fmt.cap(k), added: true, runs: a?.runs || 'singularr' }; };
    const video = own.some(s => s.kind === 'video' || s.kind === 'choose_by_probe');
    const audio = own.some(s => s.kind === 'audio');
    const out = [...own];
    const stock = flow.output?.to !== 'check_only' && own.every(s => s.runs !== 'runner');
    const native = stock && !!all?.controller && !all.controller.launcher;
    const join = native ? { ...added('join'), runs: 'tdarr' } : added('join');
    if ((video && audio) || (!stock && own.some(makes))) { let last = -1; out.forEach((s, i) => { if (!s.added && makes(s)) last = i; }); out.splice(last + 1, 0, join); }
    if (flow.output?.to !== 'check_only') out.push(added('result'));
    if (['in_place', 'folder'].includes(flow.output?.to)) out.push(added('place'));
    return out;
  }
  /** The settings of a group of a step: the step itself, or one of its members. */
  const groupObj = (step, g) => (g.at ? step?.[g.at] : step);
  const columnsOf = () => (FORM?.columns || []);
  /** The overrides by condition of a group's settings, a column each (`condition 1`, as a refusal names it),
      headed by its condition. */
  const conditionColumns = obj => (obj?.by_condition || []).map((o, i) => ({ id: `condition ${i + 1}`, label: conditionWords(o?.when, true), path: ['by_condition', i], when: i }));
  /** The most overrides by condition a setting holds (MOST_CONDITIONS). */
  const MOST_CONDITIONS = 8;
  /** The columns a group shows: All, the ones always shown, those that hold a setting or were added, then
      its overrides by condition. */
  function shownColumns(step, g, added) {
    if (!g.columns) return [];
    const obj = groupObj(step, g) || {};
    return [...columnsOf().filter(c => c.always || added.has(`${g.at}|${c.id}`) || (g.fields || []).some(f => at(obj, [...c.path, f.key]) != null)), ...conditionColumns(obj)];
  }
  /** One line about a step for the list: the words of its summary settings. */
  function stepLine(step) {
    const sf = stepForm(step.kind); if (!sf) return '';
    const fields = sf.groups.flatMap(g => g.fields.map(f => ({ f, g })));
    return sf.summary.map(key => { const x = fields.find(y => y.f.key === key); const v = x ? groupObj(step, x.g)?.[key] : undefined; return x && v != null ? words(x.f, v) : x?.f.unset || ''; }).filter(Boolean).join(', ');
  }

  /* ------------------------------------------------------------ changes between two flows */
  /** Every setting that differs between two flows: [{where, setting, column, from, to}]. */
  function changes(a, b) {
    const out = [];
    const note = (where, setting, from, to, column = '') => { if (from !== to) out.push({ where, setting, column, from, to }); };
    note('Flow', 'Name', a?.name || '', b?.name || '');
    /* What it applies to: each field of the condition, the managers and the queue roots. */
    const ra = readCondition(a?.applies || {}); const rb = readCondition(b?.applies || {});
    for (const f of FORM.condition) {
      for (const not of [false, true]) {
        const x = ra.rows.find(r => r.field.key === f.key && r.not === not); const y = rb.rows.find(r => r.field.key === f.key && r.not === not);
        if (x || y) note('Applies to', `${f.label}${not ? ', not' : ''}`, x ? words(f, x.value) : '', y ? words(f, y.value) : '');
      }
    }
    if (ra.kept || rb.kept) note('Applies to', 'More conditions', same(a?.applies?.file?.any, b?.applies?.file?.any) && (ra.negations === rb.negations) ? '' : 'Changed', '');
    for (const f of FORM.applies) note('Applies to', f.label, words(f, a?.[f.key]) || f.unset || '', words(f, b?.[f.key]) || f.unset || '');
    /* The steps: their order, then each step against the one of its kind at the same count. */
    const chain = flow => (flow?.steps || []).map(s => stepForm(s.kind)?.label || s.kind).join(', ');
    note('Steps', 'Order', chain(a), chain(b));
    const nth = (flow, s, i) => (flow?.steps || []).slice(0, i).filter(x => x.kind === s.kind).length;
    const pairs = new Map();
    (a?.steps || []).forEach((s, i) => pairs.set(`${s.kind}#${nth(a, s, i)}`, { a: s, n: i + 1 }));
    (b?.steps || []).forEach((s, i) => { const k = `${s.kind}#${nth(b, s, i)}`; pairs.set(k, { ...(pairs.get(k) || {}), b: s, n: i + 1 }); });
    for (const { a: sa, b: sb, n } of pairs.values()) {
      const sf = stepForm((sa || sb).kind); if (!sf) continue;
      const where = `${n} ${sf.label}`;
      if (!sa || !sb) { note(where, 'Step', sa ? 'Present' : '', sb ? 'Present' : ''); continue; }
      for (const g of sf.groups) {
        const oa = groupObj(sa, g) || {}; const ob = groupObj(sb, g) || {};
        const named = f => (g.label ? `${g.label}, ${f.label.toLowerCase()}` : f.label);
        for (const f of g.fields) {
          note(where, named(f), words(f, oa[f.key]), words(f, ob[f.key]));
          if (g.columns) for (const c of columnsOf()) note(where, named(f), words(f, at(oa, [...c.path, f.key])), words(f, at(ob, [...c.path, f.key])), c.label);
        }
        /* Each override by condition: its condition, then its settings. */
        if (g.columns) {
          const n = Math.max((oa.by_condition || []).length, (ob.by_condition || []).length);
          for (let k = 0; k < n; k += 1) {
            const ca = oa.by_condition?.[k]; const cb = ob.by_condition?.[k]; const column = `Condition ${k + 1}`;
            note(where, g.label ? `${g.label}, condition` : 'Condition', ca ? conditionWords(ca.when, true) : '', cb ? conditionWords(cb.when, true) : '', column);
            for (const f of g.fields) note(where, named(f), words(f, ca?.[f.key]), words(f, cb?.[f.key]), column);
          }
        }
      }
    }
    for (const f of FORM.output) note('Output', f.label, words(f, a?.output?.[f.key]), words(f, b?.output?.[f.key]));
    for (const [key, label] of [['schedule', 'Schedule'], ['replaces', 'Replaces'], ['why', 'Reasons']]) note('Flow', label, same(a?.[key], b?.[key]) ? '' : 'Changed', '');
    return out.filter(c => !(c.setting === 'Order' && c.where === 'Steps' && c.from === c.to));
  }

  /* ------------------------------------------------------------ shared pieces */
  const off = tip => raw(` aria-disabled="true" data-tip="${MQ.esc(tip)}"`);
  const isOwner = ws => (ws?.user?.role || '') === 'owner';
  /* A failure in a few words, the server's sentence in its tooltip (copy rule 5). */
  const failed = (r, what) => MQ.toast(r?.data?.detail ? html`<span data-tip="${r.data.detail}">${what}</span>` : what, 'bad');
  const plain = text => String(text || '').replace(/`/g, '');
  /* A flow file to download: the server's export, or the demo's sample file. */
  const exportHref = key => (MQ.live ? `/api/v1/processing/flows/${encodeURIComponent(key)}/export` : `${MQ.root}data/processing-flow-export.toml`);
  const slug = name => String(name || '').toLowerCase().normalize('NFKD').replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 48).replace(/-+$/g, '');
  /* The language codes a field with `from: languages` takes: the form's list. */
  let codes = null;
  const languageCodes = () => (codes?.size ? codes : (codes = new Set((FORM?.languages || []).map(c => c.value))));
  /* The installation's choices of a field that names them (`from`): libraries, managers, queue roots. */
  const fromChoices = (f, all) => {
    if (f.from === 'libraries') return (MQ.workspace?.libraries || []).filter(l => ['movie', 'show'].includes(l.kind)).map(l => [l.id, l.name]);
    if (f.from === 'managers') return [...(MQ.workspace?.integrations || []).filter(i => ['radarr', 'sonarr'].includes(i.type)).map(i => [i.id, i.name]), ['singularr', 'Singularr']];
    if (f.from === 'roots') return (all?.controller?.roots || []).map(r => [r.id, r.id]);
    return null;
  };

  /* ================================================================== the Flows table */
  async function list(view, ctx) {
    view.innerHTML = String(MQ.empty('Loading', '', 'refresh'));
    const [all, form] = await Promise.all([listRecord(), formRecord()]);
    if (!ctx.here()) return;
    if (!all) {
      view.innerHTML = String(MQ.empty(MQ.live ? "Couldn't load flows" : 'Not available', '', 'alert', MQ.live ? html`<button type="button" class="mq-btn mq-btn--primary" data-again>${icon('refresh', 'mq-icon--sm')}Retry</button>` : ''));
      view.onclick = e => { if (e.target.closest('[data-again]')) list(view, ctx); };
      return;
    }
    FORM = form || FORM;
    const src = all.source || {};
    const pinned = src.kind === 'file';
    const owner = isOwner(ctx.workspace);
    const rows = all.flows || [];
    /* New flow saves at once: live, with the saved flows the source, for the owner. */
    const canNew = MQ.live && !pinned && owner && !!FORM;
    const newTip = !MQ.live ? 'Not available' : pinned ? 'Pinned by the flows folder' : !owner ? 'Owner only' : 'Not available';
    const head = html`<div class="fl-listhead"><h2>Flows<span class="mq-count">${fmt.num(rows.length)}</span></h2>
      <span class="mq-spacer"></span>
      <button type="button" class="mq-btn mq-btn--primary" data-new${canNew ? '' : off(newTip)}>${icon('plus', 'mq-icon--sm')}New flow</button>
      <button type="button" class="mq-btn" data-more aria-haspopup="menu">More${icon('down', 'mq-icon--sm')}</button></div>`;
    const problems = (src.problems || []).length
      ? MQ.callout('Files not in force', html`${src.problems.map(p => html`<span class="pr-problem"${raw(p.detail ? ` data-tip="${MQ.esc(p.detail)}"` : '')}>${p.file}: ${p.what}</span>`)}`, 'warn') : '';
    view.innerHTML = String(html`${head}
      ${pinned ? html`<p class="fl-pinned">Pinned by the flows folder <code>${src.folder || ''}</code></p>` : ''}
      ${problems}<div id="fl-table"></div>`);
    const chain = f => (f.steps || []).join(' › ');
    MQ.table($('#fl-table', view), {
      id: 'fl', rows, toolbar: false, pageSize: 0, rowId: f => f.key, empty: { title: 'No flows' }, sort: { key: 'name', dir: 'asc' },
      columns: [
        { key: 'name', label: 'Flow', always: true, m: 'main', render: f => html`<b class="fl-name">${f.name}</b>${kept.has(f.key) ? html`<small class="fl-unsaved">Unsaved changes</small>` : ''}` },
        { key: 'applies', label: 'Applies to', m: 'sub', value: f => (FORM && f.condition ? conditionWords(f.condition, true) : f.applies), cls: 'c-dim' },
        { key: 'steps', label: 'Steps', value: chain, cls: 'hide-md fl-chain', render: f => html`<span class="fl-chain">${chain(f)}</span>` },
        { key: 'tdarr', label: 'Tdarr', m: 'side', value: f => (TDARR[f.tdarr] || [f.tdarr])[0], render: f => tdarrState(f.tdarr) },
        { key: 'runs', label: 'Runs 30 d', type: 'num', value: f => f.runs?.runs || 0 },
        { key: 'saved', label: 'Saved', type: 'size', cls: 'hide-sm', value: f => (f.runs?.savedBytes > 0 ? f.runs.savedBytes : null) },
      ],
      onRow: f => MQ.hash.set({ flow: f.key, part: null, item: null }),
    });
    view.onclick = e => {
      const b = e.target.closest('button'); if (!b || b.getAttribute('aria-disabled') === 'true') return;
      if (b.hasAttribute('data-new')) newFlow(rows, all.controller, () => list(view, ctx));
      else if (b.hasAttribute('data-more')) {
        MQ.menu(b, [
          pinned
            ? { label: 'Edit in Singularr', icon: 'edit', disabled: !MQ.live || !owner, tip: !MQ.live ? 'Not available' : 'Owner only', onClick: () => editInSingularr(src, () => list(view, ctx)) }
            : { label: 'Import', icon: 'upload', disabled: !MQ.live || !owner, tip: !MQ.live ? 'Not available' : 'Owner only', onClick: () => importFile(ctx) },
          { label: 'Export', icon: 'download', disabled: !rows.length, onClick: () => exportAll(rows) },
          ...(all.controller?.stepRunner ? [{ label: 'Step runner', icon: 'settings', onClick: () => stepRunner(all.controller) }] : []),
        ], { align: 'end' });
      }
    };
  }

  /* The flows folder's Import: each of its files becomes its flow's next version, and the saved flows the
     source. The owner's. */
  function editInSingularr(src, done) {
    MQ.ask('Edit the flows in Singularr?', `Imports ${src.folder || 'the flows folder'} as the next version of each flow.`, 'Edit in Singularr').then(async yes => {
      if (!yes) return;
      const r = await MQ.send('POST', '/processing/flows/import', {});
      if (r.ok) { MQ.toast(`${MQ.plural((r.data?.saved || []).length, 'flow')} imported`, 'ok'); done(); } else failed(r, "Couldn't import");
    });
  }

  /* A flow file, pasted or read from this machine, saved as its flow's next version (or a new flow). */
  function importFile(ctx) {
    const dlg = MQ.dialog({ title: 'Import flow', wide: true, body: html`<div class="fl-form"><div class="mq-field"><label for="fl-toml">Flow file</label><textarea class="mq-textarea mono fl-toml" id="fl-toml" rows="14" spellcheck="false"></textarea></div><input type="file" accept=".toml,text/plain" data-pick aria-label="Open file"><p class="fl-err" role="alert"></p></div>`,
      foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-save>Import</button>` });
    $('[data-pick]', dlg.el).addEventListener('change', async e => { const f = e.target.files?.[0]; if (f) $('#fl-toml', dlg.el).value = await f.text(); });
    $('[data-save]', dlg.el).addEventListener('click', async () => {
      const r = await MQ.send('POST', '/processing/flows/import', { file: $('#fl-toml', dlg.el).value });
      if (!r.ok) { $('.fl-err', dlg.el).textContent = plain(r.data?.detail) || "Couldn't import"; return; }
      dlg.close(); MQ.toast('Imported', 'ok');
      const k = r.data?.saved?.[0]?.key; MQ.hash.set({ flow: k || null, part: null, item: null });
    });
  }

  /* The step runner: the plugin a person puts into Tdarr once. Its state there, the file, its place. */
  const runnerWords = r => (r.fits ? [`Installed, ${r.installed}`, 'ok'] : r.installed ? [`Update from ${r.installed}`, 'warn'] : ['Not installed', 'mute']);
  function stepRunner(controller) {
    const r = controller.stepRunner; const [words, tone] = runnerWords(r);
    MQ.dialog({ title: 'Step runner', body: html`<div class="fl-runner">
        <p>Tdarr runs these steps with it: ${(FORM?.steps || []).filter(s => s.kind !== 'quality_search' && (s.runs === 'runner' || (s.moves || []).some(m => m.runs === 'runner'))).map(s => s.label).join(', ') || 'Video, Audio, Subtitles'}</p>
        <p class="fl-runner-state" data-tone="${tone}">${words}</p>
        ${controller.launcher ? html`<p class="fl-hint">The flows folder names a launcher, which runs them now</p>` : ''}
        ${r.fits ? '' : html`<ol><li>Download the plugin, ${r.version}</li>
          <li>Save it in the Plugins folder of Tdarr as<code class="mono">${r.path}</code></li>
          <li>Apply the flow</li></ol>`}</div>`,
      foot: html`<button type="button" class="mq-btn" data-copy="${r.path}" data-copied="Path">${icon('copy', 'mq-icon--sm')}Copy path</button><span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Close</button>
        <a class="mq-btn mq-btn--primary" ${MQ.live ? raw('href="/api/v1/processing/step-runner" download="index.js"') : off('Not available')}>${icon('download', 'mq-icon--sm')}Download</a>` });
  }

  /* Every flow's file, one link each. */
  function exportAll(rows) {
    MQ.dialog({ title: 'Export flows', body: html`<ul class="fl-export">${rows.map(f => html`<li><span>${f.name}</span><a class="mq-btn mq-btn--sm" href="${exportHref(f.key)}" download="${f.key}.toml">${icon('download', 'mq-icon--sm')}${f.key}.toml</a></li>`)}</ul>`,
      foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Close</button>` });
  }

  /* Template keys have a colon in the menu so a saved flow of the same name stays distinct.
     An older server only offers the original health check. */
  function starters() {
    const choices = FORM.templates ?? [{ key: 'health-quick', name: 'Health check', steps: [{ kind: 'verify', health: 'quick' }], output: { to: 'check_only' } }];
    return new Map(choices.map(flow => [flow.key === 'health-quick' ? ':health' : ':' + flow.key, flow]));
  }

  const variantKey = key => /-v[0-9a-f]{8}$/.test(key);
  /* New flow: a name, its key, and what it starts from: a video step, or a copy of a flow. */
  function newFlow(rows, controller, reload) {
    const keys = new Set(rows.map(f => f.key));
    let saving = false;
    let unconfirmed = false;
    const dlg = MQ.dialog({ title: 'New flow',
      canClose: () => !saving,
      onClose: () => { if (unconfirmed) reload(); },
      body: html`<div class="fl-form">
        <div class="mq-field"><label for="nf-name">Name</label><input class="mq-input" id="nf-name" maxlength="120" autofocus></div>
        <div class="mq-field"><label for="nf-key">Key</label><input class="mq-input mono" id="nf-key" maxlength="48" spellcheck="false"><small>Lowercase letters, digits and hyphens</small></div>
        <div class="mq-field"><label for="nf-from">Start from</label><select class="mq-select" id="nf-from">
          <option value="">A video step</option>
          ${rows.length ? html`<optgroup label="Saved flows">${rows.map(f => html`<option value="${f.key}">Copy of ${f.name}</option>`)}</optgroup>` : ''}
        </select></div>
        <p class="fl-err" role="alert"></p></div>`,
      foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-make>Add flow</button>` });
    const name = $('#nf-name', dlg.el); const key = $('#nf-key', dlg.el); let typed = false;
    const starter = $('#nf-from', dlg.el);
    const templates = starters();
    starter.prepend(MQ.el(html`<optgroup label="Stock Tdarr">${[...templates].map(([id, f]) => html`<option value="${id}">${f.name}</option>`)}</optgroup>`));
    starter.value = !controller?.launcher && templates.has(':health') ? ':health' : '';
    const hint = document.createElement('small');
    starter.after(hint);
    const explain = () => {
      const choice = templates.get(starter.value);
      hint.textContent = ({
        'health-quick': 'Quick check. Leaves the original file unchanged.',
        'convert-hevc': 'HEVC, quality 25. Skips HEVC files. Replaces the file in place.',
        'convert-av1': '10-bit AV1, quality 25. Skips AV1 files. Converts in place.',
        'downscale-1080p': '2160p to 1080p HEVC. Replaces the file in place.',
        'remove-image-subtitles': 'Keeps text subtitles. Replaces the file in place.',
      })[choice?.key] || '';
    };
    starter.addEventListener('change', explain);
    explain();
    name.addEventListener('input', () => { if (!typed) key.value = slug(name.value); });
    key.addEventListener('input', () => { typed = true; });
    const make = $('[data-make]', dlg.el);
    function pending(label, writing = false) {
      saving = writing;
      for (const field of [name, key, starter, make]) field.disabled = !!label;
      for (const close of $$('[data-close]', dlg.el)) close.disabled = writing;
      make.textContent = label || 'Add flow';
      if (label) {
        dlg.el.setAttribute('aria-busy', 'true');
        dlg.el.focus({ preventScroll: true });
      } else {
        dlg.el.removeAttribute('aria-busy');
        make.focus();
      }
    }
    make.addEventListener('click', async () => {
      if (make.disabled) return;
      const err = $('.fl-err', dlg.el); const n = name.value.trim(); const k = key.value.trim();
      const why = !n ? 'Name required' : !/^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/.test(k) ? 'Key: lowercase letters, digits and hyphens' : variantKey(k) ? 'Choose a different key. This ending is reserved for worker variants.' : [...keys].some(old => variantKey(old) && old.slice(0, -10) === k) ? 'Choose a different key. An older flow uses this name with a variant ending.' : keys.has(k) || ['import', 'schema'].includes(k) ? 'Key already in use' : '';
      if (why) { err.textContent = why; return; }
      err.textContent = '';
      const from = starter.value;
      let body;
      if (templates.has(from)) {
        body = clone(templates.get(from));
      } else if (from) {
        pending('Loading');
        const f = await flowRecord(from, '', 'processing-flow.json');
        if (!dlg.el.isConnected) return;
        if (!f?.flow) { pending(); err.textContent = "Couldn't load flow"; return; }
        body = clone(f.flow); delete body.replaces; delete body.why;
      } else {
        body = { steps: [clone(stepForm('video')?.start || { kind: 'video', codec: 'hevc' })], output: { to: 'manager' } };
      }
      body.key = k; body.name = n;
      pending('Saving', true);
      const r = await MQ.send('PUT', `/processing/flows/${encodeURIComponent(k)}`, body, AbortSignal.timeout(30000));
      pending();
      // A lost reply may have followed a successful save. Check the list before offering another.
      if (!r.status || r.status === 408 || r.status >= 500) {
        unconfirmed = true;
        err.textContent = "Couldn't confirm save";
        make.remove();
        for (const field of [name, key, starter]) field.disabled = true;
        const back = $('.mq-dialog-foot [data-close]', dlg.el);
        back.textContent = 'View flows';
        back.focus();
        return;
      }
      if (!r.ok) { err.textContent = plain(r.data?.detail) || "Couldn't add flow"; return; }
      dlg.close(); MQ.toast('Flow added', 'ok');
      MQ.hash.set({ flow: k, part: null, item: null });
    });
  }

  /* ================================================================== a flow's page */
  let shownPage = 0;
  /* A flow's changes that are not saved stay while the page shows another tab or the table, until they are
     saved or discarded: key -> {version, draft}. They start again from the saved flow once it has a newer
     version. */
  const kept = new Map();
  async function page(view, key, ctx) {
    const mine = ++shownPage;
    const here = () => mine === shownPage && ctx.here() && MQ.hash.get('flow') === key;
    view.innerHTML = String(MQ.empty('Loading', '', 'refresh'));
    const [f, form, all] = await Promise.all([flowRecord(key, '', 'processing-flow.json'), formRecord(), listRecord()]);
    if (!here()) return;
    if (!f || !form) {
      view.innerHTML = String(MQ.empty(MQ.live ? "Couldn't load flow" : 'Not available', '', 'alert', MQ.live ? html`<button type="button" class="mq-btn mq-btn--primary" data-again>${icon('refresh', 'mq-icon--sm')}Retry</button>` : ''));
      view.onclick = e => { if (e.target.closest('[data-again]')) page(view, key, ctx); };
      return;
    }
    FORM = form;
    const src = all?.source || {};
    const pinned = src.kind === 'file';
    const owner = isOwner(ctx.workspace);
    /* Editable: the saved flows are the source and the caller is the owner; the demo edits a draft in this
       browser, which it cannot save. */
    const editable = !pinned && (MQ.live ? f.editable === true : owner);
    const st = {
      f, saved: clone(f.flow), draft: clone(f.flow), editable, pinned, src, owner, ctx, view, here, key,
      item: MQ.hash.get('item') || 'applies', added: new Set(), problem: null, all,
    };
    const was = kept.get(key);
    if (was && editable && was.version === f.version) st.draft = clone(was.draft); else kept.delete(key);
    if (!['applies', 'output'].includes(st.item) && !(Number(st.item) >= 1 && Number(st.item) <= st.draft.steps.length)) st.item = 'applies';
    view.innerHTML = String(html`<div class="fl-page"><div id="fl-head"></div><div id="fl-tabs"></div><div id="fl-part"></div></div>`);
    paintHead(st);
    const part = $('#fl-part', view);
    MQ.tabs.mount($('#fl-tabs', view), [
      { id: 'steps', label: 'Steps' }, { id: 'runs', label: 'Runs' },
      { id: 'tdarr', label: 'Tdarr' }, { id: 'history', label: 'History' },
    ], tab => {
      if (mine !== shownPage) return;
      st.tab = tab;
      part.onclick = null;
      if (tab === 'steps') steps(part, st);
      else if (tab === 'runs') runsPart(part, st);
      else if (tab === 'tdarr') tdarrPart(part, st);
      else historyPart(part, st);
      paintHead(st);
    }, { param: 'part' });
    /* Leaving the page with changes that are not saved asks first (the browser's own question). */
    if (!page.bound) {
      page.bound = true;
      addEventListener('beforeunload', e => { if (kept.size) { e.preventDefault(); e.returnValue = ''; } });
    }
  }

  /* The head: back to the table, the name and key, the version and the draft's changes, Save and More (or
     the pinned flows' one action). */
  function paintHead(st) {
    /* Changes not saved are kept for the next visit, and let go once there are none. */
    if (st.editable && !same(st.draft, st.saved)) kept.set(st.key, { version: st.f.version, draft: st.draft }); else kept.delete(st.key);
    const host = st.here() ? $('#fl-head', st.view) : null; if (!host) return;
    const n = st.editable ? changes(st.saved, st.draft).length : 0;
    const primarySave = n > 0;
    const save = st.pinned
      ? html`<button type="button" class="mq-btn mq-btn--primary" data-edit-here${MQ.live && st.owner ? '' : off(MQ.live ? 'Owner only' : 'Not available')}>Edit in Singularr</button>`
      : st.editable
        ? html`<button type="button" class="mq-btn${primarySave ? ' mq-btn--primary' : ''}" data-save${!primarySave ? off('No changes') : MQ.live ? '' : off('Not available')}>${icon('check', 'mq-icon--sm')}Save</button>`
        : '';
    host.innerHTML = String(html`<a class="mq-link fl-back" href="${MQ.to('processing', null, { tab: 'flows' })}">${icon('left', 'mq-icon--sm')}Flows</a>
      <div class="fl-head"><h2>${st.draft.name}<small class="mono">${st.f.key}</small></h2>
        <span class="fl-version">${MQ.join([st.f.version != null ? `Version ${st.f.version}` : '', n ? MQ.plural(n, 'change') : ''], ' · ')}</span>
        <span class="mq-spacer"></span>${save}
        <button type="button" class="mq-btn" data-fmore aria-haspopup="menu">More${icon('down', 'mq-icon--sm')}</button></div>
      ${variantKey(st.f.key) ? html`<p class="fl-pinned" role="alert">This key is reserved for worker variants. ${st.pinned ? 'Copy the file under a new name and use that name as the key.' : 'Use New flow and select this flow under Start from. Choose a new key instead of dropping the variant ending.'} Check the new flow before retiring the old one.</p>` : ''}
      ${st.pinned ? html`<p class="fl-pinned">Pinned by the flows folder <code>${st.src.folder || ''}</code></p>` : !st.editable && MQ.live ? html`<p class="fl-pinned">Read-only</p>` : ''}`);
    host.onclick = async e => {
      /* Back to the table with changes not saved asks first. */
      const back = e.target.closest('.fl-back');
      if (back && st.editable && !same(st.draft, st.saved)) {
        e.preventDefault();
        MQ.ask('Leave without saving?', MQ.plural(changes(st.saved, st.draft).length, 'unsaved change'), 'Discard changes', { danger: true }).then(yes => { if (yes) { st.draft = clone(st.saved); kept.delete(st.key); MQ.hash.set({ flow: null, part: null, item: null }); } });
        return;
      }
      const b = e.target.closest('button'); if (!b || b.getAttribute('aria-disabled') === 'true') return;
      if (b.hasAttribute('data-save')) save_(st);
      else if (b.hasAttribute('data-edit-here')) editInSingularr(st.src, () => page(st.view, st.key, st.ctx));
      else if (b.hasAttribute('data-fmore')) {
        const dirty = st.editable && !same(st.draft, st.saved);
        const exportItem = { label: 'Export', icon: 'download', href: exportHref(st.key) };
        MQ.menu(b, !st.editable ? [exportItem] : [
          { label: 'Discard changes', icon: 'x', disabled: !dirty, tip: 'No changes', onClick: () => { st.draft = clone(st.saved); st.problem = null; paintHead(st); if (st.tab === 'steps') steps($('#fl-part', st.view), st); } },
          { label: 'Rename', icon: 'edit', onClick: () => rename(st) },
          exportItem,
          '-',
          { label: 'Delete flow', icon: 'trash', tone: 'bad', disabled: !(MQ.live && st.owner), tip: !MQ.live ? 'Not available' : 'Owner only', onClick: () => remove(st) },
        ], { align: 'end' });
      }
    };
  }

  function rename(st) {
    const dlg = MQ.dialog({ title: 'Rename flow', body: html`<div class="fl-form"><div class="mq-field"><label for="fl-name">Name</label><input class="mq-input" id="fl-name" maxlength="120" value="${st.draft.name}" autofocus></div><p class="fl-err" role="alert"></p></div>`,
      foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-ok>Rename</button>` });
    $('[data-ok]', dlg.el).addEventListener('click', () => {
      const v = $('#fl-name', dlg.el).value.trim();
      if (!v) { $('.fl-err', dlg.el).textContent = 'Name required'; return; }
      st.draft.name = v; dlg.close(); paintHead(st);
    });
  }

  function remove(st) {
    MQ.ask('Delete this flow?', 'Its libraries in Tdarr stop at once and leave once no run is open.', 'Delete flow', { danger: true }).then(async yes => {
      if (!yes) return;
      const r = await MQ.send('DELETE', `/processing/flows/${encodeURIComponent(st.key)}`);
      if (r.ok) { MQ.toast('Deleted', 'ok'); MQ.hash.set({ flow: null, part: null, item: null }); } else failed(r, "Couldn't delete flow");
    });
  }

  /* Save: the draft as the flow's next version. A refusal shows at its field. */
  async function save_(st) {
    if (!MQ.live) return;
    const r = await MQ.send('PUT', `/processing/flows/${encodeURIComponent(st.key)}`, st.draft);
    if (!r.ok) {
      const spot = r.data?.spot || {};
      st.problem = { spot, text: plain(r.data?.detail) || "Couldn't save flow" };
      if (spot.step) st.item = String(spot.step);
      else if (/^(applies|managers|roots)$/.test(spot.field || '')) st.item = 'applies';
      else if (/^output/.test(spot.field || '')) st.item = 'output';
      if (st.here()) { MQ.hash.set({ part: null, item: st.item }); if (st.tab === 'steps') steps($('#fl-part', st.view), st); }
      MQ.toast("Couldn't save flow", 'bad');
      return;
    }
    const was = st.saved;
    st.f = r.data; st.saved = clone(r.data.flow); st.draft = clone(r.data.flow); st.problem = null;
    const order = flow => (flow.steps || []).map(s => flow.output?.to === 'check_only' ? s.kind + ':' + (s.health || '') : s.kind).join(',') + (['in_place', 'folder'].includes(flow.output?.to) ? ',place' : '');
    MQ.toast(order(was) === order(st.saved) ? `Saved as version ${r.data.version}` : `Saved as version ${r.data.version}, Apply needed`, 'ok');
    paintHead(st);
    if (st.here() && st.tab === 'steps') steps($('#fl-part', st.view), st);
  }

  /* ------------------------------------------------------------ Steps: the editor */
  function steps(host, st) {
    const flow = st.draft;
    const run = runSteps(flow, st.all);
    const item = st.item;
    const problemAt = st.problem?.spot || {};
    const bad = id => (st.problem && ((problemAt.step && String(problemAt.step) === id) || (!problemAt.step && id === 'applies' && /^(applies|managers|roots)$/.test(problemAt.field || '')) || (!problemAt.step && id === 'output' && /^output/.test(problemAt.field || ''))));
    const stock = flow.output?.to === 'check_only';
    const kinds = FORM.steps.filter(sf => !sf.most || flow.steps.filter(s => s.kind === sf.kind).length < sf.most);
    /* Where a step runs, under its name. */
    const where = runs => { if (!runs) return ''; const [w, tone] = runsWords(runs, st.all); return html`<small class="fl-runs" data-tone="${tone}">${w}</small>`; };
    const row = (id, num, label, line, o = {}) => html`<li class="fl-item${id === item ? ' is-on' : ''}${o.fixed ? ' is-fixed' : ''}${bad(id) ? ' is-bad' : ''}">${o.fixed
      ? html`<span class="fl-num"></span><span class="fl-label">${label}${where(o.runs)}</span><span class="fl-line"></span>`
      : html`<button type="button" class="fl-pick" data-item="${id}"${raw(id === item ? ' aria-current="true"' : '')}><span class="fl-num">${num}</span><span class="fl-label">${label}${where(o.runs)}</span><span class="fl-line">${line}</span></button>
        ${id === item && o.tools && st.editable ? html`<span class="fl-tools">${o.tools}</span>` : ''}`}</li>`;
    const items = [row('applies', '', 'Applies to', conditionWords(flow.applies, true))];
    for (const s of run) {
      if (s.added) { items.push(row(`+${s.kind}`, '', s.label, '', { fixed: true, runs: s.runs })); continue; }
      const id = String(s.index + 1);
      const tools = html`<button type="button" class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-move="-1" aria-label="Move up" data-tip="Move up"${raw(s.index === 0 ? ' aria-disabled="true"' : '')}>${icon('up', 'mq-icon--sm')}</button><button type="button" class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-move="1" aria-label="Move down" data-tip="Move down"${raw(s.index === flow.steps.length - 1 ? ' aria-disabled="true"' : '')}>${icon('down', 'mq-icon--sm')}</button><button type="button" class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-remove aria-label="Remove step" data-tip="Remove step"${raw(flow.steps.length === 1 ? ' aria-disabled="true"' : '')}>${icon('x', 'mq-icon--sm')}</button>`;
      items.push(row(id, id, s.label, stepLine(flow.steps[s.index]), { tools, runs: s.runs }));
    }
    const out = flow.output || {};
    const groups = (FORM.output.find(f => f.key === 'group'));
    /* A refusal that lies at no item (the order of the steps, the flow's own fields) shows above them. */
    const unplaced = st.problem && !problemAt.step && !/^(applies|managers|roots|output)/.test(problemAt.field || '');
    host.innerHTML = String(html`${unplaced ? html`<div class="fl-unplaced">${MQ.callout("Couldn't save flow", st.problem.text, 'bad')}</div>` : ''}<div class="fl-editor">
      <aside class="mq-panel fl-list"><ol>${items}
        ${st.editable && !stock ? html`<li class="fl-add"><button type="button" class="mq-btn mq-btn--ghost mq-btn--sm" data-add${kinds.length ? '' : off('Not available')}>${icon('plus', 'mq-icon--sm')}Add step</button></li>` : ''}
        ${row('output', '', 'Output', groups ? words(groups, out.group) || words(FORM.output.find(f => f.key === 'to'), out.to) : '')}</ol></aside>
      <section class="fl-settings" id="fl-settings"></section></div>`);
    settings($('#fl-settings', host), st);
    host.onclick = e => {
      const pick = e.target.closest('[data-item]');
      if (pick) { st.item = pick.dataset.item; MQ.hash.set({ item: st.item === 'applies' ? null : st.item }); steps(host, st); return; }
      const b = e.target.closest('button'); if (!b || b.getAttribute('aria-disabled') === 'true') return;
      const i = Number(st.item) - 1;
      if (b.dataset.move) {
        const j = i + Number(b.dataset.move); if (j < 0 || j >= flow.steps.length) return;
        const [s] = flow.steps.splice(i, 1); flow.steps.splice(j, 0, s);
        st.item = String(j + 1); MQ.hash.set({ item: st.item }); touched(st);
      } else if (b.hasAttribute('data-remove')) {
        MQ.ask('Remove this step?', `${stepForm(flow.steps[i].kind)?.label || ''}, step ${i + 1}`, 'Remove step', { danger: true }).then(yes => {
          if (!yes) return;
          flow.steps.splice(i, 1); st.item = flow.steps.length ? String(Math.min(i + 1, flow.steps.length)) : 'applies';
          MQ.hash.set({ item: st.item }); touched(st);
        });
      } else if (b.hasAttribute('data-add')) {
        MQ.menu(b, kinds.map(sf => ({ label: sf.label, onClick: () => {
          /* A new step goes before Verify, which checks what is made before it; a check goes first. */
          const v = flow.steps.findIndex(s => s.kind === 'verify');
          const where = sf.kind === 'check' ? flow.steps.filter(s => s.kind === 'check').length : sf.kind === 'verify' || v < 0 ? flow.steps.length : v;
          flow.steps.splice(where, 0, clone(sf.start));
          st.item = String(where + 1); MQ.hash.set({ item: st.item }); touched(st);
        } })));
      }
    };
  }
  /* The draft changed: the head counts it again and the editor shows it. */
  function touched(st) {
    if (st.problem) st.problem = null;
    paintHead(st);
    steps($('#fl-part', st.view), st);
  }

  /* The selected item's settings: Applies to, a step, or the output. */
  function settings(host, st) {
    const flow = st.draft;
    const problem = st.problem;
    const callout = problem ? MQ.callout("Couldn't save flow", problem.text, 'bad') : '';
    if (st.item === 'applies') {
      host.innerHTML = String(html`<div class="mq-panel"><div class="mq-panel-head"><h3>Applies to</h3></div>
        <div class="mq-panel-body fl-body">${problem && /^(applies|managers|roots)$/.test(problem.spot?.field || '') ? callout : ''}<div id="fl-cond"></div><div id="fl-applies"></div></div></div>`);
      conditionEditor($('#fl-cond', host), flow.applies || {}, st.editable, c => { flow.applies = c; if (blank(c)) delete flow.applies; touched(st); }, problem?.spot?.field === 'applies');
      fieldTable($('#fl-applies', host), st, FORM.applies, flow, [], { saved: st.saved, spotField: f => (problem?.spot?.field === f.key ? problem : null) });
      return;
    }
    if (st.item === 'output') {
      host.innerHTML = String(html`<div class="mq-panel"><div class="mq-panel-head"><h3>Output</h3></div>
        <div class="mq-panel-body fl-body">${problem && /^output/.test(problem.spot?.field || '') && !problem.spot.step ? callout : ''}<div id="fl-out"></div></div></div>`);
      flow.output ||= { to: 'manager' };
      const shown = FORM.output.filter(f => {
        if (flow.output.to === 'check_only' && f.key !== 'to' && blank(flow.output[f.key])) return false;
        return !f.with || f.with.values.some(v => same(v, flow.output[f.with.key]));
      });
      fieldTable($('#fl-out', host), st, shown, flow.output, [], { output: true, saved: st.saved.output || {}, spotField: f => (problem?.spot?.field === `output.${f.key}` ? problem : null) });
      return;
    }
    const i = Number(st.item) - 1;
    const step = flow.steps[i];
    const sf = stepForm(step?.kind);
    if (!step || !sf) { host.innerHTML = String(MQ.empty('No step', '', 'info')); return; }
    const spot = problem?.spot?.step === i + 1 ? problem.spot : null;
    const [whereWords, whereTone] = runsWords(runsOf(step), st.all);
    const unheard = hears(step) && st.all?.controller?.speech === false
      ? MQ.callout('Not connected', html`Language by speech needs a Whisper service. ${MQ.caller?.kind === 'owner' ? html`<a class="mq-link" href="${MQ.to('settings', null, { tab: 'integrations', configure: 'whisper' })}">Connect</a>` : ''}`, 'warn') : '';
    host.innerHTML = String(html`<div class="mq-panel"><div class="mq-panel-head"><h3><span class="fl-num">${i + 1}</span>${sf.label}</h3><span class="mq-spacer"></span><span class="mq-state fl-where" data-tone="${whereTone}" data-tip="Where it runs"><span class="mq-dot"></span>${whereWords}</span></div>
      <div class="mq-panel-body fl-body">${spot ? callout : ''}${unheard}${sf.groups.map((g, gi) => html`<div class="fl-group" data-group="${gi}"></div>`)}</div></div>`);
    sf.groups.forEach((g, gi) => {
      const obj = g.at ? (step[g.at] ||= {}) : step;
      const cols = shownColumns(step, g, st.added);
      const was = st.saved.steps?.[i]?.kind === step.kind ? st.saved.steps[i] : null;
      const fields = flow.output?.to === 'check_only' && step.kind === 'verify'
        ? g.fields.filter(f => f.key === 'health' || !blank(obj[f.key]))
        : g.fields;
      fieldTable($(`[data-group="${gi}"]`, host), st, fields, obj, cols, {
        label: g.label, group: g, step, saved: was ? (g.at ? was[g.at] || {} : was) : null,
        spotField: f => (spot && (spot.part || '') === (g.at || '') && spot.field === f.key ? spot : null),
        badColumn: id => !!spot && (spot.part || '') === (g.at || '') && spot.over === id && spot.field === 'when',
        canAdd: g.columns && st.editable ? columnsOf().filter(c => !cols.includes(c)) : [],
        byCondition: g.columns && st.editable && (obj.by_condition || []).length < MOST_CONDITIONS,
      });
    });
  }

  /* One table of settings: a row per field, a column for All and for each column of `cols`. A cell opens its
     editor; a blank override cell takes the columns before it. */
  function fieldTable(host, st, fields, obj, cols, o = {}) {
    const ed = st.editable;
    const adds = o.canAdd?.length || o.byCondition;
    const head = cols.length || adds;
    /* An override by condition is headed by its condition, which opens its editor. */
    const colHead = c => (c.when == null ? c.label
      : ed ? html`<button type="button" class="fl-colhead${o.badColumn?.(c.id) ? ' is-bad' : ''}" data-when="${c.when}" aria-label="Condition ${c.when + 1}: ${c.label}" data-tip="Condition ${c.when + 1}">${c.label}</button>`
        : html`<span class="fl-colhead" data-tip="Condition ${c.when + 1}">${c.label}</span>`);
    const cell = (f, col) => {
      const path = col ? [...col.path, f.key] : [f.key];
      const v = at(obj, path);
      const spotted = o.spotField?.(f);
      const isBad = spotted && ((spotted.over || null) === (col ? col.id : null) || (!col && spotted.over == null));
      const text = v != null ? words(f, v) : !col ? (f.unset || (f.required ? 'Required' : 'Not set')) : '';
      const quiet = v == null;
      const mono = f.type === 'template' || (f.forms || []).some(x => (x.fields || []).some(p => p.type === 'template'));
      const changed = o.saved !== undefined && !same(v, at(o.saved, path));
      const cls = `fl-cell${quiet ? ' is-blank' : ''}${col && v != null ? ' is-over' : ''}${isBad ? ' is-bad' : ''}${!col && v == null && f.required ? ' is-required' : ''}${mono && v != null ? ' mono' : ''}${changed ? ' is-changed' : ''}`;
      return ed
        ? html`<td${raw(col ? '' : ' class="fl-all"')}><button type="button" class="${cls}" data-cell="${col ? col.id : ''}" data-key="${f.key}" aria-label="${f.label}${col ? `, ${col.label}` : ''}">${text}</button></td>`
        : html`<td${raw(col ? '' : ' class="fl-all"')}><span class="${cls}">${text}</span></td>`;
    };
    host.innerHTML = String(html`${o.label ? html`<h4 class="fl-gl">${o.label}</h4>` : ''}<div class="fl-tablewrap"><table class="fl-set">
      ${head ? html`<thead><tr><th scope="col">Setting</th><th scope="col">All</th>${cols.map(c => html`<th scope="col">${colHead(c)}</th>`)}${adds ? html`<th class="fl-addcol"><button type="button" class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-addcol aria-label="Add column" data-tip="Add column">${icon('plus', 'mq-icon--sm')}</button></th>` : ''}</tr></thead>` : ''}
      <tbody>${fields.map(f => html`<tr><th scope="row"${raw(f.help ? ` title="${MQ.esc(f.help)}"` : '')}>${f.label}</th>${cell(f, null)}${cols.map(c => cell(f, c))}${adds ? html`<td></td>` : ''}</tr>`)}</tbody></table></div>`);
    if (!ed) return;
    /* A new override by condition: its condition first, then its settings in its column. */
    const addCondition = () => conditionDialog({ label: 'Condition' }, {}, c => { if (!c) return; (obj.by_condition ||= []).push({ when: c }); touched(st); });
    host.onclick = e => {
      const add = e.target.closest('[data-addcol]');
      if (add) {
        MQ.menu(add, [
          ...(o.canAdd || []).map(c => ({ label: c.label, onClick: () => { st.added.add(`${o.group.at}|${c.id}`); settings($('#fl-settings', st.view), st); } })),
          ...(o.byCondition ? [...(o.canAdd?.length ? ['-'] : []), { label: 'Condition', onClick: () => setTimeout(addCondition, 0) }] : []),
        ], { align: 'end' });
        return;
      }
      const head = e.target.closest('[data-when]');
      if (head) {
        const k = Number(head.dataset.when);
        MQ.menu(head, [
          { label: 'Edit condition', onClick: () => setTimeout(() => conditionDialog({ label: `Condition ${k + 1}` }, obj.by_condition[k].when, c => { if (!c) return; obj.by_condition[k].when = c; touched(st); }), 0) },
          { label: 'Remove column', tone: 'bad', onClick: () => { obj.by_condition.splice(k, 1); if (!obj.by_condition.length) delete obj.by_condition; touched(st); } },
        ]);
        return;
      }
      const b = e.target.closest('[data-cell]'); if (!b) return;
      const f = fields.find(x => x.key === b.dataset.key);
      const col = cols.find(c => c.id === b.dataset.cell) || null;
      const path = col ? [...col.path, f.key] : [f.key];
      edit(b, f, at(obj, path), { clearable: !!col || !f.required, column: col, choices: fromChoices(f, st.all), before: col ? before(obj, col, f) : null }, v => {
        if (v === undefined) drop(obj, path); else put(obj, path, v);
        /* The output's destination takes the settings that no longer apply away with it. */
        if (o.output && f.key === 'to') for (const x of FORM.output) if (x.with && !x.with.values.some(w => same(w, obj[x.with.key]))) delete obj[x.key];
        touched(st);
      });
    };
  }

  /* What a blank cell of a column takes: the last of the columns before it that holds the setting (All, then the
     height's, then the kind's), with that column's words. */
  function before(obj, col, f) {
    let found = null;
    for (const c of inheritedColumns(col)) { const v = at(obj, [...c.path, f.key]); if (v != null) found = { label: c.label, words: words(f, v) }; }
    return found;
  }

  /* ------------------------------------------------------------ the cell editor */
  /* The editor of one value, under its cell: by the field's type. `done(value)` sets it; `done(undefined)`
     clears it. Choices set on a click; the others on Set or Enter, once they pass the form's checks. */
  function edit(anchor, f, value, o, done) {
    if (f.type === 'condition') { conditionDialog(f, value, done); return; }
    if (f.type === 'choice' || f.type === 'flag') {
      MQ.menu(anchor, [
        ...(f.choices || []).map(c => ({ label: c.label, checked: same(c.value, value), onClick: () => done(clone(c.value)) })),
        ...(o.clearable && value != null ? ['-', { label: 'Clear', onClick: () => done(undefined) }] : []),
      ]);
      return;
    }
    /* A field that names the installation's libraries, managers or queue roots picks from them. */
    if (f.type === 'words' && o.choices) {
      const on = new Set(value || []);
      MQ.menu(anchor, [
        ...o.choices.map(([id, label]) => ({ label, checked: on.has(id), onClick: () => {
          if (on.has(id)) on.delete(id); else on.add(id);
          done(on.size ? o.choices.map(c => c[0]).filter(x => on.has(x)) : undefined);
        } })),
        ...(value != null && o.clearable ? ['-', { label: f.unset ? `Clear: ${f.unset}` : 'Clear', onClick: () => done(undefined) }] : []),
      ]);
      return;
    }
    const pop = MQ.menu(anchor, html`<div class="fl-pop" role="dialog" aria-label="${f.label}"><b class="fl-pop-title">${f.label}${o.column ? html` <span class="muted">${o.column.label}</span>` : ''}</b>${o.before ? html`<p class="fl-pop-note">${o.before.label}: ${o.before.words}</p>` : ''}<div class="fl-pop-body"></div><p class="fl-err" role="alert"></p>
      <div class="fl-pop-foot">${o.clearable && value != null ? html`<button type="button" class="mq-btn mq-btn--ghost mq-btn--sm" data-clear>Clear</button>` : ''}<span class="mq-spacer"></span><button type="button" class="mq-btn mq-btn--primary mq-btn--sm" data-set>Set</button></div></div>`, { keepOpen: true, wide: true });
    if (!pop) return;
    const body = $('.fl-pop-body', pop.el);
    const ctl = control(f, value);
    body.append(ctl.el);
    const apply = () => {
      const r = ctl.read();
      if (r.error) { $('.fl-err', pop.el).textContent = r.error; return; }
      pop.close();
      done(blank(r.value) && r.value !== false && r.value !== 0 ? undefined : r.value);
    };
    pop.el.addEventListener('click', e => {
      if (e.target.closest('[data-set]')) apply();
      else if (e.target.closest('[data-clear]')) { pop.close(); done(undefined); }
    });
    pop.el.addEventListener('keydown', e => { if (e.key === 'Enter' && e.target.matches('input, textarea')) { e.preventDefault(); apply(); } });
    $('input, select, textarea, button.mq-chip', pop.el)?.focus();
  }

  /* A control for a value of a field: {el, read() -> {value, error}}. */
  function control(f, value) {
    const box = document.createElement('div');
    box.className = 'fl-ctl';
    const numberIn = (p, v, cls = '') => html`<span class="fl-num-in ${cls}"><input class="mq-input num" type="number" inputmode="decimal" data-k="${p.key}" value="${v ?? ''}"${raw(p.min != null ? ` min="${p.min}"` : '')}${raw(p.max != null ? ` max="${p.max}"` : '')} step="${p.type === 'share' ? 'any' : p.step ?? 'any'}" aria-label="${p.label}">${p.type === 'share' ? html`<span>%</span>` : p.unit ? html`<span>${p.unit}</span>` : ''}</span>`;
    /* A number as typed: a share is typed as a percentage. */
    const readNumber = (p, input) => {
      const s = input.value.trim();
      if (s === '') return { value: undefined, error: p.required ? `${p.label}: required` : '' };
      let n = Number(s);
      if (!Number.isFinite(n)) return { error: `${p.label}: a number` };
      if (p.type === 'share') n = Math.round(n * 100000) / 10000000;
      if (p.step === 1 && !Number.isInteger(n)) return { error: `${p.label}: a whole number` };
      if (p.type === 'share') { if (n <= 0 || n > p.max) return { error: `${p.label}: above 0%, at most ${pct(p.max)}` }; } else {
        if (p.min != null && n < p.min) return { error: `${p.label}: at least ${fmt.num(p.min)}` };
        if (p.max != null && n > p.max) return { error: `${p.label}: at most ${fmt.num(p.max)}` };
      }
      return { value: n };
    };
    const shareShown = v => (v == null ? '' : Math.round(v * 100000) / 1000);
    const textIn = (p, v) => html`<input class="mq-input${p.type === 'template' ? ' mono' : ''}" data-k="${p.key}" value="${v ?? ''}" maxlength="${p.max || 400}" spellcheck="false" aria-label="${p.label}"${raw(p.help ? ` placeholder="${MQ.esc(p.help)}"` : '')}>`;
    const readText = (p, input) => {
      const s = input.value.trim();
      if (!s) return { value: undefined, error: p.required ? `${p.label}: required` : '' };
      if (p.pattern && !new RegExp(p.pattern).test(s)) return { error: `${p.label}: ${p.help || 'not valid'}` };
      return { value: s };
    };
    const wordsIn = (p, v) => html`<input class="mq-input mono" data-k="${p.key}" value="${(v || []).join(', ')}" spellcheck="false" aria-label="${p.label}" placeholder="${p.help || 'Comma separated'}">`;
    const readWords = (p, input) => {
      const list = input.value.split(',').map(s => s.trim()).filter(Boolean);
      if (!list.length) return { value: undefined, error: p.required ? `${p.label}: required` : '' };
      if (list.some(w => w.length > (p.max || 120))) return { error: `${p.label}: ${p.max || 120} characters at most` };
      /* A language is an ISO 639-2 code of the form's list. */
      const unknown = p.from === 'languages' && languageCodes().size && list.find(w => !languageCodes().has(w));
      if (unknown) return { error: `${p.label}: ${unknown} is no ISO 639-2 code, such as eng` };
      return { value: [...new Set(list)] };
    };
    /* A field drawn in `host` with its reader. */
    const partOf = (p, v, host) => {
      if (p.type === 'number') { host.insertAdjacentHTML('beforeend', String(numberIn(p, v))); const input = host.lastElementChild.querySelector('input'); return () => readNumber(p, input); }
      if (p.type === 'share') { host.insertAdjacentHTML('beforeend', String(numberIn(p, shareShown(v)))); const input = host.lastElementChild.querySelector('input'); return () => readNumber(p, input); }
      if (p.type === 'words') { host.insertAdjacentHTML('beforeend', String(wordsIn(p, v))); const input = host.lastElementChild; return () => readWords(p, input); }
      if (p.type === 'choice') {
        const sel = MQ.el(html`<select class="mq-select" data-k="${p.key}" aria-label="${p.label}"><option value=""></option>${(p.choices || []).map((c, i) => html`<option value="${i}"${raw(same(c.value, v) ? ' selected' : '')}>${c.label}</option>`)}</select>`);
        host.append(sel);
        return () => (sel.value === '' ? { value: undefined, error: p.required ? `${p.label}: required` : '' } : { value: clone(p.choices[Number(sel.value)].value) });
      }
      if (p.type === 'template') {
        host.insertAdjacentHTML('beforeend', String(html`<div class="fl-template"><textarea class="mq-textarea mono" rows="2" data-k="${p.key}" maxlength="${p.max || 120}" spellcheck="false" aria-label="${p.label}">${v ?? ''}</textarea><div class="fl-tokens">${(FORM.tokens || []).map(t => html`<button type="button" class="mq-chip" data-token="${t}">${t}</button>`)}</div></div>`));
        const wrap = host.lastElementChild; const input = $('textarea', wrap);
        wrap.addEventListener('click', e => { const t = e.target.closest('[data-token]'); if (!t) return; const at0 = input.selectionStart ?? input.value.length; input.value = `${input.value.slice(0, at0)}{${t.dataset.token}}${input.value.slice(input.selectionEnd ?? at0)}`; input.focus(); });
        return () => readText(p, input);
      }
      host.insertAdjacentHTML('beforeend', String(textIn(p, v))); const input = host.lastElementChild; return () => readText(p, input);
    };
    const labeled = (p, v, host) => { const row = MQ.el(html`<label class="fl-part"><span>${p.label}</span></label>`); host.append(row); return partOf(p, v, row); };
    let read;
    if (f.type === 'one_of') {
      const forms = f.forms || [];
      let form = formOf(f, value) || forms[0];
      const seg = MQ.seg(forms.map(x => ({ id: x.id, label: x.label })), form.id, id => { form = forms.find(x => x.id === id); draw(); }, f.label);
      const host = document.createElement('div');
      box.append(seg, host);
      let readers = [];
      const draw = () => {
        host.innerHTML = '';
        const v = formOf(f, value)?.id === form.id ? value : undefined;
        readers = form.value !== undefined ? [] : form.bare ? [[form.fields[0], partOf(form.fields[0], v, host)]] : form.fields.map(p => [p, labeled(p, v?.[p.key], host)]);
      };
      draw();
      read = () => {
        if (form.value !== undefined) return { value: clone(form.value) };
        if (form.bare) return readers[0][1]();
        const out = {};
        for (const [p, r] of readers) { const x = r(); if (x.error) return x; if (x.value !== undefined) out[p.key] = x.value; }
        if (form.id === 'vbr' && out.vbr_kbps && out.peak_kbps && out.peak_kbps < out.vbr_kbps) return { error: 'Peak: at least the bitrate' };
        return { value: blank(out) ? undefined : out };
      };
    } else if (f.type === 'parts') {
      const readers = (f.fields || []).map(p => [p, labeled(p, value?.[p.key], box)]);
      read = () => {
        const out = {};
        for (const [p, r] of readers) { const x = r(); if (x.error) return x; if (x.value !== undefined) out[p.key] = x.value; }
        if (!blank(out) && (f.fields || []).some(p => p.required && out[p.key] === undefined)) return { error: `${(f.fields.find(p => p.required && out[p.key] === undefined)).label}: required` };
        if (f.key === 'ladder' && out.from != null && out.to != null && out.start != null && (out.start < Math.min(out.from, out.to) || out.start > Math.max(out.from, out.to))) return { error: 'Start: between from and to' };
        if (f.key === 'size' && out.min_share != null && out.max_share != null && out.min_share > out.max_share) return { error: 'At least: not above at most' };
        return { value: blank(out) ? undefined : out };
      };
    } else if (f.type === 'map') {
      const p = { ...(f.fields || [])[0], unit: f.unit };
      const keys = Object.keys(value || {});
      const grid = document.createElement('div'); grid.className = 'fl-map';
      box.append(grid);
      let readers = [];
      const drawMap = () => {
        grid.innerHTML = '';
        readers = keys.map(k => { const row = MQ.el(html`<label class="fl-part"><span class="mono">${k}</span></label>`); grid.append(row); return [k, partOf(p, value?.[k], row)]; });
        const left = (f.choices || []).filter(c => !keys.includes(c.value));
        if (left.length) {
          const add = MQ.el(html`<select class="mq-select fl-addkey" aria-label="Add"><option value="">Add layout</option>${left.map(c => html`<option value="${c.value}">${c.label}</option>`)}</select>`);
          grid.append(add);
          add.addEventListener('change', () => { if (add.value) { keys.push(add.value); keys.sort(); drawMap(); } });
        }
      };
      drawMap();
      read = () => {
        const out = {};
        for (const [k, r] of readers) { const x = r(); if (x.error) return x; if (x.value !== undefined) out[k] = x.value; }
        return { value: blank(out) ? undefined : out };
      };
    } else if (f.type === 'list') {
      const p = { key: 'list', label: f.label, help: 'Comma separated', max: (f.fields || [])[0]?.max };
      const inner = (f.fields || [])[0]?.key;
      box.insertAdjacentHTML('beforeend', String(wordsIn(p, (value || []).map(x => x?.[inner]))));
      const input = box.lastElementChild;
      read = () => { const x = readWords(p, input); return x.error ? x : { value: x.value?.map(w => ({ [inner]: w })) }; };
    } else if (f.type === 'groups') {
      let entries = clone(value || []);
      const drawGroups = () => {
        box.innerHTML = '';
        box.append(MQ.el(html`<ol class="fl-groups">${entries.map((g, i) => html`<li><span class="mono">${typeof g === 'string' ? g : `${g.group} (${conditionWords(g.when, true).toLowerCase()})`}</span>
          <button type="button" class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-gmove="${i}:-1" aria-label="Move up"${raw(i ? '' : ' disabled')}>${icon('up', 'mq-icon--sm')}</button>
          <button type="button" class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-gmove="${i}:1" aria-label="Move down"${raw(i < entries.length - 1 ? '' : ' disabled')}>${icon('down', 'mq-icon--sm')}</button>
          <button type="button" class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-gdrop="${i}" aria-label="Remove">${icon('x', 'mq-icon--sm')}</button></li>`)}</ol>`));
        box.append(MQ.el(html`<div class="fl-gadd"><input class="mq-input mono" data-gnew placeholder="Release group" aria-label="Release group" spellcheck="false" maxlength="120">${entries.includes('source') ? '' : html`<button type="button" class="mq-btn mq-btn--sm" data-gsource>Source</button>`}</div>`));
      };
      drawGroups();
      box.addEventListener('click', e => {
        const mv = e.target.closest('[data-gmove]'); const dr = e.target.closest('[data-gdrop]');
        if (mv) { const [i, d] = mv.dataset.gmove.split(':').map(Number); const [g] = entries.splice(i, 1); entries.splice(i + d, 0, g); drawGroups(); }
        else if (dr) { entries.splice(Number(dr.dataset.gdrop), 1); drawGroups(); }
        else if (e.target.closest('[data-gsource]')) { entries.push('source'); drawGroups(); }
      });
      read = () => {
        const w = $('[data-gnew]', box)?.value.trim();
        if (w) { if (/\s|\/|\\/.test(w) || w === 'source') return { error: 'Release group: one word' }; entries.push(w); }
        return { value: entries.length ? entries : undefined };
      };
    } else if (f.type === 'number' && f.unit === 'GiB') {
      /* A size: typed in MiB or GiB. */
      const mib = value != null && value < 1;
      box.insertAdjacentHTML('beforeend', String(html`<span class="fl-num-in"><input class="mq-input num" type="number" min="0" step="any" value="${value == null ? '' : mib ? Math.round(value * 10240) / 10 : value}" aria-label="${f.label}"><select class="mq-select" aria-label="Unit"><option value="mib"${raw(mib ? ' selected' : '')}>MiB</option><option value="gib"${raw(mib ? '' : ' selected')}>GiB</option></select></span>`));
      const input = $('input', box); const unit = $('select', box);
      read = () => { const s = input.value.trim(); if (!s) return { value: undefined }; const n = Number(s); if (!Number.isFinite(n) || n < 0) return { error: `${f.label}: 0 or more` }; return { value: unit.value === 'mib' ? n / 1024 : n }; };
    } else {
      read = partOf(f, value, box);
    }
    return { el: box, read };
  }

  /* ------------------------------------------------------------ the condition editor */
  /* A condition as rows: field, value (is or is not), each opening its editor; Add condition adds a field. */
  function conditionEditor(host, cond, editable, onChange, isBad) {
    const read = readCondition(cond);
    let rows = read.rows;
    const changed = () => onChange(writeCondition(rows, cond));
    host.innerHTML = String(html`<div class="fl-tablewrap"><table class="fl-set fl-cond${isBad ? ' is-bad' : ''}"><tbody>
      ${rows.length ? rows.map((r, i) => html`<tr><th scope="row">${r.field.label}</th><td>${editable
        ? html`<button type="button" class="fl-cell" data-crow="${i}">${rowWords(r, true)}</button>` : html`<span class="fl-cell">${rowWords(r, true)}</span>`}</td>
        ${editable ? html`<td class="fl-x"><button type="button" class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-cdrop="${i}" aria-label="Remove" data-tip="Remove">${icon('x', 'mq-icon--sm')}</button></td>` : ''}</tr>`)
        : html`<tr><th scope="row">Files</th><td><span class="fl-cell is-blank">Every file</span></td>${editable ? html`<td></td>` : ''}</tr>`}
      ${read.kept ? html`<tr><th scope="row">More</th><td><span class="fl-cell">${MQ.plural(read.kept, 'condition')}</span></td>${editable ? html`<td></td>` : ''}</tr>` : ''}
      </tbody></table></div>
      ${editable ? html`<button type="button" class="mq-btn mq-btn--ghost mq-btn--sm fl-addc" data-cadd>${icon('plus', 'mq-icon--sm')}Add condition</button>` : ''}`);
    if (!editable) return;
    const open = (anchor, i) => {
      conditionValue(anchor, rows[i], read.negations, next => {
        if (next === undefined) rows.splice(i, 1); else rows[i] = next;
        changed();
      });
    };
    host.onclick = e => {
      const c = e.target.closest('[data-crow]'); if (c) { open(c, Number(c.dataset.crow)); return; }
      const d = e.target.closest('[data-cdrop]'); if (d) { rows.splice(Number(d.dataset.cdrop), 1); changed(); return; }
      const a = e.target.closest('[data-cadd]');
      if (a) {
        const used = new Set(rows.filter(r => !r.not).map(r => r.field.key));
        MQ.menu(a, FORM.condition.filter(f => !used.has(f.key)).map(f => ({ label: f.label, onClick: () => {
          const r = { field: f, value: f.type === 'flag' ? true : undefined, not: false };
          if (f.type === 'flag') { rows = [...rows, r]; changed(); return; }
          /* Its editor opens once the menu of fields has closed; nothing is added until Set. */
          setTimeout(() => conditionValue(a, r, read.negations, next => { if (next) { rows = [...rows, next]; changed(); } }), 0);
        } })), { wide: true });
      }
    };
  }
  /* The editor of one row of a condition: its value, and is or is not where the field can be negated. */
  function conditionValue(anchor, r, negations, done) {
    const f = r.field;
    if (f.type === 'flag') {
      MQ.menu(anchor, (f.choices || []).map(c => ({ label: c.label, checked: same(c.value, r.value), onClick: () => done({ ...r, value: c.value }) })));
      return;
    }
    const pop = MQ.menu(anchor, html`<div class="fl-pop" role="dialog" aria-label="${f.label}"><b class="fl-pop-title">${f.label}</b>${f.negate && negations ? html`<div data-neg></div>` : ''}<div class="fl-pop-body"></div><p class="fl-err" role="alert"></p>
      <div class="fl-pop-foot"><span class="mq-spacer"></span><button type="button" class="mq-btn mq-btn--primary mq-btn--sm" data-set>Set</button></div></div>`, { keepOpen: true, wide: true });
    if (!pop) return;
    let not = r.not;
    if (f.negate && negations) $('[data-neg]', pop.el).append(MQ.seg([{ id: 'is', label: 'Is' }, { id: 'not', label: 'Is not' }], not ? 'not' : 'is', v => { not = v === 'not'; }, 'Is or is not'));
    const body = $('.fl-pop-body', pop.el);
    let read;
    if (f.type === 'choices') {
      const on = new Set((r.value || []).map(v => JSON.stringify(v)));
      body.append(MQ.el(html`<div class="fl-chips">${(f.choices || []).map(c => html`<button type="button" class="mq-chip" data-c="${JSON.stringify(c.value)}" aria-pressed="${on.has(JSON.stringify(c.value))}">${c.label}</button>`)}</div>`));
      body.addEventListener('click', e => { const b = e.target.closest('[data-c]'); if (!b) return; b.setAttribute('aria-pressed', String(b.getAttribute('aria-pressed') !== 'true')); });
      read = () => ({ value: $$('[data-c][aria-pressed="true"]', body).map(b => JSON.parse(b.dataset.c)) });
    } else if (f.type === 'words') {
      const choices = fromChoices(f, null);
      if (choices) {
        const on = new Set(r.value || []);
        body.append(MQ.el(html`<div class="fl-chips">${choices.map(([id, label]) => html`<button type="button" class="mq-chip" data-c="${JSON.stringify(id)}" aria-pressed="${on.has(id)}">${label}</button>`)}</div>`));
        body.addEventListener('click', e => { const b = e.target.closest('[data-c]'); if (!b) return; b.setAttribute('aria-pressed', String(b.getAttribute('aria-pressed') !== 'true')); });
        read = () => ({ value: $$('[data-c][aria-pressed="true"]', body).map(b => JSON.parse(b.dataset.c)) });
      } else {
        const ctl = control(f, r.value); body.append(ctl.el); read = ctl.read;
      }
    } else if (f.type === 'range') {
      const ctl = control({ key: f.key, label: f.label, type: 'parts', fields: [{ key: 'min', label: 'At least', type: 'number', min: 0, step: 1, unit: f.unit }, { key: 'max', label: 'At most', type: 'number', min: 0, step: 1, unit: f.unit }] }, r.value);
      body.append(ctl.el);
      read = () => { const x = ctl.read(); if (!x.error && x.value?.min != null && x.value?.max != null && x.value.min > x.value.max) return { error: 'At least: not above at most' }; return x; };
    } else {
      const ctl = control(f, r.value); body.append(ctl.el); read = ctl.read;
    }
    const apply = () => {
      const x = read();
      if (x.error) { $('.fl-err', pop.el).textContent = x.error; return; }
      pop.close();
      done(blank(x.value) && x.value !== 0 ? undefined : { ...r, value: x.value, not });
    };
    pop.el.addEventListener('click', e => { if (e.target.closest('[data-set]')) apply(); });
    pop.el.addEventListener('keydown', e => { if (e.key === 'Enter' && e.target.matches('input, textarea')) { e.preventDefault(); apply(); } });
    $('input, button.mq-chip, select', body)?.focus();
  }
  /* A condition of a step (a check's, the files that take a probe's grainy settings) in a dialog. */
  function conditionDialog(f, value, done) {
    let next = clone(value || {});
    const dlg = MQ.dialog({ title: f.label, wide: true, body: html`<div id="fl-cdlg"></div>`,
      foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-ok>Set</button>` });
    const draw = () => conditionEditor($('#fl-cdlg', dlg.el), next, true, c => { next = c; draw(); });
    draw();
    $('[data-ok]', dlg.el).addEventListener('click', () => { dlg.close(); done(blank(next) ? undefined : next); });
  }

  /* ------------------------------------------------------------ Runs */
  async function runsPart(host, st) {
    host.innerHTML = String(MQ.empty('Loading', '', 'refresh'));
    const flow = st.f.workerFlow;
    const runs = MQ.live
      ? (await MQ.api(`/processing/runs?flow=${encodeURIComponent(flow)}&limit=200`))?.runs
      : await MQ.proc.runs({ flow });
    if (!st.here() || st.tab !== 'runs') return;
    if (!runs) { host.innerHTML = String(MQ.empty("Couldn't load runs", '', 'alert')); return; }
    const rows = runs.map(MQ.proc.normalize);
    host.innerHTML = String(html`<div id="fl-runs"></div>`);
    for (const [kind, label] of [['movie', 'Movies'], ['show', 'Shows']]) {
      MQ.table($('#fl-runs', host), {
        id: `fl-runs-${kind}`, toolbar: 'mini', rows: rows.filter(r => r.kind === kind), sort: { key: 'at', dir: 'desc' }, pageSize: 25,
        title: html`<span class="mq-kind-icon">${icon(kind)}</span>${label}`, empty: { title: 'No runs' }, api: `GET /api/v1/processing/runs?flow=${flow}`,
        columns: [
          { key: 'state', label: 'Status', m: 'side', value: r => MQ.proc.word(r), render: MQ.proc.mark, width: '140px' },
          { key: 'title', label: kind === 'show' ? 'Show' : 'Movie', always: true, m: 'main', value: r => r.title.title, render: r => (r.title.id ? MQ.titleCell(r.title, r.source?.file || '', { mono: true }) : html`<span class="mq-cell-two"><b>${r.title.title}</b><small class="mono">${r.source?.file || ''}</small></span>`) },
          ...(kind === 'show' ? [{ key: 'episode', label: 'Episode', width: '90px', value: r => (r.episode ? r.episode.season * 1000 + r.episode.number : 0), render: r => (r.episode ? html`<b class="mq-coord">${fmt.ep(r.episode.season, r.episode.number)}</b>` : '') }] : []),
          { key: 'at', label: 'Started', type: 'rel', cls: 'c-dim', width: '110px' },
          { key: 'size', label: 'Size change', m: 'sub', cls: 'hide-md', value: r => r.source?.size || 0, render: r => MQ.proc.change(r) || (r.source?.size ? fmt.size(r.source.size) : '') },
        ],
        onRow: r => MQ.proc.drawer(r, { onClose: MQ.table.unmark }),
      });
    }
  }

  /* ------------------------------------------------------------ Tdarr */
  async function tdarrPart(host, st) {
    host.innerHTML = String(MQ.empty('Loading', '', 'refresh'));
    const [t, parity] = await Promise.all([flowRecord(st.key, '/tdarr', 'processing-flow-tdarr.json'), flowRecord(st.key, '/parity', 'processing-flow-parity.json')]);
    if (!st.here() || st.tab !== 'tdarr') return;
    if (!t) { host.innerHTML = String(MQ.empty(MQ.live ? "Couldn't load Tdarr" : 'Not available', '', 'alert')); return; }
    const wname = t.worker?.name || 'Tdarr';
    const libs = t.live?.libraries || [];
    const dirty = st.editable && !same(st.draft, st.saved);
    /* Apply is the one primary action here: off while the draft holds changes not saved (Apply writes the saved
       version), and off as the server says otherwise. */
    const applyOff = dirty ? 'Save first' : !MQ.live ? 'Not available' : t.apply?.enabled ? '' : t.apply?.reason || 'Not available';
    const restoreOff = !MQ.live ? 'Not available' : t.restore?.enabled ? '' : t.restore?.reason || 'Not available';
    const degraded = t.state === 'degraded';
    const canRestore = degraded || (t.state === 'missing' && !!t.applied);
    const adoptOff = dirty ? 'Save first' : !MQ.live || !st.editable ? 'Read-only'
      : t.adopt ? '' : t.adoptReason || 'No supported edit to adopt';
    const needed = t.apply?.needed && t.state !== 'unknown';
    const why = !t.applied ? 'Never applied' : t.apply?.hash && t.apply.hash !== t.applied.hash ? `Changed since version ${t.appliedVersion}` : 'Changed in Tdarr';
    const by = byWho;
    const lastFailed = t.failed ? html`<span class="mq-cell-two"><span>${MQ.stateDot('failed', `Failed: ${t.failed.reason}`)}</span><small>${MQ.join([t.failed.label, fmt.rel(t.failed.at)], ' · ')}</small></span>` : '';
    host.innerHTML = String(html`<div class="fl-tdarr">
      <section class="mq-panel"><div class="mq-panel-head"><h3>${wname}</h3>${tdarrState(t.state)}<span class="mq-spacer"></span>
        <button type="button" class="mq-btn mq-btn--sm${applyOff ? '' : ' mq-btn--primary'}" data-apply${applyOff ? off(applyOff) : ''}>Apply</button>
        <button type="button" class="mq-btn mq-btn--sm" data-tmore aria-haspopup="menu">More${icon('down', 'mq-icon--sm')}</button></div>
        <div class="mq-panel-body">${MQ.kv([
          ['Apply', t.pending ? html`Sent <span class="muted">Version ${t.pending.version}</span>` : needed ? html`<span class="fl-needed">Needed</span> <span class="muted">· ${why}</span>` : t.applied ? 'Not needed' : ''],
          ['Version applied', t.appliedVersion != null ? html`${t.appliedVersion} <span class="muted">· ${MQ.join([fmt.rel(t.applied?.at), by(t.applied?.by)], ' · ')}</span>` : ''],
          ['Last apply', lastFailed],
          ['Flow', html`<code>${t.live?.id || ''}</code>`],
          ['Libraries', libs.length ? html`${libs.map(l => html`<code>${l.id}</code> `)}` : ''],
          ['Written', t.writtenError || ''],
          ...(degraded && t.adoptReason ? [['Adopt', t.adoptReason]] : []),
        ])}</div></section>
      ${(t.replaces || []).length ? html`<section class="fl-section"><h3>Replaces <span class="mq-count">${t.replaces.length}</span></h3><div id="fl-replaced"></div></section>` : ''}
      ${parity?.compared && parity.read && (parity.libraries || []).length ? html`<details class="fl-compare"><summary>Compare with the bridge's flows <span class="mq-count">${MQ.plural(parity.differences || 0, 'difference')}</span></summary>${(parity.libraries || []).map(parityBlock)}</details>` : ''}
      </div>`);
    if ((t.replaces || []).length) MQ.table($('#fl-replaced', host), { id: 'fl-replaced', rows: t.replaces, toolbar: false, pageSize: 0, rowId: r => r.folder,
      columns: [
        { key: 'library', label: 'Library', always: true, m: 'main', value: r => r.library?.name || '', render: r => html`<span class="mq-cell-two"><b>${r.library?.name || html`<span class="faint">Not found</span>`}</b><small class="mono">${r.folder}</small></span>` },
        { key: 'flow', label: 'Worker flow', m: 'sub', value: r => r.flow?.name || '', cls: 'c-dim' },
      ] });
    const write = (path, done) => async () => {
      if (!st.here() || st.tab !== 'tdarr' || host.dataset.sending) return;
      host.dataset.sending = path;
      const body = path === 'apply' ? { hash: t.apply?.hash } : path === 'adopt' ? t.adopt : undefined;
      const r = await MQ.send('POST', `/processing/flows/${encodeURIComponent(st.key)}/${path}`, body);
      delete host.dataset.sending;
      if (r.status === 202) MQ.toast('Sending', 'info');
      else if (r.ok) { const [said, tone] = TDARR[r.data?.state] || TDARR.unknown; MQ.toast(r.data?.state === 'available' ? done : said, tone === 'mute' ? 'info' : tone); }
      else failed(r, path === 'apply' ? "Couldn't apply" : path === 'adopt' ? "Couldn't adopt" : "Couldn't restore");
      if (!st.here() || st.tab !== 'tdarr') return;
      if (path === 'adopt') page(st.view, st.key, st.ctx);
      else tdarrPart(host, st);
    };
    const ask = (title, body, verb, then) => {
      const dlg = MQ.dialog({ title, wide: true, body, foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-yes>${verb}</button>` });
      $('[data-yes]', dlg.el).addEventListener('click', async () => { dlg.close(); await then(); });
    };
    host.onclick = e => {
      const b = e.target.closest('button'); if (!b || b.getAttribute('aria-disabled') === 'true') return;
      if (b.hasAttribute('data-apply')) ask('Apply this flow?', html`<p>${t.apply?.needed ? `Writes the flow and its libraries to ${wname}.` : `${wname} holds this version already.`}</p>${docDiffs(t.apply?.difference, wname)}`, 'Apply', write('apply', 'Applied'));
      else if (b.hasAttribute('data-tmore')) {
        MQ.menu(b, [
          { label: 'Show difference', disabled: !degraded, tip: 'No difference', onClick: () => MQ.drawer({ title: 'Difference', label: st.f.name, wide: true, body: html`${docDiffs(t.difference, wname)}` }) },
          ...(degraded ? [{ label: 'Adopt', disabled: !!adoptOff, tip: adoptOff, onClick: () => ask('Adopt this edit?', html`<p>Save the settings from ${wname} as a new version and apply it. Existing runs keep their plans.</p>${docDiffs(t.difference, wname)}`, 'Adopt', write('adopt', 'Adopted')) }] : []),
          { label: 'Restore', disabled: !canRestore || !!restoreOff, tip: canRestore ? restoreOff : 'Nothing to restore', onClick: () => ask('Restore this flow?', html`<p>Writes the last applied version to ${wname} again.</p>`, 'Restore', write('restore', 'Restored')) },
          { label: 'Show JSON', disabled: !t.written, tip: 'Not available', onClick: () => MQ.drawer({ title: 'Written JSON', label: st.f.name, wide: true, body: html`<pre class="mq-code">${JSON.stringify(t.written, null, 2)}</pre>${t.live?.flow ? html`<h4>In ${wname}</h4><pre class="mq-code">${JSON.stringify(t.live.flow, null, 2)}</pre>` : ''}` }) },
          ...(t.open ? [{ label: `Open in ${wname}`, icon: 'external', href: t.open }] : []),
        ], { align: 'end' });
      }
    };
  }
  /* Tdarr's documents against the ones written, each with its changed fields. */
  const docValue = v => (v == null ? html`<span class="faint">Not set</span>` : html`<code>${typeof v === 'string' ? v : JSON.stringify(v)}</code>`);
  const docDiffs = (docs, worker) => (docs || []).map(d => {
    const badge = !d.inTdarr ? ['Missing', 'warn'] : !d.written ? ['Not written', 'warn'] : d.counted ? [MQ.plural(d.counted, 'difference'), 'warn'] : ['No differences', 'ok'];
    return html`<details class="pr-parity"${raw(d.counted ? ' open' : '')}><summary><code class="mq-proc-id">${d.id}</code> <span class="pr-meta">${MQ.join([d.document === 'flow' ? 'Flow' : 'Library', d.root], ' · ')}</span> <span class="mq-badge" data-tone="${badge[1]}">${badge[0]}</span></summary>
      ${(d.changes || []).length ? html`<table class="pr-parity-table"><thead><tr><th>Field</th><th>Written</th><th>${worker}</th></tr></thead><tbody>${d.changes.map(c => html`<tr${raw(c.counts ? '' : ' class="pr-same"')}><td class="mono">${c.at}</td><td>${docValue(c.written)}</td><td>${docValue(c.live)}</td></tr>`)}</tbody></table>` : ''}
      ${d.more ? html`<p class="pr-meta">${MQ.plural(d.more, 'more field')}</p>` : ''}</details>`;
  });
  /* One library the flow replaces: each setting of the flow against the bridge's worker flow. */
  const PARITY_PART = { video: 'Video', clean: 'Clean', grainy: 'Grainy', probe: 'Probe', audio: 'Audio', subtitles: 'Subtitles', verify: 'Verify', output: 'Output', check: 'Check', quality_search: 'Quality search' };
  const settingWord = key => { const [part, field] = key.includes('.') ? key.split('.') : ['', key]; return MQ.join([PARITY_PART[part] || fmt.cap(part), fmt.cap(String(field).replace(/_/g, ' '))], ', '); };
  const parityBlock = p => html`<details class="pr-parity"${raw(p.unexplained ? ' open' : '')}><summary><b>${p.library?.name || p.folder}</b> <span class="pr-meta">${MQ.join([p.flow?.name, p.kind, p.height], ' · ')}</span> <span class="mq-badge" data-tone="${p.unexplained ? 'warn' : p.differences ? 'info' : 'ok'}">${p.differences ? MQ.plural(p.differences, 'difference') : 'No differences'}</span></summary>
    <table class="pr-parity-table"><thead><tr><th>Setting</th><th>Flow</th><th>Worker flow</th><th>Why</th></tr></thead><tbody>${[...p.settings.filter(c => !c.same), ...p.settings.filter(c => c.same)].map(c => html`<tr${raw(c.same ? ' class="pr-same"' : '')}><td>${settingWord(c.key)}</td><td>${c.flow ?? html`<span class="faint">Not set</span>`}</td><td title="${c.node || ''}">${c.live ?? html`<span class="faint">Not set</span>`}</td><td class="pr-meta">${c.same ? '' : c.why || html`<span class="mq-badge" data-tone="warn">Missing</span>`}</td></tr>`)}</tbody></table></details>`;

  /* ------------------------------------------------------------ History */
  async function historyPart(host, st) {
    host.innerHTML = String(MQ.empty('Loading', '', 'refresh'));
    const v = await flowRecord(st.key, '/versions', 'processing-flow-versions.json');
    if (!st.here() || st.tab !== 'history') return;
    const versions = v?.versions || [];
    if (!versions.length) { host.innerHTML = String(MQ.empty(v ? 'No versions' : MQ.live ? "Couldn't load versions" : 'Not available', '', 'clock')); return; }
    const current = st.saved;
    const by = byWho;
    host.innerHTML = String(html`<div id="fl-versions"></div>`);
    MQ.table($('#fl-versions', host), {
      id: 'fl-versions', rows: versions, toolbar: false, pageSize: 25, rowId: x => String(x.version), sort: { key: 'version', dir: 'desc' }, empty: { title: 'No versions' },
      columns: [
        { key: 'version', label: 'Version', type: 'num', always: true, m: 'main', width: '90px', render: x => html`${x.version === st.f.version ? html`<span class="muted">Current</span> ` : ''}${fmt.num(x.version)}` },
        { key: 'at', label: 'Saved', type: 'rel', cls: 'c-dim', width: '120px' },
        { key: 'author', label: 'By', cls: 'c-dim', value: x => by(x.author) },
        { key: 'changes', label: 'Changes from current', m: 'sub', sort: false, value: x => (x.version === st.f.version ? '' : MQ.plural(changes(x.flow, current).length, 'setting')) },
      ],
      onRow: x => versionDrawer(x, st),
    });
  }
  /* One version: what differs from the current one, its JSON, and Restore as a new version. */
  function versionDrawer(v, st) {
    const list = v.version === st.f.version ? [] : changes(v.flow, st.saved);
    const canRestore = MQ.live && st.editable && v.version !== st.f.version;
    const d = MQ.drawer({
      title: `${st.f.name}, version ${v.version}`, label: st.f.name, wide: true,
      sub: MQ.join([fmt.datetime(v.at), byWho(v.author)], ' · '),
      body: html`${v.version === st.f.version ? html`<p class="muted">The current version</p>` : list.length ? html`<table class="fl-diff"><thead><tr><th>Where</th><th>Setting</th><th>Version ${v.version}</th><th>Current</th></tr></thead><tbody>${list.map(c => html`<tr><td>${c.where}</td><td>${c.setting}${c.column ? html` <span class="muted">${c.column}</span>` : ''}</td><td>${c.from || html`<span class="faint">Not set</span>`}</td><td>${c.to || html`<span class="faint">Not set</span>`}</td></tr>`)}</tbody></table>` : html`<p class="muted">No differences</p>`}
        <details class="fl-json"><summary>Show JSON</summary><pre class="mq-code">${JSON.stringify(v.flow, null, 2)}</pre></details>`,
      foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn mq-btn--primary" data-restore${canRestore ? '' : off(v.version === st.f.version ? 'The current version' : !MQ.live ? 'Not available' : st.pinned ? 'Pinned by the flows folder' : 'Read-only')}>Restore as new version</button>`,
      onClose: MQ.table.unmark,
    });
    $('[data-restore]', d.el).addEventListener('click', e => {
      if (e.currentTarget.getAttribute('aria-disabled') === 'true') return;
      MQ.ask(`Restore version ${v.version}?`, `Saved as version ${(st.f.version || 0) + 1}`, 'Restore').then(async yes => {
        if (!yes) return;
        const body = clone(v.flow); body.key = st.key;
        const r = await MQ.send('PUT', `/processing/flows/${encodeURIComponent(st.key)}`, body);
        if (!r.ok) { failed(r, "Couldn't restore version"); return; }
        d.close(); MQ.toast(`Restored as version ${r.data.version}`, 'ok');
        page(st.view, st.key, st.ctx);
      });
    });
  }

  MQ.flows = { list, page, changes, words, conditionWords };
})();
