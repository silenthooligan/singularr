/* The guide that takes requests over from Seerr (takeover.js draws it): the people and what each may ask for, who
   asked for what, and the requests Seerr has not filled yet. Everything is read from the connected Seerr and from what
   Singularr saved: no file, no script. The switch takes the right to ask from the people there, if that is wanted, and
   the way back gives each what they had. */
(() => {
  'use strict';
  const { html, icon, raw } = MQ;
  const { Stop, must, get, num, many, words, choice, chosen, run, row, button, pick, some, check, missing, permissions, granting, work, parts, switching, turnOff, turnOn } = MQ.takeover.kit;
  const ROOT = '/requests/migrations/seerr';
  const ADMIN = 2, ISSUES = 1048576 | 2097152 | 4194304;
  const SITE = MQ.to('requests', null, { tab: 'portal' });
  const verb = (n, one, more) => (n === 1 ? one : more);

  /* ---- What is there ---- */

  async function read(f) {
    const [cut, rules, viewers, own] = await Promise.all([get('/requests/cutover'), get('/requests/policies'), get('/requests/viewers'), work(f.id)]);
    for (const [answer, what] of [[cut, 'The request site'], [rules, 'The request rules'], [viewers, 'The people who may ask']]) {
      if (!answer.ok) return { problem: `${what} could not be read. ${answer.data?.detail || 'Try again.'}` };
    }
    const { portal, impact, routes } = cut.data;
    Object.assign(f, { portal, impact, work: own, routes: routes.filter(r => r.quality === 'hd'), rules: rules.data, site: MQ.viewerAddress(cut.data.portalOrigin),
      viewers: viewers.data, inherited: viewers.data.filter(v => v.allowed && v.source === 'seerr'), live: portal.singularrOnly, copied: !!impact.transfer });
    if (f.copied) return f;
    const source = await get(ROOT + '/source');
    if (!source.ok) return { problem: source.data?.detail || `${f.name} did not answer.` };
    f.source = source.data;
    f.names = new Map(f.source.people.map(p => [p.user, p.name]));
    f.input = input(f, choice(f));
    const view = await MQ.send('POST', ROOT + '/preview', f.input);
    if (!view.ok) return { problem: view.data?.detail || 'Singularr could not work out what would come over. Try again.' };
    f.view = view.data;
    return f;
  }

  /* What a person chooses. What the rules here already say is kept until they do. */
  function draft(f) {
    const now = f.rules.policy?.defaults || {}, set = f.rules.enabled && Object.keys(now).length > 0;
    return { seasons: set && now.seasons === 'automatic' && now.seasonsPerShow ? now.seasonsPerShow : 0, later: !set, admins: true, who: 'people', shut: true };
  }
  const server = f => f.services.find(i => i.id === f.portal.server)?.name || f.portal.server;
  const settle = (f, c) => { if (c.who === 'everyone' && !(f.portal.server && f.portal.machine)) c.who = 'people'; };
  const input = (f, c) => ({ enable: true, samples: [], export: { ...f.source.export, useDefaults: c.later, approveAdmins: c.admins,
    bridge: c.seasons ? { seasonsPerShow: c.seasons, exemptUsers: [], approvePending: true } : null } });

  /* ---- What comes over ---- */

  const ACTION = { automatic: 'Approved at once', review: 'You approve', deny: 'Not offered' };
  const ends = { existingPolicy: 'own', blocked: 'blocked', missing: 'unlinked', duplicate: 'unclear', mismatch: 'unclear' };
  /* People who may ask for the same, in one row, the most first. */
  function groups(f) {
    const out = new Map();
    for (const m of f.view.plan.members.filter(x => x.included)) {
      const key = JSON.stringify([m.proposed, m.seerr]);
      if (!out.has(key)) out.set(key, { to: m.proposed, from: m.seerr, names: [] });
      out.get(key).names.push(f.names.get(m.user) || `Account ${m.user}`);
    }
    return [...out.values()].sort((a, b) => b.names.length - a.names.length);
  }
  const quota = (q, one) => (q?.limit ? `${many(q.limit, one)} in ${many(q.days, 'day')}` : '');
  function limits(r) {
    const list = [quota(r.movieQuota, 'movie'), quota(r.seasonQuota, 'season'), r.seasonsPerShow ? `${many(r.seasonsPerShow, 'season')} of one show` : ''].filter(Boolean);
    return list.length ? 'At most ' + words(list) : 'None';
  }
  const uhd = r => (r.movies4k === r.seasons4k ? ACTION[r.movies4k] : `Movies: ${ACTION[r.movies4k].toLowerCase()}, shows: ${ACTION[r.seasons4k].toLowerCase()}`);
  function people(f) {
    const cell = (g, said) => { const to = said(g.to), from = said(g.from); return html`<td>${to}${to === from ? '' : html`<small>In ${f.name}: ${from.toLowerCase()}</small>`}</td>`; };
    return html`<section class="tk-match tk-people"><h4>What people may ask for</h4><table><thead><tr><th>Who</th><th>Movies</th><th>Shows</th><th>4K</th><th>Limits</th></tr></thead><tbody>
      ${groups(f).map(g => html`<tr><th scope="row">${some(g.names, 3)}</th>${cell(g, r => ACTION[r.movies])}${cell(g, r => ACTION[r.seasons])}${cell(g, uhd)}<td>${limits(g.to)}</td></tr>`)}</tbody></table></section>`;
  }

  /* Why it cannot come over yet, each with what to do about it. */
  const BLOCKS = {
    duplicatePlex: n => `Two accounts in ${n} are linked to the same Plex account. Unlink one of them there.`,
    identityMismatch: n => `${n} now links an account to another Plex account than Singularr last read. Wait for the next sync, then read again.`,
    blockedViewerHasLocalRules: () => 'Someone you blocked has rules of their own here. Remove those rules under Policies first.',
    administratorDefaults: n => `New accounts in ${n} are administrators. Change that there, or leave out the rules for people who join later.`,
    unsupportedPolicy: n => `A limit in ${n} is larger than Singularr keeps. Lower it there.`,
    noMappedAccounts: n => `Nobody in ${n} can come over: its accounts have no Plex account, or already have rules of their own here.`,
    transferAlreadyActive: () => 'An earlier copy is still open.',
  };
  /* What the plan says and the page shows in its own place. Anything else it says is listed as it is. */
  const SHOWN = ['bridgeSeasonLimit', 'approvePendingHdSeasons', 'replaceHouseholdDefaults', 'administratorsRequireReview', 'administratorsApproved', 'skipUnlinked',
    'retainInheritedAccessSeparately', 'verifyPlexAdmission', 'blockedViewer', 'unsupportedPermissions', 'otherDefaultPermissions', 'reviewWatchlists', 'verifyRecipientsAgain',
    'reviewIssueAccess', 'keepPersonalSettings', 'enableHouseholdRules', 'leaveInFlightWithSeerr', 'skipUnmatchedHistory', 'noSyncedHistory', 'exactEpisodesOff'];
  const MORE = { incompleteExport: 'Some people Singularr read earlier are no longer there. They are left out.' };
  function blocks(f) {
    const v = f.view, shut = f.work?.kept.length ? [`Singularr turned asking off in ${f.name}, so what each person may ask for cannot be read there now. Give the requests back below, then copy.`] : [];
    return [...shut, ...v.plan.blockers.map(k => (k === 'finishUnmatchedRequests'
      ? `Singularr cannot tell who asked for ${v.unmatchedInFlight.length === 1 ? 'request' : 'requests'} ${some(v.unmatchedInFlight.map(n => '#' + n), 8)}, or for what. Finish or delete ${verb(v.unmatchedInFlight.length, 'it', 'them')} in ${f.name}, then read again.`
      : BLOCKS[k]?.(f.name) || `${f.name} holds something Singularr cannot read (${k}).`))];
  }

  /* Who can still ask in the service itself: people, and whoever signs in there for the first time. */
  const asking = f => ({ people: parts(f).filter(p => p.id !== 'new').map(p => p.name), anyone: parts(f).some(p => p.id === 'new') });
  function askers(f) {
    const { people, anyone } = asking(f);
    return words([people.length > 3 ? many(people.length, 'person', 'people') : words(people), anyone ? 'anyone new' : ''].filter(Boolean));
  }
  const shutting = (f, on) => missing(on && parts(f).length ? [[switching(f)[0], switching(f)[1], `turn asking in ${f.name} off, and on again on the way back`]] : []);
  const shutPart = f => turnOff(f, parts(f), `Turn asking off in ${f.name}`);

  function inventory(f) {
    const v = f.view, all = v.plan.members, stay = v.inFlight - v.canGoOn;
    const of = kind => all.filter(m => ends[m.membership] === kind).map(m => f.names.get(m.user) || `Account ${m.user}`);
    const own = of('own'), blocked = of('blocked'), unlinked = of('unlinked'), into = all.filter(m => m.included);
    const rights = all.some(m => m.unsupportedPermissions & ~ISSUES & ~ADMIN), warned = v.plan.warnings.filter(k => !SHOWN.includes(k));
    return html`<div class="tk-groups">
      <section><h4>Comes over</h4><ul>
        ${row(many(into.length, 'person', 'people'), 'With what each may ask for, listed below')}
        ${own.length ? row(some(own), `${verb(own.length, 'Keeps', 'Keep')} the rules you already gave them here`) : ''}
        ${row(many(v.history, 'request'), `Who asked for what, and when.${v.unmatchedHistory ? ` ${num(v.unmatchedHistory)} more stay in ${f.name}: nobody here can be matched to them` : ' Nobody is told again'}`)}
        ${v.canGoOn ? row(many(v.canGoOn, 'open request'), 'Singularr goes on with them after the switch and tells the people who asked') : ''}</ul></section>
      <section><h4>Singularr has its own</h4><ul>
        ${row('Sign-in', `With Plex, as in ${f.name}`)}
        ${row('Address', f.site ? new URL(f.site).host : 'None yet', SITE, f.site ? 'Open' : 'Set it up')}
        ${row('Notifications', 'By email, and on the devices people choose', MQ.to('settings', null, { tab: 'notifications' }), 'Open')}</ul></section>
      <section><h4>Stays with ${f.name}</h4><ul>
        ${stay ? row(many(stay, 'open request'), 'No library of Singularr follows them, or they are in 4K. They stay as history and can be asked for again') : ''}
        ${v.plan.warnings.includes('verifyRecipientsAgain') ? row('Email addresses', 'Each person enters theirs on the new site') : ''}
        ${v.plan.warnings.includes('reviewWatchlists') ? row('Plex Watchlists', 'Each person turns theirs on again on the new site') : ''}
        ${v.plan.warnings.includes('reviewIssueAccess') ? row('Reported problems', 'New ones are reported on the new site') : ''}
        ${unlinked.length ? row(some(unlinked), `No Plex account in ${f.name}, so ${verb(unlinked.length, 'this account', 'these accounts')} cannot sign in here`) : ''}
        ${blocked.length ? row(some(blocked), 'You blocked them here, and they stay blocked') : ''}
        ${rights ? row('Managing people and settings', `Singularr has one owner. What others manage in ${f.name} is not copied`) : ''}
        ${warned.map(k => row('Also', MORE[k] || k))}</ul></section></div>`;
  }

  function setup(f, c) {
    const all = f.source.export.users, into = new Set(f.view.plan.members.filter(m => m.included).map(m => m.user));
    const admins = all.filter(u => u.permissions & ADMIN && into.has(u.id)).map(u => f.names.get(u.id) || `Account ${u.id}`);
    const wait = f.view.plan.members.filter(m => m.included && m.seerr.seasons === 'review').length;
    const fixed = [1, 2, 3, 4, 5, ...(c.seasons > 5 ? [c.seasons] : [])];
    return html`<section class="tk-choices">
      ${wait ? html`<label class="mq-field"><span>Shows that wait for you in ${f.name} (${many(wait, 'person', 'people')})</span><select class="mq-input" data-set="seasons">
        ${pick('0', 'Wait for you here too', String(c.seasons))}${fixed.map(n => pick(String(n), `Approved at once, at most ${many(n, 'season')} of one show per person`, String(c.seasons)))}</select></label>` : ''}
      ${admins.length ? html`<label class="tk-option"><input type="checkbox" data-set="admins"${raw(c.admins ? ' checked' : '')}> Approve what ${some(admins)} ${verb(admins.length, 'asks', 'ask')} for at once, 4K too, as ${f.name} does</label>` : ''}
      <label class="tk-option"><input type="checkbox" data-set="later"${raw(c.later ? ' checked' : '')}> Use ${f.name}'s rules for new accounts here too, for people who join later</label></section>`;
  }

  /* ---- The steps ---- */

  /* Where approved requests go. A kind no library takes waits with the owner. */
  function places(f) {
    return f.routes.filter(r => r.offered).map(r => {
      const movies = r.kind === 'movie', what = movies ? 'movies' : 'shows';
      const manager = f.services.find(i => i.type === (movies ? 'radarr' : 'sonarr') && MQ.takeover.takes(i));
      return { id: what, ok: r.ready, yes: `Requests for ${what} go to ${r.library}`, no: `No library of Singularr takes ${what} yet, so requests for them would wait`,
        href: manager ? MQ.takeover.href(manager.id) : '#tab=libraries', label: manager ? `Take ${what} over from ${manager.name}` : 'Libraries' };
    });
  }
  const checks = f => [
    { id: 'address', ok: !!f.site, yes: `The request site is at ${f.site ? new URL(f.site).host : ''}`, no: 'The request site has no address yet, so nobody could open it', href: SITE, label: 'Request site' },
    ...places(f)];

  function steps(f) {
    const c = choice(f), { live, copied } = f, open = f.impact.importedOpen || 0, tests = checks(f);
    const shut = !f.site || !tests.some(t => t.id !== 'address' && t.ok), why = f.view ? blocks(f) : [];
    const mine = f.viewers.filter(v => v.allowed).length, sure = !!(f.portal.server && f.portal.machine);
    return [
      { id: 'connect', title: `${f.name} is connected`, state: 'done', short: f.impact.mirroredOpen ? `${many(f.impact.mirroredOpen, 'request')} open in it` : 'No request is open in it' },
      { id: 'bring', title: copied ? `People, rules and requests are copied from ${f.name}` : 'What comes over', state: copied ? 'done' : live ? 'open' : 'now',
        short: copied ? (live ? '' : `${f.name} was not changed and still takes the requests`) : '',
        body: () => html`<p>Singularr reads this from ${f.name} and copies it. ${f.name} is not changed${live ? '' : ' and keeps taking requests'}.</p>
          ${why.map(t => html`<p class="tk-note" data-why>${t}</p>`)}${inventory(f)}${setup(f, c)}${people(f)}`,
        foot: () => html`${button('copy', 'Copy people, rules and requests', true, why.length > 0)}${why.length ? button('again', 'Read again') : html`<span>Nothing is downloaded, and nobody is told.</span>`}` },
      { id: 'trial', title: 'Try it side by side', state: !copied && !live ? 'later' : live ? 'done' : 'open', short: live ? 'Finished' : copied ? '' : `Look at the new site while people still ask in ${f.name}`,
        body: () => html`<p>Sign in with Plex on the new site and look around. Until the switch, what someone with an account in ${f.name} asks there still goes to ${f.name}.</p>`,
        foot: () => (f.site ? html`<a class="mq-btn" href="${f.site}" target="_blank" rel="noopener noreferrer">${icon('external', 'mq-icon--sm')}Open the request site</a>` : html`<a class="mq-btn" href="${SITE}">Give it an address first</a>`) },
      live ? { id: 'switch', title: 'Singularr takes the requests', state: open ? 'now' : 'done', stay: true, short: open ? '' : 'It approves by your rules, downloads, and tells the people who asked',
        body: () => html`${open ? html`<p>${many(open, 'request')} ${verb(open, 'was', 'were')} still open in ${f.name}. Singularr can go on with those its libraries follow.</p>` : ''}
          <ul class="tk-checks">${tests.filter(t => !t.ok).map(check)}
            <li data-check="tell">${icon('users', 'mq-icon--sm')}<span>Tell people the new address${f.site ? html`: <a class="mq-link" href="${f.site}" target="_blank" rel="noopener noreferrer">${new URL(f.site).host}</a>` : ''}</span>${f.site ? html`<button type="button" class="mq-link" data-act="link">Copy it</button>` : ''}</li>
            ${parts(f).length ? check({ id: 'off', ok: false, no: `${askers(f)} can still ask in ${f.name}, and nothing there is carried out here` })
              : check({ id: 'off', ok: true, yes: f.work ? `Only administrators can still ask in ${f.name}` : `${f.name} does not answer, so nobody can ask there` })}
            <li data-check="old">${icon('info', 'mq-icon--sm')}<span>Let the old address lead to the request site, so links people saved go on working. Then ${f.name} can go.</span></li></ul>${permissions(shutting(f, true))}`,
        foot: () => html`${open ? button('open', 'Go on with the open requests', true) : ''}${parts(f).length ? button('off', `Turn asking off in ${f.name}`, !open) : ''}` }
        : { id: 'switch', title: 'Switch to Singularr', state: copied ? 'now' : 'later', short: copied ? '' : 'People ask in Singularr, and it goes on with the open requests',
          body: () => html`<fieldset class="tk-who"><legend>Who can ask</legend>
              <label class="tk-option"><input type="radio" name="tk-who" data-who="people"${raw(c.who === 'people' ? ' checked' : '')}> <span>The ${many(mine, 'person', 'people')} who can ask today<small>You allow anyone new yourself</small></span></label>
              <label class="tk-option"><input type="radio" name="tk-who" data-who="everyone"${raw(c.who === 'everyone' ? ' checked' : '')}${raw(sure ? '' : ' disabled')}> <span>Everyone on ${sure ? server(f) : 'your Plex server'}<small>${sure ? 'Plex confirms them each time they sign in' : 'Connect Plex first'}</small></span></label></fieldset>
            <ul class="tk-checks">${tests.map(check)}
              ${open ? html`<li data-check="open">${icon('info', 'mq-icon--sm')}<span>${many(open, 'request')} ${verb(open, 'is', 'are')} still open in ${f.name}. Singularr goes on with those its libraries follow. The others stay as history and can be asked for again.</span></li>` : ''}
              <li data-check="sign-in">${icon('info', 'mq-icon--sm')}<span>Everyone signs in again, and ${f.name} gets nothing new from here.</span></li></ul>
            ${parts(f).length ? html`<label class="tk-option tk-choice"><input type="checkbox" data-set="shut"${raw(c.shut ? ' checked' : '')}> <span>Turn asking off in ${f.name}<small>For ${askers(f)}. Administrators can always ask there, and everyone can still look at what they asked for</small></span></label>` : ''}${permissions(shutting(f, c.shut))}`,
          foot: () => html`${button('switch', 'Switch to Singularr', true, shut)}${shut ? html`<span>First set right what is marked above.</span>${button('again', 'Read again')}` : ''}` },
      { id: 'back', title: `Way back to ${f.name}`, state: copied || live ? 'open' : 'later', short: copied || live ? '' : 'Whenever you want, before or after the switch',
        body: () => html`<p>${[f.work?.kept.length ? `Everyone who could ask in ${f.name} can again, as before.` : '', live ? `${f.name} takes new requests again, and everyone signs in again.` : '', copied ? `Open requests that came from ${f.name} are its own again.` : '',
          !copied ? '' : f.impact.canRestoreRules ? 'The rules go back to how they were before the copy.' : 'The rules stay as they are now, because you changed them since.',
          'What people asked for here stays here, and no file is removed.'].filter(Boolean).join(' ')}</p>`,
        foot: () => button('back', `Give it back to ${f.name}`) },
    ];
  }

  /* ---- The acts ---- */

  /* The open requests a Singularr library follows become its own; the rest is history. */
  const openPart = f => ({ label: 'Go on with the open requests', work: async () => {
    const [cut, rules] = [must(await get('/requests/cutover')), must(await get('/requests/policies'))];
    if (!cut.impact.transfer || !cut.impact.importedOpen) return 'None is open any more';
    const r = must(await MQ.send('POST', `${ROOT}/${cut.impact.transfer}/open`, { revision: rules.revision, confirm: true }));
    return `${many(r.moved, 'request')} ${verb(r.moved, 'goes', 'go')} on here${r.left ? `, ${num(r.left)} ${verb(r.left, 'stays', 'stay')} as history` : ''}`;
  } });
  async function route(change) {
    const p = must(await get('/requests/viewers/policy'));
    must(await MQ.send('PUT', '/requests/viewers/policy', { revision: p.revision, connectionRevision: p.connectionRevision, machine: null, singularrOnly: false, autoEnroll: false, ...change(p) }));
  }

  const acts = {
    async copy(f) {
      const n = f.view.plan.members.filter(m => m.included).length;
      await run(f, `Copying from ${f.name}`, [
        { label: 'Copy the people, their rules and the requests', work: async () => {
          const saved = await MQ.send('POST', ROOT + '/apply', { input: f.input, previewHash: f.view.previewHash, revision: f.view.revision, acknowledge: f.view.plan.warnings, confirm: true });
          if (saved.status === 409) throw new Stop(`Something changed in ${f.name} or in the rules here since this was read. Look at it again, then copy.`);
          must(saved);
          return `${many(n, 'person', 'people')} and ${many(f.view.history, 'request')}`;
        } },
        ...(f.live ? [openPart(f)] : []),
      ], () => (f.live ? `Copied from ${f.name}.` : `Copied. ${f.name} was not changed and still takes the requests.`));
    },
    async switch(f, c) {
      const all = c.who === 'everyone';
      if (!await MQ.ask('Let Singularr take the requests?', `${all ? `Everyone on ${server(f)} can ask` : 'The people who can ask today still can'}, on ${new URL(f.site).host}. ${f.name} gets nothing new from here. Everyone signs in again.${c.shut && parts(f).length ? ` Asking in ${f.name} itself goes off.` : ''} You can go back later.`, 'Switch to Singularr')) return;
      const keep = all ? [] : f.inherited;
      await run(f, 'Switching to Singularr', [...granting(shutting(f, c.shut)),
        ...(keep.length ? [{ label: `Keep access for ${many(keep.length, 'person', 'people')}`, work: async progress => {
          for (const [i, v] of keep.entries()) {
            must(await MQ.send('PUT', '/requests/viewers/' + v.plexAccountId, { allowed: true, onlyIfSynced: true }));
            progress(100 * (i + 1) / keep.length, `${num(i + 1)} of ${num(keep.length)}`);
          }
        } }] : []),
        { label: 'Let Singularr take new requests', work: () => route(p => ({ singularrOnly: true, autoEnroll: all, machine: all ? p.machine : null })) },
        ...(f.impact.importedOpen ? [openPart(f)] : []),
        ...(c.shut ? shutPart(f) : []),
      ], () => 'Singularr takes the requests now.');
    },
    async off(f) {
      if (!await MQ.ask(`Turn asking off in ${f.name}?`, `${askers(f)} can no longer ask there. They ask on ${f.site ? new URL(f.site).host : 'the request site'} instead. The way back gives each what they had.`, 'Turn it off')) return;
      await run(f, `Turning asking off in ${f.name}`, [...granting(shutting(f, true)), ...shutPart(f)], () => `Only administrators can still ask in ${f.name}.`);
    },
    open: f => run(f, 'Going on with the open requests', [openPart(f)], () => 'The open requests are sorted out.'),
    link: f => MQ.copy(f.site, 'Link'),
    async back(f) {
      if (!await MQ.ask(`Give the requests back to ${f.name}?`, `${f.live ? `${f.name} takes new requests again, and everyone signs in again. ` : ''}What people asked for in Singularr itself stays here.`, 'Give it back')) return;
      await run(f, 'Giving the requests back', [...turnOn(f, `Turn asking on again in ${f.name}`),
        ...(f.live ? [{ label: `Let ${f.name} take new requests`, work: () => route(() => ({})) }] : []),
        ...(f.copied ? [{ label: f.impact.canRestoreRules ? 'Put back the rules and the open requests' : 'Put back the open requests', work: async () => {
          const rules = must(await get('/requests/policies'));
          must(await MQ.send('POST', `${ROOT}/${f.impact.transfer}/rollback`, { revision: rules.revision, confirm: true, keepRules: !f.impact.canRestoreRules }));
        } }] : []),
      ], () => `${f.name} takes the requests again.`);
      chosen.delete(f.id);
    },
  };

  function change(f, c, t) {
    if (t.dataset.who) { c.who = t.dataset.who; return false; }
    if (t.dataset.set === 'shut') { c.shut = t.checked; return 'draw'; }
    if (t.dataset.set === 'seasons') c.seasons = Number(t.value);
    else if (t.dataset.set) c[t.dataset.set] = t.checked;
    else return false;
    return 'read';
  }

  const head = f => ({ title: `Take over requests from ${f.name}`,
    text: `Singularr copies who may ask for what and who asked, lets you look at its own request site, and then takes the requests. You can go back at any step.` });
  MQ.takeover.add(['seerr'], { read, draft, settle, head, steps, acts, change });
})();
