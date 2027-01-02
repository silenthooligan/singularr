/* The guide that takes movies over from Radarr and shows from Sonarr (takeover.js draws it): the titles and what is
   followed, the quality profiles, the exclusions, a trial, and then the searching itself. */
(() => {
  'use strict';
  const { $, html, icon, raw } = MQ;
  const { Stop, must, get, num, many, words, by, missing, permissions, granting, choice, chosen, run, row, button, pick, some, check } = MQ.takeover.kit;
  const KINDS = {
    radarr: { kind: 'movie', one: 'movie', many: 'movies', name: 'Movies', batch: 500, category: 'singularr-movies' },
    sonarr: { kind: 'show', one: 'show', many: 'shows', name: 'Shows', batch: 10, category: 'singularr-shows' },
  };
  const PATH = '/setup/monitoring-transfer';
  const SWAPS = 5;
  const SCORING = 15 * 60e3;
  const ask = body => MQ.send('POST', PATH, body, undefined, { cache: 'no-store' });
  const last = path => String(path || '').replace(/\/+$/, '').split('/').pop().toLowerCase();

  async function read(f0) {
    const { id, service } = f0;
    const [outline, libs, options, plans, profiles, feeds] = await Promise.all([
      get('/takeovers/' + encodeURIComponent(id)), get('/libraries'), get('/libraries/options'),
      get('/acquire/schedules'), get('/profiles'), get('/indexers')]);
    const k = KINDS[service.type];
    const f = { k, outline: outline.ok ? outline.data : null,
      problem: outline.ok ? '' : outline.data?.detail || `${f0.name} did not answer.` };
    if (!outline.ok) return f;
    for (const [answer, what] of [[libs, 'Libraries'], [options, 'Library choices'], [plans, 'Automatic search'], [profiles, 'Quality profiles']]) {
      if (!answer.ok) return { ...f, problem: `${what} unavailable. ${answer.data?.detail || 'Try again.'}` };
    }
    const label = new Map((profiles.data.profiles || []).map(p => [p.id, p.label || p.name || p.id]));
    const all = libs.data.libraries || [];
    const own = all.filter(l => l.kind === k.kind && l.ownerDefined && l.management === 'native' && l.canConfigure !== false);
    const plan = new Map((plans.data.libraries || []).map(p => [p.library, p]));
    const batches = await Promise.all(own.map(l => ask({ target: l.id })));
    const receipts = new Map(own.map((l, i) => [l.id, (batches[i].data?.receipts || []).filter(r => r.manager === id)]));
    const home = own.find(l => receipts.get(l.id).length) || null;
    let items = null;
    if (home) {
      const now = await ask({ target: home.id, manager: id });
      if (!now.ok) return { ...f, problem: now.data?.detail || 'The copied titles could not be read.' };
      items = now.data.items || [];
    }
    /* What the trial would put in place of a file the library has. */
    const trying = home && plan.get(home.id)?.mode === 'trial' && plan.get(home.id).counts?.replacing;
    const scores = home ? await scored(id) : null;
    const swaps = trying ? await get(`/acquire/schedules/${encodeURIComponent(home.id)}/results?outcome=trial&upgrade=true`) : null;
    return { ...f, own, receipts, home, all, items, label, scores, fixed: profiles.data.source?.kind === 'file',
      left: items ? items.filter(r => !r.transferred).length : null,
      plan: home ? plan.get(home.id) || null : null, plans: plan, swaps: swaps?.ok ? swaps.data.rows || [] : [],
      sources: plans.data.sources || [], canReplace: !!plans.data.canReplace,
      options: options.data, choices: options.data[k.kind] || { nativeProfiles: [], managers: [] },
      feeds: feeds.ok && Array.isArray(feeds.data) ? feeds.data.filter(x => x.enabled !== false).length : 0 };
  }

  /* How many of the files the service scored have the same points here. */
  async function scored(id) {
    const r = await get(`/takeovers/${encodeURIComponent(id)}/scores`);
    return r.ok ? r.data : null;
  }
  const differ = f => (f.scores ? f.scores.files - f.scores.same : 0);
  /* The profiles here that do not have the service's points as they are there now. */
  const inexact = f => (f.fixed ? [] : f.outline.profiles.filter(p => p.suggested && !p.exact && !p.problem));
  /* Replacing by itself is proposed while at most one file in a hundred has other points. */
  const lower = f => f.scores?.lower || 0;
  const replaces = (f, c) => c.replace ?? lower(f) * 100 <= (f.scores?.files || 0);

  /* A quality profile is the id of one of Singularr's, or + and the name of one of the service's that comes over as it is.
     That is what each starts as; one that is here already, or cannot come, is the one that stands for it. */
  const theirs = (f, p) => !p.brought && !p.problem && !f.fixed;
  const stands = (f, p) => (!f.home && theirs(f, p) ? '+' + p.name : f.choices.nativeProfiles.includes(p.suggested) ? p.suggested : '');
  const named = (f, id) => (id.startsWith('+') ? `${id.slice(1)}, as in ${f.name}` : f.label.get(id) || id);

  const on = f => f.plan?.mode === 'on';
  const trying = f => f.plan?.mode === 'trial';

  /* What the new library would be, as far as it can be told from what is connected. */
  function draft(f) {
    const mounts = (f.options.mounts || []).find(m => m.kind === f.k.kind && m.purpose === 'library')?.paths || [];
    const open = (f.options.plexSources || []).filter(p => p.binding?.kind === f.k.kind && !p.linkedLibrary);
    const section = open.length === 1 ? open[0] : null;
    const places = section?.locations || [];
    const folders = mounts.map(root => ({ root, on: true, plex: places.find(p => last(p) === last(root)) || '' }));
    const loose = places.filter(p => !folders.some(x => x.plex === p)), bare = folders.filter(x => !x.plex);
    if (loose.length === 1 && bare.length === 1) bare[0].plex = loose[0];
    const listed = (f.options.downloadClients || []).filter(c => Array.isArray(c.categories));
    const theirs = new Set(['radarr', 'sonarr', 'tv-sonarr', 'radarrjelly', 'sonarrjelly', f.id]);
    /* A category of its own: one every client has, or the usual one where the client makes what it lacks. */
    const categories = listed.length ? [...new Set([...listed.flatMap(c => c.categories), f.k.category])].filter(c => c && !theirs.has(c)
      && listed.every(x => x.makes || x.categories.includes(c)) && !f.all.some(l => l.downloadCategory === c)) : [];
    const most = f.outline.profiles[0];
    return { into: '', name: section?.name || f.k.name, folders, open, section: section ? MQ.librarySetup.key(section.binding) : '',
      categories, listed: listed.length > 0, category: categories.includes(f.k.category) ? f.k.category : '',
      profile: (most && stands(f, most)) || f.choices.nativeProfiles[0] || '', profiles: {} };
  }
  function start(f) {
    const c = draft(f);
    const most = [...f.own].sort((a, b) => (f.plans.get(b.id)?.counts?.monitored || 0) - (f.plans.get(a.id)?.counts?.monitored || 0))[0];
    c.into = MQ.hash.get('into') || (most && !c.open.length ? most.id : '');
    return c;
  }
  const settle = (f, c) => { if (c.into && !f.own.some(l => l.id === c.into)) c.into = ''; };
  /* Why the new library cannot be made yet, in one sentence, or nothing. */
  function lacks(f, c) {
    if (c.into) return '';
    if (!c.name.trim()) return 'Give the library a name.';
    if (!c.folders.length) return `Singularr has no ${f.k.one} folder. Mount the one ${f.name} uses, then come back.`;
    if (!c.folders.some(x => x.on)) return 'Choose at least one folder.';
    if (!c.profile) return 'Make a quality profile first.';
    const s = c.open.find(x => MQ.librarySetup.key(x.binding) === c.section);
    if (s && c.folders.some(x => x.on && !x.plex)) return `Choose how ${s.name} on the media server sees each folder.`;
    return '';
  }
  const standing = (f, c) => (c.into ? f.own.find(l => l.id === c.into)?.profile : c.profile) || '';
  const match = (f, c) => Object.fromEntries(f.outline.profiles.map(p => {
    const id = p.name in c.profiles ? c.profiles[p.name] : stands(f, p);
    return [p.name, id === standing(f, c) ? '' : id];
  }));

  /* ---- What is done, part by part ---- */

  /* The service's own profiles that were chosen, taken over, and then each choice by the id it has here. */
  function bringing(f, c) {
    const all = [...new Set([c.into ? '' : c.profile, ...Object.values(match(f, c))])].filter(x => x?.startsWith('+')).map(x => x.slice(1));
    const got = new Map(), id = x => (x?.startsWith('+') ? got.get(x.slice(1)) : x);
    const part = { label: `Bring over ${many(all.length, 'quality profile')}`, work: async () => {
      const r = must(await MQ.send('POST', `/takeovers/${encodeURIComponent(f.id)}/profiles`, { profiles: all }));
      for (const p of r.profiles) got.set(p.name, p.id);
      // A stop after this goes on with these, not with another copy.
      c.profile = id(c.profile);
      for (const [name, x] of Object.entries(c.profiles)) c.profiles[name] = id(x);
      return `With ${many(r.profiles.reduce((n, p) => n + p.rules, 0), 'rule')} and their points`;
    } };
    return { parts: all.length ? [part] : [], id };
  }

  async function makeLibrary(f, c) {
    const source = c.open.find(x => MQ.librarySetup.key(x.binding) === c.section);
    const made = must(await MQ.send('POST', '/libraries', {
      kind: f.k.kind, downloadCategory: c.category || null, importMode: 'hardlink', plexSource: source?.binding || null,
      choices: { displayName: c.name.trim(), mode: 'native', manager: null, profile: c.profile, visible: true },
      destinations: c.folders.filter(x => x.on).map(x => ({ root: x.root, relative: '', plexFolder: source ? x.plex : null })),
    }));
    // A stop after this goes on with this library, not with another new one.
    MQ.hash.set({ into: made.id });
    c.into = made.id;
    return made.id;
  }

  /* Copies what is not here yet, a batch at a time. Each batch is saved by itself and can be taken back. */
  async function copy(f, target, profiles, progress, write = true) {
    const seen = must(await ask({ target, manager: f.id }));
    const rows = (seen.items || []).filter(r => !r.transferred), names = new Map(rows.map(r => [r.source, r.title]));
    const left = [];
    let moved = 0, done = 0;
    for (let i = 0; i < rows.length; i += f.k.batch) {
      const titles = rows.slice(i, i + f.k.batch).map(r => r.source);
      const plan = must(await ask({ target, manager: f.id, titles, partial: true, profiles }));
      left.push(...(plan.left || []));
      if (!Array.isArray(plan.sources)) throw new Stop('Singularr could not say what it would copy. Nothing of this batch was saved.');
      if (write && plan.sources.length) {
        const saved = await ask({ target, manager: f.id, titles: plan.sources, confirm: plan.revision, beside: true, profiles });
        if (saved.ok && saved.data?.receipt) moved += saved.data.titles;
        else if (saved.status === 409) left.push(...plan.sources.map(s => ({ title: names.get(s) || '', reason: 'Changed while it was copied. Copy again.' })));
        else must(saved);
      }
      done += titles.length;
      progress(rows.length ? 100 * done / rows.length : 100, `${num(done)} of ${num(rows.length)}`);
    }
    return { moved, left, total: rows.length };
  }

  /* A change of the library's own schedule, over what is saved now. */
  async function schedule(library, change) {
    const now = must(await get('/acquire/schedules'));
    const row = (now.libraries || []).find(l => l.library === library);
    if (!row) throw new Stop('This library has no automatic search. Check its quality profile.');
    const source = row.revision > 0 && row.liveSource !== 'none' ? row.liveSource
      : ['prowlarr', 'jackett', 'direct'].find(s => (now.sources || []).includes(s)) || 'none';
    must(await MQ.send('PUT', '/acquire/schedules/' + encodeURIComponent(library), {
      revision: row.revision, mode: row.mode, liveSource: source, dailyLimit: row.dailyLimit || 50, repeatHours: row.repeatHours || 72,
      upgrades: row.revision > 0 ? row.upgrades : true, replaceMode: row.replaceMode, replaceLimit: row.replaceLimit, keepDays: row.keepDays ?? null, ...change,
    }));
  }

  /* What Singularr may not do yet and must for this job, by service. */
  const needs = f => missing([
    ...by(f, 'downloads').flatMap(i => [[i, 'grab', `send downloads to ${i.name}`], [i, 'remove-download', `remove finished and failed downloads from ${i.name}`]]),
    ...f.services.filter(i => i.type === 'placement').flatMap(i => [[i, 'place', 'place finished files in the library'], [i, 'replace-import', 'replace a file with a better one and keep the old one for a while']]),
    ...by(f, 'server').map(i => [i, 'scan', `tell ${i.name} about new files`]),
    ...(f.outline.searches || f.outline.pausedAt ? [[f.service, 'pause-search', `turn ${f.name}'s own searching off and on`]] : []),
  ]);

  /* What must be there before the switch: each with its state, and where to set it right. */
  function checks(f) {
    const clients = by(f, 'downloads'), worker = f.services.find(i => i.type === 'placement'), c = f.plan?.counts || {};
    const reading = f.plan?.problem || (c.monitored && !c.read ? 'Singularr has not looked through the copied titles yet.' : '');
    return [
      { id: 'client', ok: clients.some(i => i.state !== 'down'), yes: `Downloads go to ${words(clients.map(i => i.name))}`,
        no: clients.length ? `${words(clients.map(i => i.name))} ${clients.length > 1 ? 'do' : 'does'} not answer` : 'No download client is connected', href: '#tab=integrations&role=downloads', label: 'Download client' },
      { id: 'indexers', ok: f.sources.length > 0, yes: `Searches ${words([...by(f, 'indexers').map(i => i.name), f.feeds ? many(f.feeds, 'direct indexer') : ''].filter(Boolean)) || 'its indexers'}`,
        no: 'No indexer is connected', href: '#tab=integrations&role=indexers', label: 'Indexers' },
      { id: 'import', ok: !!worker && worker.state !== 'down', yes: 'Finished downloads are placed in the library',
        no: worker ? 'The import worker does not answer' : 'Importing is not set up: downloads would stay in the client', href: '#tab=integrations&role=import', label: 'Importing' },
      { id: 'read', ok: !reading, yes: `Singularr knows what the library holds`, no: reading, wait: true },
    ];
  }

  /* ---- The steps ---- */

  /* What comes over, what Singularr has of its own and what stays, each with why. */
  function inventory(f) {
    const o = f.outline, clients = by(f, 'downloads').map(i => i.name), live = o.lists.filter(l => l.on);
    const search = words([...by(f, 'indexers').map(i => i.name), f.feeds ? many(f.feeds, 'direct indexer') : ''].filter(Boolean));
    return html`<div class="tk-groups">
      <section><h4>Comes over</h4><ul>
        ${row(many(o.titles, f.k.one, f.k.many), f.k.kind === 'movie' ? 'With which ones you follow' : 'With the seasons and episodes you follow')}
        ${row('Quality profiles', f.fixed ? 'Each becomes the one of Singularr chosen below' : 'With their qualities, custom formats and points, upgrade limits and language, or one of Singularr instead')}
        ${o.exclusions ? row(many(o.exclusions, 'exclusion'), 'Titles that are never added again') : ''}
        ${row('Naming', o.renames ? `New files are named as ${f.name} names them` : `${f.name} keeps the names files come with, and so does Singularr`)}
        ${row('Your files', 'They stay where they are. Nothing is moved or renamed')}</ul></section>
      <section><h4>Singularr has its own</h4><ul>
        ${row('Download client', clients.length ? `${words(clients)}, connected` : 'None connected yet', '#tab=integrations&role=downloads', clients.length ? 'Open' : 'Connect')}
        ${row('Indexers', `${f.name} has ${num(o.indexers.length)}. ${search ? `Singularr searches ${search}` : 'Singularr has none yet'}`, '#tab=integrations&role=indexers', search ? 'Open' : 'Connect')}
        ${row('Notifications', o.notices.length ? `${f.name} tells ${some(o.notices)}. Singularr sends its own` : 'Singularr sends its own', '#tab=notifications', 'Open')}</ul></section>
      <section><h4>Stays with ${f.name}</h4><ul>
        ${o.lists.length ? row(many(o.lists.length, 'import list'), `${some(o.lists.map(l => l.name))}.${live.length ? ` ${live.length === o.lists.length ? (live.length === 1 ? 'It adds' : 'They add') : `${num(live.length)} of them ${live.length === 1 ? 'adds' : 'add'}`} titles there.` : ''} Make the ones you want in Singularr`, MQ.to('library', { workspace: 'lists' }), 'Import lists') : ''}
        ${o.delays ? row(many(o.delays, 'delay profile'), 'Singularr does not wait for a better release. It replaces a file when one comes') : ''}
        ${row('History', 'What it downloaded before stays readable there')}</ul></section></div>`;
  }

  function setup(f, c) {
    const names = f.choices.nativeProfiles, label = id => named(f, id);
    const own = f.outline.profiles.filter(p => theirs(f, p)).map(p => '+' + p.name);
    const section = c.open.find(x => MQ.librarySetup.key(x.binding) === c.section), why = lacks(f, c);
    const matched = match(f, c), base = standing(f, c);
    const linked = f.all.find(l => l.ownerDefined && l.management === 'connected' && l.manager === f.id);
    const fields = html`<div class="tk-fields">
      <label class="mq-field"><span>Library name</span><input class="mq-input" data-set="name" value="${c.name}" maxlength="80"></label>
      <label class="mq-field"><span>Quality profile</span><select class="mq-input" data-set="profile">${[...own, ...names].map(n => pick(n, label(n), c.profile))}</select></label>
      ${c.open.length ? html`<label class="mq-field"><span>On the media server</span><select class="mq-input" data-set="section">${pick('', 'Not linked', c.section)}
        ${c.open.map(s => pick(MQ.librarySetup.key(s.binding), s.name, c.section))}</select></label>` : ''}
      ${c.listed ? html`<label class="mq-field"><span>Download category</span><select class="mq-input" data-set="category">${pick('', 'None', c.category)}${c.categories.map(x => pick(x, x, c.category))}</select>
        ${c.category ? '' : html`<small>To keep these downloads apart from ${f.name}'s, make a category such as ${f.k.category} in the download client, then choose it here.</small>`}</label>` : ''}
      <fieldset class="tk-folders"><legend>Folders</legend>${c.folders.map((x, i) => html`<div><label><input type="checkbox" data-folder="${i}"${raw(x.on ? ' checked' : '')}> <code>${x.root}</code></label>
        ${section ? html`<label><span>Seen by the media server as</span><select class="mq-input" data-plex="${i}"${raw(x.on ? '' : ' disabled')}>${pick('', 'Choose', x.plex)}${section.locations.map(p => pick(p, p, x.plex))}</select></label>` : ''}</div>`)}</fieldset></div>`;
    return html`<div class="tk-setup"><section class="tk-into"><h4>Into which library</h4>
      <select class="mq-input" data-set="into" aria-label="Library">${pick('', 'A new library', c.into)}${f.own.map(l => pick(l.id, l.name, c.into))}</select>
      ${c.into ? '' : html`<p>${c.name} · ${words(c.folders.filter(x => x.on).map(x => x.root)) || 'No folder'} · ${label(c.profile) || 'No quality profile'}</p>
        <details${raw(why || c.expanded ? ' open' : '')}><summary>Change the new library</summary>${fields}</details>`}
      ${linked && !c.into ? html`<p class="tk-note">${linked.name} is set to ${f.name} in its own settings. To keep that library, <a class="mq-link" href="#tab=libraries&library=${encodeURIComponent(linked.id)}">switch its manager</a> first, then come back.</p>` : ''}
      ${why ? html`<p class="tk-note" data-why>${why}</p>` : ''}</section>
      ${f.outline.profiles.length ? html`<section class="tk-match"><h4>Quality profiles</h4><table><thead><tr><th>In ${f.name}</th><th>Titles</th><th>In Singularr</th></tr></thead><tbody>
        ${f.outline.profiles.map(p => html`<tr><th scope="row">${p.name}</th><td>${num(p.titles)}</td><td><select class="mq-input" data-match="${p.name}" aria-label="Singularr profile for ${p.name}">
          ${pick('', `As the library: ${label(base) || 'none'}`, matched[p.name])}${[theirs(f, p) ? '+' + p.name : '', ...names].filter(n => n && n !== base).map(n => pick(n, label(n), matched[p.name]))}</select></td></tr>`)}</tbody></table>
        ${f.fixed ? html`<p>Singularr reads its quality profiles from a file, so ${f.name}'s cannot be added. <a class="mq-link" href="${MQ.to('rules', null, { tab: 'profiles' })}">Change that under Quality profiles</a>.</p>` : leftover(f)}</section>` : ''}</div>`;
  }
  /* What of its profiles has no like here: by name, with its points and why. */
  function leftover(f) {
    const rows = new Map();
    for (const p of f.outline.profiles) {
      if (p.problem) rows.set('p' + p.name, { name: p.name, why: p.problem });
      for (const q of p.qualitiesLeft || []) rows.set('q' + q, { name: q, why: 'Singularr has no such quality' });
      for (const x of p.left || []) rows.set(x.name, { name: x.name, points: x.points, why: x.reason });
    }
    return rows.size ? html`<details class="tk-left"><summary>${many(rows.size, 'thing')} in them cannot come over</summary><ul>${[...rows.values()].map(x => html`<li><b>${x.name}</b>${x.points ? html` <span>${x.points > 0 ? '+' : ''}${num(x.points)} points</span>` : ''}<small>${x.why}</small></li>`)}</ul></details>` : '';
  }

  /* The first files a better release would take the place of, each with that release. */
  function swapped(f) {
    const total = f.plan?.counts?.replacing || 0, rows = f.swaps.slice(0, SWAPS);
    if (!rows.length) return '';
    return html`<div class="tk-swaps"><h4>${total > rows.length ? `${num(rows.length)} of the ${num(total)} files` : many(total, 'file')} it would replace</h4>
      <table><thead><tr><th scope="col">${f.k.kind === 'show' ? 'Episode' : 'Movie'}</th><th scope="col">In the library</th><th scope="col">Would take its place</th></tr></thead>
      <tbody>${rows.map(r => html`<tr><th scope="row">${r.title || 'TMDB ' + r.tmdb}<small>${r.season == null ? r.edition || r.year || '' : MQ.fmt.ep(r.season, r.episode)}</small></th>
        <td>${(r.files || []).join(', ') || 'Not read yet'}</td><td>${r.release}</td></tr>`)}</tbody></table></div>`;
  }

  /* Whether files have the points the service gives them. One that has fewer here is replaced by what the service leaves alone. */
  function scoring(f) {
    const s = f.scores, n = differ(f), less = lower(f), off = inexact(f), step = { id: 'scores', title: `Points as in ${f.name}` };
    const again = button('again', 'Read again'), take = button('exact', `Take ${f.name}'s points over exactly`, true);
    if (!f.home) return { ...step, state: 'later', short: 'So that only a better file replaces one you have' };
    if (!s) return { ...step, state: 'open', short: 'Not compared', body: () => html`<p>Singularr could not compare the points of your files.</p>`, foot: () => again };
    if (s.waiting) return { ...step, state: 'open', short: `${num(s.waiting)} of ${many(s.files, 'file')} are being scored again`, body: () => html`<p>The quality profiles changed. Singularr scores your files with them now.</p>`, foot: () => again };
    if (!n && !off.length) return { ...step, state: 'done', short: s.files ? `${s.files === 1 ? 'Your file scores' : `All ${num(s.files)} files score`} the same here` : 'No file to compare yet' };
    if (!less && !off.length) return { ...step, state: 'done', short: `No file has fewer points here, ${num(n)} ${n === 1 ? 'has' : 'have'} more` };
    const why = r => [r.onlyThere.length ? `${words(r.onlyThere)} only in ${f.name}` : '', r.onlyHere.length ? `${words(r.onlyHere)} only in Singularr` : ''].filter(Boolean).join('. ') || 'The same rules with other points';
    return { ...step, state: off.length ? 'now' : 'open', short: n ? `Of ${many(s.files, 'file')}, ${[less ? `${num(less)} ${less === 1 ? 'has' : 'have'} fewer points here` : '', n > less ? `${num(n - less)} ${less ? 'more' : n - less === 1 ? 'has more points here' : 'have more points here'}` : ''].filter(Boolean).join(' and ')}` : 'Your files score the same, other rules or limits differ',
      body: () => html`<p>${less ? `A file with fewer points here than in ${f.name} may be replaced by a release ${f.name} would leave alone.` : n ? `No file has fewer points here than in ${f.name}.` : `A rule or a limit that none of your files meets is not the same as in ${f.name}.`}
          ${off.length ? '' : f.fixed ? "Singularr reads its quality profiles from a file, so the points cannot be changed here." : `The quality profiles are as in ${f.name}. What is left comes from rules that cannot come over, or from titles with a quality profile of Singularr's own.`}</p>
        ${s.others.length ? html`<div class="tk-swaps tk-scores"><h4>${s.others.length === n ? many(n, 'difference') : `The largest of ${many(n, 'difference')}`}${less && n > less ? ', those with fewer points first' : ''}</h4>
          <table><thead><tr><th scope="col">${f.k.kind === 'show' ? 'Episode' : 'Movie'}</th><th scope="col">In ${f.name}</th><th scope="col">In Singularr</th><th scope="col">Why</th></tr></thead>
          <tbody>${s.others.map(r => html`<tr><th scope="row">${r.title}${r.season == null ? '' : html`<small>${r.episodes.map(e => MQ.fmt.ep(r.season, e)).join(', ') || MQ.fmt.ep(r.season)}</small>`}</th>
            <td>${num(r.there)}</td><td>${num(r.here)}</td><td>${why(r)}</td></tr>`)}</tbody></table></div>` : ''}${n && !off.length ? leftover(f) : ''}`,
      foot: () => (off.length ? html`${take}<span>${words(off.map(p => f.label.get(p.suggested) || p.suggested))} ${off.length > 1 ? 'keep their names' : 'keeps its name'} and what you refuse yourself.</span>` : again) };
  }

  /* The six steps: number, title, state (done, now, later, open) and what is drawn in each. */
  function steps(f) {
    const c = choice(f), o = f.outline, copied = !!f.home, live = on(f), trial = trying(f), n = f.k.many;
    const counts = f.plan?.counts || {}, moved = f.items ? f.items.length - f.left : 0, tests = copied ? checks(f) : [];
    const stuck = tests.filter(t => !t.ok), list = copied ? needs(f) : [], waits = f.plan?.problem || '';
    const half = copied && !live && !!o.pausedAt;
    const results = MQ.to('activity', null, { tab: 'wanted' });
    return [
      { id: 'connect', title: `${f.name} is connected`, state: 'done', short: [o.queue ? `${many(o.queue, 'download')} in its queue` : 'Nothing in its queue', o.searches ? 'it searches by itself' : 'its own searching is off'].join(', ') },
      { id: 'bring', title: copied ? `${many(moved, f.k.one, n)} copied to ${f.home.name}` : 'What comes over', state: copied ? 'done' : 'now',
        short: copied ? (f.left ? `${many(f.left, f.k.one, n)} still only in ${f.name}` : `Everything ${f.name} follows is here`) : '',
        body: () => html`<p>Singularr reads this from ${f.name} and copies it. ${f.name} is not changed and keeps working.</p>${inventory(f)}${setup(f, c)}`,
        foot: () => html`${button('copy', 'Copy and start the trial', true)}<span>Nothing is downloaded yet.</span>` },
      scoring(f),
      { id: 'trial', title: 'Try it side by side', state: !copied ? 'later' : live ? 'done' : 'open',
        short: live ? 'Finished' : copied ? '' : `Singularr says what it would download while ${f.name} does the work`,
        body: () => (trial ? html`<p>${waits || (counts.read ? 'The trial is running. Singularr notes what it would take and sends nothing.' : 'The trial has started. The first results come within a few minutes.')}</p>
          <dl class="tk-counts"><div><dt>Followed</dt><dd>${num(counts.monitored)}</dd></div><div><dt>Missing</dt><dd>${num(counts.missing)}</dd></div>
            <div><dt>Could be better</dt><dd>${num(counts.upgrades)}</dd></div>
            <div><dt>Would download now</dt><dd>${num((counts.trial || 0) - (counts.replacing || 0))}</dd></div><div><dt>Would replace now</dt><dd>${num(counts.replacing)}</dd></div></dl>
          ${swapped(f)}`
          : html`<p>The trial is not running.</p>`),
        foot: () => (trial ? html`<a class="mq-btn" href="${results}">See what it would take</a>${button('again', 'Read again')}` : button('trial', 'Start the trial', !half)) },
      { id: 'switch', title: live ? `Singularr does the ${n}` : 'Switch to Singularr', state: !copied ? 'later' : live ? (o.searches ? 'open' : 'done') : trial || half ? 'now' : 'later',
        short: live ? `It searches${f.plan.upgrades ? ', downloads and upgrades' : ' and downloads'} by itself` : copied && !trial && !half ? 'After the trial' : copied ? '' : `${f.name} stops searching and Singularr starts`,
        body: () => (live ? html`<p>${f.name} still searches by itself, so both could bring the same title. What ${f.name} is set to do with a find is its own setting.</p>` : html`
          ${half ? html`<p class="tk-note">${f.name}'s own searching is off since ${new Date(o.pausedAt).toLocaleString()}, and Singularr's is not on yet. Finish the switch, or turn it on again.</p>` : ''}
          <ul class="tk-checks">${tests.map(check)}
            ${o.queue ? html`<li data-check="queue">${icon('download', 'mq-icon--sm')}<span>${f.name} finishes its ${many(o.queue, 'download')} by itself. ${o.queue === 1 ? 'That title comes' : 'Those titles come'} over when you copy again.</span></li>` : ''}
            ${f.left ? html`<li data-check="left">${icon('info', 'mq-icon--sm')}<span>${many(f.left, f.k.one, n)} not copied yet. The switch tries again.</span><button type="button" class="mq-link" data-act="why">See why</button></li>` : ''}
            ${lower(f) ? html`<li data-check="scores">${icon('info', 'mq-icon--sm')}<span>${many(lower(f), 'file')} ${lower(f) === 1 ? 'has' : 'have'} fewer points here than in ${f.name}, so Singularr may replace what ${f.name} keeps.</span>
              ${inexact(f).length ? html`<button type="button" class="mq-link" data-act="exact">Take ${f.name}'s points over</button>` : ''}</li>` : ''}</ul>
          ${permissions(list)}
          ${f.canReplace || list.some(x => x.action === 'replace-import') ? html`<label class="tk-option"><input type="checkbox" data-replace${raw(replaces(f, c) ? ' checked' : '')}> Replace a file with a better one by itself, as ${f.name} does. The old file is kept for 7 days.</label>` : ''}`),
        foot: () => (live ? button('pause', `Turn off ${f.name}'s searching`, true)
          : html`<button type="button" class="mq-btn mq-btn--primary" data-act="switch"${raw(stuck.length ? ' disabled' : '')}>${half ? 'Finish the switch' : 'Switch to Singularr'}</button>
            ${half ? button('resume', `Turn ${f.name}'s searching on again`) : ''}${stuck.length ? html`<span>${stuck.every(t => t.wait) ? 'This is ready in a few minutes.' : 'First set right what is marked above.'}</span>${stuck.some(t => t.wait) ? button('again', 'Read again') : ''}` : ''}`) },
      { id: 'back', title: `Way back to ${f.name}`, state: copied ? 'open' : 'later', short: copied ? '' : 'Whenever you want, before or after the switch',
        body: () => html`<p>Gives the job back: Singularr stops searching, what it follows goes back to how it was before the copy, and ${o.pausedAt ? `${f.name}'s searching is turned on as it was` : `${f.name} goes on as it is`}. Files Singularr brought stay in the library.</p>`,
        foot: () => button('back', `Give it back to ${f.name}`) },
    ];
  }

  /* ---- The acts ---- */

  const reasons = left => {
    const groups = new Map();
    for (const x of left) groups.set(x.reason, [...(groups.get(x.reason) || []), x.title]);
    return html`${[...groups].sort((a, b) => b[1].length - a[1].length).map(([why, titles]) => html`<section><h4>${why}</h4><p>${some(titles.filter(Boolean), 12) || many(titles.length, 'title')}</p></section>`)}`;
  };
  /* The profiles are the ones shown when it starts: a library made on the way does not change what they stand for. */
  const copyPart = (f, c, target, label, id = x => x) => {
    const shown = Object.entries(match(f, c)).filter(([, x]) => x);
    return { label, work: async progress => {
      const r = await copy(f, target(), Object.fromEntries(shown.map(([name, x]) => [name, id(x)])), progress);
      return `${many(r.moved, f.k.one, f.k.many)} copied${r.left.length ? `, ${num(r.left.length)} left with ${f.name}` : ''}`;
    } };
  };

  const ACTS = {
    async copy(f, c) {
      const why = lacks(f, c);
      if (why) { MQ.toast(why, 'warn'); return; }
      let target = c.into;
      const own = bringing(f, c);
      await run(f, `Copying from ${f.name}`, [
        ...own.parts,
        ...(target ? [] : [{ label: `Make the library ${c.name.trim()}`, work: async () => { target = await makeLibrary(f, c); } }]),
        ...(f.outline.exclusions ? [{ label: 'Copy the titles that are never added again', work: async () => {
          const r = must(await MQ.send('POST', '/acquire/title-exclusions/import', { manager: f.id }));
          return `${r.added ? `${many(r.added, 'title')} added` : 'All of them are here already'}${r.unmatched?.length ? `, ${num(r.unmatched.length)} without a match` : ''}`;
        } }] : []),
        copyPart(f, c, () => target, `Copy the ${f.k.many} and what you follow`, own.id),
        { label: 'Start the trial', work: () => schedule(target, { mode: 'trial' }) },
      ], () => `Copied. ${f.name} was not changed, and the trial is running.`);
    },
    /* The service's points written over the profiles here, and then every file scored with them. */
    async exact(f) {
      const all = inexact(f), names = words(all.map(p => f.label.get(p.suggested) || p.suggested));
      if (!await MQ.ask(`Take ${f.name}'s points over exactly?`, `${names} ${all.length > 1 ? 'get' : 'gets'} the qualities, limits, rules and points ${f.name} has now. The version before stays under Quality profiles, in the history.`, 'Take them over')) return;
      let last = null;
      await run(f, `Taking ${f.name}'s points over`, [
        { label: `Write them over ${names}`, work: async () => {
          const r = must(await MQ.send('POST', `/takeovers/${encodeURIComponent(f.id)}/profiles`, { profiles: all.map(p => p.name), exact: true }));
          return `With ${many(r.profiles.reduce((n, p) => n + p.rules, 0), 'rule')} and their points`;
        } },
        { label: 'Score your files again', work: async progress => {
          const until = Date.now() + SCORING;
          for (;;) {
            last = must(await get(`/takeovers/${encodeURIComponent(f.id)}/scores`));
            if (!last.waiting) return many(last.files, 'file');
            if (Date.now() > until) return 'This goes on by itself. Read again in a while';
            progress(100 * (last.files - last.waiting) / (last.files || 1), `${num(last.files - last.waiting)} of ${num(last.files)}`);
            await new Promise(done => { setTimeout(done, 2000); });
          }
        } },
      ], () => (last?.waiting ? `The points are as in ${f.name}.` : last.same === last.files ? `Your files score as in ${f.name} now.`
        : `${num(last.same)} of ${many(last.files, 'file')} score as in ${f.name} now.`));
    },
    trial: f => run(f, 'Starting the trial', [{ label: 'Start the trial', work: () => schedule(f.home.id, { mode: 'trial' }) }], () => 'The trial is running.'),
    async switch(f, c) {
      const list = needs(f), replace = replaces(f, c) && (f.canReplace || list.some(x => x.action === 'replace-import'));
      const yes = await MQ.ask('Switch to Singularr?', [`Singularr searches for your ${f.k.many} and downloads them from now on`,
        f.outline.searches ? `${f.name} stops searching by itself` : '', replace ? 'Better files replace the ones you have' : ''].filter(Boolean).join('. ') + '. You can go back later.', 'Switch to Singularr');
      if (!yes) return;
      await run(f, 'Switching to Singularr', [
        ...granting(list),
        ...(f.outline.searches ? [{ label: `Turn off ${f.name}'s own searching`, work: async () => {
          must(await MQ.send('POST', `/takeovers/${encodeURIComponent(f.id)}/pause`));
          return 'What it is downloading, it finishes';
        } }] : []),
        ...(f.left ? [copyPart(f, c, () => f.home.id, `Copy the ${f.k.many} that are left`)] : []),
        { label: "Turn on Singularr's searching", work: () => schedule(f.home.id, { mode: 'on', ...(replace ? { replaceMode: 'auto', keepDays: f.plan.keepDays || 7 } : {}) }) },
      ], () => `Singularr does the ${f.k.many} now.`);
    },
    async pause(f) {
      if (!await MQ.ask(`Turn off ${f.name}'s searching?`, `${f.name} no longer looks for releases by itself, on any of its indexers. The way back turns it on as it was.`, 'Turn off')) return;
      const list = needs(f).filter(x => x.action === 'pause-search');
      await run(f, `Turning off ${f.name}'s searching`, [
        ...granting(list, `Allow Singularr to change ${f.name}'s searching`),
        { label: `Turn off ${f.name}'s own searching`, work: async () => { must(await MQ.send('POST', `/takeovers/${encodeURIComponent(f.id)}/pause`)); } },
      ], () => `${f.name} no longer searches by itself.`);
    },
    resume: f => run(f, `Turning ${f.name}'s searching on`, [
      { label: `Turn ${f.name}'s own searching on as it was`, work: async () => { must(await MQ.send('POST', `/takeovers/${encodeURIComponent(f.id)}/resume`)); } },
    ], () => `${f.name} searches by itself again.`),
    async back(f) {
      if (!await MQ.ask(`Give the ${f.k.many} back to ${f.name}?`, `Singularr stops searching for them and forgets what it copied. Files stay. What you changed here since the copy stays in Singularr, with what was copied in the same step.`, 'Give it back')) return;
      const mine = [...f.receipts.get(f.home.id)].sort((a, b) => b.id - a.id), total = mine.reduce((n, r) => n + r.count, 0);
      await run(f, `Giving the ${f.k.many} back`, [
        { label: "Turn off Singularr's searching", work: () => schedule(f.home.id, { mode: 'off' }) },
        { label: 'Put back what was followed before', work: async progress => {
          let back = 0, kept = 0;
          for (const r of mine) {
            const plan = await ask({ target: f.home.id, restore: r.id });
            const saved = plan.ok && plan.data?.revision ? await ask({ target: f.home.id, restore: r.id, confirm: plan.data.revision, beside: true }) : plan;
            if (saved.ok && saved.data?.restored) back += saved.data.titles;
            else if (saved.status === 409 || saved.status === 400) kept += r.count;
            else must(saved);
            progress(100 * (back + kept) / (total || 1), `${num(back + kept)} of ${num(total)}`);
          }
          return `${many(back, f.k.one, f.k.many)} put back${kept ? `, ${num(kept)} changed since and stay in Singularr` : ''}`;
        } },
        ...(f.outline.pausedAt ? [{ label: `Turn ${f.name}'s own searching on as it was`, work: async () => { must(await MQ.send('POST', `/takeovers/${encodeURIComponent(f.id)}/resume`)); } }] : []),
      ], () => `${f.name} does the ${f.k.many} again.`);
      MQ.hash.set({ into: null });
      chosen.delete(f.id);
    },
    async why(f, c, trigger) {
      trigger.disabled = true;
      const dialog = MQ.dialog({ wide: true, title: `Still only in ${f.name}`, body: html`<div class="tk-why" role="status">Checking ${many(f.left, f.k.one, f.k.many)}…</div>`,
        foot: html`<button type="button" class="mq-btn" data-close>Close</button>` });
      const slot = $('.tk-why', dialog.el);
      try {
        const r = await copy(f, f.home.id, {}, (pct, note) => { if (slot.isConnected) slot.innerHTML = String(MQ.progress(pct, 'info', note)); }, false);
        if (slot.isConnected) slot.innerHTML = String(r.left.length ? reasons(r.left) : html`<p>Nothing holds them back now. The switch copies them.</p>`);
      } catch (e) {
        if (slot.isConnected) slot.textContent = e instanceof Stop ? e.message : 'Could not check them. Try again.';
      } finally { trigger.disabled = false; }
    },
  };

  function change(f, c, t, slot) {
    if (t.dataset.match !== undefined) { c.profiles[t.dataset.match] = t.value; return false; }
    if (t.dataset.replace !== undefined) { c.replace = t.checked; return false; }
    if (t.dataset.folder !== undefined) c.folders[t.dataset.folder].on = t.checked;
    else if (t.dataset.plex !== undefined) c.folders[t.dataset.plex].plex = t.value;
    else if (t.dataset.set) c[t.dataset.set] = t.value;
    else return false;
    if (t.dataset.set === 'section') {
      const places = c.open.find(x => MQ.librarySetup.key(x.binding) === c.section)?.locations || [];
      for (const x of c.folders) if (!places.includes(x.plex)) x.plex = places.find(p => last(p) === last(x.root)) || '';
    }
    c.expanded = !!$('.tk-into details', slot)?.open;
    const body = $('[data-step="bring"] .tk-body', slot);
    if (!body) return false;
    const into = MQ.el(html`<div>${setup(f, c)}</div>`);
    $('.tk-into', body).replaceWith($('.tk-into', into));
    if ($('.tk-match', into)) $('.tk-match', body)?.replaceWith($('.tk-match', into));
    return true;
  }

  const head = f => ({ title: `Take over ${f.k.many} from ${f.name}`,
    text: `Singularr copies what ${f.name} knows, tries it beside ${f.name}, and then does the work. You can go back at any step.` });
  MQ.takeover.add(Object.keys(KINDS), { read, draft: start, settle, head, steps, acts: ACTS, change });
})();
