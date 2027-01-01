/* What the people who request are told: the section of Settings > Notifications that holds the owner's rules
   (GET and PUT /api/v1/requests/letters), the letter as it would go (POST .../preview) and a test (POST .../test).
   The server names the kinds of update, the looks and the fields, so a new one needs no change here. The preview is
   the server's own page in a frame that runs nothing. A redraw of the panel around it keeps unsaved changes. The demo
   shows data/request-mail.json and saves nothing.

   MQ.requestMail = { panel(slot, addServer) } */
(() => {
  'use strict';
  const { html, raw, icon, $, $$ } = MQ;
  const WORDS = [['subject', 'Subject', 200], ['heading', 'Heading', 120], ['message', 'Message', 1000]];
  const OWN = 'own';
  const MAX_FILE = 64 * 1024;
  const WIDTH = { phone: 375, computer: 660 };

  let view = null;
  let draft = null;
  let host = null;
  let addServer = null;
  let kind = 'available';
  let size = 'computer';
  let scheme = 'light';
  let turn = 0;
  let timer = 0;
  let sample = null;

  const problem = r => r.data?.detail || r.data?.title || (r.status ? `Status ${r.status}` : 'No answer');
  const said = w => Object.fromEntries(WORDS.map(([k]) => [k, (w?.[k] || '').trim()]).filter(([, v]) => v));
  const plain = r => ({
    revision: r.revision, server: r.server ?? null, letters: [...r.letters].sort(), notices: [...r.notices].sort(), look: r.look,
    ownHtml: (r.ownHtml || '').trim() ? r.ownHtml : null,
    words: Object.fromEntries(Object.keys(r.words || {}).sort().map(k => [k, said(r.words[k])]).filter(([, w]) => Object.keys(w).length)),
  });
  const dirty = () => !!draft && JSON.stringify(plain(draft)) !== JSON.stringify(plain(view.rules));
  const kindOf = id => view.kinds.find(k => k.id === id);

  async function load() {
    if (!MQ.live) { sample = await MQ.data('request-mail.json'); return sample.view; }
    const r = await MQ.send('GET', '/requests/letters');
    if (r.ok && r.data?.rules) return r.data;
    throw new Error(problem(r));
  }

  async function panel(slot, add) {
    const kept = dirty() ? draft : null;
    host = slot;
    addServer = add;
    try { view = await load(); } catch (e) {
      slot.innerHTML = String(MQ.callout("Couldn't load what people are told", String(e.message || e), 'bad', html`<button type="button" class="mq-btn mq-btn--sm" data-rm-retry>${icon('refresh', 'mq-icon--sm')}Retry</button>`));
      $('[data-rm-retry]', slot).addEventListener('click', () => panel(slot, add));
      return;
    }
    draft = kept || structuredClone(view.rules);
    if (!kindOf(kind)) kind = view.kinds[0].id;
    draw();
  }

  /* ------------------------------------------------------------------ parts */
  const people = p => MQ.join([
    `${MQ.plural(p.reached, 'person', 'people')} ${p.reached === 1 ? 'gets' : 'get'} email`,
    p.waiting && `${p.waiting} after the next sign-in`,
    p.choseNone && `${p.choseNone} chose none`,
  ], ' · ');

  const servers = () => {
    const list = view.servers;
    if (!list.length) {
      return html`<div class="rm-server"><p>Email needs a mail server. Add an email channel, then choose it here.</p>
        <button type="button" class="mq-btn" data-rm-add${MQ.live ? '' : MQ.off()}>${icon('plus', 'mq-icon--sm')}Add email channel</button></div>`;
    }
    return html`<div class="rm-server"><label for="rm-server">Send email with</label>
      <select class="mq-select" id="rm-server"><option value="">Nothing: no email</option>${list.map(s =>
        html`<option value="${s.id}"${raw(s.id === draft.server ? ' selected' : '')}${raw(s.on || s.id === draft.server ? '' : ' disabled')}>${s.name} · ${s.from}${s.on ? '' : ' (off)'}</option>`)}</select>
      <small>The address of each person comes with their Plex sign-in. They choose what they get under Updates.</small>
      <p class="st-err" data-rm-err="server" role="alert"></p></div>`;
  };

  const box = (list, k, on, name) => html`<input type="checkbox" class="mq-check" data-rm-tell="${list}" value="${k.id}" aria-label="${k.label}: ${name}"${raw(draft[list].includes(k.id) ? ' checked' : '')}${raw(on ? '' : ' disabled')}>`;
  const told = () => html`<table class="rm-told"><thead><tr><th scope="col">Tell them when</th><th scope="col">Email</th><th scope="col">Device</th></tr></thead>
    <tbody>${view.kinds.map(k => html`<tr${raw(k.id === kind ? ' data-on' : '')}><th scope="row"><button type="button" data-rm-kind="${k.id}" aria-pressed="${k.id === kind}">${k.label}${Object.keys(said(draft.words[k.id])).length ? html`<small>Your words</small>` : ''}</button></th>
      <td>${box('letters', k, !!draft.server, 'email')}</td><td>${box('notices', k, true, 'device')}</td></tr>`)}</tbody></table>`;

  const looks = () => MQ.seg([...view.looks.map(l => ({ id: l.id, label: l.label })), { id: OWN, label: 'Your own' }], draft.look, v => {
    draft.look = v;
    if (v === OWN && !draft.ownHtml) draft.ownHtml = view.looks[0].html;
    drawOwn();
    changed();
  }, 'Look');

  function drawOwn() {
    const el = $('[data-rm-own]', host);
    el.hidden = draft.look !== OWN;
    if (el.hidden) { el.replaceChildren(); return; }
    el.innerHTML = String(html`<div class="rm-own-head"><label for="rm-html">Template (HTML)</label><span class="mq-spacer"></span>
        <button type="button" class="mq-btn mq-btn--sm" data-rm-file>${icon('download', 'mq-icon--sm')}Load a file</button>
        <select class="mq-select mq-select--sm" data-rm-from aria-label="Start again from a look"><option value="">Start again from</option>${view.looks.map(l => html`<option value="${l.id}">${l.label}</option>`)}</select>
        <input type="file" accept=".html,.htm,text/html" hidden data-rm-pick></div>
      <textarea class="mq-textarea" id="rm-html" rows="12" spellcheck="false" autocapitalize="off"></textarea>
      <p class="st-err" data-rm-err="ownHtml" role="alert"></p>
      <details class="rm-fields"><summary>Fields</summary><dl>${view.fields.map(f => html`<div><dt><code>{{${f.name}}}</code></dt><dd>${f.about}</dd></div>`)}</dl>
        <p>Text between <code>{{#poster}}</code> and <code>{{/poster}}</code> shows only when there is a poster. This works with every field. Scripts, forms and frames are refused.</p></details>`);
    $('#rm-html', el).value = draft.ownHtml || '';
  }

  function drawWords() {
    const k = kindOf(kind);
    const w = draft.words[kind] || {};
    const shipped = { subject: `${w.heading || k.heading}: {{title}}`, heading: k.heading, message: k.message };
    $('[data-rm-words]', host).innerHTML = String(html`<h4>Words for “${k.label}”</h4>
      ${WORDS.map(([key, label, max]) => html`<div class="rm-word"><label for="rm-${key}">${label}</label>${key === 'message'
        ? html`<textarea class="mq-textarea" id="rm-${key}" data-rm-word="${key}" rows="2" maxlength="${max}" placeholder="${shipped[key]}">${w[key] || ''}</textarea>`
        : html`<input class="mq-input" id="rm-${key}" data-rm-word="${key}" maxlength="${max}" placeholder="${shipped[key]}" value="${w[key] || ''}">`}
        <p class="st-err" data-rm-err="words.${kind}.${key}" role="alert"></p></div>`)}
      <p class="rm-hint">Empty is the text shown. Add ${view.fields.filter(f => f.inWords).map(f => html`<button type="button" class="mq-chip" data-rm-field="${f.name}" data-tip="${f.about}">${f.name}</button>`)}</p>`);
  }

  function draw() {
    const off = MQ.live ? '' : MQ.off();
    const on = !!draft.server;
    host.innerHTML = String(html`<section class="mq-panel rm" aria-label="People who request">
      <div class="mq-panel-head"><h3>${MQ.requestSiteHome() ? 'Email and devices' : 'People who request'}</h3>${MQ.stateDot(on ? 'ok' : 'declined', on ? 'Email on' : 'Email off')}<span class="mq-spacer"></span>${on ? html`<span class="mq-count">${people(view.people)}</span>` : ''}</div>
      <div class="mq-panel-body rm-body">
        <div class="rm-rules">${servers()}<div data-rm-told>${told()}</div></div>
        <div class="rm-letter"><div class="rm-looks"><h4>Email</h4><span data-rm-looks></span></div>
          <div data-rm-own hidden></div>
          <div class="rm-shown"><div class="rm-bar"><p data-rm-subject></p><span data-rm-size></span><span data-rm-scheme></span></div>
            <div class="rm-frame" data-rm-frame></div><p class="st-err" data-rm-err="preview" role="alert"></p></div>
          <div data-rm-words></div></div>
      </div>
      <div class="mq-panel-foot rm-foot"><button type="button" class="mq-btn" data-rm-test${off}>${icon('bolt', 'mq-icon--sm')}Send a test</button><span class="rm-note" data-rm-note role="status"></span><span class="mq-spacer"></span>
        <button type="button" class="mq-btn mq-btn--ghost" data-rm-discard hidden>Discard</button><button type="button" class="mq-btn mq-btn--primary" data-rm-save${off}>${icon('check', 'mq-icon--sm')}Save</button></div></section>`);
    $('[data-rm-looks]', host).replaceChildren(looks());
    $('[data-rm-size]', host).replaceChildren(MQ.seg([{ id: 'computer', label: 'Computer' }, { id: 'phone', label: 'Phone' }], size, v => { size = v; fit(); }, 'Width'));
    $('[data-rm-scheme]', host).replaceChildren(MQ.seg([{ id: 'light', label: 'Light' }, { id: 'dark', label: 'Dark' }], scheme, v => { scheme = v; preview(); }, 'Colors'));
    drawOwn();
    drawWords();
    wire(host.firstElementChild);
    changed(true);
  }

  /* ---------------------------------------------------------------- preview */
  /* The page at the width of its reader, made smaller to fit. Its height is its own: nothing in it scrolls. */
  function fit() {
    const box = $('[data-rm-frame]', host), frame = box && $('iframe', box);
    const page = frame?.contentDocument?.documentElement;
    if (!page) return;
    const width = WIDTH[size], scale = Math.min(1, box.clientWidth / width);
    frame.style.inlineSize = `${width}px`;
    frame.style.blockSize = '0';
    const height = Math.max(120, page.scrollHeight);
    frame.style.blockSize = `${height}px`;
    frame.style.transform = `scale(${scale})`;
    frame.style.marginInlineStart = `${Math.max(0, (box.clientWidth - width * scale) / 2)}px`;
    box.style.blockSize = `${Math.ceil(height * scale)}px`;
  }

  function show(letter) {
    const box = $('[data-rm-frame]', host);
    let frame = $('iframe', box);
    if (!frame) {
      /* Same origin so that its height can be read. Without allow-scripts nothing in it runs. */
      frame = MQ.el('<iframe title="The email as it is sent" sandbox="allow-same-origin" tabindex="-1" inert></iframe>');
      frame.addEventListener('load', () => { fit(); for (const i of frame.contentDocument?.images || []) if (!i.complete) i.addEventListener('load', fit, { once: true }); });
      box.replaceChildren(frame);
    }
    frame.srcdoc = letter.html;
    $('[data-rm-subject]', host).innerHTML = String(html`<small>Subject</small> <b>${letter.subject}</b>`);
  }

  async function preview() {
    const mine = ++turn;
    if (!MQ.live) { show(sample.previews[`${draft.look === OWN ? view.looks[0].id : draft.look}-${scheme}`]); return; }
    const r = await MQ.send('POST', '/requests/letters/preview', letter({ dark: scheme === 'dark' }));
    if (mine !== turn || !host?.isConnected) return;
    if (r.status === 422) { errors(r.data?.errors); return; }
    errors({});
    if (r.ok) show(r.data);
    else $('[data-rm-err="preview"]', host).textContent = problem(r);
  }

  const letter = more => ({ kind, look: draft.look, ownHtml: draft.look === OWN ? draft.ownHtml || '' : null, words: said(draft.words[kind]), ...more });

  function errors(list) {
    $$('[data-rm-err]', host).forEach(x => { x.textContent = ''; });
    for (const [key, why] of Object.entries(list || {})) {
      const at = $(`[data-rm-err="${CSS.escape(key)}"]`, host);
      if (at) at.textContent = why;
      else $('[data-rm-note]', host).textContent = why;
    }
  }

  function changed(first) {
    const now = dirty();
    $('[data-rm-discard]', host).hidden = !now;
    if (MQ.live) $('[data-rm-save]', host).disabled = !now;
    $('[data-rm-note]', host).textContent = now ? 'Unsaved changes' : '';
    clearTimeout(timer);
    timer = setTimeout(preview, first ? 0 : 350);
  }

  /* ---------------------------------------------------------------- actions */
  async function save(button) {
    button.disabled = true;
    const r = await MQ.send('PUT', '/requests/letters', plain(draft));
    if (!host?.isConnected) return;
    button.disabled = false;
    if (r.status === 422) {
      /* A fault in the words of another kind: show that kind. */
      const other = Object.keys(r.data?.errors || {}).map(k => /^words\.(\w+)\./.exec(k)?.[1]).find(k => k && k !== kind);
      if (other) pick(other);
      errors(r.data?.errors);
      return;
    }
    if (!r.ok || r.data !== true) { MQ.toast(html`Not saved <span class="muted">${problem(r)}</span>`, 'bad'); return; }
    draft = null;
    await panel(host, addServer);
    MQ.toast('Saved', 'ok');
  }

  async function test(button) {
    if (!draft.server) { errors({ server: 'Choose a mail server first.' }); return; }
    button.disabled = true;
    const r = await MQ.send('POST', '/requests/letters/test', letter({ server: draft.server }));
    if (!host?.isConnected) return;
    button.disabled = false;
    if (r.status === 422) { errors(r.data?.errors); return; }
    const t = r.data || {};
    if (r.ok && t.ok) MQ.toast('Test sent to the channel’s recipients', 'ok');
    else MQ.toast(html`Test not sent <span class="muted">${r.ok ? t.detail : problem(r)}</span>`, 'bad');
  }

  function pick(id) {
    kind = id;
    redrawTold();
    drawWords();
    changed();
  }

  function redrawTold() {
    const at = document.activeElement?.dataset?.rmKind;
    $('[data-rm-told]', host).innerHTML = String(told());
    if (at) $(`[data-rm-kind="${at}"]`, host)?.focus();
  }

  async function take(file) {
    if (!file) return;
    if (file.size > MAX_FILE) { errors({ ownHtml: 'The file is larger than 64 KB. Link images instead of embedding them.' }); return; }
    draft.ownHtml = await file.text();
    drawOwn();
    changed();
  }

  function wire(el) {
    el.addEventListener('click', e => {
      const b = e.target.closest('button');
      if (!b || b.disabled || b.getAttribute('aria-disabled') === 'true') return;
      if (b.dataset.rmKind) pick(b.dataset.rmKind);
      else if (b.dataset.rmField) insert(b.dataset.rmField);
      else if (b.matches('[data-rm-file]')) $('[data-rm-pick]', el).click();
      else if (b.matches('[data-rm-add]')) addServer?.();
      else if (b.matches('[data-rm-save]')) save(b);
      else if (b.matches('[data-rm-test]')) test(b);
      else if (b.matches('[data-rm-discard]')) { draft = structuredClone(view.rules); draw(); }
    });
    el.addEventListener('change', e => {
      const t = e.target;
      if (t.dataset.rmTell) {
        const set = new Set(draft[t.dataset.rmTell]);
        if (t.checked) set.add(t.value); else set.delete(t.value);
        draft[t.dataset.rmTell] = [...set];
        changed();
      } else if (t.id === 'rm-server') {
        draft.server = t.value ? Number(t.value) : null;
        redrawTold();
        changed();
      } else if (t.matches('[data-rm-pick]')) { take(t.files[0]); t.value = ''; }
      else if (t.matches('[data-rm-from]') && t.value) { draft.ownHtml = view.looks.find(l => l.id === t.value).html; drawOwn(); changed(); }
    });
    el.addEventListener('input', e => {
      const t = e.target;
      if (t.id === 'rm-html') { draft.ownHtml = t.value; changed(); }
      else if (t.dataset.rmWord) {
        draft.words[kind] = { ...draft.words[kind], [t.dataset.rmWord]: t.value };
        changed();
      }
    });
    el.addEventListener('focusin', e => { if (e.target.dataset.rmWord) last = e.target; });
    new ResizeObserver(() => { if (host?.isConnected) fit(); }).observe($('[data-rm-frame]', el));
  }

  /* A field goes where the cursor was, or into the message. */
  let last = null;
  function insert(name) {
    const into = last?.isConnected ? last : $('[data-rm-word="message"]', host);
    into.setRangeText(`{{${name}}}`, into.selectionStart, into.selectionEnd, 'end');
    into.focus();
    into.dispatchEvent(new Event('input', { bubbles: true }));
  }

  addEventListener('beforeunload', e => { if (host?.isConnected && dirty()) { e.preventDefault(); e.returnValue = ''; } });

  MQ.requestMail = { panel };
})();
