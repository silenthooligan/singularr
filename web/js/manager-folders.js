/* These paths belong to the selected manager. A selection stays local until the
   owner has reviewed it. A failed send always returns to a fresh read. */
(() => {
  'use strict';
  const { $, html, icon } = MQ;
  MQ.managerFolders = (manager, kind, tmdb = null) => {
    if (MQ.caller?.kind !== 'owner' || !manager || !['movie','show'].includes(kind)) return;
    const movie = kind === 'movie';
    const type = movie ? 'Radarr' : 'Sonarr';
    const target = '/manager-folders/' + encodeURIComponent(manager) + '/';
    let ticket = 0, saving = false, view, path = null;
    const dlg = MQ.dialog({
      title: type + ' folders', sub: 'Manager settings · ' + manager, wide: true, canClose: () => !saving,
      body: html`<div class="mf" data-manager-folders></div>`,
      foot: html`<button type="button" class="mq-btn" data-close>Close</button>`,
    });
    const host = $('[data-manager-folders]',dlg.el);
    const render = markup => { host.innerHTML = String(markup); };
    const send = (action, body) => MQ.send('POST',target + action,body,AbortSignal.timeout(35000),{cache:'no-store'}).catch(()=>null);
    const button = (text, attr) => html`<button type="button" class="mq-btn" data-mf="${attr}">${text}</button>`;
    const focus = () => $('[data-mf-focus]',host)?.focus();
    const header = () => html`<div class="mf-header"><div><small>Managed by ${type}</small><h3 tabindex="-1" data-mf-focus>${view.name}</h3></div>
      ${button('Refresh','refresh')}</div>`;
    const available = () => tmdb ? view.canAssign : view.canRegister;
    const permission = () => !movie ? 'Sonarr reports these folders. Edit them in Sonarr.' :
      available() ? '' : html`<p class="mf-note">Read-only · ${tmdb ? 'Requires folder management and movie editing.' : 'Requires folder management.'}
      <a class="mq-link" href="${MQ.to('settings',null,{tab:'integrations',role:'catalog',open:manager})}" data-mf="access">Check ${type} access</a></p>`;
    const error = (msg, confirm = false) => {
      render(html`<h3 tabindex="-1" data-mf-focus>${confirm ? 'Change unconfirmed' : 'Folders unavailable'}</h3>
        <p role="alert">${msg}</p>${button('Refresh folders','refresh')}`);
      focus();
    };
    const matches = v => v && v.manager === manager && v.kind === type.toLowerCase() && Array.isArray(v.roots) &&
      Array.isArray(v.children) && v.revision && (tmdb ? v.movie?.tmdb === tmdb : !v.movie);
    function show(note) {
      const m = view.movie;
      render(html`${header()}
        ${note ? html`<p role="status" class="mf-note">${note}</p>` : ''}
        ${m ? html`<h4>${m.title}</h4><small>Current movie folder</small><code>${m.path}</code>
          <p>Choose a root folder for the next import. Radarr reports no movie file.</p>` :
          html`<p>${type} uses these root folders for ${movie ? 'movies' : 'shows'}. The media server has its own catalog paths.</p>`}
        <div class="mf-list">${view.roots.map((r,i)=>html`<div class="mf-row">
          <div><code>${r.path}</code><small>${r.accessible === false ? 'Unavailable' : r.accessible ? 'Accessible' : 'Access unknown'}</small></div>
          ${m ? r.path === m.root ? 'Current' : r.accessible && available() ? button('Select', 'root-'+i) : '' : button('Browse', 'open-'+i)}</div>`)}
          ${!view.roots.length ? html`<p>No root folders registered</p>` : ''}</div>
        ${permission()}${!m ? html`<div class="mf-actions">${button(available() ? 'Browse to add a folder' : 'Browse folders','browse')}</div>` : ''}`);
      focus();
    }
    function overlaps(a,b) {
      const drive = /^[a-z]:\\/i.test(a);
      if (drive) { a = a.toLowerCase(); b = b.toLowerCase(); }
      const sep = drive ? '\\' : '/';
      return a === b || a.startsWith(b + sep) || b.startsWith(a + sep);
    }
    function browse() {
      const canAdd = available() && !tmdb && path && !/^(\/|[a-z]:\\)$/i.test(path) &&
        !view.roots.some(r=>overlaps(r.path,path));
      render(html`<div class="mf-header"><h3 data-mf-focus tabindex="-1">Browse ${view.name}</h3>${button('Root folders','refresh')}</div>
        <small>${type} filesystem</small><code>${path || 'Top level'}</code>
        <div class="mf-actions">${path ? button('Up one folder','up') : ''}
        <input class="mq-input" type="search" placeholder="Filter folders" aria-label="Filter folders"></div>
        <div class="mf-list">${view.children.map((p,n)=>html`<button type="button" class="mf-row" data-mf="child-${n}">
          ${icon('folder','mq-icon')}<code>${p}</code>${icon('right','mq-icon--sm')}</button>`)}
        <p data-mf-empty>No folders reported</p></div>
        ${canAdd ? html`<button type="button" class="mq-btn mq-btn--primary" data-mf="register">Use this folder</button>` :
          available() ? html`<small>Choose a separate folder outside existing roots.</small>` : permission()}`);
      const field = $('input',host);
      field.oninput = () => {
        let count = 0;
        for (const b of host.querySelectorAll('button.mf-row')) {
          b.hidden = !b.textContent.toLowerCase().includes(field.value.toLowerCase());
          if (!b.hidden) count++;
        }
        $('[data-mf-empty]',host).hidden = !!count;
      };
      field.oninput();
      focus();
    }
    async function load(p = null) {
      const stamp = ++ticket;
      render(html`<p role="status">Reading ${type} folders…</p>`);
      const answer = await send('browse',{path:p,tmdb});
      if (ticket !== stamp || !host.isConnected) return;
      if (!answer?.ok || !matches(answer.data)) {
        error(tmdb ? 'Check the Radarr connection and that this movie still has no file.' : 'Check manager access and retry.');
        return;
      }
      path = p;
      view = answer.data;
      if (p === null) show(); else browse();
    }
    let chosen;
    function review(destination) {
      if (!available() || !destination) return;
      chosen = destination;
      const m = view.movie;
      const next = m ? destination + m.path.slice(m.root.length) : destination;
      render(html`<h3 tabindex="-1" data-mf-focus>${m ? 'Change movie folder' : 'Add a root folder'}</h3>
        <p>${view.name} · Radarr</p>
        ${m ? html`<b>${m.title}</b><small>Current</small><code>${m.path}</code><small>Next import</small>` : ''}
        <code>${next}</code>
        <p>${m ? 'Only this missing movie changes.' : 'Radarr will register this existing folder. Current movie assignments stay in place.'}
        No files move. Media server and Singularr folders stay the same.</p>
        <div class="mf-actions">${button('Back','back')}<button type="button" class="mq-btn mq-btn--primary" data-mf="save">Save to Radarr</button></div>`);
      focus();
    }
    async function save() {
      if (!chosen || saving || !available()) return;
      const destination = chosen;
      chosen = null; saving = true;
      render(html`<p role="status">Saving to Radarr and checking the result…</p>`);
      const result = await send('save',{tmdb,path:destination,revision:view.revision,confirm:true});
      saving = false;
      if (!host.isConnected) return;
      if (result?.status === 409) return error('Radarr changed. Refresh and review the current folders.');
      if (result?.status === 403) return error('Check the folder permissions for this Radarr connection.');
      if (!result?.ok || !matches(result.data) || !(tmdb ? result.data.movie.root === destination :
        result.data.roots.some(r=>r.path === destination && r.accessible))) {
        error('Refresh Radarr before trying again. This change may have been saved.',true);
        return;
      }
      path = null; view = result.data;
      show('Verified in Radarr · ' + destination);
    }
    host.onclick = e => {
      const command = e.target.closest('[data-mf]')?.dataset.mf;
      if (saving || !command) return;
      const [action,n] = command.split('-');
      if (action === 'refresh') load();
      if (action === 'access') dlg.close();
      if (action === 'browse') load('');
      if (action === 'open') load(view.roots[n].path);
      if (action === 'child') load(view.children[n]);
      if (action === 'up') load(view.parent || '');
      if (action === 'register') review(path);
      if (action === 'root') review(view.roots[n].path);
      if (action === 'back') { chosen = null; if (tmdb) show(); else browse(); }
      if (action === 'save') save();
    };
    load();
  };

  /* Folder settings author a draft. A Radarr rule may refer only to a manager
     root. Processing runs use the workspace's mounted filesystem instead. */
  MQ.pickSettingFolder = async input => {
    if (!input?.isConnected || MQ.caller?.kind !== 'owner' || input.disabled) return;
    const external = input.dataset.col === 'root';
    const manager = input.closest('[data-rowitem]').querySelector('[data-col="manager"]');
    const bound = manager?.value.trim() || '';
    const dlg = MQ.dialog({
      title: external ? 'Choose a Radarr root' : 'Browse mounted folders',
      body: html`<div class="mf" data-settings-picker><p role="status">Reading folders…</p></div>`,
      foot: html`<button type="button" class="mq-btn" data-close>Cancel</button>`,
    });
    const host = $('[data-settings-picker]',dlg.el);
    const draw = content => { host.innerHTML = String(content); };
    const choose = path => {
      if (!path || !input.isConnected || input.disabled || (manager?.value.trim() || '') !== bound) return;
      input.value = path;
      input.dispatchEvent(new Event('input',{bubbles:true}));
      input.dispatchEvent(new Event('change',{bubbles:true}));
      dlg.close();
    };
    const line = (value,text) => html`<button type="button" class="mf-row" data-pick-dir="${value}">${icon('folder','mq-icon')}<code>${text}</code></button>`;
    const fail = () => draw(html`<p role="alert">No folders available. Check the ${external ? 'Radarr connection and manager ID' : 'workspace mounts'} or enter the path manually.</p>`);
    const fetch = (verb,url,body) => MQ.send(verb,url,body,AbortSignal.timeout(25000),{cache:'no-store'}).catch(()=>null);
    if (external) {
      const answer = await fetch('GET','/integrations');
      if (!host.isConnected) return;
      const list = answer?.ok && answer.data?.integrations?.filter(i => i.type === 'radarr' && i.configured !== false && (!bound || i.id === bound));
      if (!list?.length) return fail();
      draw(html`<p>Choose the manager that knows this folder. This fills the setting for review.</p>${list.map((i,n)=>line(n,i.name+' · '+i.id))}`);
      host.onclick = async e => {
        const item = list[e.target.closest('[data-pick-dir]')?.dataset.pickDir];
        if (!item) return;
        draw(html`<p role="status">Reading ${item.name}…</p>`);
        const result = await fetch('POST','/manager-folders/'+encodeURIComponent(item.id)+'/browse',{});
        if (!host.isConnected) return;
        const roots = result?.ok && result.data?.manager === item.id && result.data.kind === 'radarr' && result.data.roots?.filter(r=>r.accessible);
        if (!roots?.length) return fail();
        draw(html`<p>${item.name} · Available root folders</p>${roots.map((r,n)=>line(n,r.path))}`);
        host.onclick = e => {
          const root = roots[e.target.closest('[data-pick-dir]')?.dataset.pickDir];
          if (root) choose(root.path);
        };
      };
      return;
    }
    const mounts = {movie:'Movies', show:'Shows', music:'Music', homevideo:'Home videos', video:'Other videos'};
    const menu = () => {
      draw(html`<p>Choose a mount visible to Singularr. For processing, verify the worker sees the same path.</p>
        ${Object.entries(mounts).map(([k,label])=>line(k,label))}`);
      host.onclick = e => {
        const kind = e.target.closest('[data-pick-dir]')?.dataset.pickDir;
        if (Object.hasOwn(mounts,kind)) browse(kind,'');
      };
    };
    async function browse(kind,relative,prefix='') {
      draw(html`<p role="status">Reading folders…</p>`);
      const result = await fetch('GET','/libraries/folders?'+new URLSearchParams({kind,relative,prefix}));
      if (!host.isConnected) return;
      const f = result?.ok && result.data;
      const path = f?.visible && f.root && (f.relative ? f.root.replace(/\/$/,'')+'/'+f.relative : f.root);
      draw(html`<button type="button" class="mq-btn" data-mounts>All mounts</button>
        ${path ? html`<code>${path}</code>
          <div class="mf-actions">${relative ? html`<button type="button" class="mq-btn" data-up>Up one folder</button>` : ''}
          <button type="button" class="mq-btn mq-btn--primary" data-pick-current>Use this folder</button></div>
          ${f.more || prefix ? html`<div class="mf-actions"><input class="mq-input" aria-label="Folder name starts with" placeholder="Folder name starts with" value="${prefix}"><button type="button" class="mq-btn" data-match>Filter</button></div>` : ''}
          <div class="mf-list">${f.children.map((name,n)=>line(n,name))}</div>` : html`<p role="alert">Mount unavailable. Choose another mount or enter a workspace path manually.</p>`}`);
      host.onclick = e => {
        if (e.target.closest('[data-mounts]')) return menu();
        if (e.target.closest('[data-pick-current]')) return choose(path);
        if (e.target.closest('[data-match]')) return browse(kind,relative,$('input',host).value);
        if (e.target.closest('[data-up]')) return browse(kind,relative.split('/').slice(0,-1).join('/'));
        const child = f?.children?.[e.target.closest('[data-pick-dir]')?.dataset.pickDir];
        if (child) browse(kind,[relative,child].filter(Boolean).join('/'));
      };
    }
    menu();
  };
})();
