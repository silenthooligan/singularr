/* The guides for the smaller jobs (takeover.js draws them): subtitles from Bazarr, the library cleanup from Maintainerr,
   the download cleanup from Cleanuparr and the play history from Tautulli. Singularr reads how the service is set,
   sets itself the same way and says what it has nothing like. The switch turns off in the service what Singularr does
   from then on, each part as chosen, and the way back turns it on again there. */
(() => {
  'use strict';
  const { html, icon, raw, fmt } = MQ;
  const { Stop, must, get, num, many, words, choice, chosen, run, row, button, pick, some, check, missing, permissions, granting, work, parts, going, switching, offList, turnOff, turnOn } = MQ.takeover.kit;
  const verb = (n, one, more) => (n === 1 ? one : more);
  const at = id => encodeURIComponent(id);
  const plan = id => get(`/takeovers/${at(id)}/plan`);
  const type = (f, t) => f.services.find(i => i.type === t);
  const connect = t => MQ.to('settings', null, { tab: 'integrations', configure: t });
  const KIND = { movie: ['movie', 'movies', 'Movies'], show: ['show', 'shows', 'Shows'] };

  /* ---- What the guides of a library's schedule share ---- */

  /* The libraries Singularr manages, with what is saved for this job. f.said is what the service told of itself; it is
     null where the service no longer answers but Singularr already does the job: somebody turned it off. */
  async function scheduled(f, path, what) {
    const [said, set, own] = await Promise.all([plan(f.id), get(path), work(f.id)]);
    if (!set.ok) return { problem: `Singularr's own ${what} could not be read. ${set.data?.detail || 'Try again.'}` };
    const libraries = set.data.libraries || [], used = libraries.filter(l => l.mode !== 'off');
    if (!said.ok && !used.length) return { problem: said.data?.detail || `${f.name} did not answer.` };
    return { said: said.ok ? said.data : null, working: !!said.data?.plan?.working, work: own, set: set.data, libraries, used,
      copied: used.length > 0, live: used.length > 0 && used.every(l => l.mode === 'on') };
  }
  const chosenOf = (f, c) => f.libraries.filter(l => c.on[l.library]);
  const tick = f => Object.fromEntries(f.libraries.map(l => [l.library, l.mode !== 'off' || l.linked]));
  const libraries = (f, c) => html`<fieldset class="tk-who"><legend>In which libraries</legend>${f.libraries.map(l => html`<label class="tk-option">
    <input type="checkbox" data-library="${l.library}"${raw(c.on[l.library] ? ' checked' : '')}> <span>${l.name}${l.linked ? '' : html`<small>No media server library is linked to it</small>`}</span></label>`)}</fieldset>`;
  /* No library of Singularr to do the job for: it starts with the libraries themselves. */
  function homeless(f) {
    const from = f.services.filter(i => ['radarr', 'sonarr'].includes(i.type) && MQ.takeover.takes(i));
    return html`<p class="tk-note" data-why>Singularr does this for the libraries it manages, and it manages none yet.
      ${from.length ? from.map((i, n) => html`${n ? ' or ' : ''}<a class="mq-link" href="${MQ.takeover.href(i.id)}">${n ? 'from' : 'Take one over from'} ${i.name}</a>`) : html`<a class="mq-link" href="#tab=libraries">Libraries</a>`}</p>`;
  }
  /* One library's saved settings, changed over what is saved now. */
  async function save(path, library, keys, change) {
    const now = must(await get(path)), l = (now.libraries || []).find(x => x.library === library);
    if (!l) throw new Stop('This library is no longer there.');
    must(await MQ.send('PUT', `${path}/${at(library)}`, { revision: l.revision, ...Object.fromEntries(keys.map(k => [k, l[k]])), ...change }));
  }
  const modes = (f, path, keys, mode, label) => f.used.filter(l => l.mode !== mode).map(l => ({ label: label(l), work: () => save(path, l.library, keys, { mode }) }));
  /* Whether the service still does by itself what Singularr does (pre: which of its parts that is). It holds nothing
     up: both can work side by side. */
  const both = (f, pre) => (f.work ? parts(f).some(pre) : f.working);
  const quiet = (f, pre, text) => check({ id: 'off', ok: !both(f, pre), yes: !f.said ? `${f.name} does not answer, so it does nothing here` : f.work?.kept.length ? `Turned off in ${f.name}: ${some(f.work.kept)}` : `${f.name} does not do this by itself`,
    no: `${f.name} still does this by itself${text ? `, ${text}` : ''}.${f.work ? '' : ' Turn it off there.'}` });
  /* After the switch, while the service still does it too: the same list, with a button of its own. */
  const late = (f, c, pre, text, note, why) => ({ body: () => html`<ul class="tk-checks">${quiet(f, pre, text)}</ul>${parts(f).length ? offList(f, c, pre, note, why) : ''}${permissions(missing(going(f, c, pre).length ? [switching(f)] : []))}`,
    foot: () => html`${parts(f).length ? button('off', `Turn it off in ${f.name}`, true, !going(f, c, pre).length) : ''}${button('again', 'Read again')}` });
  const offNow = (f, c, pre) => { const list = going(f, c, pre); return run(f, `Turning it off in ${f.name}`, [...granting(missing([switching(f)])), ...turnOff(f, list)], () => `${some(list.map(p => p.name))} ${verb(list.length, 'is', 'are')} off in ${f.name}.`); };
  /* What the last line of a switch says of the service. */
  const rest = (f, list) => { const left = parts(f).filter(p => !list.includes(p)).map(p => p.name); return left.length ? ` ${f.name} goes on with: ${some(left)}.` : f.work ? ` ${f.name} no longer does this by itself.` : f.working ? ` ${f.name} still does it too: turn it off there.` : ''; };
  const again = f => (f.work?.kept.length ? `Singularr first turns on again in ${f.name}: ${some(f.work.kept)}.` : f.said && !f.working ? `Singularr turned nothing off in ${f.name}: turn it on there first.` : '');
  const service = f => ({ id: 'connect', title: f.said ? `${f.name} is connected` : `${f.name} does not answer`, state: 'done',
    short: f.said ? (f.working ? 'It does this by itself' : 'It no longer does this by itself') : 'Nothing below needs it any more, apart from the way back' });
  const problems = f => f.used.filter(l => l.problem).map(l => html`<p class="tk-note" data-why>${l.name}: ${l.problem}</p>`);
  const count = (f, key) => f.used.reduce((n, l) => n + (l.counts?.[key] || 0), 0);
  const figure = (label, n) => html`<div><dt>${label}</dt><dd>${n}</dd></div>`;
  const started = f => (f.used.every(l => l.passedAt) ? 'The trial is running.' : 'The trial has started. The first results come with the next run.');

  /* ---- Bazarr: subtitles ---- */

  const SUBS = '/acquire/subtitles/schedules';
  const SUB_KEYS = ['mode', 'wanted', 'embedded', 'least', 'machine', 'ai', 'timing', 'upgradeDays', 'dailyLimit', 'whisper'];
  const SUB_PAGE = MQ.to('library', { workspace: 'subtitles' });
  const FORM = { sdh: ' with sound captions', forced: ' (foreign parts only)' };
  const INSIDE = { any: ['Count', 'A video with a subtitle inside is not missing it'], text: ['Text ones count', 'Picture subtitles (PGS, VobSub) inside a video do not'], none: ['Do not count', 'A video needs one beside it'] };
  const wants = list => words(list.map(w => fmt.lang(w.language) + (FORM[w.form] || ''))) || 'No language';
  const scopes = f => (f.said?.plan?.subtitles?.scopes || []).filter(s => f.libraries.some(l => l.kind === s.kind));
  const scope = (f, kind) => scopes(f).find(s => s.kind === kind);
  const profile = (f, c, kind) => scope(f, kind)?.profiles[c.profile[kind] || 0];

  const allOf = () => true;
  /* A part of the service's work, ticked or not. */
  const ticked = (c, t) => { if (t.dataset.off === undefined) return false; (c.off ||= {})[t.dataset.off] = t.checked; return 'draw'; };

  const bazarr = {
    read: f => scheduled(f, SUBS, 'subtitle settings'),
    draft: f => ({ on: tick(f), profile: {}, whisper: !!f.said?.plan?.subtitles?.sources.includes('Whisper') && !f.set.whisperNeeds }),
    head: f => ({ title: `Take over subtitles from ${f.name}`, text: `Singularr takes the languages and scores ${f.name} has, tries them beside it, and then fetches what is missing. You can go back at any step.` }),
    steps(f) {
      const c = choice(f), { copied, live, used, set } = f, there = f.said?.plan?.subtitles, mine = scopes(f);
      const source = !set.provider?.needs, whisper = copied ? used.some(l => l.whisper !== 'off') : c.whisper;
      const others = (there?.sources || []).filter(s => !['OpenSubtitles.com', 'Whisper'].includes(s));
      const without = mine.reduce((n, s) => n + s.without, 0), lost = mine.reduce((n, s) => n + s.missing, 0);
      const ready = chosenOf(f, c).filter(l => profile(f, c, l.kind)?.wants.length);
      const worker = type(f, 'placement'), perms = missing([
        ...(source ? [[type(f, 'opensubtitles'), 'download-subtitles', 'download subtitles from OpenSubtitles.com']] : []),
        ...(whisper ? [[type(f, 'whisper'), 'make-subtitles', 'make subtitles with Whisper']] : []),
        [worker, 'write-subtitles', 'write subtitles beside your videos']]);
      const tests = [
        { id: 'source', ok: source || (whisper && !set.whisperNeeds), yes: `They come from ${words([source ? 'OpenSubtitles.com' : '', whisper ? 'Whisper' : ''].filter(Boolean))}`, no: 'No subtitle source is connected', href: connect('opensubtitles'), label: 'Connect OpenSubtitles.com' },
        { id: 'write', ok: !!worker && worker.state !== 'down', yes: 'They are written beside your videos', no: worker ? 'The import worker does not answer, so nothing can be written' : 'The import worker is not set up, so nothing can be written', href: '#tab=integrations&role=import', label: 'Importing' }];
      const twice = 'so both could fetch the same one', hand = `While its sources are off, searching by hand in ${f.name} finds nothing either.`, offs = going(f, c, allOf);
      const foreign = p => (['OpenSubtitles.com', 'Whisper'].includes(p.name) ? '' : 'Singularr does not search this one');
      const stuck = tests.some(t => !t.ok);
      const body = () => (!f.libraries.length ? homeless(f) : html`<p>Singularr reads this from ${f.name} and sets itself the same way. ${f.name} is not changed and keeps working.</p>
        <div class="tk-groups">
          <section><h4>Comes over</h4><ul>
            ${mine.map(s => html`${row(`${KIND[s.kind][2]}: ${wants(profile(f, c, s.kind)?.wants || [])}`, `A subtitle needs at least ${num(s.least)} of 100. ${f.name} counts ${num(s.missing)} ${verb(s.missing, 'file', 'files')} without one`)}`)}
            ${row(`Subtitles inside a video: ${INSIDE[there.embedded]?.[0].toLowerCase() || there.embedded}`, INSIDE[there.embedded]?.[1] || '')}
            ${row('Better ones', there.upgradeDays ? `Replace a weak one for ${many(Math.min(there.upgradeDays, 90), 'day')}` : 'The first one stays')}
            ${row('The subtitles you have', 'They stay where they are and count')}</ul></section>
          <section><h4>Singularr has its own</h4><ul>
            ${row('OpenSubtitles.com', source ? `Connected${set.provider?.remaining != null ? `, ${num(set.provider.remaining)} downloads left today` : ''}` : 'Not connected yet', connect('opensubtitles'), source ? 'Open' : 'Connect')}
            ${row('Whisper', set.whisperNeeds ? 'Makes the ones nobody offers, when connected' : 'Connected. Makes the ones nobody offers', connect('whisper'), set.whisperNeeds ? 'Connect' : 'Open')}
            ${row('Timing', "Checked against the video's sound, and corrected")}</ul></section>
          <section><h4>Stays with ${f.name}</h4><ul>
            ${others.length ? row(some(others), `${others.length === 1 ? 'A source' : 'Sources'} Singularr does not search`) : ''}
            ${without ? row(many(without, 'title'), `${verb(without, 'Has', 'Have')} no language there. Here the library's languages are for every title`) : ''}
            ${row('History', 'What it fetched before stays readable there')}</ul></section></div>
        <section class="tk-choices">${libraries(f, c)}
          ${mine.filter(s => s.profiles.length > 1).map(s => html`<label class="mq-field"><span>Languages for ${KIND[s.kind][1]}</span><select class="mq-input" data-profile="${s.kind}">
            ${s.profiles.map((p, n) => pick(String(n), `${p.name}: ${wants(p.wants)} (${many(p.titles, 'title')})`, String(c.profile[s.kind] || 0)))}</select></label>`)}
          ${set.whisperNeeds ? '' : html`<label class="tk-option"><input type="checkbox" data-whisper${raw(c.whisper ? ' checked' : '')}> Make the ones nobody offers with Whisper</label>`}</section>`);
      return [
        service(f),
        { id: 'bring', title: copied ? `${words(used.map(l => l.name))} ${verb(used.length, 'has', 'have')} the languages and scores` : 'What comes over', state: copied ? 'done' : 'now',
          short: copied ? words([...new Set(used.map(l => wants(l.wanted)))]) : '', body,
          foot: () => (f.libraries.length ? html`${button('copy', 'Copy and start the trial', true, !ready.length)}<span>${ready.length ? 'Nothing is downloaded yet.' : 'Choose a library and its languages.'}</span>` : '') },
        { id: 'trial', title: 'Try it side by side', state: !copied ? 'later' : live ? 'done' : 'open', short: live ? 'Finished' : copied ? '' : `Singularr says what it would fetch while ${f.name} does the work`,
          body: () => html`<p>${started(f)} Singularr notes what it would take and downloads nothing.</p>${problems(f)}
            <dl class="tk-counts">${figure('Videos read', `${num(count(f, 'read'))} of ${num(count(f, 'videos'))}`)}${figure('Missing here', num(count(f, 'missing')))}${f.said ? figure(`Missing in ${f.name}`, num(lost)) : ''}${figure('Would fetch now', num(count(f, 'trial')))}</dl>`,
          foot: () => html`<a class="mq-btn" href="${SUB_PAGE}">See what it would fetch</a>${button('again', 'Read again')}` },
        live ? { id: 'switch', title: 'Singularr fetches the subtitles', state: both(f, allOf) ? 'now' : 'done', stay: both(f, allOf), short: both(f, allOf) ? '' : 'It searches, downloads and writes them by itself',
          ...late(f, c, allOf, twice, hand, foreign) }
          : { id: 'switch', title: 'Switch to Singularr', state: copied ? 'now' : 'later', short: copied ? '' : 'Singularr fetches what is missing by itself',
            body: () => html`<ul class="tk-checks">${tests.map(check)}${parts(f).length ? '' : quiet(f, allOf, twice)}</ul>${parts(f).length ? offList(f, c, allOf, hand, foreign) : ''}${permissions([...perms, ...missing(offs.length ? [switching(f)] : [])])}`,
            foot: () => html`${button('switch', 'Switch to Singularr', true, stuck)}${stuck ? html`<span>First set right what is marked above.</span>${button('again', 'Read again')}` : ''}` },
        back(f, `${again(f)} Singularr stops looking for subtitles. Those it wrote stay beside the videos.`),
      ];
    },
    acts: {
      copy: (f, c) => run(f, `Setting up like ${f.name}`, chosenOf(f, c).filter(l => profile(f, c, l.kind)?.wants.length).map(l => ({ label: `Set up ${l.name} and start its trial`, work: async () => {
        const s = scope(f, l.kind), there = f.said.plan.subtitles, list = profile(f, c, l.kind).wants.slice(0, 10);
        await save(SUBS, l.library, SUB_KEYS, { mode: 'trial', wanted: list, embedded: there.embedded, least: s.least, upgradeDays: Math.min(there.upgradeDays || 0, 90),
          whisper: !c.whisper ? 'off' : l.whisper !== 'off' ? l.whisper : 'translate' });
        return wants(list);
      } })), () => `The trial is running. ${f.name} was not changed.`),
      async switch(f, c) {
        const list = going(f, c, allOf), perms = [...bazarrNeeds(f), ...missing(list.length ? [switching(f)] : [])];
        if (!await MQ.ask('Switch to Singularr?', `Singularr fetches the missing subtitles of ${words(f.used.map(l => l.name))} from now on and writes them beside the videos.${list.length ? ` ${some(list.map(p => p.name))} ${verb(list.length, 'goes', 'go')} off in ${f.name}.` : ''} You can go back later.`, 'Switch to Singularr')) return;
        await run(f, 'Switching to Singularr', [...granting(perms), ...modes(f, SUBS, SUB_KEYS, 'on', l => `Turn on ${l.name}`), ...turnOff(f, list)], () => `Singularr fetches the subtitles now.${rest(f, list)}`);
      },
      off: (f, c) => offNow(f, c, allOf),
      async back(f) {
        if (!await MQ.ask(`Give the subtitles back to ${f.name}?`, [again(f), 'Singularr stops looking for them. The ones it wrote stay.'].filter(Boolean).join(' '), 'Give them back')) return;
        await run(f, 'Giving the subtitles back', [...turnOn(f), ...modes(f, SUBS, SUB_KEYS, 'off', l => `Turn off ${l.name}`)], () => `Singularr no longer fetches subtitles.${f.work?.kept.length ? ` ${f.name} does again.` : ` Check that ${f.name} does.`}`);
        chosen.delete(f.id);
      },
    },
    change(f, c, t) {
      if (t.dataset.library !== undefined) c.on[t.dataset.library] = t.checked;
      else if (t.dataset.profile !== undefined) c.profile[t.dataset.profile] = Number(t.value);
      else if (t.dataset.whisper !== undefined) c.whisper = t.checked;
      else return ticked(c, t);
      return 'draw';
    },
  };
  const bazarrNeeds = f => missing([
    ...(f.set.provider?.needs ? [] : [[type(f, 'opensubtitles'), 'download-subtitles']]),
    ...(f.used.some(l => l.whisper !== 'off') ? [[type(f, 'whisper'), 'make-subtitles']] : []),
    [type(f, 'placement'), 'write-subtitles']]);
  const back = (f, text) => ({ id: 'back', title: `Way back to ${f.name}`, state: f.copied || f.live ? 'open' : 'later', short: f.copied || f.live ? '' : 'Whenever you want, before or after the switch',
    body: () => html`<p>${text}</p>`, foot: () => button('back', `Give it back to ${f.name}`) });

  /* ---- Maintainerr: the library cleanup ---- */

  const RULES = '/acquire/retention';
  const RULE_KEYS = ['mode', 'scope', 'watchedDays', 'unplayedDays', 'noticeDays', 'dailyLimit'];
  const LIST = MQ.to('library', { workspace: 'cleanup' });
  const LIMIT = { watchedDays: [0, 365, true], unplayedDays: [30, 3650, true], noticeDays: [1, 90], dailyLimit: [1, 100] };
  const between = (n, [least, most]) => Math.min(most, Math.max(least, n));
  /* A rule comes over when Singularr has its reason and every one of its conditions: leaving a condition out would
     remove more than the rule did. */
  const comes = r => r.active && r.removes && !!r.reason && !r.leftOut.length;
  const stays = r => (!r.active ? 'Off there' : !r.removes ? 'It removes nothing' : r.leftOut.length ? `Singularr has nothing like: ${words(r.leftOut)}` : 'Singularr has no such reason');
  const rules = f => f.said?.plan?.removals?.rules || [];
  /* The rules of one kind as one library's settings. The mildest of several counts: the longest time and the longest
     notice the rules agree on, and requested titles alone as soon as one rule asks for that. */
  function suggestion(f, l) {
    const mine = rules(f).filter(r => r.kind === l.kind && comes(r));
    const watched = mine.filter(r => r.reason === 'watched'), idle = mine.filter(r => r.reason === 'unplayed');
    const most = list => Math.max(...list);
    if (!mine.length) return { scope: l.scope, watchedDays: l.watchedDays, unplayedDays: l.unplayedDays, noticeDays: l.noticeDays, dailyLimit: l.dailyLimit };
    return { scope: mine.some(r => r.requested) ? 'requested' : 'everything',
      watchedDays: watched.length ? between(most(watched.map(r => r.waitDays)), LIMIT.watchedDays) : null,
      unplayedDays: idle.length ? between(most(idle.map(r => (r.idleDays || 0) + r.waitDays)), LIMIT.unplayedDays) : null,
      noticeDays: between(most(mine.map(r => r.waitDays)), LIMIT.noticeDays), dailyLimit: l.dailyLimit };
  }
  const ruled = v => v.watchedDays != null || v.unplayedDays != null;
  const inWords = v => words([v.watchedDays != null ? (v.watchedDays ? `${many(v.watchedDays, 'day')} after it was watched` : 'once it was watched') : '',
    v.unplayedDays != null ? `after ${many(v.unplayedDays, 'day')} without a play` : ''].filter(Boolean)).replace(' and ', ' or ');

  /* Its rules that Singularr does in the libraries chosen go off with the switch. The others go on there. */
  const doubled = f => { const ids = new Map(rules(f).map(r => [r.id, r])); return p => { const r = ids.get(p.id); return !!r && comes(r) && f.used.some(l => l.kind === r.kind); }; };
  const staying = f => { const ids = new Map(rules(f).map(r => [r.id, r])); return p => { const r = ids.get(p.id); return !r || comes(r) ? '' : stays(r); }; };

  const maintainerr = {
    read: f => scheduled(f, RULES, 'cleanup rules'),
    draft: f => ({ on: Object.fromEntries(f.libraries.map(l => [l.library, l.mode !== 'off' || (l.linked && rules(f).some(r => r.kind === l.kind && comes(r)))])),
      set: Object.fromEntries(f.libraries.map(l => [l.library, suggestion(f, l)])) }),
    /* A library made since has its own suggestion. */
    settle: (f, c) => { for (const l of f.libraries) c.set[l.library] ||= suggestion(f, l); },
    head: f => ({ title: `Take over the cleanup from ${f.name}`, text: `Singularr takes the rules it has the same of, lists what would leave beside ${f.name}'s own list, and then removes it. What it removes can be restored for a while. You can go back at any step.` }),
    steps(f) {
      const c = choice(f), { copied, live, used, set } = f, all = rules(f), kept = f.said?.kept || [], unknown = f.said?.keptUnknown || 0;
      const picked = chosenOf(f, c), ready = picked.filter(l => ruled(c.set[l.library]));
      const worker = type(f, 'placement'), perms = missing([[worker, 'delete-files', 'remove files. They go to the recovery folder first']]);
      const unlinked = used.filter(l => !l.linked);
      const tests = [
        { id: 'linked', ok: !unlinked.length, yes: 'The media server says what was played', no: `${words(unlinked.map(l => l.name))} ${verb(unlinked.length, 'has', 'have')} no linked media server library, so nobody knows what was played`, href: '#tab=libraries', label: 'Libraries' },
        { id: 'remove', ok: !!worker && worker.state !== 'down', yes: 'Removed files can be restored', no: worker ? 'The import worker does not answer, so nothing can be removed' : 'The import worker is not set up, so nothing can be removed', href: '#tab=integrations&role=import', label: 'Importing' }];
      const twice = 'so a title leaves on whichever day comes first', pre = doubled(f), offs = going(f, c, pre);
      const stuck = tests.some(t => !t.ok), gone = all.filter(comes), waiting = gone.reduce((n, r) => n + r.waiting, 0);
      const number = (l, key, label, small) => { const [least, most, empty] = LIMIT[key]; return html`<label class="mq-field"><span>${label}</span>
        <input class="mq-input" type="number" inputmode="numeric" min="${least}" max="${most}"${raw(empty ? '' : ' required')} data-rule="${l.library}:${key}" value="${c.set[l.library][key] ?? ''}">${small ? html`<small>${small}</small>` : ''}</label>`; };
      const body = () => (!f.libraries.length ? homeless(f) : html`<p>Singularr reads this from ${f.name} and sets itself the same way. ${f.name} is not changed and keeps working.</p>
        ${all.length ? html`<section class="tk-match tk-people"><h4>Its rules</h4><table><thead><tr><th>Rule</th><th>When</th><th>What it does</th><th>In Singularr</th></tr></thead><tbody>
          ${all.map(r => html`<tr><th scope="row">${r.name}<small>${KIND[r.kind][2]}</small></th><td>${r.conditions.map(x => html`<small>${x}</small>`)}</td><td>${r.action}${r.removes ? html`<small>After ${many(r.waitDays, 'day')}</small>` : ''}</td>
            <td data-comes="${String(comes(r))}">${comes(r) ? 'Comes over' : 'Stays there'}<small>${comes(r) ? (r.reason === 'watched' ? 'As "days after watched"' : 'As "days without a play"') : stays(r)}</small></td></tr>`)}</tbody></table></section>` : html`<p>It has no rules. You can set your own here.</p>`}
        ${kept.length || unknown ? html`<p>${kept.length ? `${f.name} never removes ${some(kept.map(k => k.title), 3)}. Singularr keeps ${verb(kept.length, 'it', 'them')} too.` : ''}${unknown ? ` ${many(unknown, 'more title')} it keeps ${verb(unknown, 'is', 'are')} not in a library here.` : ''}</p>` : ''}
        <section class="tk-choices">${libraries(f, c)}</section>
        ${picked.map(l => html`<section class="tk-rule"><h4>${l.name}</h4><div class="tk-fields tk-five">
          <label class="mq-field"><span>Titles</span><select class="mq-input" data-rule="${l.library}:scope">${pick('requested', 'Requested ones only', c.set[l.library].scope)}${pick('everything', 'Everything', c.set[l.library].scope)}</select></label>
          ${number(l, 'watchedDays', 'Days after watched', 'Empty: watched is no reason')}${number(l, 'unplayedDays', 'Days without a play', 'Empty: unplayed is no reason')}
          ${number(l, 'noticeDays', 'Days of notice', 'It is listed this long before it leaves')}${number(l, 'dailyLimit', 'At most a day', '')}</div>
          ${ruled(c.set[l.library]) ? html`<p>${l.kind === 'movie' ? 'A movie' : 'A season'} leaves ${inWords(c.set[l.library])}.</p>` : html`<p class="tk-note">Enter at least one of the first two.</p>`}</section>`)}`);
      const row1 = l => `${l.name}: ${l.scope === 'requested' ? 'what others asked for' : 'everything'}, ${inWords(l)}`;
      return [
        service(f),
        { id: 'bring', title: copied ? `The rules are set for ${words(used.map(l => l.name))}` : 'What comes over', state: copied ? 'done' : 'now', short: copied ? used.map(row1).join('. ') : '', body,
          foot: () => (f.libraries.length ? html`${button('copy', 'Copy and start the trial', true, !ready.length || ready.length < picked.length)}<span>${picked.length ? 'Nothing is removed yet.' : 'Choose a library first.'}</span>` : '') },
        { id: 'trial', title: 'Try it side by side', state: !copied ? 'later' : live ? 'done' : 'open', short: live ? 'Finished' : copied ? '' : `Singularr lists what would leave while ${f.name} does the work`,
          body: () => html`<p>${started(f)} Singularr lists what would leave and removes nothing.</p>${problems(f)}
            <dl class="tk-counts">${figure('On the list here', `${num(count(f, 'leaving'))}${count(f, 'leavingBytes') ? ` (${fmt.size(count(f, 'leavingBytes'))})` : ''}`)}${f.said ? figure(`On ${f.name}'s list`, num(waiting)) : ''}${figure('Kept', num(count(f, 'kept')))}</dl>`,
          foot: () => html`<a class="mq-btn" href="${LIST}">See the list</a>${button('again', 'Read again')}` },
        live ? { id: 'switch', title: 'Singularr does the cleanup', state: both(f, pre) ? 'now' : 'done', stay: both(f, pre), short: both(f, pre) ? '' : `It lists a title first, then removes it${parts(f).length ? `. ${f.name} goes on with: ${some(parts(f).map(p => p.name))}` : ''}`,
          ...late(f, c, pre, twice, '', staying(f)) }
          : { id: 'switch', title: 'Switch to Singularr', state: copied ? 'now' : 'later', short: copied ? '' : 'Singularr removes what its list says, after the notice',
            body: () => html`<ul class="tk-checks">${tests.map(check)}${parts(f).length ? '' : quiet(f, pre, twice)}
              <li data-check="notice">${icon('info', 'mq-icon--sm')}<span>Every title gets its whole notice again after the switch. You can keep any title from the list.</span></li></ul>${parts(f).length ? offList(f, c, pre, '', staying(f)) : ''}${permissions([...perms, ...missing(offs.length ? [switching(f)] : [])])}`,
            foot: () => html`${button('switch', 'Switch to Singularr', true, stuck)}${stuck ? html`<span>First set right what is marked above.</span>${button('again', 'Read again')}` : ''}` },
        back(f, `${again(f)} Singularr removes nothing more and its list goes. What it removed can be restored from the cleanup page while it is kept.`),
      ];
    },
    acts: {
      copy(f, c) {
        const kept = f.said.kept;
        return run(f, `Setting up like ${f.name}`, chosenOf(f, c).filter(l => ruled(c.set[l.library])).flatMap(l => {
          const mine = kept.filter(k => k.kind === l.kind);
          return [{ label: `Set the rules of ${l.name} and start its trial`, work: async () => { await save(RULES, l.library, RULE_KEYS, { mode: 'trial', ...c.set[l.library] }); } },
            ...(mine.length ? [{ label: `Keep ${many(mine.length, 'title')} in ${l.name}`, work: async progress => {
              let away = 0;
              for (const [n, k] of mine.entries()) {
                const r = await MQ.send('POST', `${RULES}/${at(l.library)}/keep`, { kind: k.kind, tmdb: k.tmdbId });
                if (r.status === 404) away += 1; else must(r);
                progress(100 * (n + 1) / mine.length, `${num(n + 1)} of ${num(mine.length)}`);
              }
              return away ? `${num(away)} not in the catalog any more` : '';
            } }] : [])];
        }), () => `The trial is running. ${f.name} was not changed.`);
      },
      async switch(f, c) {
        const leaving = count(f, 'leaving'), list = going(f, c, doubled(f)), perms = missing([[type(f, 'placement'), 'delete-files'], ...(list.length ? [switching(f)] : [])]);
        if (!await MQ.ask('Let Singularr remove titles?', `${f.used.map(l => `${l.name}: ${l.scope === 'requested' ? 'what others asked for' : 'everything'}, ${inWords(l)}, at most ${num(l.dailyLimit)} a day`).join('. ')}. ${leaving ? `${many(leaving, 'title is', 'titles are')} on the list now, and ${verb(leaving, 'gets its', 'get their')} whole notice first. ` : ''}Removed files can be restored.${list.length ? ` In ${f.name}, ${some(list.map(p => p.name))} ${verb(list.length, 'goes', 'go')} off.` : ''}`, 'Switch to Singularr', { danger: true })) return;
        await run(f, 'Switching to Singularr', [...granting(perms), ...modes(f, RULES, RULE_KEYS, 'on', l => `Turn on ${l.name}`), ...turnOff(f, list)], () => `Singularr does the cleanup now.${rest(f, list)}`);
      },
      off: (f, c) => offNow(f, c, doubled(f)),
      async back(f) {
        if (!await MQ.ask(`Give the cleanup back to ${f.name}?`, [again(f), 'Singularr removes nothing more, and its list goes. The titles you keep stay kept.'].filter(Boolean).join(' '), 'Give it back')) return;
        await run(f, 'Giving the cleanup back', [...turnOn(f), ...modes(f, RULES, RULE_KEYS, 'off', l => `Turn off ${l.name}`)], () => `Singularr removes nothing more.${f.work?.kept.length ? ` ${f.name} does again.` : ` Check that ${f.name} does.`}`);
        chosen.delete(f.id);
      },
    },
    change(f, c, t) {
      if (t.dataset.library !== undefined) { c.on[t.dataset.library] = t.checked; return 'draw'; }
      if (t.dataset.rule === undefined) return ticked(c, t);
      const [library, key] = t.dataset.rule.split(/:(?=[a-zA-Z]+$)/), to = c.set[library];
      if (key === 'scope') to.scope = t.value;
      else if (t.value === '' && LIMIT[key][2] && !t.validity.badInput) to[key] = null;
      else if (!t.checkValidity() || t.value === '' || !Number.isInteger(Number(t.value))) { t.reportValidity(); t.value = to[key] ?? ''; return false; }
      else to[key] = Number(t.value);
      return 'draw';
    },
  };

  /* ---- Cleanuparr: the download cleanup ---- */

  const DOWNLOADS = 'integrations.downloads.';
  const QUEUE = MQ.to('settings', null, { tab: 'integrations', view: 'config', panel: 'downloads' });
  const JOBS = { stalled: 'giveUp', failed: 'removeFailed', finished: 'removeFinished' };
  const clients = f => f.services.filter(i => i.group === 'downloads');
  const managers = f => f.services.filter(i => ['radarr', 'sonarr'].includes(i.type));
  const clearing = f => missing(clients(f).map(i => [i, 'remove-download', `remove downloads from ${i.name}`]));

  /* Each of its cleaners goes off with a job of it that Singularr does, unless a manager's downloads need it. */
  const CLEANER = { queue_cleaner: ['removeFailed', 'giveUp'], download_cleaner: ['removeFinished'] };
  const cleared = (f, c) => p => !managers(f).length && (CLEANER[p.id] || []).some(k => c[k]);

  const cleanuparr = {
    async read(f) {
      const [said, set, own] = await Promise.all([plan(f.id), get('/settings'), work(f.id)]);
      if (!set.ok || !Array.isArray(set.data?.sections)) return { problem: `Singularr's own settings could not be read. ${set.data?.detail || 'Try again.'}` };
      const fields = set.data.sections.flatMap(s => s.groups || []).flatMap(g => g.fields || []).filter(x => String(x.key).startsWith(DOWNLOADS));
      const now = Object.fromEntries(fields.map(x => [x.key.slice(DOWNLOADS.length), x.value])), on = Object.values(JOBS).filter(k => now[k]);
      if (!said.ok && !on.length) return { problem: said.data?.detail || `${f.name} did not answer.` };
      return { said: said.ok ? said.data : null, working: !!said.data?.plan?.working, work: own, now, copied: on.length > 0, live: on.length > 0 };
    },
    draft(f) {
      const d = f.said?.plan?.downloads, does = id => !!d?.jobs.find(j => j.id === id)?.working;
      if (f.live || !d) return { ...f.now };
      const ratio = Math.min(100, Math.ceil(d.seedRatio || 0));
      return { giveUp: does('stalled'), giveUpHours: f.now.giveUpHours || 12, removeFailed: does('failed'), removeFinished: does('finished'),
        seedDays: d.seedHours != null ? Math.min(365, Math.ceil(d.seedHours / 24)) : ratio ? 365 : f.now.seedDays ?? 7, seedRatio: ratio };
    },
    head: f => ({ title: `Take over the download cleanup from ${f.name}`, text: `Singularr clears the downloads it added itself: stalled, failed and finished ones. ${managers(f).length ? `Those of ${words(managers(f).map(i => i.name))} stay with ${f.name}. ` : ''}You can go back at any step.` }),
    steps(f) {
      const c = choice(f), { live } = f, d = f.said?.plan?.downloads, perms = clearing(f), list = clients(f), any = Object.values(JOBS).some(k => c[k]);
      const still = managers(f);
      const number = (key, label, least, most, small) => html`<label class="mq-field"><span>${label}</span><input class="mq-input" type="number" inputmode="numeric" min="${least}" max="${most}" required data-number="${key}" value="${c[key] ?? ''}"><small>${small}</small></label>`;
      const option = (key, label, small) => html`<label class="tk-option"><input type="checkbox" data-job="${key}"${raw(c[key] ? ' checked' : '')}> <span>${label}<small>${small}</small></span></label>`;
      const shared = (d?.jobs || []).filter(j => j.shared), own = (d?.jobs || []).filter(j => !j.shared && j.working);
      const pre = cleared(f, c), offs = going(f, c, pre), twice = 'so a download can go before Singularr is done with it';
      /* While a manager is connected, its downloads are cleared there. */
      const theirs = still.length ? check({ id: 'theirs', ok: true, yes: `${f.name} clears the downloads of ${words(still.map(i => i.name))}. Leave it on there for as long as one of them downloads` }) : '';
      const now = f.now, done = words([now.removeFinished ? 'finished' : '', now.removeFailed ? 'failed' : '', now.giveUp ? 'stalled' : ''].filter(Boolean));
      return [
        { ...service(f), short: f.said ? (f.working ? 'It clears downloads by itself' : 'It clears nothing by itself') : 'Nothing below needs it any more' },
        { id: 'bring', title: live ? 'How Singularr is set' : 'What comes over', state: live ? 'done' : 'now', short: live ? `It clears ${done} downloads` : '',
          body: () => html`<p>Singularr reads this from ${f.name} and sets itself the same way. ${f.name} is not changed and keeps working.</p>
            <section class="tk-match tk-people"><h4>Its jobs</h4><table><thead><tr><th>Job</th><th>In ${f.name}</th><th>In Singularr</th></tr></thead><tbody>
              ${shared.map(j => html`<tr><th scope="row">${j.name}</th><td>${j.working ? j.detail : 'Off'}</td><td>${c[JOBS[j.id]] ? 'On' : 'Off'}</td></tr>`)}
              ${own.map(j => html`<tr><th scope="row">${j.name}</th><td>${j.detail}</td><td>Stays with ${f.name}</td></tr>`)}</tbody></table></section>
            <section class="tk-rule"><div class="tk-who">
              ${option('giveUp', 'Stalled downloads', 'Removes one that makes no progress and searches again')}
              ${option('removeFailed', 'Failed downloads', 'Removes one with its files, after the new search')}
              ${option('removeFinished', 'Finished downloads', 'Removes one with its files once it was imported and shared')}</div>
              <div class="tk-fields tk-five">${c.giveUp ? number('giveUpHours', 'Hours without progress', 1, 720, 'Then it is given up') : ''}
              ${c.removeFinished ? html`${number('seedDays', 'Days to share', 0, 365, '0: not longer than the import')}${number('seedRatio', 'Or up to this ratio', 0, 100, '0: only the days count')}` : ''}</div></section>` },
        { id: 'trial', title: 'No trial is needed', state: 'done', short: 'Singularr touches only downloads it added itself, and a finished one only after its import' },
        live ? { id: 'switch', title: 'Singularr clears its downloads', state: both(f, pre) ? 'now' : 'done', stay: true, short: still.length || parts(f).length ? '' : `It clears ${done} downloads by itself`,
          body: () => html`<ul class="tk-checks">${theirs}${still.length && parts(f).length ? '' : quiet(f, pre, twice)}</ul>${parts(f).length ? offList(f, c, pre) : ''}${permissions(missing(offs.length ? [switching(f)] : []))}`,
          foot: () => html`${parts(f).length ? button('off', `Turn it off in ${f.name}`, !still.length, !offs.length) : ''}<a class="mq-btn" href="${QUEUE}">Change how it clears them</a>` }
          : { id: 'switch', title: 'Switch to Singularr', state: 'now',
            body: () => html`<ul class="tk-checks">${check({ id: 'client', ok: list.some(i => i.state !== 'down'), yes: `It clears ${words(list.map(i => i.name))}`, no: list.length ? 'The download client does not answer' : 'No download client is connected', href: '#tab=integrations&role=downloads', label: 'Download client' })}${theirs}${parts(f).length || still.length ? '' : quiet(f, pre, twice)}</ul>${parts(f).length ? offList(f, c, pre) : ''}${permissions([...perms, ...missing(offs.length ? [switching(f)] : [])])}`,
            foot: () => html`${button('switch', 'Switch to Singularr', true, !any || !list.some(i => i.state !== 'down'))}${any ? '' : html`<span>Choose at least one job above.</span>`}` },
        back(f, `${f.work?.kept.length ? again(f) : ''} Singularr leaves its downloads in the client until you remove them.`),
      ];
    },
    acts: {
      async switch(f, c) {
        const list = going(f, c, cleared(f, c)), perms = [...clearing(f), ...missing(list.length ? [switching(f)] : [])];
        if (!await MQ.ask('Switch to Singularr?', `Singularr removes its own ${words([c.removeFinished ? 'finished' : '', c.removeFailed ? 'failed' : '', c.giveUp ? 'stalled' : ''].filter(Boolean))} downloads from the client with their files. What was imported stays in the library.${list.length ? ` ${some(list.map(p => p.name))} ${verb(list.length, 'goes', 'go')} off in ${f.name}.` : ''}`, 'Switch to Singularr')) return;
        const keys = [...Object.values(JOBS), ...(c.giveUp ? ['giveUpHours'] : []), ...(c.removeFinished ? ['seedDays', 'seedRatio'] : [])];
        await run(f, 'Switching to Singularr', [...granting(perms),
          { label: 'Set how downloads are cleared', work: async () => { must(await MQ.send('PATCH', '/settings', { values: Object.fromEntries(keys.map(k => [DOWNLOADS + k, c[k]])) })); } },
          ...turnOff(f, list),
        ], () => `Singularr clears its own downloads now.${f.work ? rest(f, list) : ''}`);
      },
      off: (f, c) => offNow(f, c, cleared(f, c)),
      async back(f) {
        if (!await MQ.ask(`Give the download cleanup back to ${f.name}?`, [f.work?.kept.length ? again(f) : '', 'Singularr no longer removes downloads from the client.'].filter(Boolean).join(' '), 'Give it back')) return;
        await run(f, 'Giving the download cleanup back', [...turnOn(f), { label: 'Stop clearing downloads', work: async () => { must(await MQ.send('PATCH', '/settings', { values: Object.fromEntries(Object.values(JOBS).map(k => [DOWNLOADS + k, false])) })); } }],
          () => `Singularr no longer clears downloads.${f.work?.kept.length ? ` ${f.name} does again.` : ''}`);
        chosen.delete(f.id);
      },
    },
    change(f, c, t) {
      if (t.dataset.job !== undefined) c[t.dataset.job] = t.checked;
      else if (t.dataset.number !== undefined) {
        if (!t.checkValidity() || t.value === '') { t.reportValidity(); t.value = c[t.dataset.number] ?? ''; return false; }
        c[t.dataset.number] = Number(t.value);
      } else return ticked(c, t);
      return 'draw';
    },
  };

  /* ---- Tautulli: the play history ---- */

  const tautulli = {
    async read(f) {
      const said = await plan(f.id);
      if (!said.ok || !said.data.plays) return { problem: said.data?.detail || `${f.name} did not answer.` };
      const servers = f.services.filter(i => i.group === 'server');
      return { plays: said.data.plays, servers, whole: !!said.data.plays.wholeAt };
    },
    draft: () => ({}),
    head: f => ({ title: `Take over the play history from ${f.name}`, text: `Singularr records every play itself. From ${f.name} it copies what was played before. When that is done, ${f.name} can go.` }),
    steps(f) {
      const { there, here, since } = f.plays, up = f.servers.filter(i => i.state !== 'down'), saved = f.service.source === 'saved', ready = f.whole && up.length > 0;
      const names = words(f.servers.map(i => i.name));
      return [
        { id: 'connect', title: `${f.name} is connected`, state: 'done', short: `${many(there, 'play')} in its history` },
        { id: 'bring', title: f.whole ? 'Its history is copied' : 'Its history is being copied', state: f.whole ? 'done' : 'now', short: f.whole ? `${many(here, 'play')}${since ? `, the oldest from ${fmt.date(since)}` : ''}` : '',
          body: () => html`${MQ.progress(there ? 100 * Math.min(1, here / there) : 0, 'info', `${num(here)} of ${num(there)}`)}<p>Singularr copies it by itself, a part at a time. You can leave this page.</p>`,
          foot: () => button('again', 'Read again') },
        { id: 'trial', title: 'Side by side', state: up.length ? 'done' : 'now', short: up.length ? `Singularr records what is played on ${names} itself, and copies what ${f.name} records until it goes` : '',
          body: () => html`<p class="tk-note" data-why>${f.servers.length ? `${names} ${verb(f.servers.length, 'does', 'do')} not answer, so Singularr records nothing now.` : 'No media server is connected, so Singularr cannot record plays itself.'}</p>`,
          foot: () => html`<a class="mq-btn" href="#tab=integrations&role=server">Media server</a>` },
        { id: 'switch', title: `Let ${f.name} go`, state: ready ? 'now' : 'later', short: ready ? '' : 'After its history is copied',
          body: () => html`<p>The copied plays stay. ${f.name}'s own emails and notifications end with it: <a class="mq-link" href="#tab=notifications">Singularr sends its own</a>.</p>
            ${saved ? '' : html`<p>This connection is set ${f.service.source === 'file' ? 'in the instance file' : 'in the environment'}. Remove ${f.service.source === 'file' ? html`its entry` : html`<code>TAUTULLI_URL</code> and <code>TAUTULLI_API_KEY</code>`} there and restart Singularr. Then you can stop ${f.name}.</p>`}`,
          foot: () => html`${saved ? button('drop', `Disconnect ${f.name}`, true) : ''}<a class="mq-btn" href="${MQ.to('stats')}">Open the statistics</a>` },
        { id: 'back', title: `Way back to ${f.name}`, state: 'open', body: () => html`<p>Connect it again at any time. Singularr then copies what it recorded meanwhile.</p>` },
      ];
    },
    acts: {
      async drop(f, c, trigger) {
        if (!await MQ.ask(`Disconnect ${f.name}?`, `The ${many(f.plays.here, 'copied play')} ${verb(f.plays.here, 'stays', 'stay')}, and Singularr goes on recording by itself. Then you can stop ${f.name}.`, 'Disconnect')) return;
        trigger.disabled = true;
        const path = '/service-connections/' + f.service.type, now = await MQ.send('GET', path);
        const gone = now.ok ? await MQ.send('DELETE', path, { revision: now.data.revision }) : now;
        if (!gone.ok) { trigger.disabled = false; MQ.toast(gone.data?.detail || 'The connection could not be removed. Try again.', 'bad'); return; }
        MQ.toast(html`<b>${f.name}</b> is disconnected. Singularr keeps the history.`, 'ok');
        dispatchEvent(new CustomEvent('mq:takeover', { detail: f.id }));
        MQ.hash.set({ view: 'paths', from: null });
      },
    },
  };

  MQ.takeover.add(['bazarr'], bazarr);
  MQ.takeover.add(['maintainerr'], maintainerr);
  MQ.takeover.add(['cleanuparr'], cleanuparr);
  MQ.takeover.add(['tautulli'], tautulli);
})();
