/* Who does each job. An installation has jobs Singularr can do itself (movies, shows, requests, subtitles, the two
   cleanups, play history, file conversion, notifications) and things a household brings (a media server, indexers,
   a download client, a conversion worker, speech, AI, titles and artwork). For every job this model says who does
   it here, from what each library and each schedule reports, which connected services stand beside it without
   doing it, and where the choice is made. One model for Settings and Home.

   MQ.jobs.build is pure: a page gathers the facts (MQ.jobs.facts) and draws the rows (MQ.jobs.draw). A fact that
   could not be read is null, and its job then says so instead of guessing. */
(() => {
  'use strict';
  const { html, icon } = MQ;
  const listWords = list => MQ.stack.listWords(list);
  const on = i => !!i && i.configured !== false;
  const nameOf = i => i.name || i.typeLabel || i.type;
  const hostOf = url => { try { return new URL(url).host; } catch { return ''; } };
  const manageHref = id => '#tab=integrations&view=paths&open=' + encodeURIComponent(id);
  const connectHref = type => '#tab=integrations&configure=' + encodeURIComponent(type);
  /* Where a job moves from the service that does it to Singularr: the guide, for the owner at a desktop. */
  const takeoverOf = i => (i && MQ.takeover?.may() && MQ.takeover.takes(i) ? { id: i.id, name: nameOf(i), href: MQ.takeover.href(i.id) } : null);

  /* The jobs Singularr can do itself. external: the integration types that do the same job elsewhere. A type the
     server does not offer cannot be connected and is not shown. */
  const OWN = [
    { id: 'movies', label: 'Movies', kind: 'movie', external: ['radarr'],
      about: 'Follows your movies, finds releases, downloads, imports and upgrades them' },
    { id: 'shows', label: 'Shows', kind: 'show', external: ['sonarr'],
      about: 'Follows your shows and episodes, finds releases, downloads, imports and upgrades them' },
    { id: 'requests', label: 'Requests', external: ['seerr'],
      about: 'Takes what people ask for, approves by your rules and tells them when it is ready' },
    { id: 'subtitles', label: 'Subtitles', external: ['bazarr'],
      about: 'Finds the subtitles a video is missing' },
    { id: 'cleanup', label: 'Library cleanup', external: ['maintainerr'],
      about: 'Removes what was watched or what nobody plays, by your rules' },
    { id: 'queue', label: 'Download cleanup', external: ['cleanuparr'],
      about: 'Removes failed, stalled and finished downloads from the download client' },
    { id: 'plays', label: 'Play history', external: ['tautulli'],
      about: 'Who played what, when and on which device' },
    { id: 'conversion', label: 'File conversion', external: [],
      about: 'Decides which files are converted. A worker you bring does the converting' },
    { id: 'notifications', label: 'Notifications', external: [],
      about: 'Tells you, and the people who asked, what happened' },
  ];
  /* What a household brings. Singularr uses these and never replaces them. needed: a library Singularr manages
     cannot work without it. */
  const BRING = [
    { id: 'server', label: 'Media server', groups: ['server'], about: 'Plays the library', needed: true },
    { id: 'indexers', label: 'Indexers', groups: ['indexers'], about: 'Where releases are found', needed: true },
    { id: 'downloads', label: 'Download client', groups: ['downloads'], about: 'Downloads what was chosen', needed: true },
    { id: 'workers', label: 'Conversion worker', groups: ['processing'], about: 'Converts files' },
    { id: 'sources', label: 'Subtitle source', groups: ['subtitles'], about: 'Where subtitles are found' },
    { id: 'speech', label: 'Speech', groups: ['speech'], about: 'Listens to a video to write its subtitles' },
    { id: 'ai', label: 'AI', groups: ['ai'], about: 'Translates a subtitle a video already has' },
    { id: 'metadata', label: 'Titles and artwork', groups: ['metadata'], about: 'Names, posters and episode lists' },
  ];

  /* What a service does here when it does one of these jobs by itself. */
  const DOES = {
    movies: 'Manages your movies', shows: 'Manages your shows', requests: 'Takes the requests',
    subtitles: 'Fetches missing subtitles', cleanup: 'Removes titles by its own rules', queue: 'Clears the download client',
    conversion: 'Converts files',
  };
  /* What a service a household brings is used for, by its group. */
  const USED = {
    server: 'Plays your library', indexers: 'Finds releases', downloads: 'Downloads what was chosen', placement: 'Places finished files in the library',
    subtitles: 'Source of missing subtitles', speech: 'Writes subtitles from the sound', ai: 'Translates subtitles',
    metadata: 'Names, posters and episode lists', processing: 'Connected. No rule sends it files',
  };

  const SELF = 'singularr';
  const own = (scope, note, href) => ({ by: SELF, name: 'Singularr', external: false, scope: scope || '', note: note || '', state: 'ok', href: href || '' });
  const ext = (i, scope, note) => ({ by: i.id, name: nameOf(i), external: true, scope: scope || '', note: note || '',
    state: ['ok', 'warn', 'down'].includes(i.state) ? i.state : 'unverified', href: manageHref(i.id) });
  const nobody = note => ({ by: '', name: 'Nobody', external: false, scope: '', note, state: 'off', href: '' });

  /* The libraries a schedule answer says are on: [{name}] of those whose mode is not off. Null while unread. */
  const active = (answer, test = l => l.mode && l.mode !== 'off') => (Array.isArray(answer?.libraries) ? answer.libraries.filter(test) : null);
  const scopeOf = (libs, all) => (all && libs.length === all.length ? '' : listWords(libs.map(l => l.name)));

  /** The rows of "Who does what" from an installation's facts:
      {integrations, types, libraries, search, subtitles, retention, requests, letters, notifications, rules,
       downloads, feeds, portal, working}. Each may be null where it could not be read. working: by service id,
       whether a connected Bazarr, Maintainerr or Cleanuparr does its job by itself now (null: it did not say). */
  function build(f) {
    const list = (f.integrations || []).filter(i => i?.id);
    const offered = new Map((f.types || []).map(t => [t.type, t]));
    const ofType = type => list.filter(i => i.type === type && on(i));
    const ofGroup = group => list.filter(i => i.group === group && on(i));
    const libraries = Array.isArray(f.libraries) ? f.libraries : null;
    /* What happens to a completed download of a library Singularr manages: placed by the import worker while it is
       configured, answers and may place; else it stays in the download client. */
    const worker = list.find(i => i.type === 'placement' && on(i));
    const mayPlace = !!worker && (worker.actions || []).some(a => a.id === 'place' && a.access === 'act');
    const importGap = !worker ? 'Downloads stay in the download client: importing is not set up'
      : !mayPlace ? 'Downloads stay in the download client: importing needs write access'
        : worker.state === 'down' ? 'The import worker is offline: downloads wait in the download client' : '';

    const jobs = OWN.map(job => {
      const doers = [], also = [];
      let change = null, unread = false, takeover = null;
      const used = new Set();
      /* The services that do a small job beside Singularr or instead of it. One that works by itself does the job;
         one that is connected and idle stands beside it. */
      const elsewhere = type => {
        for (const i of ofType(type)) {
          const works = f.working?.get(i.id);
          if (works === true) { used.add(i.id); doers.push(ext(i, '', DOES[job.id])); } else {
            also.push({ id: i.id, name: nameOf(i), state: i.state, href: manageHref(i.id),
              note: works === false ? 'Connected. It does not work by itself' : f.working && i.state !== 'down' ? 'Connected. It did not say whether it works' : 'Connected' });
          }
          takeover ||= works === true ? takeoverOf(i) : null;
        }
        if (!takeover) return;
        /* Both do it: nothing to switch. The guide says what to turn off there. Downloads have two owners by nature. */
        if (doers.some(d => d.by === SELF && !d.trial)) {
          for (const d of doers) if (d.external) { d.guide = takeover.href; if (job.id !== 'queue') { d.attention = true; d.note += ', and so does Singularr'; } }
          takeover = null;
        } else change = { href: takeover.href, label: 'Switch to Singularr' };
      };
      switch (job.id) {
        case 'movies': case 'shows': {
          if (!libraries) { unread = true; break; }
          const mine = libraries.filter(l => l.kind === job.kind);
          const filled = mine.filter(l => (l.titles || 0) > 0);
          const shown = filled.length ? filled : mine;
          const plan = new Map((f.search?.libraries || []).map(s => [s.library, s]));
          for (const l of shown) {
            const scope = shown.length > 1 ? l.name : '';
            if (l.management === 'native') {
              const s = plan.get(l.id);
              const note = !s ? '' : s.mode === 'on' ? (s.upgrades ? 'Searches and upgrades by itself' : 'Searches by itself, upgrades are off')
                : s.mode === 'off' ? 'Automatic search is off' : 'On trial: it only says what it would take';
              doers.push({ ...own(scope, importGap || note), titles: l.titles || 0, library: l.id, trial: s?.mode === 'trial', attention: !!importGap || (!!s && s.mode !== 'on') });
            } else if (l.management === 'catalog' || !l.manager) {
              doers.push({ ...nobody('Listed only: nothing searches or imports for it'), scope, titles: l.titles || 0, library: l.id });
            } else {
              const i = list.find(x => x.id === l.manager);
              used.add(l.manager);
              doers.push(i ? { ...ext(i, scope, ''), titles: l.titles || 0, library: l.id }
                : { ...nobody('Its manager is no longer connected'), scope, titles: l.titles || 0, library: l.id, attention: true });
            }
          }
          if (!shown.length) doers.push(nobody(job.kind === 'movie' ? 'No movie library yet' : 'No show library yet'));
          change = { href: '#tab=libraries', label: 'Change in Libraries' };
          takeover = takeoverOf(list.find(i => i.type === job.external[0] && doers.some(d => d.by === i.id)));
          if (takeover && !doers.some(d => d.by === SELF)) change = { href: takeover.href, label: 'Switch to Singularr' };
          break;
        }
        case 'requests': {
          const seerr = ofType('seerr');
          if (!f.requests) { unread = true; break; }
          const site = hostOf(f.portal?.url || '');
          const only = !!f.requests.portal?.singularrOnly;
          /* People can sign in to the request site: without that nobody can ask Singularr for anything. */
          const signIn = !!f.requests.portal?.active;
          if (only || !seerr.length) {
            if (signIn) doers.push(own('', site ? `Its request site at ${site}` : 'Its request site', MQ.to('requests', null, { tab: 'portal' })));
            else if (only) doers.push({ ...own('', 'Nobody can sign in to its request site yet', MQ.to('requests', null, { tab: 'portal' })), attention: true });
          } else {
            const open = f.requests.impact?.mirroredOpen;
            takeover = takeoverOf(seerr[0]);
            for (const i of seerr) { used.add(i.id); doers.push(ext(i, '', open ? `Takes and approves requests, ${MQ.plural(open, 'open one')} followed here` : 'Takes and approves requests')); }
          }
          change = takeover ? { href: takeover.href, label: 'Switch to Singularr' } : { href: MQ.to('requests', null, { tab: 'portal' }), label: 'Change in Requests' };
          break;
        }
        case 'subtitles': {
          const libs = active(f.subtitles);
          if (!libs) { unread = true; break; }
          if (libs.length) {
            const from = [ofType('opensubtitles').length ? 'OpenSubtitles.com' : '', f.subtitles.canMake ? 'Whisper' : '', f.subtitles.canTranslate ? 'AI' : ''].filter(Boolean);
            const trial = libs.every(l => l.mode === 'trial');
            doers.push({ ...own(scopeOf(libs, f.subtitles.libraries.filter(l => l.linked !== false)), !from.length ? 'No subtitle source is connected' : trial ? 'On trial: it only says what it would fetch' : `From ${listWords(from)}`),
              attention: !from.length, trial });
          }
          change = { href: MQ.to('library', { workspace: 'subtitles' }), label: 'Change' };
          elsewhere('bazarr');
          break;
        }
        case 'cleanup': {
          const libs = active(f.retention);
          if (!libs) { unread = true; break; }
          const trial = libs.length > 0 && libs.every(l => l.mode === 'trial');
          if (libs.length) doers.push({ ...own(scopeOf(libs, f.retention.libraries), trial ? 'On trial: it only lists what would leave' : ''), trial });
          change = { href: MQ.to('library', { workspace: 'cleanup' }), label: 'Change' };
          elsewhere('maintainerr');
          break;
        }
        case 'queue': {
          if (!f.downloads) { unread = true; break; }
          const parts = [f.downloads.removeFinished ? 'finished' : '', f.downloads.removeFailed ? 'failed' : '', f.downloads.giveUp ? 'stalled' : ''].filter(Boolean);
          if (parts.length) doers.push(own('', `Removes ${listWords(parts)} downloads`));
          change = { href: '#tab=integrations&view=config&panel=downloads', label: 'Change' };
          elsewhere('cleanuparr');
          break;
        }
        case 'plays': {
          const servers = ofGroup('server');
          if (servers.length) doers.push(own('', `Records plays from ${listWords(servers.map(nameOf))}`));
          for (const i of ofType('tautulli')) { used.add(i.id); also.push({ id: i.id, name: nameOf(i), state: i.state, note: 'Read for earlier plays, nothing written', href: manageHref(i.id) }); }
          takeover = takeoverOf(ofType('tautulli')[0]);
          break;
        }
        case 'conversion': {
          if (!Array.isArray(f.rules)) { unread = true; break; }
          const rules = f.rules.filter(r => r.enabled);
          const workers = ofGroup('processing');
          if (rules.length) {
            doers.push({ ...own('', `Decides by ${MQ.plural(rules.length, 'rule')}`), attention: !workers.length });
            for (const i of workers) doers.push(ext(i, '', 'Converts the files'));
          }
          change = { href: MQ.to('processing', null, { tab: 'rules' }), label: 'Change' };
          break;
        }
        case 'notifications': {
          if (!f.notifications) { unread = true; break; }
          const channels = Array.isArray(f.notifications.channels) ? f.notifications.channels.length : 0;
          const mail = !!f.letters?.rules?.server;
          const parts = [channels ? MQ.plural(channels, 'channel') + ' for you' : '', mail ? 'mail to the people who asked' : ''].filter(Boolean);
          if (parts.length) doers.push(own('', parts.join(', ')));
          change = { href: '#tab=notifications', label: 'Set up' };
          break;
        }
      }
      /* A connected service that could do this job and does not: it stands beside it and says so. */
      for (const type of job.external) for (const i of ofType(type)) {
        if (used.has(i.id) || also.some(a => a.id === i.id)) continue;
        also.push({ id: i.id, name: nameOf(i), href: manageHref(i.id), state: i.state,
          note: unread ? 'Connected' : job.kind ? (doers.some(d => d.trial) ? 'Keeps working during the trial' : 'Connected. It manages no library here') : 'Connected. It does not do this job here' });
      }
      /* The guide stands at every service beside the job that has one: a trial goes on there, and the way back. */
      if (!unread) for (const a of also) { const i = list.find(x => x.id === a.id); a.guide = takeoverOf(i)?.href || ''; }
      /* The services that could do it instead and are not connected, while the server offers their type. */
      const offer = job.external.filter(t => offered.has(t) && offered.get(t).available !== false && !ofType(t).length)
        .map(t => ({ type: t, label: offered.get(t).label || t, href: connectHref(t) }));
      if (!unread && !doers.length) doers.push(nobody(OFF[job.id] || 'Off'));
      const real = doers.filter(d => d.by);
      const who = unread ? 'unknown' : !real.length ? 'nobody' : real.every(d => !d.external) ? 'singularr'
        : real.every(d => d.external) ? 'external' : 'both';
      return { ...job, section: 'own', doers, also, offer, change, takeover, who, unread,
        attention: doers.some(d => d.attention || (d.external && ['down', 'warn'].includes(d.state))) || also.some(a => a.state === 'down') };
    });

    const managed = (libraries || []).some(l => l.management === 'native' && (l.titles || 0) > 0);
    const feeds = Array.isArray(f.feeds) ? f.feeds.filter(x => x.enabled !== false).length : null;
    const brings = BRING.map(need => {
      const services = need.groups.flatMap(ofGroup);
      const doers = services.map(i => ext(i, '', ''));
      if (need.id === 'indexers' && feeds) doers.push({ ...own('', MQ.plural(feeds, 'indexer') + ' kept in Singularr', '#tab=indexers'), by: 'feeds', name: 'Direct indexers' });
      const missing = !doers.length;
      if (missing) doers.push({ ...nobody(need.needed && managed ? 'Singularr needs one for the libraries it manages' : ''), name: 'Not connected' });
      const unused = (f.types || []).some(t => need.groups.includes(t.group) && t.available !== false);
      return { ...need, section: 'bring', doers, also: [], offer: [], who: missing ? 'nobody' : 'external', unread: false,
        change: unused ? { href: '#tab=integrations&role=' + (ROLE[need.id] || need.id), label: missing ? 'Connect' : 'Manage' } : null,
        attention: (missing && need.needed && managed) || doers.some(d => ['down', 'warn'].includes(d.state)) };
    });
    return { jobs, brings, summary: summarize(jobs) };
  }
  /* What nobody doing a job means, per job. */
  const OFF = {
    requests: 'Nobody can ask yet: the request site is not set up', subtitles: 'Off in every library', cleanup: 'Off: nothing is removed by rule', queue: 'Off: downloads stay until you remove them',
    plays: 'Needs a media server', conversion: 'Off: no rule is on', notifications: 'Nothing is sent: no channel and no mail server',
  };
  /* The integration role a brought service is managed under. */
  const ROLE = { workers: 'processing', sources: 'subtitles' };

  /** One sentence for the top of the page: what Singularr does here and what other services do. */
  function summarize(jobs) {
    const read = jobs.filter(j => !j.unread);
    /* A trial only notes what it would do: the job is not done here yet. */
    const mine = read.filter(j => j.doers.some(d => d.by === SELF && !d.trial));
    const others = new Map();
    for (const j of read) for (const d of j.doers) if (d.external && j.id !== 'conversion') {
      others.set(d.name, [...(others.get(d.name) || []), j.label.toLowerCase()]);
    }
    const idle = [...new Set(read.flatMap(j => j.also.filter(a => !others.has(a.name) && j.id !== 'plays').map(a => a.name)))];
    const off = read.filter(j => j.who === 'nobody').map(j => j.label.toLowerCase());
    return {
      own: mine.length, total: jobs.length,
      external: [...others].map(([name, what]) => ({ name, what: [...new Set(what)] })),
      idle, off,
    };
  }

  /* ---- Drawing ---- */
  const dot = d => (d.by === SELF || d.by === 'feeds' ? MQ.stateDot('builtin', d.name)
    : d.by ? MQ.stateDot(d.state === 'unverified' ? 'off' : d.state, d.name) : MQ.stateDot('off', d.name));
  const doer = d => html`<li class="jb-doer" data-by="${d.by ? (d.external ? 'external' : 'singularr') : 'nobody'}"${MQ.raw(d.attention ? ' data-attention="1"' : '')}>
    <span class="jb-who">${d.href && d.external ? html`<a href="${d.href}" aria-label="Manage ${d.name}">${dot(d)}</a>` : dot(d)}${d.external ? html`<span class="mq-badge mq-badge--line">External</span>` : ''}${d.scope ? html`<span class="jb-scope">${d.scope}</span>` : ''}</span>
    ${d.note ? html`<small>${d.note}</small>` : ''}${d.guide ? html`<a class="mq-link" href="${d.guide}" aria-label="Takeover from ${d.name}">Takeover</a>` : ''}</li>`;
  /* A service beside a job says so when it does not answer: it is connected, and broken. */
  const beside = a => html`<li${MQ.raw(a.state === 'down' ? ' data-state="down"' : '')}><a class="mq-link" href="${a.href}" aria-label="Manage ${a.name}">${a.name}</a><small>${a.state === 'down' ? 'Connected, and it does not answer' : a.note}</small>${a.guide ? html`<a class="mq-link" href="${a.guide}" aria-label="Takeover from ${a.name}">Takeover</a>` : ''}</li>`;
  const row = j => html`<div class="jb-row" data-job="${j.id}" data-who="${j.who}"${MQ.raw(j.attention ? ' data-attention="1"' : '')}>
    <div class="jb-job"><b>${j.label}</b><small>${j.about}</small></div>
    <ul class="jb-doers">${j.unread ? html`<li class="jb-doer" data-by="nobody"><span class="jb-who">${MQ.stateDot('off', "Couldn't read this")}</span></li>` : j.doers.map(doer)}</ul>
    <ul class="jb-also">${j.also.map(beside)}${j.offer.map(o => html`<li><a class="mq-link" href="${o.href}">Use ${o.label} instead</a></li>`)}</ul>
    <div class="jb-change">${j.change ? html`<a class="mq-btn mq-btn--sm" href="${j.change.href}" aria-label="${j.change.label}: ${j.label}">${j.change.label}</a>` : ''}</div>
  </div>`;

  /** The summary sentence in words. */
  function sentence(s) {
    const parts = [`Singularr does ${s.own} of the ${s.total} jobs it can do here.`];
    for (const e of s.external) parts.push(`${e.name} does ${listWords(e.what)}.`);
    if (s.idle.length) parts.push(`${listWords(s.idle)} ${s.idle.length > 1 ? 'are' : 'is'} connected and ${s.idle.length > 1 ? 'do' : 'does'} none of them.`);
    if (s.off.length) parts.push(`Nobody does ${listWords(s.off)}.`);
    return parts.join(' ');
  }

  /** The page: the jobs Singularr can do, then what the household brings. */
  const draw = model => html`<div class="jb" data-jobs>
    <div class="mq-section-head"><h2>Who does what</h2></div>
    <p class="jb-sum" data-jobs-summary>${sentence(model.summary)}</p>
    <section class="mq-panel jb-table" aria-label="Jobs Singularr can do">
      <header class="jb-head"><span>Job</span><span>Who does it here</span><span>Also connected</span><span></span></header>
      ${model.jobs.map(row)}
    </section>
    <div class="mq-section-head"><h3>What you bring</h3></div>
    <p class="jb-sum">Singularr uses these services and never replaces them.</p>
    <section class="mq-panel jb-table jb-table--bring" aria-label="What you bring">
      <header class="jb-head"><span>Need</span><span>Service</span><span></span><span></span></header>
      ${model.brings.map(row)}
    </section>
  </div>`;

  /** The facts for build, read from the server. known: facts the page already holds ({integrations answer d,
      libraries, feeds, portal}). A read that fails leaves its fact null. */
  async function facts(known = {}) {
    const get = path => MQ.send('GET', path).then(r => (r.ok ? r.data : null), () => null);
    const d = known.d || await MQ.fetchJson('/integrations').catch(() => null);
    const types = new Map((d?.types || []).map(t => [t.type, t]));
    /* Whether a connected service for a small job works by itself: asked of the service, so only where there is one. */
    const asked = MQ.caller?.kind === 'owner' && (d?.integrations || []).some(i => on(i) && ['bazarr', 'maintainerr', 'cleanuparr'].includes(i.type));
    const [libs, search, subtitles, retention, requests, letters, notifications, rules, settings, feeds, working] = await Promise.all([
      known.libraries ? { libraries: known.libraries } : get('/libraries'),
      get('/acquire/schedules'), get('/acquire/subtitles/schedules'), get('/acquire/retention'),
      get('/requests/cutover'), get('/requests/letters'), get('/notifications'), get('/processing/rules'), get('/settings'),
      known.feeds !== undefined ? known.feeds : get('/indexers'), asked ? get('/takeovers') : null,
    ]);
    const fields = (settings?.sections || []).flatMap(s => s.groups || []).flatMap(g => g.fields || []).filter(x => String(x.key).startsWith('integrations.downloads.'));
    return {
      integrations: (d?.integrations || []).map(i => ({ ...i, group: i.group || types.get(i.type)?.group || 'other', typeLabel: types.get(i.type)?.label || i.type })),
      types: d?.types || [],
      libraries: Array.isArray(libs?.libraries) ? libs.libraries : Array.isArray(libs) ? libs : null,
      search, subtitles, retention, letters,
      /* An answer without what the job is read from is no answer. */
      requests: requests?.portal ? requests : null,
      notifications: Array.isArray(notifications?.channels) ? notifications : null,
      rules: Array.isArray(rules?.rules) ? rules.rules : Array.isArray(rules) ? rules : null,
      downloads: Array.isArray(settings?.sections) ? Object.fromEntries(fields.map(x => [String(x.key).split('.').pop(), x.value])) : null,
      feeds: Array.isArray(feeds) ? feeds : null,
      portal: known.portal || null,
      working: Array.isArray(working) ? new Map(working.map(w => [w.service, w.working])) : null,
    };
  }

  /** What one connected service does here, in words: {does: [..], note, guide}. does is empty while it does none of
      the jobs Singularr could do; note then says what it is used for, or that it stands beside. */
  function partOf(model, i) {
    const does = [...new Set(model.jobs.filter(j => j.doers.some(d => d.external && d.by === i.id)).map(j => DOES[j.id] || j.about))];
    const near = model.jobs.flatMap(j => j.also).find(a => a.id === i.id);
    const unread = !does.length && !near && model.jobs.some(j => j.unread);
    const at = MQ.takeover?.may() && MQ.takeover.takes(i) ? MQ.takeover.href(i.id) : '';
    return { does, note: does.length ? '' : near ? near.note : USED[i.group] || (unread || i.configured === false ? '' : 'Connected'), guide: at };
  }

  /** The sample's facts: what the page holds, nothing read. Jobs whose facts a server would report are left out. */
  const sample = known => ({
    integrations: (known.d?.integrations || []).map(i => ({ ...i, group: i.group || (known.d.types || []).find(t => t.type === i.type)?.group || 'other' })),
    types: known.d?.types || [], libraries: known.libraries || null, feeds: known.feeds ?? null, portal: known.portal || null,
  });

  /* Brings a drawn tree to new markup and keeps each element that stays in its place: the link that opened a
     drawer is still there to take focus back when a connection test has repainted the page behind it. */
  function settle(old, next) {
    const was = Array.from(old.childNodes), now = Array.from(next.childNodes);
    now.forEach((to, i) => {
      const from = was[i];
      if (!from) { old.append(to); return; }
      if (from.nodeType !== to.nodeType || from.nodeName !== to.nodeName) { from.replaceWith(to); return; }
      if (from.nodeType !== 1) { if (from.nodeValue !== to.nodeValue) from.nodeValue = to.nodeValue; return; }
      for (const a of Array.from(from.attributes)) if (!to.hasAttribute(a.name)) from.removeAttribute(a.name);
      for (const a of Array.from(to.attributes)) if (from.getAttribute(a.name) !== a.value) from.setAttribute(a.name, a.value);
      settle(from, to);
    });
    was.slice(now.length).forEach(n => n.remove());
  }

  /** Draws the page into a slot. kept: an object the caller keeps for as long as its page stands; the facts read
      once are drawn at once when the slot is drawn again (a resize, a return from another view), and read again
      behind them. Returns repaint(integrations): the same facts with the integrations' newer state, for when a
      connection test finishes. */
  function mount(slot, known = {}, kept = {}) {
    const paint = () => {
      const f = kept.facts;
      if (!f || !slot.isConnected) return;
      const model = build(f);
      if (!MQ.live) { model.jobs = model.jobs.filter(j => !j.unread); model.summary = summarize(model.jobs); }
      const next = document.createElement('div');
      next.innerHTML = String(draw(model));
      settle(slot, next);
    };
    (kept.paints ||= new Map()).set('page', paint);
    paint();
    read(known, kept);
    return {
      repaint(integrations) {
        const f = kept.facts;
        if (!f) return;
        const newer = new Map((integrations || []).map(i => [i.id, i]));
        f.integrations = f.integrations.map(i => { const n = newer.get(i.id); return n ? { ...i, state: n.state, detail: n.detail, lastCheck: n.lastCheck } : i; });
        for (const p of kept.paints.values()) p();
      },
    };
  }
  /* One read at a time for everything drawn from the same kept facts; each drawn part paints when it ends. */
  function read(known, kept) {
    if (kept.reading) return;
    kept.reading = (MQ.live ? facts(known) : Promise.resolve(sample(known)))
      .then(x => { kept.facts = x; }, () => {}).then(() => { kept.reading = null; for (const p of kept.paints.values()) p(); });
  }
  /** The count of the jobs Singularr does here, in one line, for a header beside the link to the page. Nothing
      until the facts are read, and nothing in the sample. */
  function line(el, known = {}, kept = {}) {
    if (!el || !MQ.live) return;
    const paint = () => {
      if (!kept.facts || !el.isConnected) return;
      const model = build(kept.facts);
      /* A count stands only on every job's facts: nothing while one could not be read. */
      el.textContent = model.jobs.some(j => j.unread) ? '' : `Singularr does ${model.summary.own} of ${model.summary.total} jobs here`;
    };
    (kept.paints ||= new Map()).set('line', paint);
    paint();
    read(known, kept);
  }

  /** The model itself for a part that draws it in its own way, again whenever the facts are read. */
  function follow(name, show, known = {}, kept = {}) {
    if (!MQ.live) return;
    (kept.paints ||= new Map()).set(name, () => { if (kept.facts) show(build(kept.facts)); });
    if (kept.facts) show(build(kept.facts));
    read(known, kept);
  }

  MQ.jobs = { OWN, BRING, build, summarize, sentence, draw, facts, mount, line, follow, partOf };
})();
