/* Notifications: the Settings panel that adds, changes, tests and removes notification channels.
   The server describes each type of channel with its fields and each event with its group
   (GET /api/v1/notifications), so every form is drawn from that answer and a new type needs no
   change here. Secrets are write-only: a form shows whether one is set and sends it only when a new
   one is typed. A saved secret goes only to the destination it was saved for: once a destination
   setting of a saved channel changes, each saved secret is asked for again. A device turns itself on
   from its own browser (js/device.js), so no form adds one. The demo draws an empty
   list with the types and events of data/notify.json and sends nothing.

   MQ.notify = { panel(slot) -> open(id), add() } */
(() => {
  'use strict';
  const { html, raw, icon, fmt, $, $$ } = MQ;

  /* A channel's state and a delivery's result in the status vocabulary. */
  const STATE = { ok: ['ok', 'Healthy'], failing: ['failed', 'Failed'], off: ['declined', 'Disabled'], new: ['approved', 'Enabled'] };
  const RESULT = { sent: ['ok', 'Accepted'], failed: ['failed', 'Failed'], pending: ['queued', 'Queued'], sending: ['searching', 'Working'] };
  const ORDER = { failing: 0, ok: 1, new: 2, off: 3 };
  const KIND_ALL = 'all';
  /* When a channel is told. What waits arrives as one message. */
  const WHEN = [{ id: 'now', label: 'At once' }, { id: 'quiet', label: 'Quiet hours' }, { id: 'daily', label: 'Once a day' }];
  const WAITS = { quiet: 'What happens in between arrives as one message at the end.', daily: 'Everything since the last message, in one message.' };
  const whenOf = r => r?.daily ? 'daily' : r?.quiet ? 'quiet' : 'now';
  const whenWords = r => r?.daily ? `Daily at ${r.daily}` : r?.quiet ? `Quiet ${r.quiet.from} to ${r.quiet.to}` : '';

  let data = null;
  let host = null;
  /* This device (js/device.js): whether it is on, and which channel is its own. */
  let here = null;

  const mono = label => html`<span class="st-mono">${fmt.initials(label).slice(0, 2)}</span>`;
  const typeOf = id => (data?.types || []).find(t => t.type === id);
  const problem = r => r.data?.detail || r.data?.title || (r.status ? `Status ${r.status}` : 'No answer');

  async function load() {
    if (!MQ.live) return MQ.data('notify.json');
    const r = await MQ.send('GET', '/notifications');
    if (r.ok && Array.isArray(r.data?.channels)) return r.data;
    throw new Error(problem(r));
  }

  /* --------------------------------------------------------------- the panel */
  async function panel(slot) {
    host = slot;
    try {
      data = await load();
      here = await MQ.device.state(data.channels);
    } catch (e) {
      const restore = document.activeElement === $('[data-nt-log]', slot);
      slot.innerHTML = String(MQ.callout("Couldn't load Notifications", '', 'bad', html`<button type="button" class="mq-btn mq-btn--sm" data-nt-retry data-tip="${String(e.message || e)}">${icon('refresh', 'mq-icon--sm')}Retry</button>`));
      $('[data-nt-retry]', slot).addEventListener('click', () => panel(slot));
      if (restore) $('[data-nt-retry]', slot).focus();
      return open;
    }
    const restore = document.activeElement === $('[data-nt-log]', slot);
    draw(slot);
    if (restore) $('[data-nt-log]', slot).focus({ preventScroll: true });
    return open;
  }

  /* Which events a channel hears, in a line: a count, and the groups. */
  function subscriptions(c) {
    const ids = new Set(c.events || []);
    if (!ids.size) return html`<span class="faint">None</span>`;
    const all = (data.events || []).length;
    const groups = (data.groups || []).filter(g => (data.events || []).some(e => e.group === g.id && ids.has(e.id))).map(g => g.label);
    const kinds = (c.kinds || []).map(k => (data.kinds || []).find(x => x.id === k)?.label || k);
    const libraries = (c.rules?.libraries || []).map(id => (data.libraries || []).find(x => x.id === id)?.label || id);
    const people = c.rules?.people || [];
    return html`<span class="mq-cell-two"><span>${MQ.join([ids.size === all ? 'All events' : MQ.plural(ids.size, 'event'), whenWords(c.rules)], ' · ')}</span><small>${MQ.join([groups.join(', '), kinds.join(', '), libraries.join(', '), people.length ? `Requests from ${people.join(', ')}` : ''], ' · ')}</small></span>`;
  }

  const stateOf = c => { const [key, label] = STATE[c.state] || STATE.new; return MQ.stateDot(key, label); };
  const resultOf = d => {
    const [key, label] = RESULT[d.state] || ['queued', d.state];
    return html`<span data-tip="${d.state === 'pending' && d.nextAt ? `Next attempt ${fmt.datetime(d.nextAt)}` : d.attempts > 1 ? `${d.attempts} attempts` : ''}">${MQ.stateDot(key, label)}</span>`;
  };
  const lastOf = c => {
    const d = c.lastDelivery;
    if (!d) return html`<span class="faint">Never</span>`;
    return html`<span class="mq-cell-two"><span data-tip="${fmt.datetime(d.finishedAt || d.at)}">${fmt.rel(d.finishedAt || d.at)}</span><small>${d.label}</small></span>`;
  };

  const replayLogs = new WeakMap();
  const queueing = new Set();
  const logColumns = (withChannel, rows) => [
    { key: 'at', label: 'Time', type: 'rel', width: '96px', m: 'side' },
    ...(withChannel ? [{ key: 'channelName', label: 'Channel', m: 'hide', width: '18%' }] : []),
    { key: 'headline', label: 'Message', m: 'main' },
    { key: 'state', label: 'Result', width: '116px', m: 'hide', value: d => d.state, render: resultOf },
    { key: 'detail', label: 'Answer', m: 'sub', cls: 'c-dim', render: d => d.detail || '' },
    ...(rows.some(d => d.replay) ? [{
      key: 'replay', label: 'Replay', width: '94px', sort: false,
      render: d => d.replay ? html`<button type="button" class="mq-btn mq-btn--sm" data-nt-replay="${d.replay.deliveryId}" aria-label="Replay ${d.headline}" data-tip="Replay once using the saved signing secret and original delivery ID">Replay</button>` : '',
    }] : []),
  ];

  function replayButtons(root, rows, table) {
    root.tabIndex = -1;
    root.setAttribute('role', 'region');
    root.setAttribute('aria-label', 'Delivery log');
    replayLogs.set(root, { rows, table });
    const byId = new Map(rows.filter(d => d.replay).map(d => [d.replay.deliveryId, d]));
    root.addEventListener('click', e => {
      const trigger = e.target.closest('[data-nt-replay]');
      if (!trigger || trigger.disabled) return;
      const row = byId.get(trigger.dataset.ntReplay);
      if (!row?.replay || queueing.has(row.replay.deliveryId)) return;
      const ticket = row.replay;
      let dismissed = false;
      const dlg = MQ.dialog({
        title: 'Replay this webhook?',
        onClose: () => {
          dismissed = true;
          // A retired ticket has no opener. Keep keyboard navigation in this
          // log, including after sorting or a panel refresh.
          if (trigger.disabled || !trigger.isConnected) {
            const drawer = root.closest('[role="dialog"]');
            queueMicrotask(() => {
              const log = drawer ? root : host && $('[data-nt-log]', host);
              if (log?.isConnected && !log.closest('[inert]') &&
                  (document.activeElement === document.body || document.activeElement === drawer)) {
                log.focus({ preventScroll: true });
              }
            });
          }
        },
        body: html`<p>Send “${row.headline}” to ${row.channelName} one more time using the saved subscription.</p>
          <p>The receiver may already have processed it. It should ignore duplicates with delivery ID ${ticket.deliveryId}.</p>
          <p class="st-err" data-nt-err="replay" role="alert"></p>`,
        foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-nt-confirm-replay>Queue replay</button>`,
      });
      const confirm = $('[data-nt-confirm-replay]', dlg.el);
      confirm.addEventListener('click', async () => {
        if (confirm.disabled || trigger.disabled || !row.replay || queueing.has(ticket.deliveryId)) return;
        queueing.add(ticket.deliveryId);
        confirm.disabled = true;
        trigger.disabled = true;
        const result = await MQ.send('POST', `/notifications/deliveries/${encodeURIComponent(ticket.deliveryId)}/replay`, ticket);
        queueing.delete(ticket.deliveryId);
        const queued = result.status === 202;
        if (queued || result.status === 409) {
          // Sorting rebuilds the actions from the rows. Retire the ticket in
          // every open log without replacing a form that may have unsaved edits.
          for (const el of $$('[data-nt-log], [data-nt-mine]')) {
            const log = replayLogs.get(el);
            const match = log?.rows.find(d => d.replay?.deliveryId === ticket.deliveryId);
            if (!match) continue;
            delete match.replay;
            if (queued) Object.assign(match, { state: 'pending', detail: null, finishedAt: null, nextAt: null, status: null });
            log.table.update(log.rows);
          }
        }
        if (!queued) {
          const message = result.ok ? 'No confirmation received. Refresh the delivery log.' : problem(result);
          if (dismissed || !dlg.el.isConnected) MQ.toast(html`Replay unconfirmed. ${message}`, 'bad');
          else $('[data-nt-err="replay"]', dlg.el).textContent = message;
          if (result.status !== 409) confirm.disabled = trigger.disabled = false;
          else await refresh();
          return;
        }
        if (!dismissed) dlg.close();
        MQ.toast('Replay queued', 'ok');
        await refresh();
      });
    });
  }

  /* This device: on or off, and why it cannot be. */
  function drawDevice(el) {
    const off = MQ.live ? '' : MQ.off();
    const c = here.channel;
    const state = here.blocked ? MQ.stateDot('failed', 'Blocked') : here.why ? '' : c?.state === 'failing' ? MQ.stateDot('failed', 'Failed') : here.on ? MQ.stateDot('ok', 'On') : MQ.stateDot('declined', 'Off');
    const button = (key, label, cls = '') => html`<button type="button" class="mq-btn ${cls}" data-nt-here="${key}"${off}>${label}</button>`;
    el.innerHTML = String(html`<div class="mq-panel nt-device">
      ${icon('bell')}<div class="nt-device-words"><b>Notifications on this device</b><small>${here.why || here.name}</small></div>${state}
      <div class="nt-device-actions">${MQ.device.install.offered() ? button('install', 'Install app') : ''}${here.why ? '' : here.on ? html`${button('test', 'Test')}${button('off', 'Turn off')}` : button('on', 'Turn on')}</div></div>`);
  }

  const HERE = {
    async on() {
      const why = await MQ.device.turnOn();
      if (why === null) return;
      if (why) MQ.toast(html`Not turned on <span class="muted">${why}</span>`, 'bad');
      else MQ.toast('Notifications turned on', 'ok');
    },
    async off() {
      const why = await MQ.device.turnOff(here.channel);
      if (why) MQ.toast(html`Not turned off <span class="muted">${why}</span>`, 'bad');
      else MQ.toast('Notifications turned off', 'ok');
    },
    async test() {
      const r = await MQ.send('POST', `/notifications/channels/${encodeURIComponent(here.channel.id)}/test`);
      const t = r.data || {};
      if (r.ok && t.ok) MQ.toast('Test sent', 'ok');
      else MQ.toast(html`Test failed <span class="muted">${r.ok ? t.detail || `Status ${t.status}` : problem(r)}</span>`, 'bad');
    },
    install: () => MQ.device.install.ask(),
  };

  async function onDevice(e) {
    const b = e.target.closest('[data-nt-here]');
    if (!b || b.disabled || b.getAttribute('aria-disabled') === 'true') return;
    const el = e.currentTarget;
    for (const x of $$('[data-nt-here]', el)) x.disabled = true;
    await HERE[b.dataset.ntHere]();
    await refresh();
    /* The button that was pressed is gone: the next one takes its place for the keyboard. */
    if (document.activeElement === document.body) $('[data-nt-here]', host)?.focus();
  }

  addEventListener('mq:installable', () => {
    const el = host && $('[data-nt-device]', host);
    if (el && here) drawDevice(el);
  });

  function draw(slot) {
    const channels = data.channels || [];
    /* On the owner's desktop this is the one home of every notice: what you hear first, then what the people who ask hear. */
    const whole = MQ.requestSiteHome() && MQ.requestAdmin;
    slot.innerHTML = String(whole ? html`<section class="nt-part"><h2>You</h2><p>What Singularr tells you about downloads, files and problems.</p>
        <div data-nt-device></div><div data-nt-channels></div><div class="nt-log" data-nt-log></div></section>
      <section class="nt-part"><h2>People who request</h2><p>What someone hears about a request made in Singularr.${MQ.workspace?.requestsBy && MQ.workspace.requestsBy !== 'singularr' ? ` ${MQ.requestsOwner()} tells people about requests made there.` : ''}</p>
        <div data-nt-people></div><div data-nt-told></div></section>` :
      html`<div data-nt-device></div><div data-nt-channels></div><div data-nt-people></div><div class="nt-log" data-nt-log></div>`);
    if (whole) MQ.requestAdmin.people($('[data-nt-told]', slot));
    drawDevice($('[data-nt-device]', slot));
    $('[data-nt-device]', slot).addEventListener('click', onDevice);
    MQ.table($('[data-nt-channels]', slot), {
      id: 'nt-channels', rows: channels, toolbar: 'mini', title: 'Channels', pageSize: 0, sticky: false, api: 'GET /api/v1/notifications',
      empty: { title: 'No channels', icon: 'bell' },
      columns: [
        { key: 'name', label: 'Channel', always: true, m: 'main', width: '28%', render: c => html`<span class="st-int">${mono(c.typeLabel || c.type)}<span class="mq-cell-two"><b>${c.name}</b><small>${MQ.join([c.typeLabel, c.destination, MQ.device.mine(c) ? 'This device' : ''], ' · ')}</small></span></span>` },
        { key: 'events', label: 'Events', m: 'sub', value: c => (c.events || []).length, render: subscriptions },
        { key: 'state', label: 'State', m: 'side', width: '120px', value: c => ORDER[c.state] ?? 9, render: stateOf },
        { key: 'last', label: 'Last delivery', m: 'hide', width: '140px', value: c => c.lastDelivery?.finishedAt || c.lastDelivery?.at || '', render: lastOf },
      ],
      onRow: c => open(c.id),
    });
    MQ.requestMail?.panel($('[data-nt-people]', slot), () => { const mail = typeOf('email'); if (mail) create(mail); });
    const log = MQ.table($('[data-nt-log]', slot), {
      id: 'nt-log', rows: data.deliveries || [], toolbar: 'mini', title: 'Deliveries', pageSize: 0, sticky: false, api: 'GET /api/v1/notifications/deliveries',
      empty: { title: 'No deliveries', icon: 'clock' },
      columns: logColumns(true, data.deliveries || []),
    });
    replayButtons($('[data-nt-log]', slot), data.deliveries || [], log);
  }

  async function refresh() {
    if (host) await panel(host);
  }

  /* ---------------------------------------------------------------- the form */
  /* The kit's fields of a type, with what a saved channel holds. A secret shows only whether it is set. */
  function fieldsOf(type, channel) {
    const empty = f => (f.type === 'list' ? [] : f.type === 'number' ? null : '');
    const name = { key: 'name', label: 'Name', type: 'text', required: true, editable: true, source: 'default', value: channel ? channel.name : type.label };
    return [name, ...(type.fields || []).map(f => ({
      key: f.key, label: f.label, type: f.type, required: f.required, help: f.help || '', placeholder: f.placeholder || '', options: f.options,
      editable: true, source: 'default', destination: !!f.destination,
      value: f.secret ? '' : channel ? channel.settings?.[f.key] ?? empty(f) : f.default ?? empty(f),
      set: f.secret ? !!channel?.secrets?.[f.key] : undefined,
    }))];
  }

  /* A destination setting as the server compares it: an address by its scheme, host, port, path and query; a host
     or a choice in lower case. A closing dot stays: `name.` is another host than `name`. */
  function where(v) {
    const text = String(v ?? '').trim();
    try {
      const u = new URL(text);
      if (u.protocol === 'http:' || u.protocol === 'https:') {
        return `${u.protocol}//${u.hostname}:${u.port || (u.protocol === 'https:' ? 443 : 80)}${u.pathname.replace(/\/+$/, '')}${u.search}`;
      }
    } catch { /* not an address */ }
    return text.toLowerCase();
  }

  /* The key that set a channel's destination (`key:<id>:<name>`), or null when the owner did, or a key with full
     control (`key:<id>+full:<name>`). Singularr sends to a
     key's destination only at a public address until the owner saves it. */
  function setByKey(channel) {
    const by = String(channel?.destinationBy || 'user:');
    if (by.startsWith('user:') || /^key:\d+\+full:/.test(by)) return null;
    const rest = by.replace(/^key:/, '');
    const name = /^\d+:/.test(rest) ? rest.slice(rest.indexOf(':') + 1) : rest;
    return name.trim();
  }

  const AGAIN = 'Required for a new destination';

  /* A saved channel whose destination moves needs its saved secrets again: each one left empty says so, and says
     nothing once the destination is back or the secret is typed. An untouched form says nothing. */
  function askAgain(el, channel) {
    if (!channel) return;
    const rows = $$('.st-row', el).filter(r => r._f);
    const reads = r => MQ.cfg.TYPES[r._f.type]?.read(r) ?? '';
    const typed = r => String(reads(r)).trim() !== '';
    const moved = rows.some(r => r._f.destination && (r._f.type === 'secret' ? typed(r) : where(reads(r)) !== where(r._first)));
    for (const r of rows) {
      const ask = moved && r._f.type === 'secret' && r._f.set && !r._f.destination && !typed(r) && !$('input', r)?.disabled;
      if (ask) {
        $('.st-err', r).textContent = AGAIN;
        r.dataset.invalid = '1';
        r.dataset.ntAgain = '1';
      } else if (r.dataset.ntAgain) {
        $('.st-err', r).textContent = '';
        r.removeAttribute('data-invalid');
        delete r.dataset.ntAgain;
      }
    }
  }

  function eventsBox(chosen) {
    const on = new Set(chosen);
    return html`<div class="nt-events">${(data.groups || []).map(g => {
      const list = (data.events || []).filter(e => e.group === g.id);
      if (!list.length) return '';
      return html`<fieldset class="nt-group" data-nt-group="${g.id}"><legend><span>${g.label}</span><button type="button" class="mq-btn mq-btn--ghost mq-btn--sm" data-nt-all="${g.id}">Select all</button></legend>
        <div class="st-checklist">${list.map(e => html`<label class="st-checkrow"><input type="checkbox" class="mq-check" value="${e.id}"${raw(on.has(e.id) ? ' checked' : '')}><span>${e.label}</span></label>`)}</div></fieldset>`;
    })}</div>`;
  }

  /* "Select all" turns into "Clear" when the whole group is on. */
  function syncGroups(el) {
    for (const g of $$('.nt-group', el)) {
      const boxes = $$('input[type="checkbox"]', g);
      const all = boxes.length && boxes.every(b => b.checked);
      const btn = $('[data-nt-all]', g); if (btn) btn.textContent = all ? 'Clear' : 'Select all';
      const why = $('.st-err', g); if (why && boxes.some(b => b.checked)) why.textContent = '';
    }
  }

  /* What a rule chooses from, with what a saved channel names and the list no longer holds. */
  const choices = (list, saved) => [...list, ...saved.filter(id => !list.some(x => x.id === id)).map(id => ({ id, label: id }))];
  const libraryChoices = r => choices(data.libraries || [], r.libraries || []);
  const peopleChoices = r => choices((data.people || []).map(id => ({ id, label: id })), r.people || []);

  /* Libraries or people: every box is ticked until the owner narrows it, and a new one then counts too. */
  function pickBox(key, label, list, saved) {
    if (list.length < 2 && !saved.length) return '';
    const on = new Set(saved.length ? saved : list.map(x => x.id));
    return html`<fieldset class="nt-group nt-pick" data-nt-pick="${key}"><legend><span>${label}</span><button type="button" class="mq-btn mq-btn--ghost mq-btn--sm" data-nt-all>Select all</button></legend>
      <div class="st-checklist">${list.map(x => html`<label class="st-checkrow"><input type="checkbox" class="mq-check" value="${x.id}"${raw(on.has(x.id) ? ' checked' : '')}><span>${x.label}</span></label>`)}</div>
      <p class="st-err" data-nt-err="rules.${key}" role="alert"></p></fieldset>`;
  }

  const clock = (name, label, value) => html`<label>${label} <input type="text" class="mq-input nt-clock" data-nt-clock="${name}" value="${value}" inputmode="numeric" maxlength="5" autocomplete="off" spellcheck="false"></label>`;

  /* When, and about which libraries and people. */
  function rulesBox(r) {
    return html`<section class="nt-section" data-nt-rules><h4>Delivery</h4><div data-nt-when></div>
      <div class="nt-times" data-nt-for="quiet">${clock('from', 'From', r.quiet?.from || '22:00')}${clock('to', 'to', r.quiet?.to || '07:00')}</div>
      <div class="nt-times" data-nt-for="daily">${clock('daily', 'At', r.daily || '08:00')}</div>
      <p class="st-err" data-nt-err="rules.quiet" role="alert"></p><p class="st-err" data-nt-err="rules.daily" role="alert"></p>
      <div data-nt-waits><p class="muted nt-waits"></p><label class="st-checkrow"><input type="checkbox" class="mq-check" data-nt-problems${raw(r.problemsNow === false ? '' : ' checked')}><span>Send problems at once</span></label></div>
      <div class="nt-events nt-picks">${pickBox('libraries', 'Libraries', libraryChoices(r), r.libraries || [])}${pickBox('people', 'Requests from', peopleChoices(r), r.people || [])}</div></section>`;
  }

  /* One form, in a dialog for a new channel and in a drawer for a saved one. */
  function form(type, channel) {
    const readRules = el => {
      const at = name => $(`[data-nt-clock="${name}"]`, el).value.trim();
      const picked = key => {
        const boxes = $$(`[data-nt-pick="${key}"] input`, el);
        return boxes.every(b => b.checked) ? [] : boxes.filter(b => b.checked).map(b => b.value);
      };
      return {
        libraries: picked('libraries'), people: picked('people'), problemsNow: $('[data-nt-problems]', el).checked,
        quiet: when === 'quiet' ? { from: at('from'), to: at('to') } : null, daily: when === 'daily' ? at('daily') : null,
      };
    };
    const fields = fieldsOf(type, channel);
    const g = { id: channel ? `nt-ch-${channel.id}` : 'nt-new', label: '', fields };
    let kind = channel?.kinds?.length === 1 ? channel.kinds[0] : KIND_ALL;
    const rules = channel?.rules || {};
    let when = whenOf(rules);
    const showWhen = el => {
      for (const x of $$('[data-nt-for]', el)) x.hidden = x.dataset.ntFor !== when;
      $('[data-nt-waits]', el).hidden = when === 'now';
      $('.nt-waits', el).textContent = WAITS[when] || '';
    };
    const kinds = [{ id: KIND_ALL, label: 'Movies and shows' }, ...(data.kinds || []).map(k => ({ id: k.id, label: k.label }))];
    const hasSigningKey = type.type === 'webhook' && channel?.secrets?.signingSecret === true;
    /* Saving makes a destination the owner's only when it names it: a box for one that shows, the URL typed again
       for one that is a secret. A type with a fixed service has no destination to set. */
    const dest = (type.fields || []).filter(f => f.destination);
    const shown = dest.some(f => !f.secret);
    const key = dest.length ? setByKey(channel) : null;
    const by = key ? html`API key <b>${key}</b>` : 'an API key';
    const keySet = key === null ? '' : shown
      ? html`<p class="muted nt-by-key" data-nt-by-key>Destination set by ${by}: public addresses only</p>
        <label class="st-checkrow"><input type="checkbox" class="mq-check" data-nt-take><span>Allow private addresses</span></label>`
      : html`<p class="muted nt-by-key" data-nt-by-key>URL set by ${by}: public addresses only until typed again</p>`;
    const markup = html`${MQ.cfg.group(g, { flush: true, bar: false })}
      ${keySet}
      ${hasSigningKey ? html`<label class="st-checkrow"><input type="checkbox" class="mq-check" data-nt-remove-signing><span>Remove signing secret</span></label>` : ''}
      <section class="nt-section"><h4>Events</h4><div data-nt-kinds></div>${eventsBox(channel ? channel.events || [] : [])}<p class="st-err" data-nt-err="events"></p></section>
      ${rulesBox(rules)}
      <div data-nt-result></div>`;
    return {
      markup,
      wire(el) {
        const ctl = MQ.cfg.wire(el, [g], { flush: true, bar: false, onChange: () => askAgain(el, channel) });
        $('[data-nt-kinds]', el).replaceChildren(MQ.seg(kinds, kind, v => { kind = v; }, 'Kind'));
        $('[data-nt-when]', el).replaceChildren(MQ.seg(WHEN, when, v => { when = v; showWhen(el); }, 'When'));
        showWhen(el);
        syncGroups(el);
        el.addEventListener('change', e => {
          if (e.target.closest('.nt-events')) syncGroups(el);
          if (e.target.matches('[data-nt-remove-signing]')) {
            const row = $('[data-key="signingSecret"]', el);
            for (const control of row.querySelectorAll('input, button')) control.disabled = e.target.checked;
            askAgain(el, channel);
          }
        });
        el.addEventListener('click', e => {
          const b = e.target.closest('[data-nt-all]'); if (!b) return;
          const boxes = $$('input[type="checkbox"]', b.closest('.nt-group'));
          const on = !boxes.every(x => x.checked);
          boxes.forEach(x => { x.checked = on; });
          syncGroups(el);
        });
        return ctl;
      },
      /* What the form says now. A secret left empty is left out: the saved one stays. A saved channel's destination
         setting goes only when it changed, or when the owner makes a key's destination theirs: saving a name, events
         or kinds leaves who set the destination as it was. */
      read(el) {
        const values = {};
        for (const r of $$('.st-row', el)) {
          const f = fields.find(x => x.key === r.dataset.key); if (!f) continue;
          r._f = f;
          values[f.key] = MQ.cfg.TYPES[f.type]?.read(r) ?? '';
        }
        const take = !!$('[data-nt-take]', el)?.checked;
        const settings = {};
        for (const f of type.fields || []) {
          const v = values[f.key];
          if (f.key === 'signingSecret' && $('[data-nt-remove-signing]', el)?.checked) {
            settings[f.key] = null;
            continue;
          }
          if (f.secret && !v) continue;
          if (channel && f.destination && !f.secret && !take && where(v) === where(channel.settings?.[f.key] ?? f.default ?? '')) continue;
          settings[f.key] = v;
        }
        return { name: values.name, settings, events: $$('[data-nt-group] input:checked', el).map(x => x.value), kinds: kind === KIND_ALL ? [] : [kind], rules: readRules(el) };
      },
      /* A list with no box ticked would mean every one: it is asked about before anything is sent. */
      missing(el) {
        const none = $$('[data-nt-pick]', el).filter(p => !$('input:checked', p));
        return none.length ? Object.fromEntries(none.map(p => [`rules.${p.dataset.ntPick}`, 'Select at least one'])) : null;
      },
      /* The server's reasons, under the fields they are about. */
      errors(el, errors) {
        $$('.st-err', el).forEach(x => { x.textContent = ''; });
        $$('.st-row', el).forEach(r => { r.removeAttribute('data-invalid'); delete r.dataset.ntAgain; });
        for (const [key, why] of Object.entries(errors || {})) {
          const field = key.startsWith('settings.') ? key.slice(9) : key;
          const row = $$('.st-row', el).find(r => r.dataset.key === field);
          if (row) { $('.st-err', row).textContent = why; row.dataset.invalid = '1'; continue; }
          const other = $(`[data-nt-err="${CSS.escape(field)}"]`, el);
          if (other) other.textContent = why;
        }
      },
    };
  }

  const result = (el, markup) => { $('[data-nt-result]', el).innerHTML = String(markup); };
  const busy = (btn, on) => { if (btn) btn.disabled = on; };

  /* A test message now: the form as it is, or the saved channel when the form is untouched. */
  async function test(el, f, type, channel, btn, dirty) {
    busy(btn, true);
    const v = f.read(el);
    /* A device's address is its browser's: what the form changes is never where a test goes. */
    const saved = channel && (!dirty || type.device);
    const r = saved
      ? await MQ.send('POST', `/notifications/channels/${encodeURIComponent(channel.id)}/test`)
      : await MQ.send('POST', '/notifications/test', { type: type.type, name: v.name, settings: v.settings, ...(channel ? { channel: channel.id } : {}) });
    busy(btn, false);
    if (r.status === 422) { f.errors(el, r.data?.errors); result(el, ''); return; }
    if (!r.ok) { result(el, MQ.callout('Test failed', problem(r), 'bad')); return; }
    f.errors(el, {});
    const t = r.data || {};
    const words = t.detail || (t.status ? `Status ${t.status}` : '');
    result(el, t.ok ? MQ.callout('Test accepted', words, 'ok') : MQ.callout('Not accepted', words, 'bad'));
    if (saved) refresh();
  }

  async function save(el, f, type, channel, btn, done) {
    const missing = f.missing(el);
    if (missing) { f.errors(el, missing); $(`[data-nt-err="${CSS.escape(Object.keys(missing)[0])}"]`, el).scrollIntoView({ block: 'nearest' }); return; }
    busy(btn, true);
    const v = f.read(el);
    const r = channel
      ? await MQ.send('PATCH', `/notifications/channels/${encodeURIComponent(channel.id)}`, v)
      : await MQ.send('POST', '/notifications/channels', { type: type.type, enabled: true, ...v });
    busy(btn, false);
    if (r.status === 422) { f.errors(el, r.data?.errors); return; }
    if (!r.ok) { result(el, MQ.callout('Not saved', problem(r), 'bad')); return; }
    MQ.toast(channel ? 'Channel saved' : 'Channel added', 'ok');
    done();
    await refresh();
  }

  /* The buttons of a form. In the demo nothing is sent or saved. */
  const actions = channel => {
    const off = MQ.live ? '' : MQ.off();
    return html`<button type="button" class="mq-btn" data-nt-test${off}>${icon('bolt', 'mq-icon--sm')}Test</button>${channel ? html`<button type="button" class="mq-btn" data-nt-toggle${off}>${channel.enabled ? 'Disable' : 'Enable'}</button><button type="button" class="mq-btn mq-btn--ghost mq-btn--danger" data-nt-delete${off}>${icon('trash', 'mq-icon--sm')}Delete channel</button>` : ''}<span class="mq-spacer"></span><button type="button" class="mq-btn mq-btn--ghost" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-nt-save${off}>${icon('check', 'mq-icon--sm')}${channel ? 'Save' : 'Add channel'}</button>`;
  };

  function wireActions(el, f, ctl, type, channel, close) {
    el.addEventListener('click', e => {
      const t = e.target.closest('[data-nt-test], [data-nt-save], [data-nt-toggle], [data-nt-delete]');
      if (!t || t.disabled || t.getAttribute('aria-disabled') === 'true') return;
      if (t.matches('[data-nt-test]')) test(el, f, type, channel, t, !!ctl.dirty() || $('[data-nt-remove-signing]', el)?.checked || $('[data-nt-take]', el)?.checked || chosenChanged(el, channel));
      else if (t.matches('[data-nt-save]')) save(el, f, type, channel, t, close);
      else if (t.matches('[data-nt-toggle]')) toggle(channel, close);
      else if (t.matches('[data-nt-delete]')) remove(channel, close);
    });
  }

  /* The events or the kind of a saved channel differ from what is saved. */
  function chosenChanged(el, channel) {
    if (!channel) return true;
    const now = $$('[data-nt-group] input:checked', el).map(x => x.value).sort().join();
    return now !== [...(channel.events || [])].sort().join();
  }

  /* ----------------------------------------------------------- add and open */
  /* Add channel: pick a type, then its form. */
  async function add() {
    if (!data) {
      try { data = await load(); } catch (e) { MQ.toast("Couldn't load Notifications", 'bad'); return; }
    }
    const dlg = MQ.dialog({
      title: 'Add channel', wide: true,
      body: html`<div class="st-catalog"><div class="st-cat-group">${(data.types || []).filter(t => !t.device).map(t => html`<button type="button" class="st-cat" data-nt-type="${t.type}">${mono(t.label)}<span><b>${t.label}</b></span></button>`)}</div></div>`,
      foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button>`,
    });
    dlg.el.addEventListener('click', e => {
      const b = e.target.closest('[data-nt-type]'); if (!b) return;
      dlg.close();
      const type = typeOf(b.dataset.ntType); if (type) create(type);
    });
  }

  function create(type) {
    const f = form(type, null);
    const dlg = MQ.dialog({ title: 'Add channel', wide: true, body: html`<div class="nt-type">${mono(type.label)}<b>${type.label}</b></div>${f.markup}`, foot: actions(null) });
    const ctl = f.wire(dlg.el);
    wireActions(dlg.el, f, ctl, type, null, () => dlg.close());
  }

  /* A saved channel in a drawer: its form, its buttons, its deliveries. */
  async function open(id) {
    if (!data) return;
    const channel = (data.channels || []).find(c => String(c.id) === String(id));
    if (!channel) { MQ.hash.set({ open: null }); return; }
    const type = typeOf(channel.type);
    if (!type) return;
    const f = form(type, channel);
    const [key, label] = STATE[channel.state] || STATE.new;
    const dr = MQ.drawer({
      title: channel.name, sub: MQ.join([channel.typeLabel, channel.destination], ' · '), wide: true, cls: 'st-drawer',
      art: html`<span class="st-mono st-mono--lg">${fmt.initials(channel.typeLabel || channel.type).slice(0, 2)}</span>`,
      head: html`<div class="mq-row st-dhead">${MQ.badge(key, label)}${channel.held ? html`<span class="muted" data-nt-held>${MQ.plural(channel.held.count, 'message')} waiting${channel.held.until ? ` until ${fmt.datetime(channel.held.until)}` : ''}</span>` : ''}</div>`,
      body: html`${f.markup}<h4>Deliveries</h4><div data-nt-mine></div>`,
      foot: actions(channel),
      onClose: () => { MQ.table.unmark?.(); if (MQ.hash.get('open')) MQ.hash.set({ open: null }); },
    });
    if (String(MQ.hash.get('open')) !== String(channel.id)) MQ.hash.set({ open: channel.id });
    const ctl = f.wire(dr.el);
    wireActions(dr.el, f, ctl, type, channel, () => dr.close());
    const rows = MQ.live ? (await MQ.api(`/notifications/deliveries?channel=${encodeURIComponent(channel.id)}&limit=20`))?.deliveries || [] : [];
    const log = MQ.table($('[data-nt-mine]', dr.el), {
      id: 'nt-mine', rows, toolbar: false, pageSize: 0, sticky: false,
      empty: { title: 'No deliveries', icon: 'clock' },
      columns: logColumns(false, rows),
    });
    replayButtons($('[data-nt-mine]', dr.el), rows, log);
  }

  async function toggle(channel, close) {
    const r = await MQ.send('PATCH', `/notifications/channels/${encodeURIComponent(channel.id)}`, { enabled: !channel.enabled });
    if (!r.ok) { MQ.toast(html`Not saved <span class="muted">${problem(r)}</span>`, 'bad'); return; }
    MQ.toast(channel.enabled ? 'Channel disabled' : 'Channel enabled', 'ok');
    close();
    await refresh();
  }

  function remove(channel, close) {
    const dlg = MQ.dialog({
      title: 'Delete this channel?',
      body: html`<p>Its deliveries are deleted with it.</p><p class="st-err" data-nt-err="delete"></p>`,
      foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--danger" data-nt-go>${icon('trash', 'mq-icon--sm')}Delete channel</button>`,
    });
    $('[data-nt-go]', dlg.el).addEventListener('click', async e => {
      e.currentTarget.disabled = true;
      const r = await MQ.send('DELETE', `/notifications/channels/${encodeURIComponent(channel.id)}`);
      if (!r.ok) { e.currentTarget.disabled = false; $('[data-nt-err="delete"]', dlg.el).textContent = problem(r); return; }
      if (MQ.device.mine(channel)) await MQ.device.forget();
      dlg.close();
      close();
      MQ.toast('Channel deleted', 'ok');
      await refresh();
    });
  }

  MQ.notify = { load, panel, add, open };
})();
