/* The folders of a movie or show library whose title is not known, in the library's drawer, those whose title was
   chosen by hand, and the videos that could not be read. A title is found by name and chosen; a folder of extras or home videos is left out. The server
   reads the library again after each choice. */
(() => {
  'use strict';
  const { $, $$, html, raw, fmt } = MQ;
  const FIRST = 20;
  const last = path => path.split('/').filter(Boolean).pop() || path;
  const tmdbOf = id => Number(/^(?:movie|show)-(\d+)$/.exec(id || '')?.[1]) || null;
  /* "Orbit.2020.1080p" and "Orbit (2020) [1080p]" are searched as "Orbit". */
  const wordsOf = folder => {
    const name = last(folder).replace(/[._]+/g, ' ').trim();
    return (/^(.+?)[\s([{-]+(?:19|20)\d\d\b/.exec(name)?.[1] || name.replace(/[[({].*$/, '')).trim() || name;
  };
  const route = library => '/libraries/' + encodeURIComponent(library.id) + '/title-folders';
  const why = r => r.data?.detail || r.data?.title;

  /** Fill `slot` with the library's folders that need or have a choice; nothing when there is none. */
  async function show(slot, library) {
    let all = false, every = false;
    async function read() {
      const r = await MQ.send('GET', route(library));
      if (!slot.isConnected) return;
      if (!r.ok || !Array.isArray(r.data?.folders)) {
        slot.innerHTML = String(html`<h4>Folders without a title</h4><p role="alert">Couldn't load the folders <button type="button" class="mq-link" data-tf-retry>Retry</button></p>`);
        $('[data-tf-retry]', slot).addEventListener('click', read);
        return;
      }
      draw(r.data);
    }
    function row(f, n) {
      const title = f.title ? f.title + (f.year ? ` (${f.year})` : '') : f.chosen ? 'Left out' : f.problem || 'Not matched';
      const can = MQ.live && library.canConfigure;
      return html`<li><span class="tf-name"><b title="${f.folder}">${last(f.folder)}</b><small>${title} · ${MQ.plural(f.files, 'file')}</small></span>
        ${can ? html`<span class="tf-acts"><button type="button" class="mq-btn mq-btn--sm" data-tf-choose="${n}">${f.title ? 'Change' : 'Choose title'}</button>${f.chosen
          ? html`<button type="button" class="mq-btn mq-btn--sm mq-btn--ghost" data-tf-reset="${n}">Match by name</button>`
          : html`<button type="button" class="mq-btn mq-btn--sm mq-btn--ghost" data-tf-skip="${n}">Leave out</button>`}</span>` : ''}</li>`;
    }
    function file(f) {
      const title = f.title ? f.title + (f.year ? ` (${f.year})` : '') : '';
      return html`<li><span class="tf-name"><b title="${f.path}">${last(f.path)}</b><small>${f.problem}</small></span>
        ${f.tmdbId ? html`<a class="mq-link" href="${MQ.to('title', { id: `${library.kind}-${f.tmdbId}`, library: library.id }, { at: 'library' })}">${title || 'Title'}</a>` : ''}</li>`;
    }
    function draw(d) {
      const open = d.folders.filter(f => !f.chosen), chosen = d.folders.filter(f => f.chosen), unread = d.unreadFiles || [];
      if (!open.length && !chosen.length && !unread.length) { slot.replaceChildren(); return; }
      const at = f => d.folders.indexOf(f);
      const few = all ? open : open.slice(0, FIRST);
      slot.innerHTML = String(html`${open.length ? html`<h4>Folders without a title · ${fmt.num(d.unnamed)}</h4>
          <p class="st-fine">Files in these folders are not in the library.</p>
          <ul class="tf-list">${few.map(f => row(f, at(f)))}</ul>
          ${open.length > few.length ? html`<button type="button" class="mq-link" data-tf-all>Show all ${fmt.num(open.length)}</button>` : ''}
          ${all && d.unnamed > open.length ? html`<p class="st-fine">First ${fmt.num(open.length)} of ${fmt.num(d.unnamed)} listed</p>` : ''}` : ''}
        ${chosen.length ? html`<h4>Titles chosen by hand</h4><ul class="tf-list">${chosen.map(f => row(f, at(f)))}</ul>` : ''}
        ${unread.length ? html`<h4>Files that cannot be read · ${fmt.num(d.unread)}</h4>
          <p class="st-fine">Search for new files, or check who may read them.</p>
          <ul class="tf-list">${(every ? unread : unread.slice(0, FIRST)).map(file)}</ul>
          ${!every && unread.length > FIRST ? html`<button type="button" class="mq-link" data-tf-every>Show all ${fmt.num(unread.length)}</button>` : ''}
          ${every && d.unread > unread.length ? html`<p class="st-fine">First ${fmt.num(unread.length)} of ${fmt.num(d.unread)} listed</p>` : ''}` : ''}<p role="alert" data-tf-alert></p>`);
      $('[data-tf-all]', slot)?.addEventListener('click', () => { all = true; draw(d); });
      $('[data-tf-every]', slot)?.addEventListener('click', () => { every = true; draw(d); });
      const put = async (f, body, button) => {
        button.disabled = true;
        const r = await MQ.send('PUT', route(library), { folder: f.folder, ...body });
        if (!slot.isConnected) return;
        if (r.ok) { MQ.toast(body.ignore ? 'Folder left out' : 'Folder matched by name again', 'ok'); read(); return; }
        button.disabled = false;
        $('[data-tf-alert]', slot).textContent = why(r) || "Couldn't save the choice";
      };
      $$('[data-tf-skip]', slot).forEach(b => b.addEventListener('click', () => put(d.folders[b.dataset.tfSkip], { ignore: true }, b)));
      $$('[data-tf-reset]', slot).forEach(b => b.addEventListener('click', () => put(d.folders[b.dataset.tfReset], {}, b)));
      $$('[data-tf-choose]', slot).forEach(b => b.addEventListener('click', () => choose(library, d.folders[b.dataset.tfChoose], read)));
    }
    await read();
  }

  /** The title of one folder, found by name. */
  function choose(library, folder, done) {
    let seq = 0, timer = 0, picked = null, sending = false;
    const dlg = MQ.dialog({
      title: 'Choose title', wide: true, canClose: () => !sending,
      body: html`<p class="tf-path"><code>${folder.folder}</code></p>
        <label class="mq-field"><span class="mq-label">Title</span><input class="mq-input" type="search" data-tf-words value="${wordsOf(folder.folder)}" autocomplete="off"></label>
        <div data-tf-found aria-live="polite"></div><p role="alert" data-tf-said></p>`,
      foot: html`<button type="button" class="mq-btn" data-close>Cancel</button><span class="mq-spacer"></span><button type="button" class="mq-btn mq-btn--primary" data-tf-save disabled>Save title</button>`,
      onClose: () => { seq = -1; clearTimeout(timer); },
    });
    const box = $('[data-tf-found]', dlg.el), save = $('[data-tf-save]', dlg.el), words = $('[data-tf-words]', dlg.el);
    async function search() {
      if (seq < 0) return;
      const mine = ++seq, q = words.value.trim();
      picked = null;
      save.disabled = true;
      if (!q) { box.replaceChildren(); return; }
      box.setAttribute('aria-busy', 'true');
      let r = null;
      try { r = await MQ.fetchJson('/search?q=' + encodeURIComponent(q), { tries: 1 }); } catch { /* Said below. */ }
      if (mine !== seq) return;
      box.removeAttribute('aria-busy');
      if (!r) {
        box.innerHTML = String(html`<p role="alert">Couldn't search titles <button type="button" class="mq-link" data-tf-again>Retry</button></p>`);
        $('[data-tf-again]', box).addEventListener('click', search);
        return;
      }
      const seen = new Set();
      const found = [...(r.library || []), ...(r.titles || [])].filter(t => t.kind === library.kind && tmdbOf(t.id) && !seen.has(t.id) && seen.add(t.id)).slice(0, 12);
      box.innerHTML = String(found.length ? html`<fieldset class="tf-titles"><legend class="sr">Title</legend>${found.map(t => html`<label><input type="radio" name="tf-title" value="${t.id}">
          ${MQ.art(t.poster, 'w92', '')}<span><b>${t.title}</b><small>${t.year || ''}</small></span></label>`)}</fieldset>` : html`<p>No results</p>`);
    }
    words.addEventListener('input', () => { clearTimeout(timer); timer = setTimeout(search, 350); });
    box.addEventListener('change', e => { picked = tmdbOf(e.target.value); save.disabled = !picked; });
    save.addEventListener('click', async () => {
      sending = true;
      save.disabled = true;
      const r = await MQ.send('PUT', route(library), { folder: folder.folder, tmdbId: picked });
      sending = false;
      if (!r.ok) { $('[data-tf-said]', dlg.el).textContent = why(r) || "Couldn't save the title"; save.disabled = false; return; }
      dlg.close();
      MQ.toast('Title saved', 'ok');
      done();
    });
    search();
  }

  MQ.titleFolders = { show };
})();
