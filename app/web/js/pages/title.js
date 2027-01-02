/* The title page, for a movie or a show: one page in sections under the header.
   Library files, asset metadata, cast, crew, videos, related titles and
   history. A bar of the sections stays under the top bar and follows the scroll. */
(() => {
  'use strict';
  const { html, raw, icon, fmt, $, $$ } = MQ;
  const id = MQ.param('id') || '';
  const show = id.startsWith('show-');
  const kind = show ? 'show' : 'movie';
  const chosen = matchMedia('(min-width: 901px)').matches ? MQ.param('library') : null;
  let subtitleFile;
  // An episode summary can only show one version. Keep a route to the selected one.
  const subtitleBack = () => MQ.to('library',{workspace:'subtitles',library:chosen,copy:subtitleFile.copy,stamp:subtitleFile.stamp},{tab:'preview'});
  const fileSource = f => {
    if (!f.manager) return f.library || '';
    const services = MQ.workspace?.integrations || [];
    const name = services.find(i => i.id === f.manager)?.name;
    return name && services.filter(i => i.name === name).length === 1 ? name : f.manager;
  };
  const scopeLine = () => {
    if (!chosen) return '';
    const lib = MQ.workspace?.libraries?.find(l => l.kind === kind && l.id === chosen);
    const page = show ? 'shows' : 'movies';
    if (!lib) return html`<p class="mq-section-note">Selected library unavailable. <a class="mq-link" href="${MQ.to(page)}">Open ${page}</a></p>`;
    const native = lib.management ? lib.management === 'native' : Number.isSafeInteger(lib.nativeSearchRevision);
    const who = native ? 'Singularr' : lib.management === 'catalog' ? 'Catalog only' : lib.manager ? MQ.libraryOwner(lib, () => fileSource(lib)) : 'Media server';
    return html`<p class="mq-section-note" data-title-library>
      <a class="mq-link" href="${MQ.to(page, {library:chosen})}">${lib.name}</a> · ${who} · Files from all libraries
    </p>`;
  };
  const KEY_JOBS = ['Director', 'Creator', 'Screenplay', 'Writer', 'Story', 'Novel', 'Characters', 'Executive Producer', 'Producer', 'Director of Photography', 'Original Music Composer', 'Editor'];
  const DEPARTMENTS = ['Directing', 'Writing', 'Production', 'Camera', 'Editing', 'Sound', 'Art', 'Costume & Make-Up', 'Visual Effects', 'Lighting', 'Crew'];

  const filesOf = t => (t.library?.editions || []).flatMap(e => (e.files || []).map(f => ({ ...f, edition: e.label, editionKey: e.key, isDefault: e.default, wanted: e.wanted })));
  /* What a file is, in the names of every table (`media`); an answer without them gives its words. */
  const mediaOf = f => (f?.media && (f.media.video || f.media.audio || f.media.range) ? f.media : { video: f?.codec, bitDepth: f?.bitDepth, range: f?.hdr, audio: f?.audio });
  /* "HEVC · 10-bit · DV HDR10+", as the Video column of the library tables. */
  const video = f => MQ.media.video(mediaOf(f));
  const audio = f => MQ.media.audio(mediaOf(f));
  const stateOf = t => t.library?.state || t.state || (t.requests?.some(r => !['declined', 'withdrawn', 'removed', 'available'].includes(r.status)) ? 'requested' : null);
  const inLibrary = t => MQ.heldState(stateOf(t));
  /* A title no manager holds, that Plex's sections hold: what they hold of it is all the library knows. */
  const plexOnly = t => t.library?.nativeHoldings?.length > 0 && !t.library.manager;
  /* A title a library of Singularr's own decides for (`ownLibrary`): Singularr manages it. A manager that still
     lists it is read for comparison and offers no control here. */
  const own = t => !!t.library?.ownLibrary;
  const sourceWord = (t, f) => (own(t) ? 'Singularr' : fileSource(f));
  const plexLibraries = lib => lib.nativeHoldings.map(h => h.edition ? `${h.library} (${h.edition})` : h.library).join(', ');
  const departmentOf = p => p.dept || p.department || 'Crew';
  const resolutionWord = f => (f.resolution ? (f.resolution >= 2160 ? '4K' : f.resolution + 'p') : '');

  /** One section of the page: a band with a heading. opts: count, tools (markup on the right), note, sunk (the darker ground). */
  const band = (key, title, body, opts = {}) => html`<section class="mq-band${opts.sunk ? ' mq-band--sunk' : ''}" id="sec-${key}" data-sec="${key}" data-label="${title}">
    <div class="mq-band-in">
      <header class="mq-band-head"><h2>${title}${opts.count != null ? html`<span class="mq-count">${fmt.num(opts.count)}</span>` : ''}</h2>${opts.tools ? html`<div class="mq-band-tools">${opts.tools}</div>` : ''}</header>
      ${key === 'library' ? scopeLine() : ''}
      ${opts.note ? html`<p class="mq-band-note">${opts.note}</p>` : ''}
      ${body}
    </div></section>`;
  /** A row that scrolls sideways inside a band, and its two buttons for the band's tools. */
  const track = (key, items) => html`<div class="mq-slider-track" id="tr-${key}">${items}</div>`;
  const trackNav = key => html`<span class="mq-slider-nav">
    <button class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-slide="-1" data-for="tr-${key}" aria-label="Scroll back">${icon('left')}</button>
    <button class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-slide="1" data-for="tr-${key}" aria-label="Scroll forward">${icon('right')}</button></span>`;

  const copyBtn = (text, what, label) => html`<button type="button" class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-copy="${text}" data-copied="${what}" aria-label="${label}" data-tip="${label}">${icon('copy', 'mq-icon--sm')}</button>`;
  /* The folder a title is kept in: one line under what the library has of it, with a button that copies it. */
  const folderLine = (lib, alone) => (lib?.path ? html`<div class="mq-folder${alone ? ' mq-folder--alone' : ''}"><span class="mq-folder-label">${icon('folder', 'mq-icon--sm')}Folder</span><code>${lib.path}</code>${copyBtn(lib.path, 'Path', 'Copy path')}</div>` : '');

  /* A scope stays attached to its button through the menu and the manager request. */
  const seasonScope = s => ({ season: s.number, label: s.name || `Season ${s.number}` });
  const episodeScope = (s, e) => ({ season: s.number, episode: e.number, label: fmt.ep(s.number, e.number), file: e.file, held: !!e.file || e.state === 'available' });
  const fileScope = f => ({ file: f, label: f.fileName || f.edition, held: true });
  const managerFor = (t, scope) => {
    const id = scope.file ? scope.file.manager : t.library?.manager;
    if (chosen) {
      // Files from other libraries remain visible, but never borrow their manager.
      const matches = MQ.workspace?.libraries?.filter(l => l.kind === kind && l.id === chosen);
      if (matches?.length !== 1 || matches[0].manager !== id ||
          ['native','catalog'].includes(matches[0].management) || Number.isSafeInteger(matches[0].nativeSearchRevision)) return;
    }
    return (MQ.workspace?.integrations || []).find(i => i.id === id && i.type === (show ? 'sonarr' : 'radarr'));
  };
  const searchParams = (scope, manual) => {
    const params = {};
    if (scope.file) params.copyId = scope.file.copyId;
    if (scope.season != null) params.season = scope.season;
    if (scope.episode != null) {
      if (manual) params.episode = scope.episode;
      else params.episodes = [scope.episode];
    }
    return params;
  };

  async function automaticSearch(t, scopes) {
    // Sonarr accepts several episode numbers in one command for the same season and copy.
    const batches = new Map();
    for (const scope of scopes) {
      const params = searchParams(scope, false);
      const key = `${params.season ?? ''}/${params.copyId ?? ''}`;
      if (batches.has(key) && params.episodes) batches.get(key).episodes.push(...params.episodes);
      else batches.set(key, params);
    }
    // The manager search API accepts up to 50 episodes per command.
    for (const params of batches.values()) {
      if (!params.episodes) {
        if (!await MQ.releases.search(t, params)) return;
        continue;
      }
      for (let i = 0; i < params.episodes.length; i += 50) {
        const episodes = params.episodes.slice(i, i + 50);
        if (!await MQ.releases.search(t, { ...params, episodes })) return;
      }
    }
  }

  function choiceMenu(anchor, heading, options) {
    const items = [{ heading }, ...options.map(o => (o.heading ? { heading: o.heading } : {
      label: html`<span class="mq-search-option"><b>${o.name}</b>${o.detail ? html`<small>${o.detail}</small>` : ''}</span>`,
      icon: o.icon, disabled: !!o.disabled, onClick: () => { menu.close(); anchor.focus({ preventScroll: true }); o.run(); },
    }))];
    const menu = MQ.menu(anchor, items, { wide: true, keepOpen: true });
    if (!menu) return;
    const entries = $$('.mq-menu-item', menu.el);
    menu.el.setAttribute('aria-label', heading);
    entries.forEach(el => { el.setAttribute('role', 'menuitem'); el.tabIndex = -1; });
    // Keep tall season lists within reach, even when the trigger is near the bottom.
    const rect = menu.el.getBoundingClientRect();
    menu.el.style.top = Math.max(8, Math.min(rect.top, innerHeight - rect.height - 8)) + 'px';
    (entries.find(el => !el.hasAttribute('aria-disabled')) || entries[0])?.focus({ preventScroll: true });
    menu.el.addEventListener('keydown', e => {
      if (e.key === 'Escape' || e.key === 'Tab') {
        if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); }
        menu.close(); anchor.focus({ preventScroll: true }); return;
      }
      const position = entries.indexOf(document.activeElement);
      const next = { ArrowDown: (position + 1) % entries.length, ArrowUp: (position + entries.length - 1) % entries.length, Home: 0, End: entries.length - 1 }[e.key];
      if (next != null) { e.preventDefault(); entries[next].focus(); }
    });
  }

  function searchOptions(anchor, t, scopes) {
    const first = scopes[0];
    if (!first) return;
    const series = show && first.season == null;
    const manager = managerFor(t, first);
    const capable = scope => MQ.live && managerFor(t, scope)
      && !(scope.episode != null && scope.held && !scope.file)
      && (!scope.file || Number.isSafeInteger(scope.file.copyId));
    const canSearch = scope => capable(scope) && MQ.managerAction(managerFor(t, scope), 'search');
    const ready = scopes.every(canSearch);
    const sameManager = manager && scopes.every(s => managerFor(t, s)?.id === manager.id);
    const who = sameManager ? MQ.choiceName(manager, MQ.workspace.integrations) : 'Each episode’s manager';
    const profile = first.file?.profile || (sameManager && manager.id === t.library?.manager && t.library?.profile);
    const rules = profile ? `the ${profile} quality profile` : 'its quality profile';
    const missing = chosen ? 'This title or file needs a matching manager in the selected library.' : 'Requires a connected manager for this selection.';
    const automatic = !scopes.every(capable) ? missing
      : !ready ? `Automatic search is read-only for this account on ${who}.`
      : `${who} searches for ${scopes.every(s => s.held) ? 'an upgrade' : scopes.some(s => s.held) || series || (show && first.episode == null) ? 'missing files and upgrades' : 'a first file'} using ${rules}.`;
    const choices = series ? (t.seasons || []).map(seasonScope) : scopes;
    const choose = choices.length > 1 || series;
    const manual = choices.some(capable) && MQ.permits('acquire');
    return [
      { name: 'Automatic search', detail: automatic, icon: 'search', disabled: !ready, run: () => automaticSearch(t, scopes) },
      { name: 'Interactive search', detail: !choices.length ? 'No seasons are listed for this series.'
        : !manual ? (choices.some(capable) ? 'Your account needs search access.' : missing)
        : series ? 'Pick a season, then compare the releases Sonarr finds.'
        : choose ? 'Pick one of the selected episodes to compare releases.'
        : `Compare ${who} decisions and Singularr scores, then choose a release to grab.`, icon: 'table', disabled: !manual, run: () => {
          const open = scope => {
            if (capable(scope)) MQ.releases.open(t, searchParams(scope, true));
          };
          if (!choose) { open(first); return; }
          choiceMenu(anchor, series ? 'Choose a season' : 'Choose an episode', choices.map(s => ({
            name: s.label, disabled: !capable(s), detail: capable(s) ? '' : 'No connected manager', run: () => open(s),
          })));
        } },
    ];
  }

  function titleScope(t) {
    return [{ label: t.title, held: !show && filesOf(t).some(f => f.manager === t.library.manager && Number.isSafeInteger(f.copyId)) }];
  }

  function searchButtons(level, t, scopes, compact = false) {
    if (!scopes.length) return '';
    const subject = scopes.length === 1 ? scopes[0].label : MQ.plural(scopes.length, 'selected episode');
    return searchOptions(null, t, scopes).map((o, i) => html`<button type="button" class="mq-btn${compact ? ' mq-btn--sm mq-btn--icon' : ''}" data-title-search="${level}" data-mode="${i ? 'interactive' : 'automatic'}" aria-label="${compact ? o.name + ' for ' + subject : o.name}" data-tip="${o.name} · ${o.detail}" aria-description="${o.detail}"${raw(o.disabled ? ' disabled' : '')}>${icon(o.icon, 'mq-icon--sm')}${compact ? '' : o.name}</button>`);
  }

  /* Automatic search with Singularr: the search of a Native library, its quality profile's choice sent to the download
     client. A movie, one episode, or a season's wanted episodes; never a whole show at once, nor an episode not aired. */
  const AUTO = 'Automatic search with Singularr', AUTO_NATIVE = AUTO;
  function nativeAutoButton(t, scope, compact = false) {
    if (!MQ.releases.nativeLibraries(t).length) return '';
    const why = scope.waiting || (scope.unaired ? 'Not aired' : MQ.releases.autoUnavailable());
    const detail = scope.season != null && scope.episode == null
      ? 'Searches each wanted episode, sends what the quality profile takes' : 'Sends the release the quality profile takes';
    /* Where Singularr alone manages the title its searches need no second name. */
    const AUTO = own(t) ? 'Automatic search' : AUTO_NATIVE;
    const name = compact ? `${AUTO} for ${scope.label}` : AUTO;
    return html`<button type="button" class="mq-btn${compact ? ' mq-btn--sm mq-btn--icon' : ''}" data-native-auto${raw(scope.season != null ? ` data-season="${Number(scope.season)}"` : '')}${raw(scope.episode != null ? ` data-episode="${Number(scope.episode)}"` : '')} aria-label="${name}" data-tip="${why || `${AUTO} · ${detail}`}" aria-description="${why || detail}"${raw(why ? ' aria-disabled="true"' : '')}>${icon('search', 'mq-icon--sm')}${compact ? '' : AUTO}</button>`;
  }

  /* The library and the source, as the Native list chooses them. Which episodes of a season are wanted is the
     server's to say: the drawer shows them. */
  function nativeAuto(anchor, t, scope) {
    if (anchor.getAttribute('aria-disabled') === 'true') return;
    const libraries = MQ.releases.nativeLibraries(t).filter(l => !scope.library || l.id === scope.library);
    if (!libraries.length) return;
    const season = scope.season != null && scope.episode == null;
    const run = async (library, source) => {
      if (season && !await MQ.ask('Start automatic search?', `Searches the wanted episodes of ${t.title}, ${scope.label}, for the library ${MQ.choiceName(library)}, and sends each release the quality profile takes.`, 'Start search')) return;
      MQ.releases.autoNative(t, scope, library, source);
    };
    const sources = library => MQ.releases.nativeSources().map(src => ({ name: src.name, detail: src.detail, run: () => run(library, src.id) }));
    choiceMenu(anchor, 'Search with', libraries.length === 1 ? sources(libraries[0])
      : libraries.flatMap(library => [{ heading: MQ.choiceName(library) }, ...sources(library)]));
  }

  /* ------------------------------------------------------------- monitoring */
  /* Native monitoring (`/titles/{id}/monitoring`): each Native library's choice for the movie, the whole show, a
     season or an episode, and the state each reads. For a title no manager holds, where a Native library of its
     kind is; a Connected title keeps its manager's monitoring unless a Native library was selected. A change sends nothing. */
  const monitorLibraries = () => MQ.releases.nativeLibraries({kind});
  const selectedNative = () => !!chosen && monitorLibraries().some(l => l.id === chosen);
  const monitors = t => selectedNative() || own(t) || (!t.library?.manager && monitorLibraries().length > 0);
  /* The manager's own search controls, for a title a manager may hold: none where the Native libraries decide. */
  const managerControls = t => !!t.library && !plexOnly(t) && !monitors(t);
  /* view: the route's answer. library: the one the season and episode switches change. episodes: by library, each
     season's episodes as their read answered. repaint: the seasons drawn again (reread: their episodes read again). */
  const mon = { view: null, failed: false, library: null, episodes: new Map(), root: null, repaint: null, busy: false, stamp: 0 };
  /* The seasons and episodes take switches once the catalog holds the title; before, Monitor brings it in. */
  const monLibrary = () => (mon.view?.titleId == null ? null : mon.view.libraries?.find(l => l.id === mon.library) || mon.view.libraries?.[0] || null);
  const monSeason = n => monLibrary()?.seasons?.find(s => s.season === n) || null;
  const monEpisodes = n => mon.episodes.get(monLibrary()?.id)?.get(n) || monSeason(n)?.episodes || null;
  const monEpisode = (n, e) => monEpisodes(n)?.find(x => x.episode === e) || null;
  /** Why a switch cannot change a choice, in a control's words; empty when it can. */
  const monitorTip = () => (!MQ.live ? 'Not available' : MQ.caller?.kind === 'owner' ? '' : 'Owner only');
  /** The Monitored switch of a scope ({season, episode}; neither for the movie or the whole show) in a library. */
  function monitorSwitch(library, scope, on, label) {
    const why = monitorTip();
    const box = html`<input type="checkbox" class="mq-switch" data-mon="${library}"${raw(scope.season != null ? ` data-mon-s="${Number(scope.season)}"` : '')}${raw(scope.episode != null ? ` data-mon-e="${Number(scope.episode)}"` : '')} aria-label="${label}"${raw(on ? ' checked' : '')}${raw(why ? ' disabled' : '')}>`;
    return why ? html`<span class="mq-mon-held" data-tip="${why}">${box}</span>` : box;
  }
  /** A scope's state, with its reason beside it, or in its tooltip where the row is narrow. */
  function monitorState(x, narrow) {
    if (!x?.state) return '';
    if (!x.stateReason) return MQ.stateDot(x.state);
    return narrow ? html`<span data-tip="${x.stateReason}">${MQ.stateDot(x.state)}</span>` : html`${MQ.stateDot(x.state)}<small class="mq-monitor-why">${x.stateReason}</small>`;
  }
  /** Remove from library, beside the switch of a library that keeps the title (a choice, on or off). */
  function monitorRemoveButton(l) {
    if (!l.inLibrary) return '';
    const why = monitorTip();
    return html`<button type="button" class="mq-btn mq-btn--sm mq-btn--ghost mq-monitor-remove" data-mon-remove="${l.id}" aria-describedby="mq-mon-lib-${l.id}"${raw(why ? ` aria-disabled="true" data-tip="${MQ.esc(why)}"` : '')}>${icon('trash', 'mq-icon--sm')}Remove from library</button>`;
  }
  /** The title's quality profile and folder in a library: its own, or the library's. Shown where there is a choice. */
  function monitorOwn(l) {
    const profiles = mon.view.profiles || [], folders = l.folders || [], why = monitorTip();
    const pick = (what, name, options, value, tip) => html`<label class="mq-monitor-own"${raw(why ? ` data-tip="${MQ.esc(why)}"` : tip ? ` data-tip="${tip}"` : '')}><span>${name}</span>
      <select class="mq-input" data-mon-${what}="${l.id}" aria-label="${name} in ${l.name}"${raw(why ? ' disabled' : '')}>${options.map(([v, text]) => html`<option value="${v}"${raw(v === value ? ' selected' : '')}>${text}</option>`)}</select></label>`;
    const label = p => profiles.find(x => x.id === p)?.label || p || 'None';
    const standard = l.libraryProfile, own = l.ownProfile ? l.profile : '';
    const others = profiles.filter(p => p.id !== standard || p.id === own).map(p => [p.id, p.label]);
    if (own && !others.some(([v]) => v === own)) others.push([own, own + ' · Unavailable']);
    return html`${others.length ? pick('profile', 'Profile', [['', label(standard) + ' · Library'], ...others], own) : ''}${folders.length > 1
      ? pick('folder', 'Folder', [['', 'First with room'], ...folders.map(f => [f, f])], l.ownFolder || '', 'Where new files of this title go') : ''}`;
  }
  /** A movie's editions in a library that keeps it: those wanted, each with its own state, and those held beside
      them. None wanted: any will do. */
  function monitorCuts(l) {
    if (show || !l.inLibrary || !l.editions) return '';
    const why = monitorTip(), off = tip => raw(tip ? ` aria-disabled="true" data-tip="${MQ.esc(tip)}"` : '');
    const any = !l.editions.some(e => e.wanted), files = monitorLibraries().some(x => x.id === l.id);
    const unlike = any && l.editions.find(e => e.offBy);
    const one = e => {
      const stop = MQ.releases.autoUnavailable();
      const find = e.wanted && !e.held && l.monitored && MQ.releases.nativeLibraries({ kind: 'movie' }).some(x => x.id === l.id);
      const profiles = mon.view.profiles || [], standard = profiles.find(p => p.id === l.profile)?.label || l.profile || 'None';
      const own = e.wanted && (e.profile || profiles.length > 1);
      return html`<li class="mq-cut"><b>${e.label}</b>${e.state ? monitorState(e, true) : html`<small data-tip="The file stays. No better one is searched for.">Not chosen</small>`}
        ${e.offBy && files ? html`<button type="button" class="mq-cut-off" data-cut-fix="${l.id}"${off(why)}>${MQ.offBy(e.offBy)}</button>` : ''}
        ${own ? html`<select class="mq-input" data-cut-profile="${e.key}" data-library="${l.id}" aria-label="Profile for ${e.label} in ${l.name}"${raw(why ? ` disabled data-tip="${MQ.esc(why)}"` : ' data-tip="Quality profile of this edition"')}>
          <option value="">${standard} · Movie</option>${profiles.map(p => html`<option value="${p.id}"${raw(p.id === e.profile ? ' selected' : '')}>${p.label}</option>`)}${e.profile && !profiles.some(p => p.id === e.profile) ? html`<option value="${e.profile}" selected>${e.profile} · Unavailable</option>` : ''}</select>` : ''}
        ${find ? html`<button type="button" class="mq-cut-btn" data-native-auto data-library="${l.id}" data-edition="${e.label}" aria-label="${AUTO} for ${e.label}"${raw(stop ? '' : ` data-tip="${AUTO}"`)}${off(stop)}>${icon('search', 'mq-icon--sm')}</button>` : ''}
        ${e.wanted ? html`<button type="button" class="mq-cut-btn" data-cut-drop="${e.key}" data-library="${l.id}" aria-label="Stop looking for ${e.label} in ${l.name}"${raw(why ? '' : ' data-tip="Stop looking for this edition"')}${off(why)}>${icon('x', 'mq-icon--sm')}</button>` : ''}</li>`;
    };
    return html`<div class="mq-monitor-cuts"><span class="mq-monitor-cuts-name" id="mq-cuts-${l.id}">Editions</span>
      ${any ? html`<span>Any edition</span>` : ''}
      ${unlike && l.editions.length < 2 && files ? html`<button type="button" class="mq-cut-off" data-cut-fix="${l.id}"${off(why)}>${MQ.offBy(unlike.offBy)}</button>` : ''}
      ${any && l.editions.length < 2 ? '' : html`<ul aria-labelledby="mq-cuts-${l.id}">${l.editions.map(one)}</ul>`}
      <button type="button" class="mq-btn mq-btn--sm mq-btn--ghost" data-cut-add="${l.id}" aria-label="Add edition in ${l.name}"${raw(why ? '' : ' data-tip="Each edition is searched for and kept separately"')}${off(why)}>${icon('plus', 'mq-icon--sm')}Add edition</button>
      ${files && l.editions.some(e => e.held) ? html`<button type="button" class="mq-btn mq-btn--sm mq-btn--ghost" data-cut-fix="${l.id}" aria-label="Correct edition in ${l.name}"${raw(why ? '' : ' data-tip="Say which edition a file is"')}${off(why)}>${icon('edit', 'mq-icon--sm')}Correct edition</button>` : ''}</div>`;
  }
  /** The editions a library wants of the movie sent, and the row drawn from the answer. */
  async function cutsSend(l, editions, profiles) {
    if (mon.busy) return false;
    mon.busy = true;
    const r = await MQ.send('PUT', `/titles/${encodeURIComponent(id)}/monitoring/editions`, { library: l.id, editions, ...(profiles ? { profiles } : {}) });
    mon.busy = false;
    if (r.ok && Array.isArray(r.data?.libraries)) {
      monitorTake(r.data, {});
      monitorPaint();
      mon.root?.querySelector(`[data-cut-add="${CSS.escape(l.id)}"]`)?.focus({ preventScroll: true });
      return true;
    }
    const word = 'Couldn’t change editions';
    MQ.toast(r.data?.detail ? html`<span data-tip="${r.data.detail}">${word}</span>` : word, 'bad');
    return false;
  }
  const cutLibrary = key => (mon.view?.libraries || []).find(l => l.id === key);
  /** An edition added to those wanted. A movie that wanted any keeps the ones it holds. */
  function cutAdd(anchor) {
    if (anchor.getAttribute('aria-disabled') === 'true') return;
    const l = cutLibrary(anchor.dataset.cutAdd); if (!l) return;
    const wanted = l.editions.filter(e => e.wanted), kept = (wanted.length ? wanted : l.editions).map(e => e.key);
    const add = name => cutsSend(l, [...kept, name]);
    const rows = new Map(l.editions.filter(e => !e.wanted).map(e => [e.key, { name: e.label, detail: 'In the library', run: () => add(e.key) }]));
    for (const e of mon.view.editions || []) if (!l.editions.some(x => x.key === e.key)) rows.set(e.key, { name: e.label, run: () => add(e.key) });
    choiceMenu(anchor, 'Add edition', [...rows.values(), { name: 'Another edition', detail: 'By name', run: () => cutName(anchor, add) }]);
  }
  /** An edition the list does not know, by name, in place of the button. */
  function cutName(anchor, add) {
    const form = MQ.el(html`<form class="mq-cut-form"><input class="mq-input" name="edition" maxlength="60" required aria-label="Edition name" placeholder="Edition name" autocomplete="off">
      <button type="submit" class="mq-btn mq-btn--sm">Add</button><button type="button" class="mq-btn mq-btn--sm mq-btn--ghost" data-cancel>Cancel</button></form>`);
    const back = () => { form.replaceWith(anchor); anchor.focus({ preventScroll: true }); };
    anchor.replaceWith(form);
    form.elements.edition.focus({ preventScroll: true });
    form.addEventListener('keydown', e => { if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); back(); } });
    form.querySelector('[data-cancel]').addEventListener('click', back);
    form.addEventListener('submit', async e => {
      e.preventDefault();
      const name = form.elements.edition.value.trim();
      if (name) await add(name);
    });
  }
  /** One edition no longer wanted. A file of it stays. */
  function cutDrop(button) {
    if (button.getAttribute('aria-disabled') === 'true') return;
    const l = cutLibrary(button.dataset.library); if (!l) return;
    cutsSend(l, l.editions.filter(e => e.wanted && e.key !== button.dataset.cutDrop).map(e => e.key));
  }
  /** An edition's own quality profile, or the movie's again. */
  async function cutProfile(select) {
    const l = cutLibrary(select.dataset.library); if (!l) return;
    const key = select.dataset.cutProfile;
    const ok = await cutsSend(l, l.editions.filter(e => e.wanted).map(e => e.key), { [key]: select.value || null });
    if (!ok) { select.value = l.editions.find(e => e.key === key)?.profile || ''; return; }
    mon.root?.querySelector(`[data-cut-profile="${CSS.escape(key)}"][data-library="${CSS.escape(l.id)}"]`)?.focus({ preventScroll: true });
  }
  /** The movie's or the whole show's choice in each Native library, and its state there. */
  function monitorBlock() {
    if (mon.failed) return html`<p class="mq-monitor-failed">Couldn’t load monitoring <button type="button" data-mon-retry>Retry</button></p>`;
    const libraries = mon.view?.titleId != null ? mon.view.libraries || [] : [];
    return libraries.length ? html`<div class="mq-monitoring">${libraries.map(l => html`<div class="mq-monitor">
      <label class="mq-monitor-switch">${monitorSwitch(l.id, {}, l.monitored, `Monitored in ${MQ.choiceName(l, libraries)}`)}<span>Monitored</span></label>
      <span class="mq-monitor-library" id="mq-mon-lib-${l.id}">${MQ.choiceName(l, libraries)}</span>
      <span class="mq-monitor-state">${monitorState(l)}${l.reason && l.reason !== l.stateReason ? html`<small class="mq-monitor-why">${l.reason}</small>` : ''}</span>${monitorOwn(l)}${monitorRemoveButton(l)}</div>${monitorCuts(l)}`)}</div>` : '';
  }
  /** Monitor: a title the catalog lacks, brought in by a Native library's choice. */
  function monitorButton() {
    if (mon.view?.titleId != null || !mon.view?.libraries?.length) return '';
    const why = monitorTip();
    return html`<button type="button" class="mq-btn" data-monitor${raw(why ? ` aria-disabled="true" data-tip="${MQ.esc(why)}"` : '')}>${icon('eye')}Monitor</button>`;
  }
  /** Whether any library monitors any of the title, as far as the page has read. */
  const monitorAny = () => (mon.view?.libraries || []).some(l => l.monitored || (l.seasons || []).some(s => s.monitored)
    || [...(mon.episodes.get(l.id)?.values() || [])].some(eps => eps.some(e => e.monitored)));
  /** The reason a library's choices read without states when TMDB has no record of the title, as the server words
      it: the seasons' choices are not read then, so the page cannot tell whether anything is monitored. */
  const NO_RECORD = 'TMDB record unavailable';
  /** A confirmed choice in any library rules out Unmonitored. Without one, keep the title's flag while
      any library lacks the season choices needed to tell. */
  function monitorPaint() {
    const root = mon.root; if (!root) return;
    const slot = $('[data-monitor-slot]', root);
    if (slot) slot.innerHTML = String(monitorButton());
    const block = $('[data-monitoring]', root);
    if (block) block.innerHTML = String(monitorBlock());
    // The block lists the editions wanted, with their states: the page's own list of missing ones would say them twice.
    if (mon.view?.libraries?.some(l => l.inLibrary && l.editions)) $$('.mq-copy-missing', root).forEach(el => el.remove());
    const flags = $('.mq-hero-flags', root);
    const flag = $('[data-unmonitored]', flags);
    if (flags && !selectedNative() && mon.view?.titleId != null) {
      const unknownSeasons = show && (mon.view.libraries || []).some(l => l.reason === NO_RECORD);
      if (monitorAny()) flag?.remove();
      else if (!flag && !unknownSeasons) flags.insertAdjacentHTML('beforeend', String(html`<span class="mq-badge mq-badge--line" data-unmonitored>Unmonitored</span>`));
    }
    mon.repaint?.();
  }
  /** Read the title's monitoring and draw it. */
  async function wireMonitoring(t, root) {
    if (!monitors(t)) return;
    mon.root = root;
    try { mon.view = await MQ.data(`monitoring/${id}.json`); mon.failed = !Array.isArray(mon.view?.libraries); } catch { mon.view = null; mon.failed = true; }
    if (selectedNative() && !mon.failed) {
      mon.view.libraries = mon.view.libraries.filter(l => l.id === chosen);
      if (!mon.view.libraries.length) mon.failed = true;
    }
    const libraries = mon.view?.libraries || [];
    // The library that decides for the title comes first, then those that keep or want it.
    const rank = l => (l.id === t.library?.ownLibrary ? 0 : l.inLibrary || l.monitored ? 1 : 2);
    libraries.sort((a, b) => rank(a) - rank(b));
    if (!mon.library && libraries.some(l => l.id === chosen)) mon.library = chosen;
    if (!libraries.some(l => l.id === mon.library)) mon.library = (libraries.find(l => l.monitored) || libraries[0])?.id || null;
    monitorPaint();
  }
  /** One change in one library: the answer is that library's view now; null when it failed, and a toast says so. */
  async function monitorSend(library, change) {
    const r = await MQ.send('PUT', `/titles/${encodeURIComponent(id)}/monitoring`, { library, changes: [change] });
    if (r.ok && Array.isArray(r.data?.libraries)) return r.data;
    const word = 'Couldn’t change monitoring';
    MQ.toast(r.data?.detail ? html`<span data-tip="${r.data.detail}">${word}</span>` : word, 'bad');
    return null;
  }
  /** The view a change answered, in place of its library's: the episodes of the seasons it lists; after a change of
      the whole show, every season's episodes are read again. */
  function monitorTake(answer, change) {
    const next = answer.libraries[0];
    if (!next) return;
    mon.stamp += 1;
    mon.view.titleId = answer.titleId;
    mon.view.libraries = mon.view.libraries.map(l => (l.id === next.id ? next : l));
    if (!mon.episodes.has(next.id) || change.season == null) mon.episodes.set(next.id, new Map());
    for (const s of next.seasons || []) if (s.episodes) mon.episodes.get(next.id).set(s.season, s.episodes);
  }
  /** A switch turned: the change sent, and the page drawn from the answer; the switch goes back when it failed. */
  async function monitorFlip(input) {
    if (mon.busy) { input.checked = !input.checked; return; }
    const change = { monitored: input.checked };
    if (input.dataset.monS != null) change.season = Number(input.dataset.monS);
    if (input.dataset.monE != null) change.episode = Number(input.dataset.monE);
    const library = input.dataset.mon;
    const where = `[data-mon="${CSS.escape(library)}"]${change.season != null ? `[data-mon-s="${change.season}"]` : ':not([data-mon-s])'}${change.episode != null ? `[data-mon-e="${change.episode}"]` : ':not([data-mon-e])'}`;
    mon.busy = true; input.disabled = true;
    const answer = await monitorSend(library, change);
    mon.busy = false; input.disabled = false;
    if (!answer) { input.checked = !change.monitored; return; }
    monitorTake(answer, change);
    monitorPaint();
    if (input.isConnected) return;
    (mon.root?.querySelector(where) || document.querySelector(where))?.focus({ preventScroll: true });
  }
  /** The title's own profile and folder in a library sent: the answer is that library's view now, null when it failed. */
  async function ownSend(library, own) {
    const r = await MQ.send('PUT', `/titles/${encodeURIComponent(id)}/profile`, { library, ...own });
    if (r.ok && Array.isArray(r.data?.libraries)) return r.data;
    const word = 'Couldn’t change the profile';
    MQ.toast(r.data?.detail ? html`<span data-tip="${r.data.detail}">${word}</span>` : word, 'bad');
    return null;
  }
  /** A profile or folder chosen for the title in a library; the choice goes back when it was not saved. */
  async function ownChange(select) {
    const what = select.hasAttribute('data-mon-profile') ? 'profile' : 'folder';
    const library = (mon.view?.libraries || []).find(l => l.id === select.getAttribute('data-mon-' + what));
    if (!library || mon.busy) { monitorPaint(); return; }
    const own = { profile: library.ownProfile ? library.profile : null, folder: library.ownFolder || null, [what]: select.value || null };
    mon.busy = true; select.disabled = true;
    const answer = await ownSend(library.id, own);
    mon.busy = false;
    if (answer) monitorTake(answer, {});
    monitorPaint();
    mon.root?.querySelector(`[data-mon-${what}="${CSS.escape(library.id)}"]`)?.focus({ preventScroll: true });
  }
  /** Monitor pressed: the title monitored in the one library, or in the one chosen, with the quality profile chosen
      where there are several; the page is drawn again. */
  function monitorTitle(anchor) {
    if (anchor.getAttribute('aria-disabled') === 'true' || mon.busy) return;
    const libraries = mon.view?.libraries || [];
    const run = async (library, profile) => {
      mon.busy = true; anchor.setAttribute('aria-busy', 'true');
      // The profile first: a search may start as soon as the title is monitored.
      const ready = !profile || await ownSend(library.id, { profile, folder: library.ownFolder || null });
      const answer = ready && await monitorSend(library.id, { monitored: true });
      mon.busy = false; anchor.removeAttribute('aria-busy');
      if (answer) location.reload();
    };
    const profiles = mon.view.profiles || [];
    if (profiles.length > 1) {
      const choices = l => [...profiles].sort((a, b) => (b.id === l.libraryProfile) - (a.id === l.libraryProfile))
        .map(p => ({ name: p.label, detail: p.id === l.libraryProfile ? 'Library profile' : '', run: () => run(l, p.id === l.libraryProfile ? '' : p.id) }));
      choiceMenu(anchor, 'Monitor in', libraries.flatMap(l => [{ heading: MQ.choiceName(l, libraries) }, ...choices(l)]));
      return;
    }
    if (libraries.length === 1) { run(libraries[0]); return; }
    choiceMenu(anchor, 'Monitor in', libraries.map(l => ({ name: MQ.choiceName(l, libraries), run: () => run(l) })));
  }
  /** Remove from library pressed: asked first, naming the library; its choices for the title go. A title nothing else
      holds leaves the catalog, and the page is drawn again; else the library's row is drawn from the answer. */
  async function monitorRemove(anchor, t) {
    if (anchor.getAttribute('aria-disabled') === 'true' || mon.busy) return;
    const library = (mon.view?.libraries || []).find(l => l.id === anchor.dataset.monRemove);
    if (!library) return;
    const label = MQ.choiceName(library, mon.view.libraries);
    if (!await MQ.ask(`Remove ${t.title} from ${label}?`, `Its monitoring in ${label} is removed, and it leaves the catalog when nothing else holds it. Files are not touched.`, 'Remove from library', { danger: true })) return;
    mon.busy = true; anchor.setAttribute('aria-busy', 'true');
    const r = await MQ.send('DELETE', `/titles/${encodeURIComponent(id)}/monitoring?library=${encodeURIComponent(library.id)}`);
    mon.busy = false; anchor.removeAttribute('aria-busy');
    if (!r.ok || !Array.isArray(r.data?.libraries)) {
      const word = 'Couldn’t remove from library';
      MQ.toast(r.data?.detail ? html`<span data-tip="${r.data.detail}">${word}</span>` : word, 'bad');
      return;
    }
    if (r.data.titleId == null) { location.reload(); return; }
    monitorTake(r.data, {});
    monitorPaint();
    mon.root?.querySelector(`[data-mon="${CSS.escape(library.id)}"]:not([data-mon-s]):not([data-mon-e])`)?.focus({ preventScroll: true });
  }

  /* ------------------------------------------------------------- failed releases */
  /* Failed downloads of Native grabs (`/titles/{id}/failed-releases`): each release whose download failed in its
     client, refused for its scope (the movie and its cut, or one episode) until the owner allows it again. */
  const fail = { view: null, root: null, busy: false };
  /** A failure's scope in a few words: the episode, the cut; nothing for a movie's any cut. */
  const failScope = f => (f.episodes?.length > 1 ? MQ.plural(f.episodes.length, 'episode') + ` of season ${f.season}` : f.episode != null ? fmt.ep(f.season, f.episode) : f.edition || '');
  /** One failed release: the release and where it failed, when, the search it started, and Allow again. */
  function failRow(f) {
    const why = monitorTip();
    const scope = failScope(f);
    const search = !f.allowedAt && ['due', 'waiting', 'skipped'].includes(f.search) ? f.searchReason || '' : '';
    const action = f.allowedAt
      ? html`<span data-allowed tabindex="-1">Allowed again <time datetime="${f.allowedAt}" data-tip="${fmt.datetime(f.allowedAt)}">${fmt.rel(f.allowedAt)}</time></span>`
      : html`<button type="button" class="mq-btn mq-btn--sm" data-allow="${f.id}"${raw(why ? ` aria-disabled="true" data-tip="${MQ.esc(why)}"` : '')}>Allow again</button>`;
    return html`<li class="mq-failrel-row" data-failure="${f.id}">
      <span class="mq-failrel-release mono">${f.release}</span>
      <span class="mq-failrel-why"><span class="mq-failrel-state"${raw(f.message && !f.refused ? ` data-tip="${MQ.esc(f.message)}"` : '')}>${MQ.stateDot('failed', f.refused ? f.reason : `${f.stuck ? 'No progress' : 'Failed'} in ${f.clientName}`)}</span>${scope ? html`<small>${scope}</small>` : ''}<time datetime="${f.failedAt}" data-tip="${fmt.datetime(f.failedAt)}">${fmt.rel(f.failedAt)}</time>${search ? html`<small class="mq-failrel-search">${search}</small>` : ''}</span>
      <span class="mq-failrel-action">${action}</span></li>`;
  }
  /** The title's failed releases, newest first; nothing when none failed. */
  function failBlock() {
    const failures = fail.view?.failures || [];
    if (!failures.length) return '';
    return html`<section class="mq-failrel" aria-labelledby="mq-failrel-h"><h3 id="mq-failrel-h" class="mq-failrel-h">Failed releases</h3>
      <ul class="mq-failrel-list">${failures.map(failRow)}</ul>
      ${fail.view.hasMore ? html`<button type="button" class="mq-btn mq-btn--sm" data-older-failures>Show older</button>` : ''}
    </section>`;
  }
  function failPaint() {
    const block = fail.root && $('[data-failed-releases]', fail.root);
    if (block) block.innerHTML = String(failBlock());
  }
  /** Read the title's failed releases and draw them. A read that fails draws nothing: the list is an aside. */
  async function wireFailed(t, root) {
    if (!monitors(t)) return;
    fail.root = root;
    fail.view = await MQ.maybe(`failed-releases/${id}.json`);
    failPaint();
  }
  async function failOlder(button) {
    if (button.hasAttribute('aria-busy')) return;
    const view = fail.view;
    const before = view.failures.at(-1).id;
    button.setAttribute('aria-busy', 'true');
    const r = await MQ.send('GET', `/titles/${encodeURIComponent(id)}/failed-releases?before=${before}`);
    button.removeAttribute('aria-busy');
    if (!button.isConnected || fail.view !== view) return;
    const rows = r.data?.failures;
    if (!r.ok || r.data?.title !== view.title || !Array.isArray(rows) ||
        !rows.length || rows.some((f, i) => !Number.isSafeInteger(f?.id) || f.id <= 0 ||
          f.id >= (i ? rows[i - 1].id : before))) {
      MQ.toast('Couldn’t load older releases', 'bad');
      return;
    }
    const list = button.closest('.mq-failrel').querySelector('.mq-failrel-list');
    const first = list.children.length;
    // Scrolling away during the read can leave the button focused.
    const rect = button.getBoundingClientRect();
    const offscreen = rect.top >= innerHeight || rect.bottom <= 0;
    // Keep pending actions and focus on earlier rows intact.
    list.insertAdjacentHTML('beforeend', String(html`${rows.map(failRow)}`));
    view.failures.push(...rows);
    view.hasMore = r.data.hasMore;
    if (document.activeElement === button) {
      list.children[first].querySelector('[data-allow], [data-allowed]')?.focus({ preventScroll: offscreen });
    }
    if (!view.hasMore) button.remove();
  }
  /** Allow again pressed: the refusal lifted; the row is drawn from the answer. */
  async function failAllow(button) {
    if (button.getAttribute('aria-disabled') === 'true' || fail.busy) return;
    const fid = Number(button.dataset.allow);
    fail.busy = true; button.setAttribute('aria-busy', 'true');
    const r = await MQ.send('POST', `/titles/${encodeURIComponent(id)}/failed-releases/${fid}/allow`);
    fail.busy = false; button.removeAttribute('aria-busy');
    if (!r.ok || r.data?.id !== fid) {
      const word = 'Couldn’t allow again';
      MQ.toast(r.data?.detail ? html`<span data-tip="${r.data.detail}">${word}</span>` : word, 'bad');
      return;
    }
    fail.view.failures = fail.view.failures.map(f => (f.id === fid ? r.data : f));
    // A delayed reply must leave the other rows and their focus intact.
    const row = button.closest('[data-failure]');
    const focused = document.activeElement === button;
    if (row) row.outerHTML = String(failRow(r.data));
    MQ.toast('Allowed again', 'ok');
    // Keep keyboard focus on the replacement, unless the owner moved on.
    if (focused) fail.root?.querySelector(`[data-failure="${fid}"] [data-allowed]`)?.focus({ preventScroll: true });
  }

  async function runSearch(anchor, t, scopes) {
    if (!scopes.length) return;
    const auto = anchor.dataset.mode === 'automatic';
    const action = searchOptions(anchor, t, scopes)[auto ? 0 : 1];
    if (action.disabled) return;
    const broad = scopes.length > 1 || (show && scopes[0].episode == null && !scopes[0].file);
    if (auto && broad) {
      const subject = scopes.length > 1 ? `${MQ.plural(scopes.length, 'selected episode')} of ${t.title}`
        : scopes[0].season == null ? `the whole series ${t.title}` : `${t.title}, ${scopes[0].label}`;
      const names = [...new Set(scopes.map(s => managerFor(t, s)?.name).filter(Boolean))];
      if (!await MQ.ask('Start automatic search?', `Search ${subject} through ${names.join(', ')}? ${action.detail} The manager can start downloads under its own rules.`, 'Start search')) return;
      if (!scopes.every(s => MQ.managerAction(managerFor(t, s), 'search'))) { MQ.toast('Search access changed. Review the manager permissions.', 'warn'); return; }
    }
    return action.run();
  }

  /* ------------------------------------------------------------------ header */
  function hero(t) {
    const lib = t.library; const st = stateOf(t); const files = filesOf(t);
    const uhd = files.some(f => f.resolution >= 2160);
    const editions = (lib?.editions || []).filter(e => e.files?.length).length;
    const trailer = (t.videos || []).find(v => v.type === 'Trailer') || (t.videos || [])[0];
    const have = inLibrary(t);
    const seasons = (t.seasons || []).filter(s => s.number > 0).length || (t.seasons || []).length;
    const flags = [
      st ? MQ.badge(st) : html`<span class="mq-badge mq-badge--line">Not in the library</span>`,
      uhd ? html`<span class="mq-badge mq-badge--plain">4K</span>` : '',
      files.some(f => f.hdr) ? html`<span class="mq-badge mq-badge--plain">${files.some(f => String(f.hdr).includes('DV')) ? 'Dolby Vision' : 'HDR'}</span>` : '',
      editions > 1 ? html`<span class="mq-badge mq-badge--plain">${editions} editions</span>` : '',
      selectedNative() && lib?.manager ? html`<span class="mq-badge mq-badge--line" data-connected-monitor>${show ? 'Sonarr' : 'Radarr'} · ${lib.monitored == null ? 'Monitoring unknown' : lib.monitored ? 'Monitored' : 'Unmonitored'}</span>` :
      !selectedNative() && lib && lib.monitored === false ? html`<span class="mq-badge mq-badge--line" data-unmonitored>Unmonitored</span>` : '',
    ];
    const play = lib?.plex?.url
      ? html`<a class="mq-btn mq-btn--primary" href="${lib.plex.url}" target="_blank" rel="noopener noreferrer">${icon('play')}Play on Plex</a>`
      : MQ.act('Play', { primary: true, icon: 'play', needs: 'server' });
    const actions = [
      have ? (plexOnly(t) && !lib?.plex?.url ? '' : play) : html`<button class="mq-btn mq-btn--primary" data-request>${icon('plus')}Request</button>`,
      have && show ? html`<button class="mq-btn" data-request>${icon('plus')}Request more</button>` : '',
      have && !show && !uhd && !plexOnly(t) ? html`<button class="mq-btn" data-request="4K">${icon('plus')}Request in 4K</button>` : '',
      monitors(t) ? html`<span class="mq-monitor-slot" data-monitor-slot></span>` : '',
      managerControls(t) ? searchButtons('title', t, titleScope(t)) : '',
      chosen && managerControls(t) && lib.manager && !managerFor(t,{}) ?
        html`<span class="mq-section-note">Title managed by ${fileSource(lib)} · Search unavailable in this library</span>` : '',
      show ? '' : nativeAutoButton(t, { label: t.title }),
      MQ.releases.nativeLibraries(t).length ? html`<button class="mq-btn" data-native-search>${icon('table')}${own(t) ? 'Interactive search' : 'Search with Singularr'}</button>` : '',
      trailer ? html`<a class="mq-btn" href="https://www.youtube.com/watch?v=${trailer.key}" target="_blank" rel="noopener noreferrer">${icon('play')}Trailer</a>` : '',
      html`<button class="mq-btn mq-btn--icon" data-more aria-label="More actions">${icon('more')}</button>`,
    ];
    return html`<div class="mq-hero"><div class="mq-hero-art">${t.backdrop ? html`<img src="${MQ.img(t.backdrop, 'w1280')}" alt="" data-keep="1"${MQ.th(t.backdropHash)}>` : ''}</div>
      <div class="mq-hero-body"><div class="mq-hero-poster">${MQ.art(t.poster, 'w500', t.title, '', t.posterHash)}</div>
      <div class="mq-hero-info">
        <nav class="mq-crumbs" aria-label="Breadcrumb"><a href="${MQ.to(show ? 'shows' : 'movies')}">${show ? 'Shows' : 'Movies'}</a>${icon('right')}<span>${t.title}</span></nav>
        <div class="mq-hero-flags">${flags}</div>
        <h1>${t.title}${t.year ? html`<small>${t.year}</small>` : ''}</h1>
        ${MQ.metaline([
          t.certification ? html`<span class="mq-cert">${t.certification}</span>` : '',
          show ? (seasons ? MQ.plural(seasons, 'season') : '') : fmt.dur(t.runtime),
          show && t.runtime ? `${t.runtime} min episodes` : '',
          MQ.join((t.genres || []).slice(0, 4), ', '),
          show ? fmt.cap(t.status) : '',
        ])}
        ${lib ? html`<dl class="mq-library-strip">${[['Quality profile', lib.profile], ['File size', lib.size ? fileSize(lib.size) : ''], ['Original language', fmt.lang(t.language)], ['Tags', (lib.tags || []).join(', ')]].filter(([, value]) => value).map(([label, value]) => html`<div><dt>${label}</dt><dd>${value}</dd></div>`)}</dl>` : ''}
        ${t.tagline ? html`<p class="mq-hero-tagline">${t.tagline}</p>` : ''}
        <div class="mq-hero-actions">${actions}</div>
      </div></div></div>`;
  }

  /* ---------------------------------------------------------------- overview */
  /* The people a title is known by: creators and directors first, then writers, producers and the heads of camera, music and editing. */
  function personCredit(p, tab, job) {
    const filters = { tab };
    if (job) filters['crew.f.job'] = MQ.table.filters.pack([job]);
    return MQ.to('person', { id: p.id }, filters);
  }
  function keyPeople(t) {
    const by = new Map();
    const add = (job, p) => { if (!by.has(job)) by.set(job, []); if (!by.get(job).some(x => x.id === p.id)) by.get(job).push(p); };
    (t.creators || []).forEach(p => add('Creator', p));
    (t.crew || []).forEach(p => KEY_JOBS.includes(p.job) && add(p.job, p));
    return [...by.entries()].sort((a, b) => KEY_JOBS.indexOf(a[0]) - KEY_JOBS.indexOf(b[0])).slice(0, 6);
  }
  function companyLink(company) {
    const key = company.browse || company.key;
    return key ? html`<a href="${MQ.to('browse', {key})}">${company.name}</a>` : company.name;
  }
  function studioList(studios = []) {
    const [first, ...rest] = studios || [];
    if (!first) return '';
    return html`<div class="mq-studios"><div class="mq-studios-line"><span class="mq-first-studio" title="${first.name}">${companyLink(first)}</span>
      ${rest.length ? html`<button type="button" class="mq-studio-toggle" aria-expanded="false" aria-controls="title-other-studios"><span>Show more</span>${icon('down', 'mq-icon--sm')}</button>` : ''}</div>
      ${rest.length ? html`<div id="title-other-studios" class="mq-fact-stack" hidden>${rest.map(s => html`<span>${companyLink(s)}</span>`)}</div>` : ''}</div>`;
  }
  function streamingPanel(t, watchLink) {
    const services = t.watchServices ?? (t.watch || []).map(w => ({...w, offers:[w]}));
    if (!services.length) return '';
    const access = {subscription:'Subscription', free:'Free', adSupported:'With ads'};
    return html`<section class="mq-asset-watch" aria-label="Currently streaming on"><h3>Currently streaming on</h3>
      <ul class="mq-provider-icons">${services.map((s,i) => {
        const alternate = s.offers.find(o => o.logo && o.logo !== s.logo)?.logo;
        return html`<li><button type="button" class="mq-provider-icon" aria-label="${s.name}" data-tip="${s.name}" aria-expanded="false" aria-controls="watch-offers-${i}">
          <span class="mq-provider-fallback" aria-hidden="true">${fmt.initials(s.name)}</span>${s.logo ? html`<img src="${MQ.img(s.logo,'w92')}" data-keep="1" data-alternate="${alternate ? MQ.img(alternate,'w92') : ''}" alt="" loading="lazy" width="40" height="40">` : ''}
        </button></li>`;
      })}</ul>
      ${services.map((s,i) => html`<div class="mq-provider-offers" id="watch-offers-${i}" hidden>
        <strong>${s.name}</strong><ul>${s.offers.map(o => html`<li><span>${o.name}</span>${o.access?.length ? html`<small>${o.access.map(a=>access[a] || a).join(' · ')}</small>` : ''}</li>`)}</ul>
      </div>`)}
      <div class="mq-watch-credit"><small>Availability from JustWatch</small>${watchLink?.startsWith('https://www.themoviedb.org/') ? html`<a class="mq-link" href="${watchLink}" target="_blank" rel="noopener noreferrer">Watch options ${icon('external', 'mq-icon--sm')}</a>` : ''}</div>
      </section>`;
  }
  function wireTitleFacts(root) {
    const toggle = $('.mq-studio-toggle', root);
    toggle?.addEventListener('click', () => {
      const studios = $('#title-other-studios', root);
      const open = studios.hidden;
      studios.hidden = !open;
      toggle.setAttribute('aria-expanded', String(open));
      $('span', toggle).textContent = open ? 'Show less' : 'Show more';
    });
    const region = $('.mq-asset-watch', root);
    if (!region) return;
    let selected;
    const showOffers = (button, open) => {
      button.setAttribute('aria-expanded', String(open));
      root.querySelector('#' + button.getAttribute('aria-controls')).hidden = !open;
    };
    region.addEventListener('click', e => {
      const button = e.target.closest('.mq-provider-icon');
      if (!button) return;
      if (selected) showOffers(selected, false);
      selected = button === selected ? null : button;
      if (selected) showOffers(selected, true);
    });
    region.addEventListener('keydown', e => {
      if (e.key !== 'Escape' || !selected) return;
      showOffers(selected, false);
      selected.focus();
      selected = null;
    });
    region.querySelectorAll('.mq-provider-icon img').forEach(img => {
      const fallback = () => {
        const alternate = img.dataset.alternate;
        if (alternate) {
          delete img.dataset.alternate;
          img.src = alternate;
        } else img.hidden = true;
      };
      img.addEventListener('error', fallback);
      if (img.complete && !img.naturalWidth) fallback();
    });
  }
  function detailsPanel(t) {
    // Port of Seerr MovieDetails, TvDetails and ExternalLinkBlock (v3.5.2).
    const dates = t.dates || {};
    const stack = values => values.length ? html`<span class="mq-fact-stack">${values.map(value => html`<span>${value}</span>`)}</span>` : '';
    const names = list => stack((list || []).map(companyLink));
    const dateLabel = value => {
      if (!value) return '';
      const date = new Date(value);
      return Number.isNaN(date.getTime()) ? '' : new Intl.DateTimeFormat(undefined, {
        year: 'numeric', month: 'long', day: 'numeric', timeZone: 'UTC',
      }).format(date);
    };
    const artRoot = 'brand/seerr-links/';
    const releaseTypes = [['Theatrical', dates.theatrical], ['Digital', dates.digital], ['Physical', dates.physical]];
    const releases = releaseTypes.filter(([, date]) => date).map(([label, date]) => html`<span class="mq-release-date"><img src="${artRoot}${label.toLowerCase()}.svg" alt="${label}" title="${label} release"> ${dateLabel(date)}</span>`);
    const money = amount => Number.isFinite(amount) && amount > 0
      ? new Intl.NumberFormat(undefined, { style: 'currency', currency: 'USD' }).format(amount) : '';
    const countries = stack((t.countries || []).map(c => html`${/^[A-Z]{2}$/.test(c) ? html`<span aria-hidden="true" class="mq-country-flag flag:${c}"></span>` : ''}${fmt.country(c)}`));
    const episodes = (t.seasons || []).reduce((n, s) => n + (s.total || s.episodes?.length || 0), 0);
    const facts = [
      ['Original title', t.originalTitle && t.originalTitle !== t.title ? t.originalTitle : ''], ['Status', fmt.cap(t.status)],
      ...(show ? [['First aired', dateLabel(dates.first)], ['Last aired', dateLabel(dates.last)], ['Next episode', dateLabel(dates.next)],
        ['Network', names(t.networks)], ['Episodes', episodes ? `${fmt.num(episodes)} in ${MQ.plural(t.seasons.length, 'season')}` : '']]
        : [[releases.length > 1 ? 'Release dates' : 'Release date', releases.length ? stack(releases) : dateLabel(dates.release)], ['Revenue', money(t.revenue)], ['Budget', money(t.budget)]]),
      ['Original language', fmt.lang(t.language)], ['Production countries', countries], ['Studios', studioList(t.studios)],
      ['Details from', t.detailsFrom], ['No longer on TMDB', t.goneSince ? `Since ${dateLabel(t.goneSince)}` : ''],
    ];
    const scores = MQ.ratings(t);
    const readings = MQ.ratingDetails(t);
    const links = t.links || {};
    const rt = MQ.ratingDisplay.scores(t).find(r => ['rtCritics', 'rtAudience'].includes(r.source) && r.url);
    const imdb = /^tt[0-9]+$/.test(t.imdb || '') ? t.imdb : '';
    const onServers = t.library?.servers?.length
      ? t.library.servers.map(s => [s.name, s.kind === 'plex' ? 'plex' : null, s.url])
      : [['Plex', 'plex', t.library?.plex?.url]];
    const destinations = [
      ...onServers, ['TMDB', 'tmdb', links.tmdb], ['TVDB', 'tvdb', show && links.tvdb], ['TVmaze', null, show && links.tvmaze],
      ['IMDb', 'imdb', links.imdb], ['Rotten Tomatoes', 'rt', rt?.url], ['Trakt', 'trakt', links.trakt],
      ['Simkl', 'simkl', imdb && `https://api.simkl.com/redirect?to=Simkl&imdb=${encodeURIComponent(imdb)}`],
      ['Letterboxd', 'letterboxd', !show && links.letterboxd],
    ];
    const external = destinations.filter(([label, , url]) => {
      try {
        const u = new URL(url);
        return ['http:', 'https:'].includes(u.protocol) && !u.username && !u.password &&
          (label !== 'Rotten Tomatoes' || (u.protocol === 'https:' && u.hostname === 'www.rottentomatoes.com'));
      } catch { return false; }
    });
    const homepage = /^https?:\/\//i.test(links.homepage || '') ? links.homepage : null;
    return html`<section class="mq-panel mq-asset-record media-facts" aria-label="Asset metadata">
      ${scores ? html`<div class="mq-asset-ratings media-ratings">${scores}</div>` : ''}
      <dl>${facts.filter(([, v]) => String(v ?? '') !== '').map(([label, value]) => html`<div class="media-fact"><dt>${label}</dt><dd class="media-fact-value">${value}</dd></div>`)}</dl>
      ${streamingPanel(t, links.watch)}
      ${external.length ? html`<nav class="mq-asset-links" aria-label="External title links">${external.map(([label, logo, url]) => html`<a href="${url}" aria-label="${label}" title="${label}" target="_blank" rel="noopener noreferrer">${logo ? html`<img class="mq-service-${logo}" src="${artRoot}${logo}.svg" alt="">` : html`<span>${label}</span>`}</a>`)}</nav>` : ''}
      </section>

      ${readings || homepage ? html`<details class="mq-title-rating-details"><summary>Rating sources</summary>${readings}${homepage ? html`<a class="mq-link" href="${homepage}" target="_blank" rel="noopener noreferrer">Official website</a>` : ''}</details>` : ''}`;
  }
  function overviewBand(t) {
    const people = keyPeople(t);
    const stars = (t.cast || []).slice(0, 6);
    return band('overview', 'Overview', html`<div class="mq-asset-layout"><aside>${t.collection?.id ? html`<a class="mq-collection mq-collection--title" href="${MQ.link(t.collection.id)}">${t.collection.backdrop || t.backdrop ? html`<img src="${MQ.img(t.collection.backdrop || t.backdrop, 'w500')}" alt="" loading="lazy">` : ''}<b>${t.collection.name}</b><span>View ${icon('right', 'mq-icon--sm')}</span></a>` : ''}${detailsPanel(t)}</aside>
      <div>
        <p class="mq-overview">${t.overview || 'No overview'}</p>
        ${people.length ? html`<dl class="mq-crewgrid">${people.map(([job, list]) => html`<div><dt>${job}</dt><dd>${MQ.join(list.slice(0, 3).map(p => html`<a href="${personCredit(p, 'crew', job)}">${p.name}</a>`), ', ')}</dd></div>`)}</dl>` : ''}
        ${stars.length ? html`<div class="mq-starring"><h3>Starring</h3><div class="mq-stars">${stars.map(p => html`<a class="mq-star" href="${personCredit(p, 'cast')}">${MQ.art(p.photo, 'w185', fmt.initials(p.name))}<span><b>${p.name}</b><small>${p.role || ''}</small></span></a>`)}</div></div>` : ''}
        ${t.keywords?.length ? html`<div class="mq-tags mt-5">${t.keywords.slice(0, 14).map(k => html`<span class="mq-tag">${k}</span>`)}</div>` : ''}
      </div>
      </div>`);
  }

  /* ------------------------------------------- what the library has: a movie */
  /* The box of a title the library does not have: its requests, and the button. */
  function askBox(t) {
    const asked = t.requests || [];
    return html`<div class="mq-ask">
      <div><b>${stateOf(t) ? MQ.state(stateOf(t)).label : 'Not in the library'}</b>

        ${asked.map(r => html`<div class="mq-row">${MQ.user(r.by)}<span class="muted">${MQ.what(r.what)} · ${fmt.rel(r.at)}</span>${MQ.stateDot(r.status)}</div>`)}</div>
      <button class="mq-btn mq-btn--primary mq-btn--lg" data-request>${icon('plus')}Request</button></div>`;
  }
  const fileRows = t => {
    const rows = filesOf(t).map((f, i) => ({ ...f, id: 'f' + i }));
    for (const e of t.library?.editions || []) if (!e.files?.length && e.wanted) rows.push({ id: 'w' + e.key, edition: e.label, missing: true });
    return rows;
  };
  /* The runs of a title that are about one file: it is what a run made, or what a run was sent. */
  const runsOf = (t, f) => MQ.proc.fileRuns(t, f);
  const megabits = f => (f.size && typeof f.runtime === 'number' && f.runtime > 0 ? (f.size * 8) / (f.runtime * 60) / 1e6 : null);

  /* The runs of a show that are about one episode, newest first. */
  const episodeRuns = (t, season, number) => (t.processing?.runs || []).filter(r => r.episode && r.episode.season === season && r.episode.number === number);

  /* Runs of the title on a file this page does not list (a file that was replaced since, or one in another
     folder): the open ones and the ones that failed, so nothing is in motion or broken out of sight. */
  function otherRuns(t, files) {
    if (!t.processing || !MQ.proc) return '';
    const listed = new Set(files.flatMap(f => runsOf(t, f).map(r => r.id)));
    const rest = (t.processing.runs || []).filter(r => !listed.has(r.id) && (MQ.proc.isOpen(r) || ['failed', 'refused'].includes(r.state)));
    return rest.map(r => html`<article class="mq-file mq-file--run" data-run="${r.id}" tabindex="0">
      <div class="mq-file-proc" data-tone="${r.stuck ? 'warn' : (MQ.proc.STATES[r.state] || ['', 'mute'])[1]}">${icon('refresh', 'mq-icon--sm')}<span class="mq-file-proc-text">${MQ.proc.sentence(r)}<small class="mono">${r.source?.file || ''}</small></span>
        ${MQ.proc.mark(r)}<button type="button" class="mq-btn mq-btn--ghost mq-btn--sm" data-run="${r.id}">View run${icon('right', 'mq-icon--sm')}</button></div></article>`);
  }
  /* Protected from processing: Singularr's mark that keeps every trigger from the title, a person's Process
     included. Set from More; cleared here or from More. */
  function protectionLine(t) {
    const p = t.processing?.protection;
    if (!p) return '';
    return html`<div class="mq-proc-protect" data-protection>${icon('shield', 'mq-icon--sm')}<span><b>Protected from processing</b><small>${MQ.join([p.reason, p.at ? fmt.date(p.at) : ''], ' · ')}</small></span>${MQ.live ? html`<button type="button" class="mq-btn mq-btn--ghost mq-btn--sm" data-unprotect>Clear</button>` : ''}</div>`;
  }
  function protect(t) {
    const d = MQ.dialog({ title: 'Protect from processing', body: html`<div class="mq-stack"><p>Rules and Process skip ${t.title} until the protection is cleared.</p><label class="mq-field"><span>Reason</span><input class="mq-input" data-reason maxlength="200" placeholder="Optional"></label></div>`,
      foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-yes>Protect</button>` });
    $('[data-yes]', d.el).addEventListener('click', async () => {
      const reason = $('[data-reason]', d.el).value.trim();
      const r = await MQ.send('PUT', `/processing/protections/${encodeURIComponent(id)}`, { reason: reason || null });
      if (!r.ok) { MQ.toast(r.data?.detail ? html`<span data-tip="${r.data.detail}">Couldn’t protect</span>` : 'Couldn’t protect', 'bad'); return; }
      d.close();
      MQ.toast('Protected from processing', 'ok');
      location.reload();
    });
  }
  async function unprotect() {
    const r = await MQ.send('DELETE', `/processing/protections/${encodeURIComponent(id)}`);
    if (!r.ok) { MQ.toast(r.data?.detail ? html`<span data-tip="${r.data.detail}">Couldn’t clear protection</span>` : 'Couldn’t clear protection', 'bad'); return; }
    MQ.toast('Protection cleared', 'ok');
    location.reload();
  }
  /* The title's own tags. A tag the rules go by protects its files from replacement. */
  async function editTags(t) {
    const path = `/titles/${encodeURIComponent(id)}/tags`;
    let state;
    try { state = await MQ.api(path); } catch { state = null; }
    if (!state) { MQ.toast('Couldn’t read the tags', 'bad'); return; }
    const given = new Map(state.tags.filter(x => x.manager).map(x => [x.tag, x.manager]));
    const own = state.tags.filter(x => x.own).map(x => x.tag);
    const known = new Set(state.protecting.map(x => x.tag));
    const others = [...given.keys()].filter(x => !known.has(x));
    const nameOf = x => (MQ.workspace?.integrations || []).find(i => i.id === x)?.name || fmt.cap(x);
    const d = MQ.dialog({ title: `Tags of ${t.title}`, body: html`<div class="mq-stack">
        ${state.protecting.length ? html`<fieldset class="mq-fgroup"><legend>Protect from replacement</legend>${state.protecting.map(p => html`<label class="tl-tag"><input type="checkbox" class="mq-check" data-protecting value="${p.tag}"${raw(own.includes(p.tag) || given.has(p.tag) ? ' checked' : '')}${raw(given.has(p.tag) ? ' disabled' : '')}><span>${p.tag}</span><small>${given.has(p.tag) ? `Set in ${nameOf(given.get(p.tag))}` : fmt.cap(p.label)}</small></label>`)}</fieldset>` : ''}
        <label class="mq-field"><span>Other tags</span><input class="mq-input" data-tags maxlength="600" value="${own.filter(x => !known.has(x)).join(', ')}"><small>Separated by commas</small></label>
        ${others.length ? html`<p class="c-dim">Set in the manager: ${others.join(', ')}</p>` : ''}</div>`,
      foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-yes>Save</button>` });
    $('[data-yes]', d.el).addEventListener('click', async e => {
      const tags = [...$$('[data-protecting]:checked:not(:disabled)', d.el).map(x => x.value),
        ...$('[data-tags]', d.el).value.split(',').map(x => x.trim()).filter(Boolean)];
      e.target.disabled = true;
      const r = await MQ.send('PUT', path, { tags });
      e.target.disabled = false;
      if (!r.ok) { MQ.toast(r.data?.detail || 'Couldn’t save the tags', 'bad'); return; }
      d.close();
      MQ.toast('Tags saved', 'ok');
      location.reload();
    });
  }
  const fileSize = bytes => fmt.size(bytes).replace(/([KMGT])B$/, '$1iB');
  const qualityName = f => [resolutionWord(f), f.source].filter(Boolean).join(' ') || fmt.quality(f.quality);
  const soundLanguages = f => fmt.langs(f.media?.languages?.length ? f.media.languages : f.audioLangs, 99);
  const signed = n => (n > 0 ? '+' : '') + fmt.num(n);
  const scoreStatus = f => {
    if (f.score == null) return '';
    if (f.cutoffScore == null) return f.scoringProfileId ? 'No score cutoff' : 'Cutoff unknown';
    return f.score >= f.cutoffScore ? 'Score cutoff met' : `${fmt.num(f.cutoffScore - f.score)} to cutoff`;
  };
  function scoreDetails(f) {
    if (f.scorePending) return html`<h4>Score pending</h4><p>The rules changed. Check back after Singularr scores this file again.</p>`;
    if (f.score == null) return html`<h4>Unscored</h4><p>No Singularr score is available for this file.</p>`;
    const met = f.cutoffScore != null && f.score >= f.cutoffScore;
    const target = Math.max(f.minScore ?? -2147483648, Math.min(2147483647, f.score + f.upgradeStep));
    const profile = f.scoringProfile || f.scoringProfileId;
    return html`<h4>Singularr file score <span class="mq-file-score">${signed(f.score)}</span></h4>
      ${MQ.kv([['Scoring profile', profile], ['Minimum score', f.minScore == null ? '' : fmt.num(f.minScore)],
        ['Score cutoff', f.cutoffScore == null ? scoreStatus(f) : `${fmt.num(f.cutoffScore)} · ${scoreStatus(f)}`],
        ['Quality cutoff', f.cutoffQuality],
        ['Same quality rank', met ? 'Score cutoff met. No further score upgrades.' : f.upgradeStep == null ? 'Upgrade step unavailable'
          : `Gain at least ${MQ.plural(target - f.score, 'point')} (${signed(f.score)} to ${signed(target)}).`]])}
      <p class="mq-section-note">A candidate must pass the profile’s minimum and other rules. A higher quality rank can still win until both cutoffs are met.</p>
      <a class="mq-link" href="${MQ.to('rules', null, {tab:'scoring', scoring:f.scoringProfileId || null, held:f.score})}">How scoring works</a>
      ${f.scoringProfileId && MQ.permits('rules') ? html`<a class="mq-link" href="${MQ.to('rules',null,{profile:f.scoringProfileId,title:id})}">Test this profile against ${show ? 'episodes' : 'this movie'}</a>` : ''}
      ${f.trace?.length ? html`<h4>Score breakdown</h4>${MQ.trace(f.trace, f.score)}` : ''}
    `;
  }
  const twoLines = (main, sub) => html`<span class="mq-copy-value"><b>${main || '—'}</b>${sub ? html`<small>${sub}</small>` : ''}</span>`;

  // Let adjacent release tags wrap intact. The text stays identical when selected or copied.
  const filenameText = name => MQ.join(name.split(/(?<=[\]}.])/u), raw('<wbr>'));

  const subtitleOrigin = track => track.external === true ? 'Separate file' : track.external === false ? 'Embedded' : 'Origin unknown';
  const trackWords = t => [fmt.lang(t.language) || 'Language unknown', t.codec?.toUpperCase(),
    t.forced ? 'Forced' : '', t.sdh ? 'SDH' : ''].filter(Boolean).join(' · ');
  function subtitles(f) {
    const reports = f.media?.subtitleTracks;
    const scan = f.media?.sidecars;
    const checked = Array.isArray(scan?.tracks);
    const tracks = (reports || []).filter(t => !checked || t.external !== true);
    const local = checked ? scan.tracks.map(t => ({...t, external:true})) : [];
    const all = [...tracks, ...local];
    const rows = tracks.map(t => [subtitleOrigin(t), trackWords(t)]);
    rows.push(...local.map(t => ['Separate file', trackWords(t)]));
    const summary = !Array.isArray(reports) && fmt.langs(f.subs);
    if (summary) rows.push(['Origin unknown', fmt.langs(f.subs, 99)]);
    if (checked && Array.isArray(reports)) {
      // Keep conflicting service evidence visible without counting a removed
      // subtitle as present or counting the same language twice.
      const claimed = (reports || []).filter(t => t.external === true);
      // A server may omit either flag. Reserve exact reports first, and let a
      // partial match move to another file when both reports can be verified.
      const flags = t => Number(t.forced != null) + Number(t.sdh != null);
      const assigned = [];
      const pair = (t, seen) => local.some((d, i) => {
        if (seen.has(i) || fmt.lang(d.language) !== fmt.lang(t.language) ||
            (d.codec || '').toLowerCase() !== (t.codec || '').toLowerCase() ||
            (t.forced != null && t.forced !== d.forced) || (t.sdh != null && t.sdh !== d.sdh)) return false;
        seen.add(i);
        if (assigned[i] && !pair(assigned[i], seen)) return false;
        assigned[i] = t;
        return true;
      });
      const unmatched = claimed.sort((a, b) => flags(b) - flags(a)).filter(t => !pair(t, new Set()));
      if (unmatched.length) rows.push(['Reported only', unmatched.map(trackWords).join(' / ')]);
    }
    if (scan) rows.push(['Library folder', !checked ? 'Could not verify files' :
      local.length ? MQ.plural(local.length, 'matching subtitle file') : 'No matching subtitle files']);
    if (all.length) {
      const names = [...new Set(all.map(t => t.language || 'und'))];
      const detail = [...new Set(all.map(subtitleOrigin))].join(' · ');
      return { main: fmt.langs(names), detail, rows };
    }
    if (summary) return {main:summary, detail:'Origin unknown', rows};
    const main = scan && !checked ? 'Unable to verify' : Array.isArray(reports) ? 'None listed' : 'Not reported';
    const detail = checked ? 'No separate files' : '';
    if (!rows.length) rows.push(['Tracks', main]);
    return {main,detail,rows};
  }
  const copyableName = (name, label) => name && matchMedia('(min-width: 901px)').matches
    ? html`<span class="mq-copy-name">${label}${copyBtn(name, 'File name', 'Copy file name')}</span>` : label;
  function placedFiles(t) {
    if (!t.placedFiles?.length || !matchMedia('(min-width: 901px)').matches) return '';
    return html`<section class="mq-panel mq-placed-files" aria-label="Placed files">
      <h3>On disk · Awaiting confirmation</h3>
      <p class="muted">The file is in its library folder. It counts as available once it was read there.</p>
      ${t.placedFiles.map(file => {
        const episodes = file.season == null ? '' : (file.episodes || []).map(n => 'S' + String(file.season).padStart(2,'0') + 'E' + String(n).padStart(2,'0')).join(', ');
        const tracks = file.sidecars?.tracks;
        const history = MQ.live && MQ.caller?.kind === 'owner' && Number.isSafeInteger(file.deliveryAct) && file.deliveryAct > 0
          ? MQ.to('activity', null, {tab:'history', delivery:file.deliveryAct}) : '';
        return html`<div><strong>${MQ.join([file.library, file.edition, episodes].filter(Boolean), ' · ')}</strong>
          ${copyableName(file.fileName, html`<span class="mono mq-copy-filename" title="${file.fileName}">${filenameText(file.fileName)}</span>`)}
          <span>Separate subtitles · ${Array.isArray(tracks) ? tracks.length ? tracks.map(trackWords).join(' / ') : 'None found' : 'Not checked'}</span>
          ${history ? html`<a class="mq-link" href="${history}">History · #${file.deliveryAct}</a>` : ''}</div>`;
      })}
    </section>`;
  }
  const subtitleLine = f => {
    const s = subtitles(f);
    return html`<small class="mq-ep-subs">Subtitles · ${MQ.join([s.main, s.detail], ' · ')}</small>`;
  };

  function fileDetails(f) {
    const info = (title, facts) => facts.some(([, value]) => value != null && value !== '')
      ? html`<h4>${title}</h4>${MQ.kv(facts)}` : '';
    return html`<div class="mq-copy-details">
      ${scoreDetails(f)}
      ${info('Playback', [['Quality', qualityName(f)], ['Video', video(f)], ['Audio', audio(f)],
        ['Audio languages', soundLanguages(f)],
        ['Size', fileSize(f.size)], ['Runtime', typeof f.runtime === 'number' ? fmt.dur(f.runtime) : f.runtime],
        ['Frame rate', f.fps ? `${f.fps} fps` : ''], ['Average bitrate', megabits(f) ? `${megabits(f).toFixed(1)} Mbps` : '']])}
      ${info('Subtitles', subtitles(f).rows)}
      ${info('Source', [['Library', f.library], ['Reported by', f.manager && fileSource(f)], ['Manager profile', f.profile], ['Manager formats', f.formats?.length ? f.formats.join(', ') : '']])}
      ${info('File information', [['File name', f.fileName ? html`<span class="mq-copy-location"><code>${f.fileName}</code>${copyBtn(f.fileName, 'File name', 'Copy file name')}</span>` : ''],
        ['File path', f.filePath ? html`<span class="mq-copy-location"><code>${f.filePath}</code>${copyBtn(f.filePath, 'Path', 'Copy file path')}</span>` : ''],
        ['Library', f.library], ['Release group', f.group], ['Release name', f.sceneName], ['Added', fmt.datetime(f.added)]])}
    </div>`;
  }

  function wireCompanions(t, root) {
    const section = $('[data-companions]', root);
    if (!section) return;
    let reading = false;
    async function read() {
      if (reading) return;
      reading = true;
      section.setAttribute('aria-busy', 'true');
      const inventories = await MQ.api(`/metadata/movies/${t.id.slice(6)}/companion-files`);
      const known = Array.isArray(inventories);
      const retry = !known || inventories.some(group => group.files == null);
      const files = (known ? inventories : []).flatMap(group => (group.files || []).map(file => ({ file, library: group.library })));
      const separate = [], extras = [];
      for (const {file, library} of files) {
        const subtitle = /^subtitles?$/i.test(file.kind) || /\.(srt|vtt|ass|ssa|sub|idx|sup|smi)$/i.test(file.relativePath);
        (subtitle ? separate : extras).push(html`<li>
          <span class="mq-extra-kind">${subtitle ? 'Subtitle' : fmt.cap(file.kind) || file.extension || 'File'}</span>
          <code>${filenameText(file.relativePath)}</code>
          <small>${[library, fmt.langs(file.languages)].filter(Boolean).join(' · ')}</small>
          ${copyBtn(file.relativePath, 'Relative path', 'Copy relative path')}</li>`);
      }
      const failed = known ? inventories.filter(group => group.files == null).map(group => group.library).filter(Boolean) : [];
      section.innerHTML = String(html`${separate.length ? html`<h3>Separate subtitle files · ${fmt.num(separate.length)}</h3>
          <p class="mq-section-note">Reported for this movie folder. Check the file name for the matching edition.</p>
          <ul class="mq-companion-list">${separate}</ul>` : ''}
        ${!retry && inventories.length && !separate.length ? html`<p class="mq-section-note">No separate subtitle files reported for this movie.</p>` : ''}
        ${extras.length ? html`<h3>Extras</h3><ul class="mq-companion-list">${extras}</ul>` : ''}
        ${retry ? html`<p class="mq-companion-retry">Couldn’t load companion files${failed.length ? ` (${failed.join(', ')})` : ''} <button type="button" data-retry-files>Retry</button></p>` : ''}`);
      section.removeAttribute('aria-busy');
      reading = false;
    }
    section.addEventListener('click', e => { if (e.target.closest('[data-retry-files]')) read(); });
    read();
  }

  function libraryDetails(lib) {
    return html`${MQ.kv([['Library', lib.library], ['Quality profile', lib.profile], ['Monitored', lib.monitored == null || monitors({ library: lib }) ? '' : lib.monitored ? 'Yes' : 'No'],
      ['Added', fmt.date(lib.added)], ['Plays', lib.plays ? fmt.num(lib.plays.count) : '']])}${folderLine(lib)}
      <div class="mq-row">${MQ.act('Add edition', { sm: true, icon: 'plus', needs: 'manager', kind })}${MQ.act('Import manually', { sm: true, icon: 'folder', ghost: true, needs: 'manager', kind })}</div>`;
  }

  const previewButton = hasFiles => MQ.live && hasFiles ? html`<button type="button" class="mq-btn mq-btn--sm" data-rename-preview>Preview names</button>` : '';
  /* Renamed or deleted from here in the libraries Singularr manages: a title they hold, or held. */
  const changesFiles = t => MQ.live && MQ.caller?.kind === 'owner' && monitors(t);
  const filesButton = t => (changesFiles(t)
    ? html`<button type="button" class="mq-btn mq-btn--sm" data-title-files>Rename, move or delete</button>` : '');

  /* The server checks neighbors across the title before we filter, so selecting
     a single file cannot hide a conflict. Keep one row per physical copy. */
  function previewNames(t) {
    const controller = new AbortController();
    const { el } = MQ.dialog({
      title: 'Preview file names', wide: true,
      body: html`<div class="mq-rename" data-rename></div>`,
      foot: html`<button type="button" class="mq-btn" data-close>Cancel</button>`,
      onClose: () => controller.abort(),
    });
    const host = $('[data-rename]', el);
    const fileKey = r => r.copyId == null ? `scan-${r.untrackedId}` : `file-${r.copyId}`;
    const label = r => [r.edition, r.season == null ? '' : `Season ${r.season} · ${r.episodes.length === 1 ? 'Episode' : 'Episodes'} ${r.episodes.join(', ')}`, r.owner === 'Native' ? 'Singularr' : r.owner].filter(Boolean).join(' · ');
    const row = r => html`<tr data-status="${r.status}">
      <td><span>${label(r)}</span>${r.current}</td>
      <td>${r.proposed || 'Unavailable'}</td>
      <td>${r.status === 'changed' ? html`<button type="button" class="mq-btn mq-btn--sm" data-copy-name="${r.copyId}" aria-label="Copy proposed name for ${r.current}">Copy name</button>`
        : html`${r.status === 'unchanged' ? '' : html`<strong>${r.status === 'conflict' ? 'Conflict' : 'Skipped'}</strong>`}${r.reason}`}</td>
    </tr>`;
    const load = async () => {
      host.innerHTML = '<p role="status">Checking file names...</p>';
      const key = t.library?.catalogId ? `title-${t.library.catalogId}` : id;
      const res = await MQ.send('GET', `/titles/${encodeURIComponent(key)}/rename-preview`, undefined, controller.signal);
      if (controller.signal.aborted) return;
      if (!res.ok || !Array.isArray(res.data?.items)) {
        host.innerHTML = String(html`<p role="alert">${res.status === 404 ? 'Title not found in the library.' : 'Could not check file names.'}</p>
          <button type="button" class="mq-btn" data-retry>Retry</button>`);
        $('[data-retry]', host).onclick = load;
        return;
      }
      const { items, checked, source, partial } = res.data;
      if (!items.length) {
        host.innerHTML = '<p role="status">No files recorded for this title.</p>';
        return;
      }
      const seasons = [...new Set(items.map(r => r.season).filter(n => n != null))].sort((a, b) => a - b);
      host.innerHTML = String(html`<p><b>${t.title}</b> · ${source === 'saved' ? 'Saved naming rule' : 'Detailed preset (no saved rule, manager settings excluded)'}</p>
        <p>Checks names in this title's catalog only. No files or settings change.</p>
        ${partial ? html`<p class="mq-rename-limit" role="alert">Only the first ${fmt.num(checked)} files were checked. Conflicts may be missing.</p>` : ''}
        <div class="mq-rename-bar"><label>Show <select class="mq-select" data-scope>
          <option value="all">All files (${fmt.num(checked)})</option>
          ${seasons.map(n => html`<option value="season-${n}">Season ${n}</option>`)}
          <optgroup label="Individual files">${items.map((r, i) => html`<option value="${fileKey(r)}">${i + 1}. ${r.current} (${label(r)})</option>`)}</optgroup>
        </select></label>
        <span data-range role="status"></span>
        <button type="button" class="mq-btn mq-btn--sm" data-prev>Previous</button>
        <button type="button" class="mq-btn mq-btn--sm" data-next>Next</button></div>
        <div class="mq-rename-list" tabindex="0" role="region" aria-label="File names"><table><thead><tr><th>Current name</th><th>Proposed name</th><th>Result</th></tr></thead><tbody></tbody></table></div>`);
      const select = $('[data-scope]', host);
      const prev = $('[data-prev]', host);
      const next = $('[data-next]', host);
      const size = 50;
      let start = 0;
      const draw = offset => {
        const scope = select.value;
        const rows = items.filter(r => scope === 'all' || scope === fileKey(r) || scope === `season-${r.season}`);
        start = offset;
        $('.mq-rename-list', host).scrollTop = 0;
        const page = rows.slice(start, start + size);
        $('tbody', host).innerHTML = String(html`${page.map(row)}`);
        $('[data-range]', host).textContent = `${fmt.num(start + 1)} to ${fmt.num(start + page.length)} of ${fmt.num(rows.length)} · ${fmt.num(checked)} checked`;
        prev.hidden = next.hidden = rows.length <= size;
        prev.disabled = !start;
        next.disabled = start + size >= rows.length;
      };
      select.onchange = () => draw(0);
      prev.onclick = () => draw(start - size);
      next.onclick = () => draw(start + size);
      $('tbody', host).onclick = e => {
        const button = e.target.closest('[data-copy-name]');
        if (!button) return;
        const file = items.find(r => String(r.copyId) === button.dataset.copyName);
        if (file?.status === 'changed') MQ.copy(file.proposed, 'File name');
      };
      draw(0);
    };
    load();
  }

  // A title can aggregate several libraries. Its first manager is never
  // enough to pick a write target, even for a movie with no files.
  function folderManager(t) {
    if (!MQ.live || !chosen || show || MQ.caller?.kind !== 'owner' || filesOf(t).length ||
        t.placedFiles?.length || !/^movie-[1-9][0-9]*$/.test(t.id) || t.id !== id ||
        !Number.isSafeInteger(Number(id.slice(6)))) return null;
    const matches = (MQ.workspace?.libraries || []).filter(l => l.kind === 'movie' && l.id === chosen);
    const lib = matches[0];
    // The workspace omits management for a discovered media server section.
    const discovered = lib?.plexKey && !lib.ownerDefined && (lib.management == null || lib.management === 'discovery');
    if (matches.length !== 1 || !(lib.management === 'connected' || discovered) ||
        !lib.manager || lib.manager !== t.library?.manager || Number.isSafeInteger(lib.nativeSearchRevision)) return null;
    const managers = (MQ.workspace?.integrations || []).filter(i=>i.id === lib.manager);
    return managers.length === 1 && managers[0].type === 'radarr' && managers[0].configured !== false ? managers[0] : null;
  }
  function filesBand(t) {
    const lib = t.library;
    const rows = fileRows(t);
    const radarr = folderManager(t);
    const monitoring = html`${radarr ? html`<div class="mf-title"><b>Managed by Radarr · ${radarr.name}</b>
      <button type="button" class="mq-btn mq-btn--sm" data-radarr-folder="${radarr.id}">Change movie folder</button></div>` : ''}${placedFiles(t)}${protectionLine(t)}${monitors(t) ? html`<div data-monitoring></div><div data-failed-releases></div>` : ''}`;
    if (t.placedFiles?.length && !rows.length && matchMedia('(min-width: 901px)').matches) return band('library', 'Files', monitoring, { tools: filesButton(t) });
    if (plexOnly(t) && !rows.some(r => !r.missing)) return band('library', 'Files', html`${monitoring}<p class="mq-file-summary">${plexLibraries(lib)} <span>File details unknown</span></p>`, { tools: filesButton(t) });
    if (!lib || !rows.length) return band('library', 'Files', html`${monitoring}<div class="mq-files-empty">${askBox(t)}</div>`, { tools: filesButton(t) });
    const real = rows.filter(r => !r.missing);
    const bytes = real.every(f => f.size > 0) ? real.reduce((n, f) => n + f.size, 0) : null;
    const missing = rows.filter(row => row.missing);
    return band('library', 'Files', html`${monitoring}<div id="files">
      ${real.length ? html`<div class="mq-copy-table" data-copies></div>` : ''}
      ${missing.map(f => html`<div class="mq-copy-missing">${MQ.stateDot('missing')}<b>${f.edition}</b></div>`)}
      ${otherRuns(t, real)}</div>
      ${MQ.live && lib.manager ? html`<div data-companions aria-live="polite"></div>` : ''}
      ${!real.length ? html`<button type="button" class="mq-file-details-btn" data-library-open>Library details</button>` : ''}`, {
        count: real.length, tools: html`${real.length > 1 && bytes ? html`<small class="mq-copy-total">${fileSize(bytes)} total</small>` : ''}${previewButton(real.length)}${filesButton(t)}`,
      });
  }
  function wireFiles(t, root) {
    const host = $('#files', root); if (!host) return;
    const rows = fileRows(t);
    const byId = id => rows.find(r => r.id === id);
    const runById = rid => (t.processing?.runs || []).find(r => r.id === rid);
    const openRun = (rid, el) => { const r = runById(rid); if (r) MQ.proc.drawer(r, { onClose: () => el?.removeAttribute('data-open') }); };
    $('[data-library-open]', root)?.addEventListener('click', () => MQ.drawer({ title: 'Library details', sub: t.title, body: libraryDetails(t.library) }));
    const details = el => {
      const f = byId(el.dataset.file); if (!f || f.missing) return;
      $$('[data-file][data-open]', host).forEach(x => x.removeAttribute('data-open'));
      el.dataset.open = '1';
      const mine = t.processing && MQ.proc ? runsOf(t, f) : [];
      const d = MQ.drawer({
        title: [f.edition, qualityName(f)].filter(Boolean).join(' · ') || 'File details', sub: t.title, wide: true, onClose: () => el.removeAttribute('data-open'),
        body: html`${fileDetails(f)}<h4>Library details</h4>${libraryDetails(t.library)}
            ${mine.length ? html`<h4>Processing</h4><div class="mq-list mq-list--framed">${mine.map(r => html`<button type="button" class="mq-list-row" data-run="${r.id}" style="grid-template-columns:minmax(0,1fr) auto"><div><b>${r.flowLabel || r.flow}</b><small>${MQ.join([fmt.datetime(r.at), r.trigger?.label, String(MQ.proc.change(r)).replace(/<[^>]+>/g, '')], ' · ')}</small></div><span>${MQ.proc.mark(r)}</span></button>`)}</div>` : ''}`,
        foot: html`${searchButtons('file', t, [fileScope(f)])}${t.processing && MQ.proc ? html`<button type="button" class="mq-btn" data-process="${f.id}">${icon('refresh', 'mq-icon--sm')}Send to processing</button>` : ''}`,
      });
      d.el.addEventListener('click', e => {
        const run = e.target.closest('[data-run]'); if (run) { openRun(run.dataset.run); return; }
        const search = e.target.closest('[data-title-search="file"]');
        if (search) { runSearch(search, t, [fileScope(f)]); return; }
        if (e.target.closest('[data-process]')) MQ.proc.send(t, f);
      });
    };
    const copies = rows.filter(row => !row.missing);
    const table = $('[data-copies]', host);
    if (table) {
      const many = copies.length > 3;
      const showProfile = (!t.library?.manager || own(t)) && matchMedia('(min-width: 901px)').matches;
      const desktop = matchMedia('(min-width: 901px)').matches;
      const severalEditions = new Set(copies.map(f => f.editionKey)).size > 1;
      const uniqueLibraries = new Set(copies.map(f => f.library)).size > 1;
      const column = (key, label, render, value, opts = {}) => ({
        key, label, value, sort: copies.length > 1, ...opts,
        render: f => html`${key !== 'filename' ? html`<span class="mq-mobile-label">${label}</span>` : ''}${render(f)}`,
      });
      const sortOptions = [['', 'Library order'], ['filename:asc', 'File name A to Z'], ['picture:desc', 'Highest resolution'], ['size:desc', 'Largest file'], ['target:desc', 'Highest score'], ['target:asc', 'Lowest score'], ['filename:desc', 'File name Z to A'], ['picture:asc', 'Lowest resolution'], ['size:asc', 'Smallest file'], ['audio:asc', 'Audio A to Z'], ['audio:desc', 'Audio Z to A'], ['formats:asc', showProfile ? 'Scoring profile A to Z' : 'Formats A to Z'], ['formats:desc', showProfile ? 'Scoring profile Z to A' : 'Formats Z to A']];
      if (copies.length > 1) {
        table.innerHTML = String(html`<label class="mq-copy-sort">Sort files <select>${sortOptions.map(([key, label]) => html`<option value="${key}">${label}</option>`)}</select></label>`);
        $('select', table).onchange = e => MQ.hash.set({ 'title-copies.sort': e.target.value || null });
      }
      MQ.table(table, {
        id: 'title-copies', noun: 'file', sticky: false, pageSize: 0, toolbar: many,
        onShow: () => {
          const picker = $('.mq-copy-sort select', table);
          if (!picker) return;
          const chosen = MQ.hash.get('title-copies.sort') || '';
          const extra = picker.querySelector('[data-desktop-sort]');
          extra?.remove();
          if (chosen && !sortOptions.some(([key]) => key === chosen)) {
            const header = $('th[aria-sort] button', table);
            if (header) {
              const option = new Option(`${header.textContent} · ${chosen.endsWith(':desc') ? 'descending' : 'ascending'}`, chosen);
              option.dataset.desktopSort = '';
              picker.add(option);
            }
          }
          picker.value = chosen;
        },
        rows: copies, rowAttrs: f => ` class="mq-file-row" data-file="${f.id}"`,
        search: f => [f.edition, f.library, qualityName(f), video(f), audio(f), f.group, soundLanguages(f), subtitles(f).main, subtitles(f).detail, f.fileName, f.scoringProfile, ...(f.formats || [])].filter(Boolean).join(' '),
        facets: MQ.media.facets(f => [mediaOf(f)]),
        onRow: (_file, tr) => {
          if (window.getSelection()?.type === 'Range') tr.removeAttribute('data-open');
          else details(tr);
        },
        columns: [
          column('filename', 'File name', f => html`<span class="mq-copy-name"><code class="mq-copy-filename" title="${f.fileName || ''}">${f.fileName ? filenameText(f.fileName) : 'Filename unavailable'}</code>${f.fileName ? copyBtn(f.fileName, 'File name', 'Copy file name') : ''}</span>
            ${desktop || copies.length > 1 || !f.fileName || (f.edition && f.editionKey !== 'theatrical') ? html`<small class="mq-copy-context">${[...new Set([f.edition, f.isDefault && severalEditions ? 'Default' : '', desktop || uniqueLibraries ? f.library : '', desktop ? sourceWord(t, f) : '', desktop && !showProfile ? f.scoringProfile || f.profile : '', f.group].filter(Boolean))].join(' · ')}</small>` : ''}`,
            f => f.fileName, { m: 'main', always: true }),
          column('picture', 'Video', f => twoLines(qualityName(f), video(f)), f => f.resolution || 0, { cls: 'mq-copy-video' }),
          column('audio', 'Audio', f => twoLines(audio(f), soundLanguages(f)), f => audio(f), { cls: 'mq-copy-audio' }),
          column('subtitles', 'Subtitles', f => {
            const s = subtitles(f);
            return twoLines(s.main, s.detail);
          }, f => subtitles(f).main, { cls: 'mq-copy-subs', sort: false, always: true }),
          column('size', 'Size', f => fileSize(f.size) || '—', f => f.size, { type: 'size', cls: 'mq-copy-size' }),
          showProfile ? column('formats', 'Scoring profile', f => f.scoringProfile || 'Not reported', f => f.scoringProfile || '', { cls: 'mq-formats-col' })
            : column('formats', 'Manager formats', f => f.formats?.length ? html`<span class="mq-copy-formats">${f.formats.map(name => html`<span>${name}</span>`)}</span>` : 'None',
              f => f.formats?.join(', ') || '', { cls: 'mq-formats-col' }),
          column('target', 'File score', f => html`<span class="mq-copy-value">${f.scorePending ? 'Score pending' : f.score == null ? 'Unscored' : html`<b class="mq-file-score">${signed(f.score)}</b><small>${scoreStatus(f)}</small>`}</span>`, f => f.score, { cls: 'mq-target-col' }),
          { key: 'actions', label: '', sort: false, always: true, cls: 'mq-detail-col', render: f => html`<button type="button" class="mq-file-details-btn" data-file-open aria-label="File details for ${f.fileName || f.edition}">Details${icon('right')}</button>` },
        ],
      });
      $('table', table).setAttribute('aria-label', 'Movie files');
    }
    wireCompanions(t, root);
    const requestedCopy = subtitleFile?.copy;
    if (requestedCopy && matchMedia('(min-width: 901px)').matches) {
      const row = $$('[data-file]',host).find(el=>String(byId(el.dataset.file)?.copyId)===requestedCopy);
      if (row && /^[1-9][0-9]*$/.test(requestedCopy)) details(row);
    }
    /* The details button stays bound to its copy when the table is sorted. */
    host.addEventListener('click', e => {
      const el = e.target.closest('[data-file], .mq-file--run'); if (!el) return;
      if (e.target.closest('[data-file-open]')) { details(el); return; }
      const run = e.target.closest('[data-run]'); if (run) { el.dataset.open = '1'; openRun(run.dataset.run, el); }
    });
  }

  /* -------------------------------------------- what the library has: a show */
  /* How many episodes the library has of how many, from the seasons (specials aside) when the record lists them. */
  function episodeCounts(t) {
    const seasons = (t.seasons || []).filter(s => s.number > 0);
    if (!seasons.length) return { have: t.library?.have || 0, total: t.library?.total || 0 };
    return {
      have: seasons.reduce((n, s) => n + (s.have ?? (s.inLibrary || []).length), 0),
      total: seasons.reduce((n, s) => n + (s.total ?? s.episodes?.length ?? 0), 0),
    };
  }
  function seasonsBand(t) {
    const lib = t.library;
    const seasons = (t.seasons || []).length;
    const counts = episodeCounts(t);
    const tracked = lib && !plexOnly(t);
    /* A show Plex holds reads as unverified until a pass has read the files of its episodes. */
    const read = plexOnly(t) && counts.have > 0;
    const summary = plexOnly(t) && !read ? [plexLibraries(lib), 'Episode availability unverified']
      : [read ? plexLibraries(lib) : lib?.library, (tracked || read) && counts.total > 0 ? `${fmt.num(counts.have)} of ${fmt.num(counts.total)} episodes available` : '', lib?.size ? fileSize(lib.size) : ''];
    const opened = (tracked && counts.have > 0) || MQ.hash.get('season') != null || ['episodes', 'files'].includes(MQ.hash.get('tab')) || MQ.hash.get('at') === 'library' || location.hash.includes('ep.f.');
    return band('library', 'Files', html`${lib ? html`<p class="mq-file-summary">${MQ.join(summary.filter(Boolean), ' · ')}</p>` : t.placedFiles?.length && matchMedia('(min-width: 901px)').matches ? '' : html`<div class="mq-files-empty">${askBox(t)}</div>`}
      ${placedFiles(t)}${protectionLine(t)}${monitors(t) ? html`<div data-monitoring></div><div data-failed-releases></div>` : ''}
      <details class="mq-episode-inventory"${raw(opened ? ' open' : '')}><summary>Browse seasons and episodes${seasons ? html`<span>${MQ.plural(seasons, 'season')}</span>` : ''}</summary>
        <div id="seasons"></div>${folderLine(lib, true)}
        ${tracked ? MQ.kv([['Quality profile', lib.profile], ['Monitored', lib.monitored == null || monitors(t) ? '' : lib.monitored ? 'Yes' : 'No'],
          ['Added', fmt.date(lib.added)], ['Plays', lib.plays ? fmt.num(lib.plays.count) : '']]) : ''}</details>`, { tools: html`${previewButton(lib && (counts.have || lib.have || t.seasons?.some(s => s.have || s.inLibrary?.length)))}${filesButton(t)}` });
  }
  function wireSeasons(t, root) {
    const host = $('#seasons', root); if (!host) return;
    /* A season comes with its episodes, with the numbers of the episodes the library has, or with counts alone.
       With counts alone its rows are placeholders until the season is opened and the server lists them. Whether an
       episode has aired is the server's to say: a listed episode carries its state, and past the season's aired count
       an episode the library lacks is not aired, so it is searched exactly when a search would take it. */
    const tracksEpisodes = !!t.library && !plexOnly(t);
    const seasons = (t.seasons || []).map(s => {
      const have = new Set(s.inLibrary || []);
      const listed = !!(s.episodes?.length || s.inLibrary);
      const unaired = n => s.aired != null && n > s.aired;
      const eps = s.episodes?.length ? s.episodes : Array.from({ length: s.total || 0 }, (_, i) => (
        s.inLibrary ? { number: i + 1, waiting: MQ.live ? 'Waiting for episode details' : '', state: have.has(i + 1) ? 'available' : unaired(i + 1) ? 'unaired' : tracksEpisodes ? 'missing' : null } : { number: i + 1, placeholder: true }));
      return { ...s, eps, listed, name: s.name || (s.number === 0 ? 'Specials' : `Season ${s.number}`) };
    }).sort((a, b) => (a.number || 99) - (b.number || 99));
    if (!seasons.length) { host.innerHTML = String(MQ.empty('No seasons', '', 'show')); return; }
    const picked = new Map();
    const wholeSeasons = new Set();
    /* The Filter of the episodes: what their files are, as on the library tables. The chosen values live in the
       address (ep.f.<facet>); while any is chosen every season is listed and shows only the episodes whose file
       matches, and a season with none is left out. */
    const F = MQ.table.filters;
    const efacets = MQ.media.facets(e => (e.file ? [mediaOf(e.file)] : []));
    const chosen = () => Object.fromEntries(efacets.map(fc => [fc.key, MQ.hash.get('ep.f.' + fc.key)]).filter(([, v]) => v).map(([k, v]) => [k, F.unpack(v)]));
    const fmore = new Set();
    let fopen = false;
    const choose = patch => MQ.hash.set(Object.fromEntries(Object.entries(patch).map(([k, v]) => ['ep.f.' + k, v])));
    const wanted = MQ.hash.get('season');
    const latest = [...seasons].reverse().find(s => s.number > 0 && s.eps.some(e => e.state === 'available')) || seasons.filter(s => s.number > 0).slice(-1)[0] || seasons[0];
    const initial = seasons.find(s => String(s.number) === wanted) || latest;
    const open = new Set([initial.number]);
    const keyOf = (s, e) => `${s}:${e}`;
    const stateOfEp = e => e.file ? 'available' : e.state || (e.placeholder ? '' : tracksEpisodes ? 'missing' : '');
    const askable = e => !['available', 'requested', 'approved', 'searching', 'downloading', 'importing', 'processing'].includes(stateOfEp(e));
    const haveOf = s => (s.listed || s.have == null ? s.eps.filter(e => stateOfEp(e) === 'available').length : s.have);
    const totalOf = s => (s.listed || s.total == null ? s.eps.length : s.total);
    const seasonState = s => {
      const have = haveOf(s);
      if (!s.listed) return have >= totalOf(s) && have ? 'available' : have ? 'partial' : tracksEpisodes ? 'missing' : '';
      const aired = s.eps.filter(e => stateOfEp(e) !== 'unaired').length;
      if (!tracksEpisodes && !have) return s.eps.some(e => ['requested', 'approved', 'searching', 'downloading'].includes(stateOfEp(e))) ? 'requested' : '';
      return have && have >= aired ? 'available' : have ? 'partial' : aired ? 'missing' : 'unaired';
    };
    const canAsk = s => (s.listed ? s.eps.some(askable) : haveOf(s) < totalOf(s));
    const asWhat = () => {
      const by = new Map();
      for (const k of picked.keys()) { const [s, e] = k.split(':').map(Number); if (!by.has(s)) by.set(s, []); by.get(s).push(e); }
      return { type: 'episodes', items: [...by.entries()].sort((a, b) => a[0] - b[0]).map(([season, eps]) => ({ season, episodes: wholeSeasons.has(season) ? [] : eps.sort((a, b) => a - b) })) };
    };
    /* The mark of an episode that a flow ran on, or is running on: the tip says what it did. */
    const procMark = (tt, season, number) => {
      if (!tt.processing || !MQ.proc) return '';
      const r = episodeRuns(tt, season, number).find(x => MQ.proc.isOpen(x) || MQ.proc.isDone(x) || ['failed', 'refused'].includes(x.state));
      if (!r) return '';
      const tip = String(MQ.proc.sentence(r)).replace(/<[^>]+>/g, '');
      return html` <span class="mq-ep-proc" data-tone="${r.stuck ? 'warn' : (MQ.proc.STATES[r.state] || ['', 'mute'])[1]}" data-tip="${MQ.esc(tip)}">${icon('refresh', 'mq-icon--sm')}</span>`;
    };
    /* A season's or an episode's Monitored switch in the chosen Native library, with the state it reads there. */
    const monCell = (s, x, scope, label) => html`<span class="mq-mon-cell">${monitorSwitch(monLibrary().id, scope, x.monitored, label)}${monitorState(x, true)}</span>`;
    /* A file that runs as long as several episodes, under the first of them, with the way to say so. */
    const holdsLine = (s, e) => {
      const l = e.file?.likely;
      if (!l || l.first !== e.number) return '';
      return html`<small class="mq-ep-holds">Runs as long as ${MQ.episodeSpan(s.number, l)}${changesFiles(t) ? html` <button type="button" class="mq-link" data-holds="${s.number}:${l.first}:${l.last}">Set episodes</button>` : ''}</small>`;
    };
    const episodeRow = (s, e) => {
      const st = stateOfEp(e); const on = picked.has(keyOf(s.number, e.number));
      const me = e.placeholder ? null : monEpisode(s.number, e.number);
      return html`<tr data-row="1" data-e="${e.number}"${raw(on ? ' aria-selected="true"' : '')}>
        <td class="c-check"><input type="checkbox" class="mq-check" data-ep aria-label="Select episode ${e.number}"${raw(on ? ' checked' : '')}></td>
        <td class="m-main"><span class="mq-ep"><span><b><button type="button" data-episode-open><span class="mq-episode-number">${fmt.ep(s.number, e.number)}</span> ${e.title || `Episode ${e.number}`}</button></b>
          <small>${[fmt.date(e.airDate, true), e.runtime ? `${e.runtime} min` : ''].filter(Boolean).join(' · ')}</small>
          ${e.file?.fileName ? copyableName(e.file.fileName, html`<small class="mono mq-ep-file" title="${e.file.fileName}">${filenameText(e.file.fileName)}</small>`) : ''}${e.file && matchMedia('(min-width: 901px)').matches ? html`<small class="mq-copy-context">${[...new Set([e.file.library, sourceWord(t, e.file), e.file.scoringProfile || e.file.profile].filter(Boolean))].join(' · ')}</small>` : ''}${e.file ? subtitleLine(e.file) : ''}${holdsLine(s, e)}</span></span></td>
        <td class="m-side">${me ? monCell(s, me, { season: s.number, episode: e.number }, `${fmt.ep(s.number, e.number)} monitored`) : st ? MQ.stateDot(st) : ''}${procMark(t, s.number, e.number)}</td>
        <td class="mq-episode-video">${e.file ? twoLines(qualityName(e.file), video(e.file)) : ''}</td>
        <td class="hide-lg">${e.file ? twoLines(audio(e.file), soundLanguages(e.file)) : ''}</td>
        <td class="c-num hide-md">${e.file ? fileSize(e.file.size) : ''}</td>
        <td class="c-actions m-sub">${managerControls(t) && !e.placeholder ? searchButtons('episode', t, [episodeScope(s, e)], true) : ''}${e.placeholder ? '' : nativeAutoButton(t, { season: s.number, episode: e.number, label: fmt.ep(s.number, e.number), unaired: e.state === 'unaired', waiting: e.waiting }, true)}${!e.placeholder && MQ.releases.nativeLibraries(t).length ? html`<button type="button" class="mq-btn mq-btn--sm mq-btn--icon" data-native-search data-season="${s.number}" data-episode="${e.number}" aria-label="${own(t) ? 'Interactive search' : 'Search with Singularr'} for ${fmt.ep(s.number,e.number)}" data-tip="${own(t) ? 'Interactive search' : 'Search with Singularr'}">${icon('table','mq-icon--sm')}</button>` : ''}</td></tr>`;
    };
    const pickedScopes = () => seasons.flatMap(s => s.eps.filter(ep => picked.has(keyOf(s.number, ep.number))).map(ep => episodeScope(s, ep)));
    const seasonBlock = (s, only) => {
      const have = haveOf(s); const total = totalOf(s);
      const isOpen = only ? true : open.has(s.number);
      const sel = s.eps.filter(e => picked.has(keyOf(s.number, e.number))).length;
      const size = s.eps.reduce((n, e) => n + (e.file?.size || 0), 0);
      const st = seasonState(s);
      const ms = monSeason(s.number);
      return html`<div class="mq-season" data-s="${s.number}"${raw(isOpen ? ' data-open="1"' : '')}>
        <div class="mq-season-head" data-toggle>
          <input type="checkbox" class="mq-check" data-season aria-label="Select ${s.name}"${raw(sel && sel === s.eps.length ? ' checked' : '')}${raw(sel && sel < s.eps.length ? ' data-some="1"' : '')}>
          ${icon('right', 'mq-icon--sm mq-chev')}
          <span class="mq-season-thumb hide-md">${MQ.art(s.poster || t.poster, 'w92', '')}</span>
          <h3><button type="button" data-season-open aria-expanded="${String(isOpen)}">${s.name}</button> <span class="muted" style="font-weight:400">${fmt.year(s.airDate)}</span></h3>
          <span class="hide-md" style="inline-size:190px">${tracksEpisodes ? MQ.progress(total ? (100 * have) / total : 0, have >= total ? 'ok' : 'info', `${have} of ${total}`) : ''}</span>
          <span class="num muted hide-md" style="inline-size:72px;text-align:end">${size ? fileSize(size) : ''}</span>
          <span class="mq-season-state">${ms ? monCell(s, ms.state ? ms : { ...ms, state: st }, { season: s.number }, `${s.name} monitored`) : st ? MQ.stateDot(st) : html`<span class="faint">${MQ.plural(total, 'episode')}</span>`}</span>
          <span class="mq-season-actions">${managerControls(t) ? searchButtons('season', t, [seasonScope(s)], true) : ''}${nativeAutoButton(t, { season: s.number, label: s.name }, true)}${MQ.releases.nativeLibraries(t).length ? html`<button type="button" class="mq-btn mq-btn--sm mq-btn--icon" data-native-search data-season="${s.number}" data-episode="season" aria-label="Choose a release for ${s.name}" data-tip="Choose a release">${icon('table', 'mq-icon--sm')}</button>` : ''}${s.number > 0 && canAsk(s) ? html`<button class="mq-btn mq-btn--sm hide-md" data-reqseason>${icon('plus', 'mq-icon--sm')}Request</button>` : ''}</span>
        </div>
        ${isOpen ? html`<table class="mq-table"><thead><tr><th class="c-check"><span class="sr">Select</span></th><th>Episode</th><th>Status</th><th>Video</th><th class="hide-lg">Audio</th><th class="c-num hide-md">Size</th><th><span class="sr">Actions</span></th></tr></thead>
          <tbody>${(only || s.eps).map(e => episodeRow(s, e))}</tbody></table>` : ''}</div>`;
    };
    function paint() {
      const total = seasons.reduce((n, s) => n + totalOf(s), 0);
      const have = seasons.reduce((n, s) => n + haveOf(s), 0);
      const short = tracksEpisodes ? Math.max(0, total - have) : 0;
      const ch = chosen();
      const filtering = Object.keys(ch).length > 0;
      const count = Object.values(ch).reduce((n, l) => n + l.length, 0);
      const all = seasons.flatMap(s => s.eps);
      const hits = filtering ? seasons.map(s => [s, s.eps.filter(e => F.passes(efacets, ch, e))]).filter(([, eps]) => eps.length) : null;
      const matched = hits ? hits.reduce((n, [, eps]) => n + eps.length, 0) : 0;
      /* The Filter is there when the library has files of the show to say what they are. */
      const canFilter = tracksEpisodes && ((t.library.have || 0) > 0 || all.some(e => e.file));
      host.innerHTML = String(html`<div class="mq-toolbar">
        ${canFilter ? html`<span class="mq-row" style="gap:6px">${F.button(count, fopen, true)}${filtering ? html`<button class="mq-btn mq-btn--ghost mq-btn--sm" data-fclear>${icon('x', 'mq-icon--sm')}Clear filters</button>` : ''}</span>` : ''}
        <span class="mq-toolbar-count">${filtering ? `${fmt.num(matched)} of ${MQ.plural(total, 'episode')}` : tracksEpisodes ? `${fmt.num(have)} of ${fmt.num(total)} episodes in the library${short ? `, ${fmt.num(short)} not in the library` : ''}` : `${fmt.num(total)} episodes in ${MQ.plural(seasons.length, 'season')}`}</span>
        <div class="mq-toolbar-end">${(mon.view?.titleId != null && mon.view.libraries.length > 1) ? html`<select class="mq-select" data-mon-library aria-label="Library" data-tip="Library">${mon.view.libraries.map(l => html`<option value="${l.id}"${raw(l.id === monLibrary()?.id ? ' selected' : '')}>${MQ.choiceName(l, mon.view.libraries)}</option>`)}</select>` : ''}${short && !filtering ? html`<button class="mq-btn mq-btn--sm" data-pickall>Select missing</button>` : ''}${filtering ? '' : html`<button class="mq-btn mq-btn--sm mq-btn--ghost" data-expand>${open.size === seasons.length ? 'Collapse all' : 'Expand all'}</button>`}</div></div>
        <div class="mq-filterpanel" data-panel role="group" aria-label="Filters"${raw(fopen && canFilter ? '' : ' hidden')}></div>
        ${filtering ? html`<div class="mq-active-filters">${F.chips(efacets, ch)}</div>` : ''}
        ${hits ? (hits.length ? hits.map(([s, eps]) => seasonBlock(s, eps)) : html`<div class="mq-season">${MQ.empty('No results', '', 'filter', html`<button type="button" class="mq-btn mq-btn--sm" data-fclear>${icon('x', 'mq-icon--sm')}Clear filters</button>`)}</div>`) : seasons.map(s => seasonBlock(s))}
        <div class="mq-bulk"${raw(picked.size ? '' : ' hidden')}><span><b>${picked.size}</b> selected</span><span class="muted">${picked.size ? MQ.what(asWhat()) : ''}</span>
          <button class="mq-btn mq-btn--sm mq-btn--primary" data-reqsel>${icon('plus', 'mq-icon--sm')}Request</button>${managerControls(t) ? searchButtons('picked', t, pickedScopes()) : ''}${monitors(t) ? '' : MQ.act('Unmonitor', { sm: true, icon: 'eyeoff', needs: 'manager', kind })}
          <button class="mq-btn mq-btn--ghost mq-btn--sm" data-clear>Clear</button></div>`);
      $$('[data-some]', host).forEach(c => (c.indeterminate = true));
      const box = $('[data-panel]', host);
      if (box && !box.hidden) F.keepFocus(box, () => { box.innerHTML = String(F.panel(efacets, all, ch, fmore)); });
    }
    /* A season the record lists only by count gets its episodes from the server when it is opened. */
    let reveal = subtitleFile?.copy;
    const openSelection = s => {
      if (!reveal || !host.isConnected || !matchMedia('(min-width: 901px)').matches ||
          String(s?.number)!==wanted || !/^[1-9][0-9]*$/.test(reveal)) return;
      const ep=s.eps.find(e=>String(e.file?.copyId)===reveal && String(e.number)===MQ.hash.get('episode'));
      if (ep) {reveal=null;episodeDrawer(t,s,ep,stateOfEp);}
    };
    const fill = async s => {
      if (!s || s.asked || s.episodes?.length) { if (s) openSelection(s); return; }
      s.asked = true;
      const r = await MQ.season(id, s.number);
      const eps = r?.episodes || (Array.isArray(r) ? r : null);
      if (eps?.length) { s.eps = eps; s.episodes = eps; s.listed = true; paint(); openSelection(s); }
      else if (MQ.live) {
        s.asked = false;
        s.eps.forEach(e => { e.waiting = 'Episode details unavailable. Reopen the season to retry.'; });
        paint();
      }
    };
    /* The chosen Native library's choice and state of each episode of an open season, read once it is opened. An
       answer a change has overtaken is dropped. */
    const monAsked = new Set();
    const monFill = async s => {
      const lib = monLibrary();
      if (!s || !lib || !MQ.live || mon.episodes.get(lib.id)?.has(s.number) || monAsked.has(`${lib.id}:${s.number}`)) return;
      const key = `${lib.id}:${s.number}`; const stamp = mon.stamp;
      monAsked.add(key);
      const r = await MQ.api(`/titles/${encodeURIComponent(id)}/monitoring?${new URLSearchParams({ library: lib.id, season: s.number })}`);
      monAsked.delete(key);
      const eps = r?.libraries?.[0]?.seasons?.find(x => x.season === s.number)?.episodes;
      if (!eps || stamp !== mon.stamp) return;
      if (!mon.episodes.has(lib.id)) mon.episodes.set(lib.id, new Map());
      mon.episodes.get(lib.id).set(s.number, eps);
      if (host.isConnected) paint();
    };
    const monOpen = () => seasons.filter(s => open.has(s.number)).forEach(monFill);
    mon.repaint = () => { if (!host.isConnected) return; paint(); monOpen(); };
    const presetOf = keys => { const preset = {}; for (const k of keys) { const [s, n] = k.split(':').map(Number); (preset[s] ||= []).push(n); } return preset; };
    /* The Filter lists every episode: each season the record gives by counts alone is asked for first. */
    const fillAll = () => Promise.all(seasons.map(fill));
    host.onchange = e => {
      /* A switch is sent by the page's own listener. */
      if (e.target.closest('[data-mon]')) return;
      const pick = e.target.closest('[data-mon-library]');
      if (pick) { mon.library = pick.value; paint(); monOpen(); $('[data-mon-library]', host)?.focus(); return; }
      const opt = e.target.closest('[data-opt]'); if (!opt) return;
      const cur = new Set(chosen()[opt.dataset.opt] || []);
      opt.checked ? cur.add(opt.dataset.v) : cur.delete(opt.dataset.v);
      choose({ [opt.dataset.opt]: F.pack([...cur]) || null });
      paint();
    };
    host.onkeydown = e => { if (e.key === 'Escape' && fopen && e.target.closest('[data-panel]')) { e.stopPropagation(); fopen = false; paint(); $('[data-filters]', host)?.focus(); } };
    host.onclick = async e => {
      const el = e.target;
      /* A Monitored switch or the library it changes in: neither opens a season nor an episode. */
      if (el.closest('[data-mon], .mq-mon-held, [data-mon-library]')) return;
      if (el.closest('[data-filters]')) { fopen = !fopen; if (fopen) await fillAll(); paint(); if (fopen) $('[data-panel] [data-opt]', host)?.focus(); return; }
      const mo = el.closest('[data-more]'); if (mo) { fmore.has(mo.dataset.more) ? fmore.delete(mo.dataset.more) : fmore.add(mo.dataset.more); paint(); return; }
      if (el.closest('[data-panel]')) return;
      const drop = el.closest('[data-drop]');
      if (drop) { choose({ [drop.dataset.drop]: F.pack((chosen()[drop.dataset.drop] || []).filter(v => v !== drop.dataset.v)) || null }); paint(); return; }
      if (el.closest('[data-fclear]')) { choose(Object.fromEntries(efacets.map(fc => [fc.key, null]))); paint(); return; }
      if (el.closest('[data-expand]')) { open.size === seasons.length ? open.clear() : seasons.forEach(s => open.add(s.number)); paint(); seasons.forEach(fill); monOpen(); return; }
      if (el.closest('[data-pickall]')) {
        await Promise.all(seasons.map(fill));
        picked.clear(); wholeSeasons.clear();
        seasons.forEach(s => s.eps.forEach(x => stateOfEp(x) === 'missing' && picked.set(keyOf(s.number, x.number), 1)));
        seasons.forEach(s => s.eps.some(x => stateOfEp(x) === 'missing') && open.add(s.number));
        paint(); return;
      }
      if (el.closest('[data-clear]')) { picked.clear(); wholeSeasons.clear(); paint(); return; }
      if (el.closest('[data-reqsel]')) {
        const preset = presetOf(picked.keys());
        // The table selects held rows too. Match the season Request button
        // without changing an individual episode selection.
        for (const s of seasons) {
          if (wholeSeasons.has(s.number)) preset[s.number] = s.eps.filter(askable).map(x => x.number);
        }
        MQ.request.open(t, { wholeSeasons: [...wholeSeasons], preset });
        return;
      }
      /* Automatic search with Singularr of an episode, or of a season's wanted episodes: aired, no file in the library. */
      const auto = el.closest('[data-native-auto]');
      if (auto) {
        e.stopPropagation();
        const s = seasons.find(x => x.number === Number(auto.dataset.season));
        if (!s) return;
        if (auto.dataset.episode != null) {
          const n = Number(auto.dataset.episode);
          nativeAuto(auto, t, { season: s.number, episode: n, label: fmt.ep(s.number, n) }); return;
        }
        nativeAuto(auto, t, { season: s.number, label: s.name }); return;
      }
      const search = el.closest('[data-title-search]');
      if (search?.dataset.titleSearch === 'picked') {
        const scopes = pickedScopes();
        runSearch(search, t, scopes); return;
      }
      const box = el.closest('.mq-season'); if (!box) return;
      const s = seasons.find(x => x.number === Number(box.dataset.s));
      if (search) {
        const row = search.closest('tr[data-e]');
        const scope = row ? episodeScope(s, s.eps.find(ep => ep.number === Number(row.dataset.e))) : seasonScope(s);
        runSearch(search, t, [scope]); return;
      }
      if (el.closest('[data-reqseason]')) { await fill(s); MQ.request.open(t, { wholeSeasons: [s.number], preset: { [s.number]: s.eps.filter(askable).map(x => x.number) } }); return; }
      if (el.matches('[data-season]')) {
        await fill(s);
        const all = s.eps.every(x => picked.has(keyOf(s.number, x.number)));
        if (all) wholeSeasons.delete(s.number); else wholeSeasons.add(s.number);
        s.eps.forEach(x => (all ? picked.delete(keyOf(s.number, x.number)) : picked.set(keyOf(s.number, x.number), 1)));
        paint(); return;
      }
      if (el.matches('[data-ep]')) { wholeSeasons.delete(s.number); const n = Number(el.closest('tr').dataset.e); el.checked ? picked.set(keyOf(s.number, n), 1) : picked.delete(keyOf(s.number, n)); paint(); return; }
      if (el.closest('[data-toggle]')) {
        open.has(s.number) ? open.delete(s.number) : open.add(s.number);
        paint(); if (el.closest('[data-season-open]')) host.querySelector(`[data-s="${s.number}"] [data-season-open]`)?.focus({ preventScroll: true });
        if (open.has(s.number)) { fill(s); monFill(s); } return;
      }
      const tr = el.closest('tr[data-e]'); if (!tr || (el.closest('button, a, input') && !el.closest('[data-episode-open]'))) return;
      episodeDrawer(t, s, s.eps.find(x => x.number === Number(tr.dataset.e)), stateOfEp);
    };
    paint();
    seasons.filter(s => open.has(s.number)).forEach(fill);
    monOpen();
    /* A filter in the address (a link, Back) lists every season. */
    let was = JSON.stringify(chosen());
    if (was !== '{}') fillAll();
    addEventListener('mq:hash', () => { const now = JSON.stringify(chosen()); if (now !== was && host.isConnected) { was = now; fillAll(); paint(); } });
  }
  function episodeDrawer(t, s, ep, stateOfEp) {
    const f = ep.file; const st = stateOfEp(ep);
    /* In a Native library: the episode's state there and its Monitored switch. */
    const me = () => monEpisode(s.number, ep.number);
    const wanted = x => html`${MQ.badge(x.state)}${x.stateReason ? html`<small class="mq-monitor-why">${x.stateReason}</small>` : ''}`;
    const d = MQ.drawer({
      title: ep.title || `Episode ${ep.number}`, sub: `${t.title} · ${fmt.ep(s.number, ep.number)}${ep.airDate ? ' · ' + fmt.date(ep.airDate) : ''}`, wide: true,
      head: me() ? html`<div class="mq-row mq-monitor" style="margin-top:6px"><span class="mq-monitor-state" data-mon-state>${wanted(me())}</span>
          <label class="mq-monitor-switch">${monitorSwitch(monLibrary().id, { season: s.number, episode: ep.number }, me().monitored, `${fmt.ep(s.number, ep.number)} monitored`)}<span>Monitored</span></label></div>`
        : st ? html`<div class="mq-row" style="margin-top:6px">${MQ.badge(st)}</div>` : '',
      body: html`
        ${f ? html`${fileDetails(f)}
            ${t.processing && MQ.proc && episodeRuns(t, s.number, ep.number).length ? html`<h4>Processing</h4><div class="mq-list mq-list--framed">${episodeRuns(t, s.number, ep.number).map(r => html`<button type="button" class="mq-list-row" data-run="${r.id}" style="grid-template-columns:minmax(0,1fr) auto"><div><b>${r.flowLabel || r.flow}</b><small>${MQ.join([fmt.datetime(r.at), r.trigger?.label, String(MQ.proc.change(r)).replace(/<[^>]+>/g, '')], ' · ')}</small></div><span>${MQ.proc.mark(r)}</span></button>`)}</div>` : ''}`
          : html`<div class="mt-5">${MQ.callout(st === 'unaired' ? 'Not aired' : plexOnly(t) ? 'Episode availability is unverified' : 'Not in the library', '', st === 'unaired' ? 'info' : 'warn')}</div>`}
        ${ep.overview ? html`<h4>Episode overview</h4><p>${ep.overview}</p>` : ''}
        ${ep.still ? html`<img class="mq-episode-image" src="${MQ.img(ep.still, 'w780')}" alt="">` : ''}`,
      foot: f
        ? html`${managerControls(t) ? searchButtons('episode', t, [episodeScope(s, ep)]) : ''}${nativeAutoButton(t, { ...episodeScope(s, ep), unaired: ep.state === 'unaired', waiting: ep.waiting })}${t.processing && MQ.proc ? html`<button type="button" class="mq-btn" data-process>${icon('refresh', 'mq-icon--sm')}Send to processing</button>` : ''}`
        : html`<button class="mq-btn mq-btn--primary" data-close data-one>${icon('plus')}Request episode</button>${managerControls(t) ? searchButtons('episode', t, [episodeScope(s, ep)]) : ''}${nativeAutoButton(t, { ...episodeScope(s, ep), unaired: ep.state === 'unaired', waiting: ep.waiting })}`,
    });
    d.el.querySelector('[data-one]')?.addEventListener('click', () => MQ.request.open(t, { preset: { [s.number]: [ep.number] } }));
    d.el.addEventListener('change', async e => {
      const input = e.target.closest('[data-mon]'); if (!input) return;
      await monitorFlip(input);
      const slot = $('[data-mon-state]', d.el);
      if (slot && me()) slot.innerHTML = String(wanted(me()));
    });
    d.el.addEventListener('click', e => {
      const auto = e.target.closest('[data-native-auto]');
      if (auto) { nativeAuto(auto, t, episodeScope(s, ep)); return; }
      const run = e.target.closest('[data-run]');
      if (run) { const r = (t.processing?.runs || []).find(x => x.id === run.dataset.run); if (r) MQ.proc.drawer(r); return; }
      const search = e.target.closest('[data-title-search="episode"]');
      if (search) { runSearch(search, t, [episodeScope(s, ep)]); return; }
      if (e.target.closest('[data-process]')) MQ.proc.send(t, f);
    });
  }

  /* ------------------------------------------------------------ cast and crew */
  function castBand(t) {
    const cast = t.cast || []; if (!cast.length) return '';
    const total = t.castTotal || cast.length;
    return band('cast', 'Cast', html`<div class="mq-people" id="castgrid" data-short="1">${cast.map(p => MQ.personCard(p, p.role ? (p.episodes ? html`${p.role}<br>${MQ.plural(p.episodes, 'episode')}` : p.role) : '', personCredit(p, 'cast')))}</div>
      <div class="mq-row mt-5" hidden><button class="mq-btn" data-castall>Show all ${fmt.num(cast.length)}</button></div>`,
      { count: total, tools: html`<button class="mq-link" data-credits>Full cast and crew</button>` });
  }
  /* The cast shows two full rows until "Show all"; how many portraits that is follows the width. */
  function fitCast(root) {
    const grid = $('#castgrid', root); if (!grid) return;
    const more = $('[data-castall]', root)?.closest('.mq-row');
    const fit = () => {
      if (grid.dataset.short !== '1') return;
      const rows = 2 * getComputedStyle(grid).gridTemplateColumns.split(' ').length;
      [...grid.children].forEach((el, i) => { el.hidden = i >= rows; });
      if (more) more.hidden = grid.children.length <= rows;
    };
    fit();
    new ResizeObserver(fit).observe(grid);
  }
  function crewBand(t) {
    const crew = t.crew || []; if (!crew.length) return '';
    const groups = new Map();
    for (const p of crew) { const d = departmentOf(p); if (!groups.has(d)) groups.set(d, []); groups.get(d).push(p); }
    const order = d => { const n = DEPARTMENTS.indexOf(d); return n < 0 ? DEPARTMENTS.length : n; };
    const sorted = [...groups.entries()].sort((a, b) => order(a[0]) - order(b[0]));
    /* A title with one or two departments lists its people across the page; more departments flow in columns.
       A department shows its first people; past that it says how many more, and Full cast and crew lists everyone. */
    const SHOWN = 8;
    const more = n => (n > 0 ? html`<li class="mq-crew-more"><button type="button" class="mq-link" data-credits>${fmt.num(n)} more</button><span></span></li>` : '');
    return band('crew', 'Crew', html`<div class="mq-crew${sorted.length < 3 ? ' mq-crew--flat' : ''}">${sorted.map(([name, list]) => html`<div><h3>${name}</h3><ul>${list.slice(0, SHOWN).map(p => html`<li><a href="${personCredit(p, 'crew', p.job)}">${p.name}</a><span>${p.job || ''}</span></li>`)}${more(list.length - SHOWN)}</ul></div>`)}</div>`,
      { count: t.crewTotal || crew.length, tools: html`<button class="mq-link" data-credits>Full cast and crew</button>` });
  }
  async function fullCredits(t) {
    let cast = t.cast || []; let crew = t.crew || [];
    const m = /^(movie|show)-(\d+)$/.exec(id);
    const all = m ? await MQ.api(`/metadata/titles/${m[1]}/${m[2]}/credits`) : null;
    if (Array.isArray(all?.cast)) cast = all.cast;
    if (Array.isArray(all?.crew)) crew = all.crew;
    const groups = new Map();
    for (const p of crew) { const d = departmentOf(p); if (!groups.has(d)) groups.set(d, []); groups.get(d).push(p); }
    const row = (p, tab) => html`<a class="mq-list-row" href="${personCredit(p, tab, tab === 'crew' ? p.job : null)}" style="grid-template-columns:auto minmax(0,1fr)">${MQ.art(p.photo, 'w92', fmt.initials(p.name), 'mq-thumb')}<div><b>${p.name}</b><small>${(tab === 'crew' ? p.job : p.role) || ''}</small></div></a>`;
    MQ.drawer({
      title: 'Cast and crew', sub: t.title, wide: true,
      body: html`<h4>Cast (${fmt.num(cast.length)})</h4><div class="mq-list">${cast.map(p => row(p, 'cast'))}</div>
        ${[...groups.entries()].map(([name, list]) => html`<h4>${name} (${fmt.num(list.length)})</h4><div class="mq-list">${list.map(p => row(p, 'crew'))}</div>`)}`,
    });
  }

  /* ------------------------------------------------------- videos and related */
  function videosBand(t) {
    const videos = t.videos || []; if (!videos.length) return '';
    const card = v => html`<a class="mq-video" href="https://www.youtube.com/watch?v=${v.key}" target="_blank" rel="noopener noreferrer">
      <span class="mq-video-art"><img src="https://i.ytimg.com/vi/${v.key}/mqdefault.jpg" alt="" loading="lazy"></span>
      <span class="mq-card-title">${v.name}</span><span class="mq-card-meta">${v.type}</span></a>`;
    return band('videos', 'Videos', track('videos', videos.map(card)), { count: videos.length, tools: videos.length > 4 ? trackNav('videos') : '' });
  }
  function relatedBand(t) {
    const rec = t.recommendations || []; const sim = t.similar || [];
    if (!rec.length && !sim.length) return '';
    const block = (key, title, items) => (items.length ? html`<div class="mq-related"><div class="mq-related-head"><h3>${title}</h3>${trackNav(key)}</div>${track(key, items.map(c => MQ.card(c)))}</div>` : '');
    return band('related', 'Related', html`
      ${block('rec', 'Recommended', rec)}${block('sim', 'Similar', sim)}`);
  }

  /* ----------------------------------------------------------------- history */
  const EVENTS = { unconfirmed: ['Unconfirmed', 'warn'], pending: ['Pending', 'info'], grabbed: ['Grabbed', 'info'], downloaded: ['Downloaded', 'info'], imported: ['Imported', 'ok'], upgraded: ['Upgraded', 'ok'], processed: ['Processed', 'proc'], failed: ['Failed', 'bad'], removed: ['Removed', 'mute'], requested: ['Requested', 'warn'], approved: ['Approved', 'info'], added: ['Added', 'ok'], processing: ['Processing', 'proc'], processing_failed: ['Processing failed', 'bad'], processing_refused: ['Processing refused', 'bad'],
    importing: ['Importing', 'info'], waiting: ['Waiting', 'warn'], refused: ['Refused', 'bad'], declined: ['Declined', 'mute'], canceled: ['Canceled', 'mute'] };
  /* A Native grab's or import's line: the library setup it used, as it recorded it, and the library since. An import
     held under an earlier revision offers Use current settings; a grab, and an import that ended, only say it. */
  const nativeUse = n => html`<dl class="mq-hist-used" data-native="${n.kind}" data-native-id="${n.id}">
      <div><dt>Library</dt><dd>${n.libraryName}</dd></div><div><dt>Revision</dt><dd>${n.revision}</dd></div>
      <div><dt>Quality profile</dt><dd>${n.profile}</dd></div>
      ${n.destination.map(d => html`<div class="mq-hist-dest"><dt>Destination</dt><dd><code>${d}</code></dd></div>`)}</dl>
    ${n.changed ? html`<p class="mq-hist-changed"><span>${n.changed}</span>${n.actions.includes('use-current')
      ? html`<button type="button" class="mq-btn mq-btn--sm" data-use-current="${n.id}">Use current settings</button>` : ''}</p>` : ''}`;
  function historyBand(t) {
    return band('history', 'History', html`<div class="mq-cols mb-5" id="histside" hidden></div><div id="histtable"></div>`);
  }
  async function wireHistory(t, root) {
    const host = $('#histtable', root); if (!host) return;
    /* The record's own history, queue and requests where it has them. The demo's records carry no queue or history, so there the Activity sample stands in. */
    const act = MQ.live ? null : await MQ.maybe('activity.json');
    const queue = t.queue || (act?.queue || []).filter(q => q.title.id === id);
    const events = t.history?.length ? t.history : (act?.history || []).filter(h => h.title.id === id);
    const asked = t.requests || [];
    const rows = events.map((h, i) => ({ id: 'e' + i, at: h.at, event: h.event, episode: h.episode, quality: fmt.quality(h.quality), from: fmt.quality(h.from), source: h.source, detail: h.detail, group: h.group, native: h.native }));
    /* What processing did to the title's files stands in the same table: a run whose result is in the library, one that is open, one that failed or was refused. */
    const procEvent = r => (MQ.proc.isDone(r) ? 'processed' : MQ.proc.isOpen(r) ? 'processing' : ['failed', 'refused'].includes(r.state) ? 'processing_' + r.state : null);
    if (t.processing && MQ.proc) {
      for (const r of t.processing.runs || []) {
        const ev = procEvent(r); if (!ev) continue;
        rows.push({ id: 'p' + r.id, at: r.finished || r.at, event: ev, episode: r.episode, quality: '', from: '', group: '', run: r,
          detail: MQ.join([r.flowLabel || r.flow, String(MQ.proc.change(r)).replace(/<[^>]+>/g, ''), MQ.proc.isDone(r) ? '' : r.detail, r.trigger?.label], ', ') });
      }
    }
    const side = $('#histside', root);
    if (queue.length || asked.length) {
      const where = MQ.to('activity', null, { q: t.title });
      const queued = q => html`<a class="mq-list-row" href="${where}" style="grid-template-columns:minmax(0,1fr) 160px auto">
        <div><b>${q.episode ? fmt.ep(q.episode.season, q.episode.number) + ' ' + (q.episode.title || '') : q.edition || 'Movie'}</b><small class="mono">${q.release || 'Searching'}</small></div>
        ${MQ.progress(q.progress, q.attention ? 'bad' : 'info')}${MQ.stateDot(q.attention ? 'attention' : q.stage)}</a>`;
      const request = r => html`<a class="mq-list-row" href="${MQ.to('requests', null, { q: t.title })}" style="grid-template-columns:minmax(0,1fr) auto">
        <div><b>${MQ.what(r.what)}</b><small>${MQ.join([r.by?.name, fmt.rel(r.at), r.target], ' · ')}</small></div>${MQ.stateDot(r.status)}</a>`;
      side.innerHTML = String(html`
        ${queue.length ? html`<section class="mq-panel"><div class="mq-panel-head"><h3>Queue</h3><span class="mq-count">${queue.length}</span><div class="mq-section-tools"><a class="mq-link" href="${where}">Open in ${MQ.downloadsLabel()}</a></div></div><div class="mq-list">${queue.map(queued)}</div></section>` : ''}
        ${asked.length ? html`<section class="mq-panel"><div class="mq-panel-head"><h3>Requests</h3><span class="mq-count">${asked.length}</span></div><div class="mq-list">${asked.map(request)}</div></section>` : ''}`);
      side.hidden = false;
    }
    host.replaceChildren();
    MQ.table(host, {
      id: 'hist', toolbar: false, rows, pageSize: 25, sort: { key: 'at', dir: 'desc' },
      empty: { title: 'No history', icon: 'clock' },
      onRow: r => { if (r.run) MQ.proc.drawer(r.run, { onClose: MQ.table.unmark }); else MQ.table.unmark(); },
      columns: [
        { key: 'at', label: 'Date', type: 'rel', always: true, width: '110px', cls: 'c-dim', m: 'sub' },
        show && { key: 'episode', label: 'Episode', width: '96px', m: 'main', value: r => (r.episode ? r.episode.season * 1000 + r.episode.number : 0), render: r => (r.episode ? html`<b class="mq-coord">${fmt.ep(r.episode.season, r.episode.number)}</b>` : '') },
        { key: 'event', label: 'Event', width: '130px', m: show ? 'side' : 'main', value: r => (EVENTS[r.event] || [fmt.cap(r.event)])[0], render: r => { const e = EVENTS[r.event] || [fmt.cap(r.event), 'mute']; return html`<span class="mq-state" data-tone="${e[1]}"><span class="mq-dot"></span>${e[0]}</span>`; } },
        { key: 'quality', label: 'Quality', render: r => (r.from ? html`<span class="mq-inline" style="gap:5px"><span class="muted">${r.from}</span>${icon('right', 'mq-icon--sm')}<b style="font-weight:550">${r.quality}</b></span>` : r.quality || '') },
        { key: 'group', label: 'Release group', cls: 'hide-lg c-dim' },
        { key: 'detail', label: 'Detail', cls: 'c-dim', td: 'c-wrap', sort: false, m: 'sub', render: r => (r.native ? html`<span class="mono">${r.detail || ''}</span>${nativeUse(r.native)}` : r.detail || '') },
      ].filter(Boolean),
    });
    /* Use current settings: the import goes by the library's revision now; its line is read again. */
    host.onclick = async e => {
      const use = e.target.closest('[data-use-current]'); if (!use) return;
      use.disabled = true;
      const r = await MQ.send('POST', `/imports/${encodeURIComponent(use.dataset.useCurrent)}/use-current`);
      if (!r.ok) { use.disabled = false; MQ.toast(r.data?.title || r.data?.detail || "Couldn't change the import", 'bad'); return; }
      MQ.toast('Current settings in use', 'ok');
      const fresh = await MQ.title(id);
      if (fresh) { t.history = fresh.history; wireHistory(t, root); }
    };
  }

  /* ------------------------------------------------------------- section bar */
  /* The bar lists the sections the page has. A click scrolls there; the scroll marks where the reader is. */
  function sectionBar(root) {
    const bands = $$('[data-sec]', root);
    const nav = $('#secnav', root);
    nav.innerHTML = String(html`${bands.map(b => html`<a href="#at=${b.dataset.sec}" data-go="${b.dataset.sec}">${b.dataset.label}</a>`)}`);
    const mark = key => $$('a', nav).forEach(a => (a.dataset.go === key ? a.setAttribute('aria-current', 'true') : a.removeAttribute('aria-current')));
    const go = (key, smooth) => { const b = bands.find(x => x.dataset.sec === key); if (b) b.scrollIntoView({ behavior: smooth ? 'smooth' : 'auto', block: 'start' }); };
    nav.addEventListener('click', e => {
      const a = e.target.closest('[data-go]'); if (!a) return;
      e.preventDefault(); go(a.dataset.go, true); MQ.hash.set({ at: a.dataset.go === bands[0].dataset.sec ? null : a.dataset.go, tab: null });
    });
    /* Where the reader is: the last section whose top has come into the upper part of the window. */
    let queued = false;
    const spy = () => {
      queued = false;
      let cur = bands[0];
      const line = Math.max(140, innerHeight * 0.4);
      for (const b of bands) if (b.getBoundingClientRect().top <= line) cur = b;
      if (cur) mark(cur.dataset.sec);
    };
    addEventListener('scroll', () => { if (!queued) { queued = true; requestAnimationFrame(spy); } }, { passive: true });
    mark(bands[0]?.dataset.sec);
    /* An address may name a section. The earlier tab names still lead to their place. */
    const old = { files: 'library', episodes: 'library', history: 'history', overview: 'overview' };
    const at = MQ.hash.get('at') || old[MQ.hash.get('tab')];
    if (at) {
      requestAnimationFrame(() => { go(at, false); spy(); });
      /* Artwork that arrives later moves the page; land on the section again once everything has loaded. */
      if (document.readyState !== 'complete') addEventListener('load', () => { go(at, false); spy(); }, { once: true });
    }
    return go;
  }

  /* -------------------------------------------------------------------- page */
  MQ.page({
    id: show ? 'shows' : 'movies', title: 'Title', flush: true,
    async render(root) {
      const copy=MQ.hash.get('copy'), stamp=MQ.hash.get('stamp');
      if (chosen && (stamp || copy)) {
        const params=new URLSearchParams({library:chosen,copy,stamp});
        const result=await MQ.send('GET','/library/subtitles?'+params,undefined,undefined,{cache:'no-store'});
        const f=result.data?.files?.[0];
        if (!result.ok || !f || f.stamp!==stamp || f.copy!==copy || kind+'-'+f.tmdb!==id ||
            (show && (String(f.season)!==MQ.hash.get('season') || !f.episodes.some(n=>String(n)===MQ.hash.get('episode'))))) {
          root.innerHTML=String(MQ.empty('File selection changed','Choose a file again from Subtitles.','subtitles',
            html`<a class="mq-btn" href="${MQ.to('library',{workspace:'subtitles',library:chosen})}">Subtitle inventory</a>`));
          return;
        }
        subtitleFile=f;
      }
      const t = id ? await MQ.title(id) : null;
      if (!t) {
        root.classList.remove('mq-page--flush');
        root.innerHTML = String(MQ.empty('Title not found', '', 'alert'));
        return;
      }
      if (t.countries?.length && !document.querySelector('link[data-title-flags]')) {
        const flags = document.createElement('link');
        flags.rel = 'stylesheet';
        flags.href = 'brand/seerr-links/flags.css';
        flags.dataset.titleFlags = '';
        document.head.append(flags);
      }
      document.title = `${t.title} · ${MQ.workspace?.name || 'Singularr'}`;
      root.innerHTML = String(html`${hero(t)}
        ${subtitleFile?html`<div class="mq-wrap mq-row" data-selected-subtitle><a class="mq-link" href="${subtitleBack()}">Review subtitles for copy ${subtitleFile.copy}</a>
          <span class="muted">The title may list a different version. This link keeps your selected file.</span></div>`:''}
        <nav class="mq-secnav" id="secnav" aria-label="Sections"></nav>
        ${show ? seasonsBand(t) : filesBand(t)}${overviewBand(t)}${castBand(t)}${crewBand(t)}${videosBand(t)}${relatedBand(t)}${historyBand(t)}`);
      if (t.processing && MQ.proc) MQ.proc.summary();
      show ? wireSeasons(t, root) : wireFiles(t, root);
      $('[data-radarr-folder]',root)?.addEventListener('click',e=>{
        const manager = folderManager(t);
        if (manager && manager.id === e.currentTarget.dataset.radarrFolder) MQ.managerFolders(manager.id,'movie',Number(id.slice(6)));
      });
      $('[data-rename-preview]', root)?.addEventListener('click', () => previewNames(t));
      const openFiles = (library, more = {}) => MQ.titleFiles({ kind, tmdb: Number(t.id.replace(/^\D+/, '')), title: t.title, editions: mon.view?.editions,
        libraries: monitorLibraries(), library: library || chosen || mon.library, season: show && MQ.hash.get('season') ? Number(MQ.hash.get('season')) : null, ...more });
      $('[data-title-files]', root)?.addEventListener('click', () => openFiles());
      wireMonitoring(t, root);
      wireFailed(t, root);
      wireHistory(t, root);
      wireTitleFacts(root);
      fitCast(root);
      const go = sectionBar(root);
      const m = /^(movie|show)-(\d+)$/.exec(id);
      root.addEventListener('change', e => { const input = e.target.closest('[data-mon]'); if (input) monitorFlip(input);
        const own = e.target.closest('[data-mon-profile],[data-mon-folder]'); if (own) ownChange(own);
        const cut = e.target.closest('[data-cut-profile]'); if (cut) cutProfile(cut); });
      root.addEventListener('click', e => {
        const monitor = e.target.closest('[data-monitor]');
        if (monitor) { monitorTitle(monitor); return; }
        const remove = e.target.closest('[data-mon-remove]');
        if (remove) { monitorRemove(remove, t); return; }
        if (e.target.closest('[data-mon-retry]')) { wireMonitoring(t, root); return; }
        const older = e.target.closest('[data-older-failures]');
        if (older) { failOlder(older); return; }
        const allow = e.target.closest('[data-allow]');
        if (allow) { failAllow(allow); return; }
        const rq = e.target.closest('[data-request]');
        if (rq) { MQ.request.open(t, rq.dataset.request === '4K' ? { targets: ['4K'] } : {}); return; }
        if (e.target.closest('[data-credits]')) { fullCredits(t); return; }
        const native = e.target.closest('[data-native-search]');
        if (native) { MQ.releases.openNative(t, native.dataset); return; }
        const auto = e.target.closest('[data-native-auto]');
        if (auto) { nativeAuto(auto, t, { label: t.title, edition: auto.dataset.edition, library: auto.dataset.library }); return; }
        const adds = e.target.closest('[data-cut-add]');
        if (adds) { cutAdd(adds); return; }
        const drops = e.target.closest('[data-cut-drop]');
        if (drops) { cutDrop(drops); return; }
        const fix = e.target.closest('[data-cut-fix]');
        if (fix) { if (fix.getAttribute('aria-disabled') !== 'true') openFiles(fix.dataset.cutFix); return; }
        const holds = e.target.closest('[data-holds]');
        if (holds) { const [season, first, last] = holds.dataset.holds.split(':').map(Number); openFiles(null, { season, holds: { first, last } }); return; }
        const search = e.target.closest('[data-title-search="title"]');
        if (search) { runSearch(search, t, titleScope(t)); return; }
        const all = e.target.closest('[data-castall]');
        if (all) { const grid = $('#castgrid', root); delete grid.dataset.short; [...grid.children].forEach(el => { el.hidden = false; }); all.closest('.mq-row').remove(); return; }
        if (e.target.closest('[data-tocast]')) { go('cast', true); return; }
        if (e.target.closest('[data-unprotect]')) { unprotect(); return; }
        const more = e.target.closest('[data-more]');
        if (more) {
          MQ.menu(more, [
            plexOnly(t) ? null : { label: 'Refresh metadata', icon: 'refresh', never: true, disabled: true, tip: MQ.needTip('manager', kind) },
            inLibrary(t) && !plexOnly(t) ? { label: 'Edit quality profile and monitoring', icon: 'edit', never: true, disabled: true, tip: MQ.needTip('manager', kind) } : null,
            MQ.live && inLibrary(t) && m ? { label: 'Edit tags', icon: 'tag', onClick: () => editTags(t) } : null,
            t.processing && MQ.live ? (t.processing.protection
              ? { label: 'Clear processing protection', icon: 'shield', onClick: () => unprotect() }
              : { label: 'Protect from processing', icon: 'shield', onClick: () => protect(t) }) : null,
            '-',
            { label: 'Open in Journal', icon: 'journal', href: MQ.to('journal', null, { q: t.title }) },
            MQ.live && m ? { label: 'Open API record', icon: 'api', href: `/api/v1/metadata/titles/${m[1]}/${m[2]}` } : null,
            '-',
            inLibrary(t) && !plexOnly(t) ? { label: 'Remove from library', icon: 'trash', tone: 'bad', never: true, disabled: true, tip: MQ.needTip('manager', kind) } : null,
          ].filter(Boolean), { align: 'start' });
        }
      });
    },
  });
})();
