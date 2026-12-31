/* Naming conventions (docs/profiles.md, Naming): a template per kind of name, built from tokens with
   literal text between them. Each template has its presets, the token picker, and the live preview on
   the library's own files: the name now beside the name the template gives, and how many names do not
   match. Reads GET /api/v1/naming; previews with POST /api/v1/naming/preview as the person types (one
   request at a time per template; a large library is checked on a sample, or in parts on Check all);
   saves with PUT /api/v1/naming/<kind>. A preview that fails says why under its field. With no file of a
   kind in the library, the preview names the product's sample titles. Each template has its colon rule
   (what a colon in a title becomes in the name, by the managers' five rules): it is previewed and saved
   with the template, and a manager's preset brings the manager's own. MQ.naming.draw(view, ctx) is
   called by pages/rules.js. */
(() => {
  'use strict';
  const { html, raw, fmt, $, $$ } = MQ;
  const BLOCKS = [['Movies', ['movieFolder', 'movieFile']], ['Shows', ['seriesFolder', 'seasonFolder', 'episodeFile']]];
  /* How long a preview may take before it counts as timed out. */
  const WAIT = 20000;
  /* What a colon in a title becomes, by the managers' own rules. */
  const COLONS = [['smart', 'Smart'], ['delete', 'Remove'], ['dash', 'Dash'], ['spaceDash', 'Space dash'], ['spaceDashSpace', 'Space dash space']];
  /* Whether a template writes a title or an edition, the values that hold colons: without one (a season
     folder) the colon rule changes no name, and is neither shown nor compared. */
  const titled = template => /Title|Edition/.test(template);

  /* Why a preview got no answer it can show, in a few words, with its way on (`act`) and the technical
     detail for the tooltip. `r` is MQ.send's {ok, status, data} with `late` when it ran out of time. */
  const failure = r => {
    if (r.late || [408, 504, 522, 524].includes(r.status)) return { text: 'Preview timed out', tip: `No answer in ${WAIT / 1000} s`, act: 'retry' };
    /* A redirect (status 0, no body) or a page in place of JSON is a sign-in gate asking for a new session. */
    if (r.status === 401 || (r.status === 0 && !r.data) || (r.ok && !r.data)) return { text: 'Session expired', act: 'signin' };
    if (r.status === 0) return { text: "Couldn't reach the server", tip: r.data?.detail || 'Network error', act: 'retry' };
    if (r.status === 429) return { text: 'Server busy', tip: 'Too many previews at once', act: 'retry' };
    if ([400, 404, 422].includes(r.status) && r.data?.detail) return { text: 'Template not accepted', tip: r.data.detail };
    if (r.data?.code === 'singularr.database') return { text: "Couldn't read the library", tip: r.data.title, act: 'retry' };
    if ([502, 503, 520, 521, 523].includes(r.status) && !r.data?.code) return { text: "Couldn't reach the server", tip: `Server error ${r.status}`, act: 'retry' };
    return { text: 'Server error', tip: [`Server error ${r.status}`, r.data?.detail].filter(Boolean).join(': '), act: 'retry' };
  };

  async function draw(view) {
    const data = MQ.live ? await MQ.api('/naming') : await MQ.maybe('naming.json');
    if (!data) { view.innerHTML = String(MQ.empty("Couldn't load Naming", '', 'alert')); return; }
    const editable = MQ.live && data.editable === true;
    const byKind = Object.fromEntries((data.conventions || []).map(c => [c.kind, c]));
    const presets = data.presets || [];
    const tokensFor = kind => (data.tokens || []).filter(t => (t.kinds || []).includes(kind));

    const panel = kind => {
      const c = byKind[kind] || { kind, label: kind, template: '' };
      const colon = c.colon || 'smart';
      /* A manager's preset is its format with its colon rule; Singularr's presets name no rule. */
      const fits = p => p.templates?.[kind] === c.template && (!titled(c.template) || p.colon == null || p.colon === colon);
      return html`<section class="mq-panel rl-name-panel" data-kind="${kind}">
        <div class="mq-panel-head"><h3>${c.label}</h3>
          <select class="mq-select rl-sel rl-preset" aria-label="Preset"${raw(editable ? '' : ' disabled')}>
            <option value="">Custom</option>${presets.filter(p => p.templates?.[kind] != null).map(p => html`<option value="${p.id}"${raw(fits(p) ? ' selected' : '')}${raw(p.dropped?.length ? ` title="${MQ.esc(`Left out: ${p.dropped.join(' ')}`)}"` : '')}>${p.label}</option>`)}</select>
          <span class="rl-dirty" hidden>Unsaved changes</span><span class="mq-spacer"></span>
          ${editable ? html`<button type="button" class="mq-btn mq-btn--sm mq-btn--primary" data-save-name>Save</button>` : html`<button type="button" class="mq-btn mq-btn--sm mq-btn--primary" aria-disabled="true" data-tip="Not available">Save</button>`}</div>
        <div class="mq-panel-body rl-qbody">
          <input class="mq-input mono rl-template" value="${c.template}" aria-label="${c.label} template" spellcheck="false" maxlength="1024"${raw(editable ? '' : ' readonly')}>
          <div class="rl-tokens">${tokensFor(kind).map(t => html`<button type="button" class="mq-chip mono" data-token="{${t.token}}" data-tip="${t.label}"${raw(editable ? '' : ' aria-disabled="true"')}>{${t.token}}</button>`)}</div>
          <div class="rl-row" data-colon-row${raw(titled(c.template) ? '' : ' hidden')}><label class="rl-row-label" for="rl-colon-${kind}">Colon in a title</label>
            <select class="mq-select rl-sel rl-colon" id="rl-colon-${kind}"${raw(editable ? '' : ' disabled')}>${COLONS.map(([id, label]) => html`<option value="${id}"${raw(id === colon ? ' selected' : '')}>${label}</option>`)}</select></div>
          <p class="rl-note" data-read hidden></p>
          <div class="rl-error rl-why" data-warn role="status" hidden></div>
          <p class="rl-note" data-note hidden>Sample titles</p>
          <ul class="rl-names" data-names></ul>
          <div class="rl-check" data-check hidden>
            <details class="rl-differ"><summary><span data-count></span></summary><ul class="rl-names" data-differ></ul></details>
            <button type="button" class="mq-btn mq-btn--sm" data-all hidden>Check all</button>
          </div>
        </div></section>`;
    };
    view.innerHTML = String(html`${BLOCKS.map(([title, kinds]) => html`<section class="rl-block"><h2 class="rl-block-title">${title}</h2><div class="rl-naming">${kinds.map(panel)}</div></section>`)}`);

    /* A name of the library: the name now beside the name by the template. A sample title has no name now. */
    const line = n => n.current == null
      ? html`<li class="rl-name-line" data-sample>
      <span class="rl-name-title">${n.title}</span>
      <span class="rl-name-next mono" data-tip="Name by the template">${n.result}</span></li>`
      : html`<li class="rl-name-line" data-match="${n.matches ? 1 : 0}">
      <span class="rl-name-title">${n.title}</span>
      <span class="rl-name-now mono" data-tip="Name now">${n.current}</span>
      <span class="rl-name-next mono" data-tip="Name by the template">${n.matches ? html`<span class="muted">Same</span>` : n.result}</span></li>`;

    for (const box of $$('[data-kind]', view)) {
      const kind = box.dataset.kind;
      const input = $('.rl-template', box);
      const warn = $('[data-warn]', box);
      const note = $('[data-note]', box);
      const list = $('[data-names]', box);
      const check = $('[data-check]', box);
      const all = $('[data-all]', box);
      const colonSel = $('.rl-colon', box);
      const saved = input.value;
      const savedColon = colonSel.value;
      let timer = null;
      /* One request in flight per template. A preview asked for while one is out is sent when that one is
         back, with the template as it is then; the answer to an older template is not shown. */
      let busy = false; let queued = false;
      /* The last preview shown, and the count of walks started (a walk stops when another starts). */
      let shown = null; let walks = 0;

      const ask = async body => {
        const stop = new AbortController();
        const late = setTimeout(() => stop.abort(), WAIT);
        busy = true;
        const r = await MQ.send('POST', '/naming/preview', body, stop.signal, { redirect: 'manual' });
        busy = false;
        clearTimeout(late);
        return { ...r, late: stop.signal.aborted };
      };
      /* The reasons under the field, each with its way on: Retry (`fresh` asks the managers again rather
         than taking what is kept), Sign in, or Retry of a save. */
      const ACTS = { retry: ['data-again', 'Retry'], fresh: ['data-again="fresh"', 'Retry'], signin: ['data-signin', 'Sign in'], save: ['data-save-name', 'Retry'] };
      const why = lines => {
        const focused = warn.contains(document.activeElement);
        warn.hidden = !lines.length;
        warn.innerHTML = String(html`${lines.map(l => html`<p${raw(l.tip ? ` data-tip="${MQ.esc(l.tip)}"` : '')}${raw(l.quiet ? ' data-quiet' : '')}>${l.text} ${ACTS[l.act] ? html`<button type="button" class="mq-btn mq-btn--sm" ${raw(ACTS[l.act][0])}>${ACTS[l.act][1]}</button>` : ''}</p>`)}`);
        /* A pressed Retry is replaced with the line: the focus goes to the new one, else back to the field. */
        if (focused) ($('button', warn) || input).focus();
      };
      const count = m => {
        const part = m.checked < m.total;
        $('[data-count]', box).textContent = `Does not match: ${fmt.num(m.count)} of ${fmt.num(m.checked)}${part ? ' checked' : ''}`;
        $('[data-differ]', box).innerHTML = String(html`${(m.items || []).map(line)}`);
        all.hidden = !part;
        all.textContent = `Check all ${fmt.num(m.total)}`;
        check.hidden = false;
      };
      const show = r => {
        if (!r.ok || !Array.isArray(r.data?.items)) {
          shown = null;
          why([failure(r)]);
          note.hidden = true; check.hidden = true;
          list.innerHTML = '';
          return;
        }
        const d = r.data;
        shown = d;
        const lines = [];
        if ((d.unknown || []).length) lines.push({ text: `Not a token: ${d.unknown.map(u => `{${u}}`).join(', ')}` });
        for (const u of d.formats?.unread || []) lines.push({ text: `Couldn't read custom formats from ${u.name || u.id}`, act: 'fresh' });
        /* Formats from an older answer: the names use them, and the line says when they were read. */
        for (const u of d.formats?.old || []) lines.push({ text: `Custom formats from ${u.name || u.id}, read ${fmt.rel(u.readAt)}`, act: 'fresh', quiet: true });
        why(lines);
        note.hidden = d.source !== 'samples';
        list.innerHTML = String(d.items.length ? html`${d.items.map(line)}` : html`<li class="muted">No files</li>`);
        if (d.source === 'samples' || !d.mismatches?.total) check.hidden = true;
        else count({ ...d.mismatches });
      };
      const paint = async (fresh = false) => {
        clearTimeout(timer);
        if (!MQ.live) { list.innerHTML = String(html`<li class="muted">Not available</li>`); check.hidden = true; return; }
        if (busy) { queued = true; return; }
        queued = false; walks += 1;
        const template = input.value; const colon = colonSel.value;
        const r = await ask({ kind, template, colon, limit: 8, ...(fresh === true ? { fresh: true } : {}) });
        if (queued || input.value !== template || colonSel.value !== colon) { paint(); return; }
        show(r);
      };
      /* Check all: the whole library a part at a time, in order, each part after the last one read. */
      const walk = async () => {
        if (busy || !shown?.mismatches) return;
        const template = input.value; const colon = colonSel.value;
        /* A template or a colon rule changed within the pause before its preview is previewed first. */
        if (shown.template !== template.trim() || (shown.colon ?? colon) !== colon) { paint(); return; }
        const mine = ++walks;
        const m = { count: 0, checked: 0, total: shown.mismatches.total, items: [] };
        all.setAttribute('aria-disabled', 'true'); all.dataset.tip = 'Checking';
        let after = 0;
        while (after != null) {
          const r = await ask({ kind, template, colon, limit: 1, after });
          if (mine !== walks || queued || input.value !== template || colonSel.value !== colon) break;
          const part = r.ok ? r.data?.mismatches : null;
          if (!part) { why([failure(r)]); break; }
          /* A part read without a manager's custom formats would be counted on other names: the walk stops. */
          const unread = r.data.formats?.unread || [];
          if (unread.length) { why(unread.map(u => ({ text: `Couldn't read custom formats from ${u.name || u.id}`, act: 'fresh' }))); break; }
          m.count += part.count; m.checked += part.checked;
          m.items = m.items.concat(part.items || []).slice(0, 50);
          after = part.next ?? null;
          if (after == null) m.total = m.checked;
          count(m);
        }
        all.removeAttribute('aria-disabled'); delete all.dataset.tip;
        if (queued || input.value !== template || colonSel.value !== colon) paint();
      };
      /* A manager's naming in use that is an older answer (the manager did not answer now) says when it was read;
         one that writes colons with a text of its own says that Smart stands in. */
      const read = () => {
        const p = presets.find(x => x.id === $('.rl-preset', box).value);
        const line = $('[data-read]', box);
        const said = [p?.readAt ? `${p.label}, read ${fmt.rel(p.readAt)}` : '', p?.colonUnmatched ? 'This manager has its own colon text, so Smart is used' : ''].filter(Boolean);
        line.hidden = !said.length;
        line.textContent = said.join('. ');
      };
      const changed = () => {
        const names = titled(input.value);
        $('[data-colon-row]', box).hidden = !names;
        $('.rl-dirty', box).hidden = input.value === saved && colonSel.value === savedColon;
        const p = presets.find(x => x.templates?.[kind] === input.value && (!names || x.colon == null || x.colon === colonSel.value));
        $('.rl-preset', box).value = p ? p.id : '';
        read();
        clearTimeout(timer); timer = setTimeout(paint, 400);
      };
      let caret = input.value.length;
      input.addEventListener('input', changed);
      input.addEventListener('keyup', () => { caret = input.selectionStart ?? input.value.length; });
      input.addEventListener('click', () => { caret = input.selectionStart ?? input.value.length; });
      $('.rl-preset', box).addEventListener('change', e => {
        const p = presets.find(x => x.id === e.target.value); if (!p) return;
        input.value = p.templates?.[kind] || input.value; caret = input.value.length;
        /* A manager's preset brings its colon rule; with one of Singularr's the rule chosen stays. */
        if (p.colon) colonSel.value = p.colon;
        changed();
      });
      /* A choice is previewed at once: nothing more is being typed. */
      colonSel.addEventListener('change', () => { changed(); paint(); });
      box.addEventListener('click', async e => {
        const again = e.target.closest('[data-again]');
        if (again) { paint(again.dataset.again === 'fresh'); return; }
        if (e.target.closest('[data-all]')) { if (all.getAttribute('aria-disabled') !== 'true') walk(); return; }
        const t = e.target.closest('[data-token]');
        if (t && editable) {
          const i = Math.min(caret, input.value.length);
          input.value = input.value.slice(0, i) + t.dataset.token + input.value.slice(i);
          caret = i + t.dataset.token.length;
          input.focus(); input.setSelectionRange(caret, caret); changed();
          return;
        }
        if (e.target.closest('[data-save-name]') && editable) {
          const preset = $('.rl-preset', box).value || null;
          const r = await MQ.send('PUT', `/naming/${encodeURIComponent(kind)}`, { template: input.value, preset, colon: colonSel.value });
          if (!r.ok) {
            /* A manager whose naming the save needs did not answer: nothing was saved. */
            const managers = (r.data?.managers || []).map(m => m.name || m.id).join(', ');
            why([r.data?.code === 'singularr.manager_unanswered' ? { text: `Couldn't save: no answer from ${managers}`, act: 'save' } : { text: r.data?.detail || "Couldn't save" }]);
            return;
          }
          MQ.toast('Saved', 'ok');
          draw(view);
        }
      });
      read();
      paint();
    }
  }

  MQ.naming = { draw };
})();
