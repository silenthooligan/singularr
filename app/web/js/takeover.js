/* Taking a job over from the service that does it today. One page with five steps, the same for every service: it is
   connected, what comes over, try it beside the service, switch, way back. This file is what all guides share; each
   guide (takeover-libraries.js, takeover-requests.js) says what its service holds and what its steps do.
   Where each step stands is read from what is there and never remembered here, so a reload, another browser or a stop
   half way goes on from where things are. Nothing of the service is changed before the switch. The switch turns off
   there what Singularr does from then on, part by part as chosen, and the way back turns on what it turned off.
   Desktop, for the owner. */
(() => {
  'use strict';
  const { $, html, icon, raw, fmt } = MQ;
  const num = n => fmt.num(Number(n) || 0);
  const many = (n, one, more) => `${num(n)} ${n === 1 ? one : more || one + 's'}`;
  const words = list => MQ.stack.listWords(list);
  const get = path => MQ.send('GET', path, undefined, AbortSignal.timeout(45000), { cache: 'no-store' });
  const href = id => '#tab=integrations&view=takeover&from=' + encodeURIComponent(id);
  const desktop = () => matchMedia('(min-width: 901px)').matches;
  const may = () => !!MQ.live && MQ.caller?.kind === 'owner' && desktop();

  /* The guides by the type of service they take over from. A guide is:
       read(f)            what is there, added to f: {id, service, services, name, guide}. problem: why it cannot go on
       draft(f)           what the page chooses until a person does
       settle(f, c)       a choice the installation no longer has falls back
       head(f)            {title, text}
       steps(f)           the five steps: {id, title, state: done|now|open|later, short, body, foot, stay}
       acts               what the buttons do, by data-act: (f, choice, button)
       change(f, c, t, slot)  a field was changed: false (nothing drawn by it), true (the guide drew it in place),
                              'draw' (draw the page again), 'read' (read again, then draw) */
  const GUIDES = {};
  const add = (types, guide) => { for (const t of types) GUIDES[t] = guide; };
  const takes = i => !!i && i.configured !== false && Object.hasOwn(GUIDES, i.type);

  /* A run goes on while another tab of Settings is open, and the guide finds it again. */
  const runs = new Map();
  /* What the last finished run said, and what a person chose, until the page is left. */
  const said = new Map(), chosen = new Map();
  /* What was read last: a page drawn again (a resize, a return) shows it at once and reads behind it. */
  const kept = new Map();

  class Stop extends Error {}
  const must = (answer, lost = 'The answer was lost. Check what is there and try again.') => {
    if (answer.ok) return answer.data;
    throw new Stop(answer.data?.detail || answer.data?.title || lost);
  };

  /* ---- What is there ---- */

  async function read(id) {
    const panels = await get('/integrations');
    if (!panels.ok) return { id, problem: 'Connections unavailable. Try again.' };
    const services = (panels.data?.integrations || []).filter(i => i.configured !== false);
    const group = new Map((panels.data?.types || []).map(t => [t.type, t.group]));
    for (const i of services) i.group ||= group.get(i.type);
    const service = services.find(i => i.id === id);
    if (!takes(service)) return { id, absent: true };
    const f = { id, service, services, name: service.name || service.type, guide: GUIDES[service.type] };
    return Object.assign(f, await f.guide.read(f));
  }
  /* What was chosen on the page, kept while it is redrawn. */
  function choice(f) {
    let c = chosen.get(f.id);
    if (!c) chosen.set(f.id, c = f.guide.draft(f));
    f.guide.settle?.(f, c);
    return c;
  }
  const by = (f, group) => f.services.filter(i => i.group === group);
  const allowed = (i, action) => !!i?.actions?.some(a => a.id === action && a.access === 'act');
  /* The permissions a switch still needs, of [service, action, what it lets Singularr do]. */
  const missing = list => list.filter(([i, action]) => i?.actions?.some(a => a.id === action) && !allowed(i, action)).map(([i, action, label]) => ({ i, action, label }));
  const permissions = list => (list.length ? html`<div class="tk-allow"><h4>Singularr needs your permission to</h4><ul>${list.map(x => html`<li>${x.label}</li>`)}</ul></div>` : '');
  /* Gives them, as a part of a run: nothing where nothing is missing. */
  const granting = (list, label = 'Give Singularr the permissions listed') => (list.length ? [{ label, work: async () => {
    const asks = new Map();
    for (const n of list) asks.set(n.i.id, { ...(asks.get(n.i.id) || {}), [n.action]: 'act' });
    for (const [id, actions] of asks) must(await MQ.send('PATCH', '/integrations/' + encodeURIComponent(id), { actions }));
  } }] : []);

  /* ---- What the service does by itself: turned off there with the switch, and on again on the way back ---- */

  const own = id => `/takeovers/${encodeURIComponent(id)}`;
  /* Its parts, what Singularr turned off of them and the permission for that. null: it does not answer. */
  const work = async id => { const r = await get(own(id) + '/work'); return r.ok ? r.data : null; };
  const parts = f => (f.work?.parts || []).filter(p => p.on);
  /* Those the switch turns off: what the guide proposes (pre), until a person ticks or unticks one. */
  const going = (f, c, pre) => parts(f).filter(p => c.off?.[p.id] ?? pre(p));
  const switching = f => [f.service, f.work?.action, `turn ${f.name}'s own work off, and on again on the way back`];
  const offList = (f, c, pre, note, why = () => '') => html`<fieldset class="tk-who tk-off"><legend>Turn off in ${f.name}</legend>${parts(f).map(p => { const more = [why(p), p.also].filter(Boolean).join('. '); return html`<label class="tk-option">
    <input type="checkbox" data-off="${p.id}"${raw(c.off?.[p.id] ?? pre(p) ? ' checked' : '')}> <span>${p.name}${more ? html`<small>${more}</small>` : ''}</span></label>`; })}${note ? html`<p>${note}</p>` : ''}</fieldset>`;
  const turnOff = (f, list, label = `Turn off in ${f.name}: ${some(list.map(p => p.name))}`) => (list.length ? [{ label, work: async () => { must(await MQ.send('POST', own(f.id) + '/pause', { parts: list.map(p => p.id) })); } }] : []);
  const turnOn = (f, label = `Turn on again in ${f.name}: ${some(f.work?.kept || [])}`) => (f.work?.kept?.length ? [...granting(missing([switching(f)]), `Give Singularr the permission in ${f.name}`),
    { label, work: async () => { must(await MQ.send('POST', own(f.id) + '/resume')); } }] : []);

  /* One run: its parts one after the other, each shown with how it went. A part that fails stops the run; what is
     done stays done, and the same button goes on from there. */
  async function run(f, title, parts, done) {
    if (runs.has(f.id)) return;
    const r = { title, parts: parts.map(p => ({ label: p.label, state: 'waiting', note: '', pct: null })), watch: new Set() };
    const tell = () => { for (const w of r.watch) w(r); };
    const stay = e => { e.preventDefault(); e.returnValue = ''; };
    runs.set(f.id, r);
    addEventListener('beforeunload', stay);
    let failed = '';
    try {
      dispatchEvent(new CustomEvent('mq:takeover', { detail: f.id }));
      for (const [i, p] of parts.entries()) {
        const row = r.parts[i];
        row.state = 'running';
        tell();
        try { row.note = await p.work((pct, note) => { row.pct = pct; row.note = note; tell(); }) || ''; } catch (e) {
          row.state = 'failed';
          row.note = e instanceof Stop ? e.message : 'Something went wrong. Check what is there and try again.';
          failed = row.label;
          if (!(e instanceof Stop)) console.error(e);
          break;
        }
        row.state = 'done';
        row.pct = null;
        tell();
      }
    } finally {
      removeEventListener('beforeunload', stay);
      runs.delete(f.id);
    }
    /* What was ticked for this run is settled: what is still on there is proposed anew. */
    delete chosen.get(f.id)?.off;
    said.set(f.id, { failed, text: failed ? `Stopped. What is ticked below is done and stays.` : done(), parts: r.parts, left: r.left });
    dispatchEvent(new CustomEvent('mq:takeover', { detail: f.id }));
  }

  /* ---- The page ---- */

  const STATE = { waiting: ['clock', 'Waiting'], running: ['refresh', 'Running'], done: ['check', 'Done'], failed: ['alert', 'Stopped'] };
  const partsList = parts => html`<ol class="tk-run">${parts.map(p => html`<li data-state="${p.state}">${icon(STATE[p.state][0], 'mq-icon--sm')}
    <div><b>${p.label}</b><span class="sr">${STATE[p.state][1]}</span>${p.pct != null && p.state === 'running' ? MQ.progress(p.pct, 'info', p.note) : p.note ? html`<small>${p.note}</small>` : ''}</div></li>`)}</ol>`;
  const row = (what, detail, to, label) => html`<li><b>${what}</b><small>${detail}</small>${to ? html`<a class="mq-link" href="${to}">${label}</a>` : ''}</li>`;
  const button = (act, label, primary, off) => html`<button type="button" class="mq-btn${primary ? ' mq-btn--primary' : ''}" data-act="${act}"${raw(off ? ' disabled' : '')}>${label}</button>`;
  const pick = (value, label, now) => html`<option value="${value}"${raw(value === now ? ' selected' : '')}>${label}</option>`;
  const some = (list, n = 4) => words([...list.slice(0, n), ...(list.length > n ? [`${list.length - n} more`] : [])]);
  /* Something the switch needs: its state, and where to set it right. */
  const check = t => html`<li data-check="${t.id}" data-ok="${String(t.ok)}">${icon(t.ok ? 'check' : t.wait ? 'clock' : 'alert', 'mq-icon--sm')}<span>${t.ok ? t.yes : t.no}</span>${!t.ok && t.href ? html`<a class="mq-link" href="${t.href}">${t.label}</a>` : ''}</li>`;

  const WORD = { done: 'Done', now: 'Next', open: 'Open', later: 'Later' };
  /* How the last run ended. */
  const ended = r => (r ? html`<section class="mq-panel tk-said" data-failed="${String(!!r.failed)}" role="status"><p>${icon(r.failed ? 'alert' : 'check', 'mq-icon--sm')}<b>${r.text}</b></p>${r.failed ? partsList(r.parts) : ''}</section>` : '');
  const draw = f => {
    const head = f.guide.head(f);
    return html`<div class="tk" data-takeover="${f.id}"><header class="tk-head"><a class="mq-link" href="#tab=integrations&view=paths">Who does what</a>
        <h2 tabindex="-1">${head.title}</h2>
        <p>${head.text}</p></header>
      ${ended(said.get(f.id))}
      <ol class="tk-steps">${f.guide.steps(f).map((s, i) => html`<li class="mq-panel tk-step" data-step="${s.id}" data-state="${s.state}">
        <div class="tk-num" aria-hidden="true">${s.state === 'done' ? icon('check', 'mq-icon--sm') : i + 1}</div>
        <div class="tk-main"><h3 tabindex="-1"><span class="sr">Step ${i + 1}, ${WORD[s.state]}: </span>${s.title}</h3>${s.short ? html`<p class="tk-short">${s.short}</p>` : ''}
          ${(['now', 'open'].includes(s.state) || s.stay) && s.body ? html`<div class="tk-body">${s.body()}</div>${s.foot ? html`<div class="tk-foot">${s.foot()}</div>` : ''}` : ''}</div></li>`)}</ol></div>`;
  };
  const plain = (title, text, foot, run) => html`<div class="tk"><header class="tk-head"><a class="mq-link" href="#tab=integrations&view=paths">Who does what</a><h2 tabindex="-1">${title}</h2><p>${text}</p></header>${ended(run)}<div class="tk-foot">${foot}</div></div>`;

  /* Draws the guide into a slot for as long as the slot stands. */
  function mount(slot, id) {
    let f = kept.get(id) || null, ticket = 0, drawn = '';
    const here = () => slot.isConnected && MQ.hash.get('view') === 'takeover' && MQ.hash.get('from') === id;
    const progress = r => {
      if (!here()) { r.watch.delete(progress); return; }
      const old = $('.tk-run', slot);
      if (old && drawn === '') { old.replaceWith(MQ.el(partsList(r.parts))); return; }
      drawn = '';
      slot.innerHTML = String(html`<div class="tk"><header class="tk-head"><h2 tabindex="-1">${r.title}</h2><p>Keep this page open until it is done.</p></header>
        <section class="mq-panel tk-said" aria-live="polite">${partsList(r.parts)}</section></div>`);
      $('h2', slot).focus({ preventScroll: true });
    };
    async function show(focus) {
      const running = runs.get(id);
      if (running) { running.watch.add(progress); progress(running); return; }
      const mine = ++ticket;
      if (f && !drawn) paint(false);
      else if (!f) slot.innerHTML = String(html`<p class="tk-wait" role="status">Reading what is there…</p>`);
      const next = await read(id);
      if (mine !== ticket || !here() || runs.has(id)) return;
      f = next;
      if (f.absent || f.problem) kept.delete(id);
      else kept.set(id, f);
      paint(focus);
    }
    function paint(focus) {
      const again = html`<button type="button" class="mq-btn mq-btn--primary" data-act="again">Try again</button>`;
      const text = String(f.absent ? plain('Nothing to take over here', 'Connect the service that does the job today first. Singularr can take over from Radarr, Sonarr, Seerr, Bazarr, Maintainerr, Cleanuparr and Tautulli.', html`<a class="mq-btn mq-btn--primary" href="#tab=integrations">Services</a>`)
        : f.problem ? plain(f.name ? `${f.name} could not be read` : 'Not available now', f.problem, html`${again}${f.service ? html`<a class="mq-btn" href="#tab=integrations&open=${encodeURIComponent(id)}">Check the connection</a>` : ''}`, said.get(id)) : draw(f));
      if (text !== drawn || !slot.firstElementChild) slot.innerHTML = drawn = text;
      if (focus) ($('.tk-said', slot) ? $('.tk-head h2', slot) : $('[data-state="now"] h3', slot) || $('h2', slot))?.focus({ preventScroll: true });
    }
    slot.onclick = async e => {
      const b = e.target.closest('[data-act]');
      if (!b || b.disabled || !f) return;
      if (b.dataset.act === 'again') { b.disabled = true; await show(true); return; }
      said.delete(id);
      await f.guide?.acts[b.dataset.act]?.(f, f.problem ? null : choice(f), b);
    };
    slot.onchange = async e => {
      const t = e.target, c = f && !f.problem && !f.absent ? choice(f) : null;
      const did = c && f.guide.change?.(f, c, t, slot);
      if (!did) return;
      drawn = null;
      const [name, value] = Object.entries(t.dataset)[0] || [];
      const back = () => name && $(`[data-${name.replace(/[A-Z]/g, x => '-' + x.toLowerCase())}="${CSS.escape(value)}"]`, slot)?.focus({ preventScroll: true });
      if (did === 'draw') paint(false);
      if (did === 'read') { slot.setAttribute('aria-busy', 'true'); await show(false); slot.removeAttribute('aria-busy'); }
      back();
    };
    const heard = e => {
      if (!slot.isConnected) { removeEventListener('mq:takeover', heard); return; }
      if (e.detail === id && here()) show(true);
    };
    addEventListener('mq:takeover', heard);
    show(false);
  }

  /* ---- Where it is offered ---- */

  const KEY = 'mq:takeover:later';
  const later = () => { try { return JSON.parse(localStorage.getItem(KEY) || '[]'); } catch { return []; } };
  const notNow = id => { try { localStorage.setItem(KEY, JSON.stringify([...new Set([...later(), id])])); } catch { /* the notice comes again */ } };
  /* The services that do a job Singularr could do, and those that do one beside it: each with its job in a word and
     where the guide starts. */
  function offers(model) {
    if (!may() || !model) return [];
    return model.jobs.flatMap(j => {
      const job = j.label.toLowerCase();
      if (j.takeover) return [{ id: j.takeover.id, name: j.takeover.name, job, plays: j.id === 'plays', href: j.takeover.href }];
      return (j.doers || []).filter(d => d.guide && d.attention).map(d => ({ id: d.by, name: d.name, job, both: true, href: d.guide }));
    });
  }
  /* What stands here was seen: no page says it again in passing. */
  const remember = ids => {
    try {
      const seen = JSON.parse(localStorage.getItem('mq:takeover:seen') || '[]');
      localStorage.setItem('mq:takeover:seen', JSON.stringify([...new Set([...seen, ...ids])]));
    } catch { /* it may be said once more */ }
  };
  /* Above the services: who still does a job here that Singularr can take over. */
  function notice(slot, model) {
    const rows = offers(model).filter(o => !later().includes(o.id));
    if (rows.length) remember(rows.map(o => o.id));
    const one = o => html`<div data-offer="${o.id}"><span>${o.plays ? html`<b>${o.name}</b> keeps your play history, and so does Singularr. Once Singularr has copied it, ${o.name} can go.`
      : o.both ? html`<b>${o.name}</b> does your ${o.job}, and so does Singularr. One is enough: the guide turns it off in ${o.name}, with a way back.`
      : html`<b>${o.name}</b> does your ${o.job}. Singularr can take that over step by step, with a way back.`}</span>
      <a class="mq-btn mq-btn--sm" href="${o.href}">See how</a><button type="button" class="mq-btn mq-btn--sm mq-btn--ghost" data-later="${o.id}" aria-label="Not now: ${o.name}">Not now</button></div>`;
    /* Several share one line: the page that says who does what has the way in to each. */
    const all = () => html`<div data-offer="all"><span><b>${words(rows.map(o => o.name))}</b> do jobs Singularr can do itself. It can take each one over step by step, with a way back.</span>
      <a class="mq-btn mq-btn--sm" href="#tab=integrations&view=paths">See who does what</a><button type="button" class="mq-btn mq-btn--sm mq-btn--ghost" data-later="${rows.map(o => o.id).join(' ')}">Not now</button></div>`;
    slot.innerHTML = String(rows.length ? html`<section class="mq-callout tk-offer" aria-label="Jobs Singularr can take over">${rows.length > 1 ? all() : one(rows[0])}</section>` : '');
    slot.onclick = e => {
      const b = e.target.closest('[data-later]');
      if (!b) return;
      for (const id of b.dataset.later.split(' ')) notNow(id);
      notice(slot, model);
    };
  }
  MQ.takeover = { mount, href, may, takes, notice, remember, add, running: id => runs.has(id),
    kit: { Stop, must, get, num, many, words, by, missing, permissions, granting, choice, chosen, run, row, button, pick, some, check,
      work, parts, going, switching, offList, turnOff, turnOn } };
})();
