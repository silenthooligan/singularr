/* The folders of an owner-defined library: destinations of a movie or show library, the folders Singularr reads for
   music, home videos and other videos. Only the mounts the installation declares for the kind are browsable; each
   says where it comes from, as settings do. A folder that is read is read once: it may not be, hold or lie in another
   folder of the library or of another library of a read kind (`others`: their names and folders). A destination of a
   movie or show library linked to a media server section names its server folder: the folder as Plex sees it, one of the section's
   locations or a folder below one (the destination's own path by default when Plex lists it). Without one, Plex is
   asked to scan the whole section. A destination of a library Singularr manages can be kept for one quality profile
   (`setProfiles`): its titles live there. */
(() => {
  'use strict';
  const {html, $, fmt, icon} = MQ;
  /* Movies and shows take imports into their folders; the other kinds are read from theirs. */
  const imports = k => k === 'movie' || k === 'show';
  const NOUN = { movie: 'movie', show: 'show', music: 'music', homevideo: 'home video', video: 'other video' };
  const VARIABLE = { movie: 'SINGULARR_NATIVE_MOVIE_ROOT', show: 'SINGULARR_NATIVE_SHOW_ROOT', music: 'SINGULARR_MUSIC_ROOT',
    homevideo: 'SINGULARR_HOME_MOVIES_ROOT', video: 'SINGULARR_VIDEOS_ROOT' };
  /* A path without its last slash; the root stays `/`. */
  const trimmed = p => (p.replace(/\/+$/, '') || (p.startsWith('/') ? '/' : ''));
  /* Two folders are one, or one lies inside the other, by whole components. */
  const overlaps = (a, b) => {
    [a, b] = [trimmed(a), trimmed(b)];
    return a === b || a === '/' || b === '/' || b.startsWith(a + '/') || a.startsWith(b + '/');
  };
  MQ.libraryFolders = (host, mediaKind, initial, others = [], required = false) => {
    let kind = mediaKind, chosen = initial.map(d => ({...d})), folder = null, seq = 0, mounts = null, locations = [], profiles = [];
    const selections = new Map();
    const pathOf = d => d.relative ? d.root.replace(/\/$/, '') + '/' + d.relative : d.root;
    /* Why the folder in view cannot be added: it overlaps a chosen folder, or a folder of another library. */
    const clashOf = d => {
      if (imports(kind)) return '';
      const path = pathOf(d);
      if (chosen.some(c => trimmed(pathOf(c)) !== trimmed(path) && overlaps(pathOf(c), path))) return 'Choose folders that do not overlap each other.';
      const other = others.find(o => (o.folders || []).some(f => overlaps(f, path)));
      return other ? 'Choose a folder that does not overlap ' + other.name + '.' : '';
    };
    /* A saved folder outside the mounts the kind takes its folders from now is not read. */
    const outside = d => mounts != null && !mounts.some(m => trimmed(m) === trimmed(d.root));
    /* A folder Plex lists: one of the section's locations, or a folder below one. */
    const listed = path => locations.some(l => { const t = trimmed(l); return trimmed(path) === t || trimmed(path).startsWith(t === '/' ? '/' : t + '/'); });
    /* The server folders a destination may name: the section's locations, its own path when Plex lists it, and the one
       it names. */
    const plexChoices = d => [...new Set([...locations.map(trimmed), ...(listed(pathOf(d)) ? [trimmed(pathOf(d))] : []), ...(d.plexFolder ? [d.plexFolder] : [])])];
    /* A destination without a server folder takes its own path when Plex lists it; one that names a folder the section
       no longer lists takes that default again. */
    const settle = d => {
      if (d.plexFolder && !listed(d.plexFolder)) d.plexFolder = undefined;
      if (!d.plexFolder && d.plexFolder !== '' && listed(pathOf(d))) d.plexFolder = trimmed(pathOf(d));
    };
    host.innerHTML = String(html`<fieldset class="st-library-folders"><legend data-legend>${imports(kind) ? 'Destination folders' : 'Folders'}</legend>
      <ol data-destinations aria-label="Folder order"></ol><span data-order-note class="sr" aria-live="polite" aria-atomic="true"></span>
      <div data-folder-status class="st-fine" role="status"></div>
      <p class="st-fine" data-mount hidden></p>
      <label class="mq-field" data-mounts hidden>Mount<select class="mq-input" data-mount-pick aria-label="Mount"></select></label>
      <div data-browser hidden>
        <code data-current></code>
        <p class="st-fine tone-warn" data-clash role="alert"></p>
        <label class="mq-field" data-filter hidden>Find a subfolder<input class="mq-input" type="search" maxlength="128" data-prefix></label>
        <label class="mq-field" data-child-field><span id="lc-child-label">Browse folders</span><select class="mq-input" aria-labelledby="lc-child-label" data-child></select></label>
        <div class="st-folder-actions"><button type="button" class="mq-btn mq-btn--sm" data-parent>Up one folder</button>
        <button type="button" class="mq-btn mq-btn--sm" data-pick>Use this folder</button></div>
      </div>
      <button type="button" class="mq-btn mq-btn--sm" data-retry hidden>Retry storage check</button>
    </fieldset>`);
    const selected = $('[data-destinations]', host), status = $('[data-folder-status]', host);
    const browser = $('[data-browser]', host), child = $('[data-child]', host), filter = $('[data-filter]', host);
    const mountPick = $('[data-mount-pick]', host);
    const prefix = $('[data-prefix]', host), pick = $('[data-pick]', host), retry = $('[data-retry]', host);
    const orderNote = $('[data-order-note]', host);
    function updatePick() {
      const clash = folder?.visible ? clashOf(folder) : '';
      $('[data-clash]', host).textContent = clash;
      pick.disabled = browser.getAttribute('aria-busy') === 'true' || !folder?.visible || !!clash || chosen.length >= 16 || chosen.some(d => d.root === folder.root && d.relative === folder.relative);
    }
    function drawSelected() {
      const plex = imports(kind) && locations.length;
      /* One folder takes every title: the choice comes with a second. */
      const kept = d => imports(kind) && profiles.length && (chosen.length > 1 || d.profile);
      selected.innerHTML = String(html`${chosen.map((d,i) => html`<li><code>${pathOf(d)}</code>${outside(d) ? html`<span class="tone-warn" title="Outside the mount">Unavailable</span>` : ''}
        ${plex ? html`<label class="mq-field"><span>Server folder</span><select class="mq-input" data-plex-folder="${i}" aria-label="Server folder for ${pathOf(d)}">
          <option value="">Whole section</option>${plexChoices(d).map(f => html`<option value="${f}">${f}</option>`)}</select></label>` : ''}
        ${kept(d) ? html`<label class="mq-field"><span>Titles</span><select class="mq-input" data-folder-profile="${i}" aria-label="Titles for ${pathOf(d)}">
          <option value="">Any quality profile</option>${profiles.map(p => html`<option value="${p.id}">${p.label}</option>`)}${d.profile && !profiles.some(p => p.id === d.profile) ? html`<option value="${d.profile}">Unavailable profile</option>` : ''}</select></label>` : ''}
        ${i ? html`<button class="mq-btn mq-btn--sm" type="button" data-up="${i}" aria-label="Move ${pathOf(d)} earlier">Move up</button>` : ''}
        <button class="mq-btn mq-btn--sm" type="button" data-remove="${i}" aria-label="Remove ${pathOf(d)}">Remove</button></li>`)}`);
      for (const select of selected.querySelectorAll('[data-plex-folder]')) select.value = chosen[Number(select.dataset.plexFolder)].plexFolder || '';
      for (const select of selected.querySelectorAll('[data-folder-profile]')) select.value = chosen[Number(select.dataset.folderProfile)].profile || '';
      selected.hidden = !chosen.length;
      updatePick();
      host.dispatchEvent(new CustomEvent('mq:folders', { bubbles: true, detail: chosen.map(pathOf) }));
    }
    function focusDestination(index) {
      let target = selected.children[index]?.querySelector('code');
      if (!target && !browser.hidden && !pick.disabled) target = pick;
      if (!target && !retry.hidden) target = retry;
      if (!target) target = $('legend', host);
      if (target.matches('code, legend')) {
        // Let the dialog advance from this position, then return the label to ordinary text.
        target.tabIndex = 0;
        target.addEventListener('blur', () => target.removeAttribute('tabindex'), {once:true});
      }
      target.focus();
    }
    let timer;
    async function browse(relative = '', search = '', root = folder?.root) {
      clearTimeout(timer);
      const ticket = ++seq;
      if (!search) prefix.value = '';
      browser.setAttribute('aria-busy', 'true');
      pick.disabled = true;
      child.disabled = true;
      retry.hidden = true;
      status.textContent = 'Checking the workspace mount…';
      const params = new URLSearchParams({kind, relative, prefix: search, ...(root ? {root} : {})});
      const result = await MQ.send('GET','/libraries/folders?' + params,undefined,undefined,{cache:'no-store'});
      if (ticket !== seq || !host.isConnected) return;
      browser.removeAttribute('aria-busy');
      folder = result.ok ? result.data : null;
      if (folder?.root) {
        mounts = folder.roots?.length ? folder.roots : [folder.root];
        $('[data-mounts]', host).hidden = mounts.length < 2;
        mountPick.replaceChildren(...mounts.map(m => new Option(m, m)));
        mountPick.value = mounts.find(m => trimmed(m) === trimmed(folder.root));
        drawSelected();
      }
      browser.hidden = !folder?.visible;
      /* The mount and where it comes from: the environment's variable, or the default. */
      const mount = $('[data-mount]', host);
      mount.hidden = !folder?.root;
      if (folder?.root) mount.innerHTML = String(html`Mount <code>${folder.root}</code> ${folder.source === 'environment' ? html`<span class="st-src" data-src="environment">${icon('code', 'mq-icon--sm')}<span>Environment: </span><code>${folder.variable}</code></span>` : html`<span class="st-src" data-src="default"><span>Default</span></span>`}`);
      if (!folder?.visible) {
        retry.hidden = false;
        status.textContent = !result.ok ? (result.data?.detail || 'Could not read this folder.') :
          folder.root ? (required ? "Couldn't read this folder. Check the mount and retry." : "Couldn't read this folder. Retry, or save without a folder.") :
          'No ' + (NOUN[kind] || kind) + ' mount is configured. Set ' + (folder.variable || VARIABLE[kind]) + ' to a mounted folder' + (required ? ' and retry.' : ', or save without a folder.');
        return;
      }
      $('[data-current]', host).textContent = pathOf(folder);
      /* Folders that are read only: read-only is their state, and free space says nothing. */
      status.textContent = !imports(kind) ? '' : (folder.workspaceWritable === false ? 'Workspace access is read-only' : 'Visible to the workspace') + (folder.availableBytes != null ? ' · ' + fmt.size(folder.availableBytes) + ' free' : '') + '. The placement worker must verify write access before import.';
      child.replaceChildren(new Option('Choose a subfolder…', ''), ...folder.children.map(name => new Option(name, name)));
      child.disabled = !folder.children.length;
      $('[data-child-field]', host).hidden = !folder.children.length;
      filter.hidden = !folder.more && !search;
      $('[data-parent]', host).disabled = !relative;
      updatePick();
    }
    mountPick.addEventListener('change', () => browse('', '', mountPick.value));
    child.addEventListener('change', () => {
      if (child.value) browse([folder.relative, child.value].filter(Boolean).join('/'));
    });
    $('[data-parent]', host).addEventListener('click', () => {
      browse(folder.relative.split('/').slice(0, -1).join('/'));
    });
    prefix.addEventListener('input', () => {
      clearTimeout(timer);
      const relative = folder?.relative || '';
      timer = setTimeout(() => { if (host.isConnected) browse(relative, prefix.value); }, 180);
    });
    retry.addEventListener('click', () => browse('', '', mountPick.value || undefined));
    pick.addEventListener('click', () => {
      if (pick.disabled || !folder) return;
      const added = {root: folder.root, relative: folder.relative};
      settle(added);
      chosen.push(added);
      drawSelected();
      focusDestination(chosen.length - 1);
      orderNote.textContent = 'Added at position ' + chosen.length + '.';
    });
    selected.addEventListener('change', event => {
      const titles = event.target.closest('[data-folder-profile]');
      if (titles) { chosen[Number(titles.dataset.folderProfile)].profile = titles.value || undefined; return; }
      const select = event.target.closest('[data-plex-folder]');
      if (!select) return;
      /* An empty string is a choice: the whole section, kept over the default. */
      chosen[Number(select.dataset.plexFolder)].plexFolder = select.value;
    });
    selected.addEventListener('click', event => {
      const remove = event.target.closest('[data-remove]');
      const up = event.target.closest('[data-up]');
      if (!remove && !up) return;
      let index = Number(remove ? remove.dataset.remove : up.dataset.up);
      if (remove) {
        const [removed] = chosen.splice(index, 1);
        orderNote.textContent = 'Removed ' + pathOf(removed) + '. ' + chosen.length + ' remaining.';
        index = Math.min(index, chosen.length - 1);
      } else {
        [chosen[index - 1], chosen[index]] = [chosen[index], chosen[index - 1]];
        index--;
        orderNote.textContent = 'Moved to position ' + (index + 1) + ' of ' + chosen.length + '.';
      }
      drawSelected();
      focusDestination(index);
    });
    drawSelected();
    browse();
    return {
      value: () => chosen.map(({root, relative, plexFolder, profile}) => ({root, relative,
        ...(plexFolder && imports(kind) && locations.length ? {plexFolder} : {}), ...(profile && imports(kind) && profiles.length ? {profile} : {})})),
      /* The quality profiles a folder can be kept for: id and label; none while Singularr does not manage the library. */
      setProfiles(next) {
        profiles = next || [];
        drawSelected();
      },
      /* The folders of the linked media server section as Plex sees them; none without a section. */
      setLocations(next) {
        locations = (next || []).filter(l => typeof l === 'string' && l.startsWith('/'));
        chosen.forEach(settle);
        drawSelected();
      },
      setKind(next) {
        clearTimeout(timer);
        selections.set(kind, chosen);
        kind = next;
        $('[data-legend]', host).textContent = imports(kind) ? 'Destination folders' : 'Folders';
        chosen = selections.get(next) || [];
        folder = null;
        mounts = null;
        mountPick.replaceChildren();
        $('[data-mounts]', host).hidden = true;
        orderNote.textContent = '';
        browser.hidden = true;
        drawSelected();
        browse();
      },
    };
  };
})();
