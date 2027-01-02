/* Desktop request administration. The API is authoritative for both routes and decisions. */
(() => {
  'use strict';
  const { html, $, $$, raw, icon } = MQ;
  const sections = [
    ['overview', 'Overview'], ['issues', 'Issues'], ['members', 'People'], ['policies', 'Policies'],
    ['portal', 'Request site'], ['migration', 'From Seerr'],
  ].map(([id, label]) => ({ id, label }));
  /* request-site.js, request-policies.js and request-migration.js add theirs. */
  const checks = { overview, issues: (root, status) => issues(root, status), members };
  const link = (href, text, primary = false) => html`<a class="mq-btn${primary ? ' mq-btn--primary' : ''}" href="${href}">${text}</a>`;
  const get = path => MQ.fetchJson('/requests/' + path, { tries: 1, cache: 'no-store' });
  const put = (node, body) => { node.innerHTML = String(body); };
  const option = (value, text, selected) => html`<option value="${value}"${raw(selected ? ' selected' : '')}>${text}</option>`;
  const button = (key, title, primary = false) => html`<button type="button" class="mq-btn${primary ? ' mq-btn--primary' : ''}" data-action="${key}">${title}</button>`;
  /* quiet: what could not be loaded says so without taking the keyboard from where a person is working. */
  function report(node, message, error = false, quiet = false) {
    node.textContent = message;
    node.setAttribute('role', error ? 'alert' : 'status');
    if (error && !quiet) node.focus();
  }
  // Never assume that a timed-out mutation failed or that the next response belongs to this view.
  async function send(method, path, body) {
    const response = await MQ.send(method, '/requests/' + path, body);
    if (!response.ok) throw new Error(response.status === 409 ? response.data?.detail && path !== 'policies' ? response.data.detail :
      'The saved settings or queue changed. Refresh and review the current version before trying again.' :
      response.status === 403 ? 'Owner access is required. Sign in again to continue.' :
      response.status ? response.data?.detail || 'Check your choices and try again.' :
      'The response was lost. Refresh and check the saved result before repeating this action.');
    return response.data;
  }
  function task(root, control, status, work) {
    if (!root.isConnected || root.dataset.busy) return;
    root.dataset.busy = '1';
    control.disabled = true;
    Promise.resolve().then(work).catch(e => {
      if (root.isConnected) report(status, e.message, true);
    }).finally(() => {
      delete root.dataset.busy;
      if (control.isConnected) control.disabled = control.form?.dataset.empty === 'yes';
    });
  }
  /* Who takes new requests, as every page here says it. */
  const seerr = () => (MQ.workspace?.integrations || []).some(i => i.type === 'seerr');
  const label = p => !p.singularrOnly ? seerr() ? 'Seerr' : 'Nobody yet' :
    p.autoEnroll ? p.active ? 'Singularr, for everyone on Plex' : 'Singularr, sign-in paused' : 'Singularr, for people you allow';
  function open(view, area, counts) {
    const root = MQ.el(html`<section class="ra" data-room="${area.id}">
      <div class="ra-title"><div><a href="#tab=overview">Requests</a><h1 tabindex="-1">${area.label}</h1></div>
      <div class="ra-actions">${area.id === 'overview' ? seerr() ? link('#tab=migration', 'From Seerr') : '' :
        area.id === 'members' ? link('#tab=people', 'Request history') : link('#tab=overview', 'Overview')}
      ${area.id !== 'members' ? button('refresh', 'Refresh') : link('#tab=policies', 'Edit policies')}</div></div>
      <p class="ra-report" tabindex="-1" role="status">Loading ${area.label.toLowerCase()}…</p>
      <div class="ra-content"></div></section>`);
    view.replaceChildren(root);
    const content = $('.ra-content', root), status = $('.ra-report', root);
    const refresh = $('[data-action=refresh]', root);
    if (refresh) refresh.onclick = async () => {
      if (root.querySelector('[data-busy]') || root.dataset.busy) return;
      if (root.dataset.dirty && !await MQ.ask('Discard your edits?', 'Refresh loads the latest saved policy.', 'Discard edits')) return;
      if (area.id === 'policies') MQ.requestAdmin.discardPolicy();
      if (area.id === 'overview') { location.reload(); return; }
      if (root.isConnected) open(view, area, counts);
    };
    $('h1', root).focus({ preventScroll: true });
    Promise.resolve().then(() => checks[area.id](content, status, counts)).then(() => {
      if (status.textContent.startsWith('Loading ')) report(status, '');
    }).catch(() => {
      if (root.isConnected) report(status, 'Could not load these settings. Check owner access and refresh to try again.', true);
    });
  }
  async function members(root, status) {
    put(root, html`<div data-people></div><section class="ra-section" data-follow></section>`);
    const host = $('[data-follow]', root);
    let people = [], generation = 0;
    const paint = async () => {
      const version = ++generation;
      const grants = await get('watchlists');
      if (!host.isConnected || version !== generation) return;
      const eligible = people.filter(v => v.allowed && !v.seerrLinked && v.source !== 'seerr');
      const byId = new Map(grants.map(g => [g.account, g]));
      const names = new Map(eligible.map(v => [v.plexAccountId, v.displayName]));
      for (const grant of grants) if (!names.has(grant.account) && (grant.movies || grant.shows)) names.set(grant.account, 'Inactive Plex account');
      put(host, html`<h2>Plex Watchlist</h2>
        <p>Let viewers opt in to HD requests at Plex sign-in. A viewer chooses what to follow under My requests → Updates. Their first sync skips existing titles. Set an HD destination on Overview for each allowed type.</p>
        ${names.size ? html`<form class="ra-actions" data-watchlist>
          <label>Viewer<select class="mq-input" name="account" required>${option('', 'Select a viewer', true)}
          ${[...names].map(([id, name]) => option(id, name + ' · ' + id, false))}</select></label>
          <label><input type="checkbox" name="movies"> Movies</label><label><input type="checkbox" name="shows"> Series</label>
          <button type="submit" class="mq-btn">Save permission</button>
        </form><p data-health></p>` : 'Admit a viewer to Singularr first.'}`);
      const form = $('form', host);
      if (!form) return;
      const {account, movies, shows} = form.elements;
      const save = $('button', form);
      const render = () => {
        const grant = byId.get(account.value);
        const active = eligible.some(v => v.plexAccountId === account.value);
        movies.checked = !!(active && grant?.current && grant.movies);
        shows.checked = !!(active && grant?.current && grant.shows);
        movies.disabled = shows.disabled = !active;
        save.disabled = !account.value;
        $('[data-health]', host).textContent = !account.value ? '' : !active ? 'This permission can only be removed.' :
          !grant?.current || !(grant.movies || grant.shows) ? 'Off. Your permission alone does not start requests.' :
          grant.lastResult === 'checked' ? 'Last sign-in checked new items.' : grant.lastResult === 'baseline' ?
          'Initial list saved. Existing titles skipped.' : grant.lastResult ? 'Check the HD destination and Plex access. Some items could not be checked.' :
          'Waiting for viewer opt-in and Plex sign-in.';
      };
      account.onchange = render;
      render();
      form.onsubmit = e => {
        e.preventDefault();
        task(host, save, status, async () => {
          const id = account.value, old = byId.get(id), change = {revision: old?.revision || 0, movies: movies.checked, shows: shows.checked, confirm: true};
          if (!id || !await MQ.ask('Change Watchlist permission?', names.get(id) + ' · ' + id +
            '. This clears the previous choice and starting list. The viewer must opt in again. Existing requests stay in place.', 'Save permission') || !form.isConnected || version !== generation) return;
          await send('PUT', 'watchlists/' + id, change);
          await paint();
          report(status, 'Watchlist permission saved. Existing requests are unchanged.');
        });
      };
    };
    host.textContent = 'Loading Watchlist permissions…';
    MQ.portalViewers($('[data-people]', root), true, false, rows => {
      people = rows;
      host.replaceChildren();
      paint().catch(() => { host.textContent = 'Watchlist permissions unavailable. Refresh viewers to retry.'; });
    });
  }
  async function overview(root, status, counts) {
    const [portal, rules, viewers, targets, routes] = await Promise.all([
      get('viewers/policy'), get('policies'), get('viewers'), get('targets'), get('targets/bindings'),
    ]);
    if (!root.isConnected) return;
    const metric = (href, value, text) => html`<a href="${href}"><strong>${Number(value).toLocaleString()}</strong>${text}${icon('right')}</a>`;
    const step = (to, title, value, detail, href = '#tab=' + to) => html`<a class="ra-step" href="${href}"><span>${title}</span>
      <b>${value}</b><small>${detail}</small>${icon('right')}</a>`;
    put(root, html`<div class="ra-metrics">${counts ? [
      metric('#view=waiting', counts.waiting, 'Pending approval'), metric('#view=moving', counts.moving, 'In progress'),
      metric('#view=attention', counts.attention, 'Needs attention'), metric('#', counts.total, 'All requests'),
    ] : link('#', 'Reload the request queue')}</div>
    <div class="ra-section"><h2>How requests work here</h2><p>${portal.singularrOnly ?
      'Singularr takes new requests. People sign in to its request site with Plex.' :
      seerr() ? 'Seerr takes new requests, and Singularr shows them here. Someone you allow can also ask in Singularr.' :
      'Nobody takes new requests yet. Open the request site, or connect Seerr under Integrations.'}</p>
    <div class="ra-grid3">${step('portal', 'Who takes new requests', label(portal), 'The request site, its address and what it offers')}
      ${step('members', 'People', MQ.plural(viewers.filter(v => v.allowed).length, 'allowed viewer'), 'Manage invitations, shares and blocks')}
      ${step('policies', 'Approvals', rules.enabled ? 'Household policies' : 'Per-viewer approval', rules.enabled ? 'Test a request or edit limits' : 'Shared viewers need review. Test policies here.')}</div></div>
    <section class="ra-section"><h2>Where new requests go</h2>
      <p>${rules.enabled ? 'For requests made in Singularr.' : 'This applies once household policies are on.'} A single library that fits is found by itself. 4K stays off until you choose a library for it.</p>
      <div data-destinations></div></section>
    <div class="ra-grid3">${step('issues', 'Issues', 'Viewer reports', 'Check playback, files and subtitles')}
      ${step('', 'Notifications', 'What people are told', 'Email, devices and what was sent', MQ.to('settings', null, { tab: 'notifications' }))}
      ${seerr() ? step('migration', 'From Seerr', portal.singularrOnly ? 'What came over' : 'Take requests over', 'People, rules and requests') : ''}</div>`);
    destinations($('[data-destinations]', root), status, targets, routes);
  }

  function destinations(root, status, targets, routes) {
    const render = (binding, i) => {
      const quality = binding.is4k ? '4k' : 'hd';
      const scope = (binding.kind === 'movie' ? 'Movies' : 'Shows') + (binding.is4k ? ' · 4K' : ' · HD');
      const options = targets.filter(t => t.kind === binding.kind && t.quality === quality && t.ready);
      const saved = options.find(t => t.library === binding.library && t.revision === binding.libraryRevision && t.profileHash === binding.profileHash);
      const current = binding.library ? saved : options.find(t => t.automatic);
      const problem = binding.library ? 'Check saved library' : binding.is4k ? '4K is off' : options.length ? 'Choose a library' : 'No ready library';
      return html`<div class="ra-destination"><div><strong>${scope}</strong>
        <small>${current ? current.name + ' · ' + current.library + (current.profile ? ' · ' + current.profile : '') : problem}</small></div>
        <select class="mq-input" aria-label="${scope} destination" data-route="${i}">
          ${option('', binding.is4k ? 'Off' : 'Automatic', !binding.library)}
          ${binding.library && !saved ? option('stale', 'Saved library needs review', true) : ''}
          ${options.map(t => option(targets.indexOf(t), t.name + ' · ' + t.library + ' · ' + (t.profile || quality), t === saved))}
        </select>
        <button class="mq-btn" type="button" data-bind="${i}" disabled>Save</button></div>`;
    };
    const waiting = targets.filter((t, i) => !t.ready && targets.findIndex(o => o.library === t.library) === i);
    put(root, html`${routes.map(render)}
      ${waiting.length ? html`<details class="ra-waiting"${raw(targets.some(t => t.ready) ? '' : ' open')}><summary>${MQ.plural(waiting.length, 'library', 'libraries')} can't take requests yet</summary>
        ${waiting.map(t => html`<div><b>${t.name}</b><ul>${t.problems.map(problem => html`<li>${problem.next}</li>`)}</ul></div>`)}</details>` : ''}
      <a class="mq-link" href="${MQ.to('settings', null, { tab:'libraries' })}">Check libraries and paths ${icon('right')}</a>`);
    for (const select of $$('[data-route]', root)) {
      const index = Number(select.dataset.route), saved = routes[index], original = select.value;
      const submit = $(`[data-bind="${index}"]`, root);
      select.onchange = () => { submit.disabled = select.value === original || select.value === 'stale'; };
      submit.onclick = () => task(root, submit, status, async () => {
        const value = select.value, target = value === '' ? null : targets[Number(value)];
        if (value === original || value === 'stale' || !await MQ.ask('Change destination?', select.getAttribute('aria-label') +
          ' will use ' + (target ? target.name + ' (' + target.library + ')' : saved.is4k ? 'Off, which disables new 4K requests' : 'automatic selection') + ' when policies are enabled. Pending approvals tied to the previous choice may need review.', 'Save destination')) return;
        if (!root.isConnected || select.value !== value) return;
        routes[index] = await send('PUT','targets/bindings', {
          kind: saved.kind, quality: saved.is4k ? '4k' : 'hd', revision: saved.revision, confirm: true,
          ...(target ? { selection: { library: target.library, revision: target.revision, profileHash: target.profileHash } } : { clear: true }),
        });
        if (!root.isConnected) return;
        report(status, 'Destination saved.');
        destinations(root, status, targets, routes);
        $(`[data-route="${index}"]`, root).focus();
      });
    }
  }

  async function issues(root, status, after = 0) {
    const rows = await get('issues?after=' + after);
    if (!root.isConnected) return;
    const labels = { audio: 'Audio', video: 'Video', subtitles: 'Subtitles', missing: 'Missing file', wrongTitle: 'Wrong title' };
    const scope = item => [item.kind === 'show' ? 'Series' : 'Movie', item.is4k ? '4K' : 'HD',
      item.seasons?.length ? 'Season ' + item.seasons.join(', ') : '', item.episode ? 'Episode ' + item.episode : ''].filter(Boolean).join(' · ');
    put(root, html`<section class="ra-section"><h2>Open viewer reports</h2>
      <p>Check the file or playback before resolving. The viewer sees your decision in My requests.</p>
      ${rows.length ? rows.map(item => html`<article class="ra-issue">
        <div><strong>${labels[item.category]}</strong><small>${MQ.fmt.date(item.reportedAt)}</small></div>
        <div><a class="mq-link" href="#id=native-${item.requestId}">${item.title || 'Request ' + item.requestId}</a><small>${scope(item)}</small></div>
        <div>${item.viewer}<small>Reported by</small></div>
        <button type="button" class="mq-btn" data-resolve="${item.id}">Resolve</button></article>`) :
        html`<p>${after ? 'No further reports.' : 'No open reports. Viewers can report a problem from My requests.'}</p>`}
        <div class="ra-actions">${after ? button('first', 'First page') : ''}${rows.length === 100 ? button('next', 'More reports') : ''}</div></section>`);
    for (const control of $$('[data-resolve]', root)) control.onclick = () => task(root, control, status, async () => {
      const item = rows.find(r => r.id === Number(control.dataset.resolve));
      if (!item || !await MQ.ask('Resolve ' + labels[item.category].toLowerCase() + ' report?', 'Mark the report from ' + item.viewer +
          ' as resolved in their inbox. Delivery and files stay unchanged.', 'Mark resolved') || !root.isConnected) return;
      await send('POST', 'issues/' + item.id + '/resolve', { requestId: item.requestId, confirm: true });
      report(status, 'Report resolved. The viewer can check the title again.');
      await issues(root, status, after);
    });
    for (const control of $$('[data-action]', root)) control.onclick = () => task(root, control, status, () =>
      issues(root, status, control.dataset.action === 'next' ? rows.at(-1).id : 0));
  }

  async function notices(root, status) {
    const [users, recipients, catalog, first] = await Promise.all([
      get('viewers'), get('recipients'), MQ.fetchJson('/notifications', { tries:1 }), get('updates?include_replay=true&after=0'),
    ]);
    if (!root.isConnected) return;
    let channels = [], eligible = [];
    const destination = c => c.name + ' · #' + c.id + ' · ' + c.destination;
    const name = id => users.find(u => u.plexAccountId === id)?.displayName || 'Plex ' + id;
    const person = u => u.displayName + ' · ' + u.plexAccountId;
    put(root, html`<section class="ra-section"><h3>Another email address</h3>
      <p>People get email at the address of their Plex account. For someone who wants it elsewhere, send a code to that address. They enter it and choose which updates to receive.</p>
      <form class="ra-inline">
        <label>Viewer<select class="mq-input" required name="account">${option('', 'Select a viewer', true)}
          ${eligible.map(u => option(u.plexAccountId, person(u)))}</select></label>
        <label>Dedicated email channel<select class="mq-input" name="channel" required>${option('', 'Select a channel', true)}
          ${channels.map(c => option(c.id, c.name))}</select></label>
        <button type="submit" class="mq-btn"${raw(eligible.length && channels.length ? '' : ' disabled')}>Send verification code</button>
      </form>
      <p>The list shows people who do not come from Seerr, and email channels with one address and no events of their own.</p>
      <div data-recipients></div></section>
      <section class="ra-section"><h3>What people were told</h3>
        <p>Oldest first. Only a message the mail server refused can be sent again.</p>
        <div data-events></div><div class="ra-actions"><button class="mq-btn" data-next type="button">Load more</button></div>
      </section>`);
    const list = $('[data-recipients]', root), events = $('[data-events]', root);
    const form = $('form', root);
    const refresh = items => {
      channels = catalog.channels.filter(c => c.requesterMail && c.updatedAt && !items.some(r => r.channelId === c.id));
      eligible = users.filter(u => u.allowed && u.seerrLinked === false && u.source !== 'seerr' && !items.some(r => r.account === u.plexAccountId));
      put(form.elements.account,html`${option('', 'Select a viewer',true)}${eligible.map(u => option(u.plexAccountId,person(u)))}`);
      put(form.elements.channel,html`${option('', 'Select a channel',true)}${channels.map(c => option(c.id,destination(c)))}`);
      form.dataset.empty = eligible.length && channels.length ? 'no' : 'yes';
      $('button',form).disabled = form.dataset.empty === 'yes';
      put(list, html`${items.length ? items.map(r => html`<div class="ra-line">
        <div><b>${name(r.account)} · ${r.account}</b><small>${catalog.channels.find(c => c.id === r.channelId)?.name || 'Channel unavailable'}</small></div>
        <span>${r.current ? r.verified ? [r.decisions && 'Decisions', r.availability && 'Availability'].filter(Boolean).join(' · ') || 'Email off' : 'Awaiting verification' : 'Verify again'}</span>
        <button type="button" class="mq-btn mq-btn--sm" data-end="${r.id}">Remove</button></div>`) : html`<p>No email recipients yet.</p>`}`);
      for (const control of $$('[data-end]', list)) control.onclick = () => task(root, control, status, async () => {
        if (!await MQ.ask('Remove recipient?', 'Stop email for recipient #' + control.dataset.end + ' and cancel pending sends. They still see updates on the request site.', 'Remove') || !root.isConnected) return;
        if (await send('DELETE', 'recipients/' + control.dataset.end) !== true) throw new Error('Refresh to check the recipient.');
        refresh(await get('recipients'));
        report(status, 'Recipient removed.');
      });
    };
    refresh(recipients);
    form.onsubmit = e => {
      e.preventDefault();
      const user = eligible.find(u => u.plexAccountId === form.elements.account.value);
      const channel = channels.find(c => String(c.id) === form.elements.channel.value);
      if (!user || !channel) return;
      task(root, $('button', form), status, async () => {
        if (!await MQ.ask('Send one verification code?', 'Confirm that ' + destination(channel) + ' belongs to ' + person(user) + '.', 'Send code') || !root.isConnected) return;
        if (await send('POST', 'recipients/' + user.plexAccountId + '/invite',
          { channelId: channel.id, revision: channel.updatedAt, confirm: true }) !== true) throw new Error('Check the channel and refresh.');
        refresh(await get('recipients'));
        report(status, 'Verification requested. The viewer enters the code under My requests.');
      });
    };
    const more = $('[data-next]', root);
    let cursor = 0;
    function append(items) {
      if (!items.length && !cursor) put(events, html`<p>No requester updates yet.</p>`);
      for (const u of items) {
        cursor = u.cursor;
        const row = MQ.el(html`<div class="ra-update">
          <div class="ra-line"><div><b>${u.event.replace(/^request\./,'').replaceAll('_',' ')} · Request #${u.requestId}</b>
            <small>${u.kind === 'show' ? 'Show' : 'Movie'} · ${u.is4k ? '4K' : 'HD'} · ${MQ.fmt.datetime(u.at)}</small></div>
            <span>${u.mailState} · ${MQ.plural(u.attempts,'attempt')}</span><div class="ra-actions">
            ${button('preview','Preview')}${u.canReplay === true && u.mailState === 'refused' ? button('retry','Retry email') : ''}</div></div>
          <div hidden class="ra-letter"></div></div>`);
        events.append(row);
        const preview = $('[data-action=preview]', row), retry = $('[data-action=retry]', row), letter = $('.ra-letter', row);
        preview.onclick = () => task(root, preview, status, async () => {
          if (!letter.hidden) { letter.hidden = true; preview.textContent = 'Preview'; return; }
          const message = await get('updates/' + u.cursor + '/preview');
          put(letter, html`<strong>${message.subject}</strong><p>${message.body}</p>`);
          letter.hidden = false;
          preview.textContent = 'Close preview';
        });
        if (retry) retry.onclick = () => task(root, retry, status, async () => {
          if (!await MQ.ask('Retry this email?', 'Send the refused notification again. This leaves delivery of the title unchanged.', 'Retry email') || !root.isConnected) return;
          if (await send('POST', 'updates/' + u.cursor + '/replay', {attempts:u.attempts, confirm:true}) !== true) throw new Error('Refresh to check this notification.');
          retry.remove();
          report(status, 'Retry queued. Refresh to check delivery.');
        });
      }
      more.hidden = items.length < 100;
    }
    append(first);
    more.onclick = () => task(root, more, status, async () => append(await get('updates?include_replay=true&after=' + cursor)));
  }
  /** What the people who ask were told, and where: drawn in Settings, Notifications, in this page's own frame. */
  function people(host) {
    const root = MQ.el(html`<div class="ra"><p class="ra-report" tabindex="-1" role="status">Loading what people were told…</p><div class="ra-content"></div></div>`);
    host.replaceChildren(root);
    const status = $('.ra-report', root);
    return notices($('.ra-content', root), status).then(() => { if (status.textContent.startsWith('Loading ')) report(status, ''); })
      .catch(() => { if (root.isConnected) report(status, 'Could not load what people were told. Reload the page to try again.', true, true); });
  }
  MQ.requestAdmin = { open, sections, checks, get, send, put, task, report, button, option, link, label, people };
})();
