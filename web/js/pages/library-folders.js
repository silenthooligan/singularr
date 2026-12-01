/* Destination selection for owner-defined libraries. Only installation-declared mounts are browsable. */
(() => {
  'use strict';
  const {html, $, fmt} = MQ;
  MQ.libraryFolders = (host, mediaKind, initial) => {
    let kind = mediaKind, chosen = initial.slice(), folder = null, seq = 0;
    const selections = new Map();
    const pathOf = d => d.relative ? d.root.replace(/\/$/, '') + '/' + d.relative : d.root;
    host.innerHTML = String(html`<fieldset class="st-library-folders"><legend>Destination folders</legend>
      <ol data-destinations aria-label="Destination order"></ol><span data-order-note class="sr" aria-live="polite" aria-atomic="true"></span>
      <div data-folder-status class="st-fine" role="status"></div>
      <div data-browser hidden>
        <code data-current></code>
        <label class="mq-field" data-filter hidden>Find a subfolder<input class="mq-input" type="search" maxlength="128" data-prefix></label>
        <label class="mq-field" data-child-field><span id="lc-child-label">Subfolder</span><select class="mq-input" aria-labelledby="lc-child-label" data-child></select></label>
        <div class="st-folder-actions"><button type="button" class="mq-btn mq-btn--sm" data-parent>Up one folder</button>
        <button type="button" class="mq-btn mq-btn--sm" data-pick>Use this folder</button></div>
      </div>
      <button type="button" class="mq-btn mq-btn--sm" data-retry hidden>Retry storage check</button>
    </fieldset>`);
    const selected = $('[data-destinations]', host), status = $('[data-folder-status]', host);
    const browser = $('[data-browser]', host), child = $('[data-child]', host), filter = $('[data-filter]', host);
    const prefix = $('[data-prefix]', host), pick = $('[data-pick]', host), retry = $('[data-retry]', host);
    const orderNote = $('[data-order-note]', host);
    function updatePick() {
      pick.disabled = browser.getAttribute('aria-busy') === 'true' || !folder?.visible || chosen.length >= 16 || chosen.some(d => d.root === folder.root && d.relative === folder.relative);
    }
    function drawSelected() {
      selected.innerHTML = String(html`${chosen.map((d,i) => html`<li><code>${pathOf(d)}</code>
        ${i ? html`<button class="mq-btn mq-btn--sm" type="button" data-up="${i}" aria-label="Move ${pathOf(d)} earlier">Move up</button>` : ''}
        <button class="mq-btn mq-btn--sm" type="button" data-remove="${i}" aria-label="Remove ${pathOf(d)}">Remove</button></li>`)}`);
      selected.hidden = !chosen.length;
      updatePick();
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
    async function browse(relative = '', search = '') {
      clearTimeout(timer);
      const ticket = ++seq;
      if (!search) prefix.value = '';
      browser.setAttribute('aria-busy', 'true');
      pick.disabled = true;
      child.disabled = true;
      retry.hidden = true;
      status.textContent = 'Checking the workspace mount…';
      const params = new URLSearchParams({kind, relative, prefix: search});
      const result = await MQ.send('GET','/libraries/folders?' + params,undefined,undefined,{cache:'no-store'});
      if (ticket !== seq || !host.isConnected) return;
      browser.removeAttribute('aria-busy');
      folder = result.ok ? result.data : null;
      browser.hidden = !folder?.visible;
      if (!folder?.visible) {
        retry.hidden = false;
        status.textContent = !result.ok ? (result.data?.detail || 'Could not read this folder.') :
          folder.root ? 'This folder is unavailable to Singularr. You can save the library without a destination.' :
          'No ' + (kind === 'movie' ? 'movie' : 'show') + ' mount is configured. Set ' + (kind === 'movie' ? 'SINGULARR_NATIVE_MOVIE_ROOT' : 'SINGULARR_NATIVE_SHOW_ROOT') + ' to a mounted directory, or save without a destination.';
        return;
      }
      $('[data-current]', host).textContent = pathOf(folder);
      status.textContent = (folder.workspaceWritable === false ? 'Workspace access is read-only' : 'Visible to the workspace') + (folder.availableBytes != null ? ' · ' + fmt.size(folder.availableBytes) + ' free' : '') + '. The placement worker must verify write access before import.';
      child.replaceChildren(new Option('Choose a subfolder…', ''), ...folder.children.map(name => new Option(name, name)));
      child.disabled = !folder.children.length;
      $('[data-child-field]', host).hidden = !folder.children.length;
      filter.hidden = !folder.more && !search;
      $('[data-parent]', host).disabled = !relative;
      updatePick();
    }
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
    retry.addEventListener('click', () => browse());
    pick.addEventListener('click', () => {
      if (pick.disabled || !folder) return;
      chosen.push({root: folder.root, relative: folder.relative});
      drawSelected();
      focusDestination(chosen.length - 1);
      orderNote.textContent = 'Added at position ' + chosen.length + '.';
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
      value: () => chosen.slice(),
      setKind(next) {
        clearTimeout(timer);
        selections.set(kind, chosen);
        kind = next;
        chosen = selections.get(next) || [];
        folder = null;
        orderNote.textContent = '';
        browser.hidden = true;
        drawSelected();
        browse();
      },
    };
  };
})();
