/* The settings kit, shared by Settings and Setup: one renderer per field type, the source mark, a
   group of fields with its Save and Discard bar, and the one save path.

   A field is the settings contract's: {key, label, type, value, default, source, env, file, editable,
   restart, scope, help, options, columns, min, max, step, unit, placeholder, pattern}. A secret has
   `set` instead of a value. Service keys require a separate owner action. A `rows` field holds a list of
   objects, one value per column ({key, label, type}), `max` rows at most.

   Saving: live, PATCH /api/v1/settings {values} (200 {saved, restart}, 422 {errors}). In the demo the
   values are kept in this browser's localStorage and the page says so. Nothing pretends to save.

   MQ.cfg = { group(g, opts), wire(host, groups, opts), save(values), demo, dur(seconds), took(ms),
              mark(field), display(field), check(field, value), applyDemo(fields) } */
(() => {
  'use strict';
  const { html, raw, icon, fmt, $, $$ } = MQ;

  // A single owner action reads one service token. Never put it in the settings model,
  // form values, attributes or browser storage. Masked copies bypass the DOM.
  const desktopKeys = matchMedia('(min-width: 901px)');
  const serviceKey = f => desktopKeys.matches && MQ.live && MQ.face === 'workspace' && MQ.caller?.kind === 'owner'
    && !MQ.sampled.has('settings.json') && f.set && !f.withheld && f.source !== 'saved'
    && (/^integrations\.(?:tmdbToken|tvdbKey)$/.test(f.key)
      || (f.key === 'integrations.tmdb.token' && f.env === 'SINGULARR_TMDB_TOKEN')
      || (f.key === 'integrations.tvdb.key' && (!f.env || f.env === 'SINGULARR_TVDB_KEY'))
      || (/^integrations\.[a-z0-9-]+\.(?:apiKey|token)$/.test(f.key) && !/^(SINGULARR_|DATABASE_URL$)/.test(f.env || '')));
  const mask = '••••••••••••';
  let conceal;
  desktopKeys.addEventListener('change', () => conceal?.());
  function credentialControls(f) {
    return html`<span class="st-credential">
      <code data-secret-value>${mask}</code>
      <button type="button" class="mq-btn mq-btn--sm" data-credential="show" aria-label="Show ${f.label}">Show</button>
      <button type="button" class="mq-btn mq-btn--sm" data-credential="copy" aria-label="Copy ${f.label}">${icon('copy', 'mq-icon--sm')}Copy</button>
    </span>`;
  }
  async function credentialAction(button, f) {
    const box = button.closest('.st-credential');
    const output = $('[data-secret-value]', box);
    const show = $('[data-credential="show"]', box);
    const copy = button.dataset.credential === 'copy';
    if (!serviceKey(f) || !box.getClientRects().length || document.hidden || box.hasAttribute('aria-busy')) return;
    if (show.getAttribute('aria-pressed') === 'true') {
      if (!copy) { conceal?.(); return; }
      await copyCredential(output.textContent);
      return;
    }
    conceal?.();
    const request = new AbortController();
    const clear = () => {
      request.abort();
      clearTimeout(timeout);
      output.textContent = mask;
      show.textContent = 'Show';
      show.setAttribute('aria-label', 'Show ' + f.label);
      show.removeAttribute('aria-pressed');
      box.removeAttribute('aria-busy');
      if (conceal === clear) conceal = null;
    };
    conceal = clear;
    const timeout = setTimeout(clear, 30000);
    box.setAttribute('aria-busy', 'true');
    const r = await MQ.send('POST', '/settings/credential', f.key, request.signal, {
      cache: 'no-store', redirect: 'error', mode: 'same-origin',
    });
    if (request.signal.aborted) return;
    box.removeAttribute('aria-busy');
    if (!serviceKey(f) || !box.isConnected || !box.getClientRects().length || document.hidden) { clear(); return; }
    if (!r.ok || typeof r.data !== 'string' || !r.data) {
      clear(); MQ.toast('Could not read this service key. Check owner access and the connection.', 'warn'); return;
    }
    if (copy) { clear(); await copyCredential(r.data); return; }
    output.textContent = r.data;
    show.textContent = 'Hide';
    show.setAttribute('aria-label', 'Hide ' + f.label);
    show.setAttribute('aria-pressed', 'true');
  }
  async function copyCredential(value) {
    try { await navigator.clipboard.writeText(value); MQ.toast('Service key copied', 'ok'); }
    catch { MQ.toast('Clipboard unavailable. Use Show to select the value.', 'warn'); }
  }
  for (const event of ['blur', 'pagehide', 'mq:hash']) addEventListener(event, () => conceal?.());
  document.addEventListener('visibilitychange', () => { if (document.hidden) conceal?.(); });

  /* ------------------------------------------------------------ durations */
  const UNITS = [['d', 86400, 'days'], ['h', 3600, 'hours'], ['min', 60, 'minutes'], ['s', 1, 'seconds']];
  /** Seconds in words: 30 s, 15 min, 6 h, 7 d, 1 h 30 min. */
  function dur(sec) {
    if (sec == null || sec === '') return '';
    let s = Math.round(Number(sec));
    if (!s) return '0 s';
    const parts = [];
    for (const [u, n] of UNITS) {
      if (s >= n) { parts.push(`${fmt.num(Math.floor(s / n))} ${u}`); s %= n; }
      if (parts.length === 2) break;
    }
    return parts.join(' ');
  }
  /** Milliseconds in words: 410 ms, 4.3 s, 6 min. */
  const took = ms => (ms == null ? '' : ms < 1000 ? `${fmt.num(Math.round(ms))} ms` : ms < 60000 ? `${(ms / 1000).toFixed(ms < 10000 ? 1 : 0)} s` : dur(ms / 1000));
  /* The largest unit that divides the value, so 604800 reads as 7 days. */
  const bestUnit = sec => (UNITS.find(([, n]) => sec && sec % n === 0) || UNITS[3]);

  /* -------------------------------------------------------- time zones */
  const zoneOffset = z => {
    try {
      const p = new Intl.DateTimeFormat('en-US', { timeZone: z, timeZoneName: 'shortOffset' }).formatToParts(new Date()).find(x => x.type === 'timeZoneName')?.value || 'GMT';
      const m = /GMT([+-]\d+)(?::(\d+))?/.exec(p);
      return m ? Number(m[1]) * 60 + Math.sign(Number(m[1])) * Number(m[2] || 0) : 0;
    } catch { return 0; }
  };
  const offsetText = min => `UTC${min < 0 ? '-' : '+'}${String(Math.floor(Math.abs(min) / 60)).padStart(2, '0')}:${String(Math.abs(min) % 60).padStart(2, '0')}`;
  let zones;
  const zoneList = () => (zones ||= (() => {
    let list = [];
    try { list = Intl.supportedValuesOf('timeZone'); } catch { /* an older browser */ }
    if (!list.length) list = ['UTC', 'Europe/London', 'Europe/Berlin', 'Asia/Tokyo', 'Australia/Sydney', 'America/New_York', 'America/Chicago', 'America/Denver', 'America/Los_Angeles'];
    if (!list.includes('UTC')) list = ['UTC', ...list];
    return list.map(z => ({ value: z, label: `${z.replace(/_/g, ' ')} (${offsetText(zoneOffset(z))})` }));
  })());
  const LANGS = ['en', 'de', 'fr', 'es', 'it', 'nl', 'pt', 'sv', 'da', 'no', 'fi', 'pl', 'cs', 'hu', 'tr', 'ru', 'ja', 'ko', 'zh', 'hi', 'ar', 'he'];

  /* ---------------------------------------------------------------- the demo */
  const DEMO_KEY = 'mq:settings:demo';
  const demo = {
    all() { try { return JSON.parse(localStorage.getItem(DEMO_KEY)) || {}; } catch { return {}; } },
    put(values) { const all = { ...demo.all(), ...values }; localStorage.setItem(DEMO_KEY, JSON.stringify(all)); return all; },
    drop(prefix) { const all = demo.all(); for (const k of Object.keys(all)) if (k.startsWith(prefix)) delete all[k]; try { localStorage.setItem(DEMO_KEY, JSON.stringify(all)); } catch { /* private mode */ } },
  };
  /** Puts what the demo saved in this browser over the sample values. */
  function applyDemo(fields) {
    if (MQ.live) return;
    const saved = demo.all();
    for (const f of fields) {
      if (!(f.key in saved) || !f.editable) continue;
      if (f.type === 'secret') f.set = !!saved[f.key];
      else f.value = saved[f.key];
      f.source = 'saved';
    }
  }

  /** The one save path. Resolves to {ok, saved, restart, errors, message, demo}. */
  async function save(values) {
    if (MQ.live) {
      const r = await MQ.send('PATCH', '/settings', { values });
      if (r.ok) return { ok: true, saved: r.data?.saved || Object.keys(values), restart: !!r.data?.restart };
      if (r.status === 422) return { ok: false, errors: r.data?.errors || {}, message: "Couldn't save" };
      return { ok: false, message: r.data?.detail || r.data?.title || "Couldn't save" };
    }
    try { demo.put(values); } catch { return { ok: false, message: "Couldn't save in this browser" }; }
    return { ok: true, saved: Object.keys(values), restart: false, demo: true };
  }

  /* ------------------------------------------------------------ checks */
  /** What is wrong with a value, in a few words, or ''. The server checks again. */
  function check(f, v) {
    if (f.type === 'number') {
      if (v === null) return f.required ? 'Enter a number' : '';
      if (Number.isNaN(v)) return 'Enter a number';
      if (f.min != null && v < f.min) return `At least ${fmt.num(f.min)}`;
      if (f.max != null && v > f.max) return `At most ${fmt.num(f.max)}`;
    }
    if (f.type === 'duration') {
      if (v === null || Number.isNaN(v)) return 'Enter a duration';
      if (f.min != null && v < f.min) return `At least ${dur(f.min)}`;
      if (f.max != null && v > f.max) return `At most ${dur(f.max)}`;
    }
    if (f.type === 'url' && v && !/^https?:\/\/[^\s/]+/i.test(v)) return 'Must start with http:// or https://';
    if (f.type === 'path' && v && !/^(\/|[A-Za-z]:\\)/.test(v)) return 'Enter an absolute path';
    if (f.type === 'rows') {
      for (const [i, r] of (v || []).entries()) {
        for (const c of f.columns || []) {
          const x = r[c.key] || '';
          if (!x) return `Row ${i + 1}, ${c.label}: Required`;
          if (c.type === 'path' && (!x.startsWith('/') || x.split('/').slice(1).some(p => p === '.' || p === '..'))) return `Row ${i + 1}, ${c.label}: Enter an absolute path`;
        }
      }
    }
    if ((f.type === 'text' || f.type === 'url') && f.required && !v) return 'Required';
    if (f.type === 'text' && v && f.pattern && !new RegExp(f.pattern).test(v)) return f.patternHelp || (f.placeholder ? `Format: ${f.placeholder}` : 'Invalid format');
    if (f.type === 'color' && v && !/^#[0-9a-f]{6}$/i.test(v)) return 'Enter a color as #rrggbb';
    return '';
  }

  /* ------------------------------------------------------------ field types */
  const optLabel = (f, v) => (f.options || []).find(o => String(o.value) === String(v))?.label ?? (f.type === 'language' ? langWord(v) : v);
  const attrs = (f, extra = '') => raw(`${f.placeholder ? ` placeholder="${MQ.esc(f.placeholder)}"` : ''}${extra}`);
  const dis = on => raw(on ? ' disabled' : '');
  /* A language or a language with a region ("en", "en-US") in words. */
  const langWord = v => { try { return new Intl.DisplayNames(['en'], { type: 'language', languageDisplay: 'standard' }).of(v) || v; } catch { return v; } };
  const langOptions = f => (f.options?.length ? f.options : LANGS.map(value => ({ value }))).map(o => ({ value: o.value, label: o.label || langWord(o.value) }));
  /* A select always holds the value it was given: a value its list lacks is put first in the list, so the control shows what is in force. */
  const selectOf = (id, options, value, off, label, word = v => v) => {
    const list = value != null && value !== '' && !options.some(o => String(o.value) === String(value)) ? [{ value, label: word(value) }, ...options] : options;
    return html`<select class="mq-select" id="${id}"${dis(off)} aria-label="${label}">${list.map(o => html`<option value="${o.value}"${raw(String(o.value) === String(value) ? ' selected' : '')}>${o.label ?? o.value}</option>`)}</select>`;
  };
  /* A `rows` field: one line of inputs per row, each input labeled (the label shows above it on a phone), Remove on each. */
  const rowItem = (f, r = {}) => html`<div class="st-rowsitem" data-rowitem>${(f.columns || []).map(c => html`<div class="st-cell"><span>${c.label}</span><input aria-label="${c.label}" class="mq-input${c.type === 'path' ? ' mono' : ''}" type="text" data-col="${c.key}" value="${r[c.key] ?? ''}" spellcheck="false" autocomplete="off">${c.type === 'path' && MQ.live && MQ.caller?.kind === 'owner' && MQ.pickSettingFolder ? html`<button type="button" class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-pick-setting aria-label="Browse" data-tip="Browse">${icon('folder', 'mq-icon--sm')}</button>` : ''}</div>`)}<button type="button" class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-droprow aria-label="Remove row" data-tip="Remove">${icon('x', 'mq-icon--sm')}</button></div>`;
  const fullRows = (f, n) => f.max != null && n >= f.max;
  /* Each type: draw(field, value, id, off) returns the control; read(row) returns the value it holds; show(field, value) is the read-only form. */
  const TYPES = {
    text: {
      draw: (f, v, id, off) => html`<input class="mq-input" id="${id}" type="text" value="${v ?? ''}" spellcheck="false"${attrs(f)}${dis(off)}>`,
      read: row => $('input', row).value.trim(),
    },
    url: {
      draw: (f, v, id, off) => html`<input class="mq-input mono" id="${id}" type="url" value="${v ?? ''}" spellcheck="false" autocomplete="off"${attrs(f)}${dis(off)}>`,
      read: row => $('input', row).value.trim(),
      show: (f, v) => (v ? html`<span class="mono">${v}</span>` : html`<span class="faint">Not set</span>`),
    },
    path: {
      draw: (f, v, id, off) => html`<span class="mq-inputwrap">${icon('folder')}<input class="mq-input mono" id="${id}" type="text" value="${v ?? ''}" spellcheck="false"${attrs(f)}${dis(off)}></span>`,
      read: row => $('input', row).value.trim(),
      show: (f, v) => (v ? html`<span class="mono">${v}</span>` : html`<span class="faint">Not set</span>`),
    },
    secret: {
      draw: (f, v, id, off) => html`<span class="st-secret"><input class="mq-input mono" id="${id}" type="password" value="" autocomplete="new-password" spellcheck="false" placeholder="${f.set ? 'Set, type to replace' : f.placeholder || 'Not set'}"${dis(off)}><button type="button" class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-reveal aria-label="Show value" data-tip="Show value"${dis(off)}>${icon('eye', 'mq-icon--sm')}</button></span>`,
      read: row => $('input', row).value,
      blank: () => '',
      show: f => serviceKey(f) ? credentialControls(f) : (f.set ? html`<span class="st-set">${icon('lock', 'mq-icon--sm')}Set</span>` : html`<span class="faint">${f.placeholder || 'Not set'}</span>`),
    },
    number: {
      draw: (f, v, id, off) => html`<span class="st-num"><input class="mq-input num" id="${id}" type="number" inputmode="decimal" value="${v ?? ''}"${raw(f.min != null ? ` min="${f.min}"` : '')}${raw(f.max != null ? ` max="${f.max}"` : '')} step="${f.step ?? 1}"${attrs(f)}${dis(off)}>${f.unit ? html`<span class="st-unit">${f.unit}</span>` : ''}</span>`,
      read: row => { const s = $('input', row).value.trim(); return s === '' ? null : Number(s); },
      show: (f, v) => (v == null ? html`<span class="faint">Not set</span>` : `${fmt.num(v)}${f.unit ? ' ' + f.unit : ''}`),
    },
    bool: {
      draw: (f, v, id, off) => html`<label class="st-toggle"><input type="checkbox" class="mq-switch" id="${id}"${raw(v ? ' checked' : '')}${dis(off)}><span data-on="${f.on || 'On'}" data-off="${f.off || 'Off'}"></span></label>`,
      read: row => $('input', row).checked,
      show: (f, v) => (v ? MQ.stateDot('ok', f.on || 'On') : MQ.stateDot('declined', f.off || 'Off')),
    },
    select: {
      draw: (f, v, id, off) => selectOf(id, f.options || [], v, off, f.label),
      read: row => { const s = $('select', row).value; const o = (row._f?.options || []).find(x => String(x.value) === s); return o ? o.value : s; },
      show: (f, v) => optLabel(f, v),
    },
    multiselect: {
      draw: (f, v, id, off) => {
        const on = new Set(v || []);
        const long = (f.options || []).some(o => String(o.label || o.value).length > 22);
        return long
          ? html`<div class="st-checklist" id="${id}" role="group" aria-label="${f.label}">${(f.options || []).map(o => html`<label class="st-checkrow"><input type="checkbox" class="mq-check" value="${o.value}"${raw(on.has(o.value) ? ' checked' : '')}${dis(off)}><span>${o.label ?? o.value}</span></label>`)}</div>`
          : html`<div class="st-chips" id="${id}" role="group" aria-label="${f.label}">${(f.options || []).map(o => html`<button type="button" class="mq-chip" data-v="${o.value}" aria-pressed="${on.has(o.value)}"${dis(off)}>${on.has(o.value) ? icon('check') : ''}${o.label ?? o.value}</button>`)}</div>`;
      },
      read: row => {
        const boxes = $$('input[type="checkbox"]', row);
        const picked = boxes.length ? boxes.filter(b => b.checked).map(b => b.value) : $$('[data-v][aria-pressed="true"]', row).map(b => b.dataset.v);
        return (row._f?.options || []).map(o => o.value).filter(v => picked.includes(String(v)));
      },
      show: (f, v) => ((v || []).length ? html`<span class="mq-tags">${(v || []).map(x => html`<span class="mq-tag">${optLabel(f, x)}</span>`)}</span>` : html`<span class="faint">None</span>`),
    },
    duration: {
      draw: (f, v, id, off) => {
        const [u, n] = bestUnit(Number(v) || 0);
        return html`<span class="st-dur"><input class="mq-input num" id="${id}" type="number" inputmode="decimal" min="0" step="any" value="${v == null ? '' : Number(v) / n}"${dis(off)}><select class="mq-select" aria-label="Unit"${dis(off)}>${UNITS.map(([k, s, word]) => html`<option value="${s}"${raw(k === u ? ' selected' : '')}>${word}</option>`)}</select></span>`;
      },
      read: row => { const s = $('input', row).value.trim(); return s === '' ? null : Math.round(Number(s) * Number($('select', row).value)); },
      show: (f, v) => dur(v),
    },
    list: {
      draw: (f, v, id, off) => html`<div class="st-list${off ? ' st-list--off' : ''}" data-list>${(v || []).map(x => html`<span class="mq-tag st-item" data-item="${x}"><span class="mono">${x}</span>${off ? '' : html`<button type="button" data-drop aria-label="Remove ${x}">${icon('x')}</button>`}</span>`)}${off ? '' : html`<input class="st-list-input mono" id="${id}" type="text" spellcheck="false" placeholder="${f.placeholder || 'Type and press Enter'}" aria-label="Add to ${f.label}">`}</div>`,
      read: row => $$('[data-item]', row).map(x => x.dataset.item),
      show: (f, v) => ((v || []).length ? html`<span class="mq-tags">${v.map(x => html`<span class="mq-tag mono">${x}</span>`)}</span>` : html`<span class="faint">None</span>`),
    },
    color: {
      draw: (f, v, id, off) => html`<span class="st-color"><input type="color" value="${v || '#000000'}" aria-label="Color"${dis(off)}><input class="mq-input mono" id="${id}" type="text" value="${v || ''}" spellcheck="false" placeholder="#rrggbb"${dis(off)}></span>`,
      read: row => $('input[type="text"]', row).value.trim(),
      show: (f, v) => (v ? html`<span class="st-swatch" style="--c:${v}"></span><span class="mono">${v}</span>` : html`<span class="faint">Not set</span>`),
    },
    timezone: {
      draw: (f, v, id, off) => selectOf(id, zoneList(), v, off, f.label),
      read: row => $('select', row).value,
      show: (f, v) => `${String(v || '').replace(/_/g, ' ')} (${offsetText(zoneOffset(v))})`,
    },
    language: {
      draw: (f, v, id, off) => selectOf(id, langOptions(f), v, off, f.label, langWord),
      read: row => $('select', row).value,
      show: (f, v) => langWord(v),
    },
    rows: {
      draw: (f, v, id) => html`<div class="st-rowsedit" id="${id}" data-rows role="group" aria-label="${f.label}"><div class="st-rowshead" aria-hidden="true">${(f.columns || []).map(c => html`<span>${c.label}</span>`)}<span></span></div>${(v || []).map(r => rowItem(f, r))}<button type="button" class="mq-btn mq-btn--ghost mq-btn--sm st-rowsadd" data-addrow${raw(fullRows(f, (v || []).length) ? ' hidden' : '')}>${icon('plus', 'mq-icon--sm')}Add</button></div>`,
      read: row => $$('[data-rowitem]', row).map(item => Object.fromEntries($$('[data-col]', item).map(inp => [inp.dataset.col, inp.value.trim()]))),
      show: (f, v) => ((v || []).length
        ? html`<table class="st-rowstable"><thead><tr>${(f.columns || []).map(c => html`<th scope="col">${c.label}</th>`)}</tr></thead><tbody>${v.map(r => html`<tr>${(f.columns || []).map(c => html`<td${raw(c.type === 'path' ? ' class="mono"' : '')}>${r[c.key] ?? ''}</td>`)}</tr>`)}</tbody></table>`
        : html`<span class="faint">None</span>`),
    },
  };
  const typeOf = f => TYPES[f.type] || TYPES.text;
  const display = (f, v = f.value) => (typeOf(f).show ? typeOf(f).show(f, v) : v == null || v === '' ? html`<span class="faint">Not set</span>` : String(v));
  const same = (a, b) => JSON.stringify(a ?? null) === JSON.stringify(b ?? null);

  /* -------------------------------------------------------------- the mark */
  const SOURCE = { environment: ['Environment', 'server'], file: ['Instance file', 'file'], saved: ['Saved', 'check'], default: ['Default', 'info'] };
  /** Where a value comes from, when it is not the default. */
  function mark(f) {
    if (!f.source || f.source === 'default') return '';
    const what = f.source === 'environment' ? f.env : f.source === 'file' ? f.file : '';
    const tip = f.source === 'saved' && f.default != null && f.type !== 'secret' ? `Default: ${String(display(f, f.default)).replace(/<[^>]+>/g, '')}` : '';
    return html`<span class="st-src" data-src="${f.source}"${raw(tip ? ` data-tip="${MQ.esc(tip)}"` : '')}>${icon(f.source === 'environment' ? 'code' : f.source === 'file' ? 'file' : 'check', 'mq-icon--sm')}<span>${SOURCE[f.source]?.[0] || f.source}${what ? ': ' : ''}</span>${what ? html`<code>${what}</code>` : ''}</span>`;
  }
  /** Why a value cannot be changed here, and where it can. */
  function lockedWhy(f) {
    if (f.source === 'environment') return html`Set by ${f.env ? html`<code>${f.env}</code>` : 'the environment'}${f.restart ? ', applies after restart' : ''}`;
    if (f.withheld) return 'Requires the settings scope';
    if (f.source === 'integration') return 'Selected by the configured management services';
    if (f.source === 'file') return html`Set in ${f.fileLabel || 'the instance file'}${f.file ? html` <code>${f.file}</code>` : ''}${f.restart ? ', applies after restart' : ''}`;
    return f.lockedWhy || 'Read-only';
  }

  /* A field with `when` shows only while the fields it names hold one of the values given. */
  const shown = (when, values) => Object.entries(when).every(([k, want]) => [].concat(want).map(String).includes(String(values[k])));

  /* -------------------------------------------------------------- a field row */
  let seq = 0;
  /** One field as a row: label and help on the left, the control, its source and its error on the right. */
  function row(f, opts = {}) {
    if (f.key === 'general.managementPath') {
      f = {...f, label:'Workspace default', help:'Existing libraries keep their manager.',
        options:f.options?.map(o=>({...o,label: o.value === 'native' ? 'Singularr' : o.value === 'connected' ? 'Radarr or Sonarr' : o.label}))};
    }
    const id = `st-${++seq}`;
    const off = !f.editable || opts.locked || f.withheld;
    const t = typeOf(f);
    const value = f.type === 'secret' ? '' : f.value;
    const widget = opts.widgets?.[f.widget];
    const control = f.withheld
      ? html`<div class="st-ro"><span class="faint">Hidden</span></div>`
      : off
      ? html`<div class="st-ro">${widget ? widget(f, value, id, true) : display(f)}</div>`
      : widget ? widget(f, value, id, false) : t.draw(f, value, id, false);
    const tags = [f.scope === 'user' && !opts.userSection ? html`<span class="st-tag" data-tip="Saved for this account only">Per account</span>` : '', f.restart && !off ? html`<span class="st-tag" data-tip="Applies after restart">Restart</span>` : ''];
    const hide = opts.values && f.when && !shown(f.when, opts.values);
    return html`<div class="st-row${off ? ' st-row--off' : ''}${opts.solo ? ' st-row--solo' : ''}" data-key="${f.key}" data-type="${f.type}"${raw(widget ? ` data-widget="${f.widget}"` : '')}${raw(hide ? ' hidden' : '')}>
      <div class="st-row-label"><label${raw(off ? '' : ` for="${id}"`)}${raw(opts.solo ? ' class="sr"' : '')}>${f.label}${tags}</label>${f.help ? html`<small>${f.help}</small>` : ''}${f.key === 'general.managementPath' && MQ.librarySetup?.desktop() && MQ.permits('settings') ? html`<a class="mq-link" href="/settings#tab=libraries">Switch manager in Libraries</a>` : ''}</div>
      <div class="st-row-control">${control}
        <div class="st-row-foot">${off ? (!opts.quiet && (f.source !== 'default' || opts.locked) ? html`<span class="st-why" data-src="${f.source}">${icon(f.source === 'environment' ? 'code' : f.source === 'file' ? 'file' : 'lock', 'mq-icon--sm')}<span>${f.withheld ? 'Requires the settings scope' : opts.locked && f.editable ? 'Sample value' : lockedWhy(f)}</span></span>` : '') : mark(f)}${f.instance && f.scope === 'user' ? html`<span class="st-src" data-tip="Workspace default">${icon('users', 'mq-icon--sm')}<span>Default: ${display(f, f.instance.value)}</span></span>` : ''}<span class="st-err" role="alert"></span></div></div></div>`;
  }

  /* -------------------------------------------------------------- a group */
  const barNote = opts => opts.note ?? (MQ.live ? '' : 'Saved in this browser');
  /** A group of fields as a panel with its Save and Discard bar. opts: locked (every field read-only), note (markup in the bar), flush. */
  function group(g, opts = {}) {
    const fields = g.fields || [];
    const allOff = opts.locked || fields.every(f => !f.editable);
    const values = Object.fromEntries(fields.map(f => [f.key, f.value]));
    return html`<section class="mq-panel st-group${opts.flush ? ' st-group--flush' : ''}" data-group="${g.id}" id="group-${g.id}">
      ${g.label ? html`<header class="st-ghead"><div><h3>${g.label}</h3>${g.help ? html`<p>${g.help}</p>` : ''}</div>${opts.tools || ''}${allOff && fields.length ? html`<span class="st-ghead-lock" data-tip="Set outside the interface">${icon('lock', 'mq-icon--sm')}Read-only</span>` : ''}</header>` : ''}
      <div class="st-rows">${fields.length ? fields.map(f => row(f, { ...opts, values, solo: fields.length === 1 && f.label === g.label })) : html`<p class="st-none">No settings</p>`}</div>
      ${opts.bar === false ? '' : html`<footer class="st-bar" hidden><span class="st-bar-count"></span><span class="st-bar-note">${barNote(opts)}</span><span class="mq-spacer"></span>
        <button type="button" class="mq-btn mq-btn--ghost mq-btn--sm" data-discard>Discard</button><button type="button" class="mq-btn mq-btn--primary mq-btn--sm" data-save>${icon('check', 'mq-icon--sm')}Save</button></footer>`}</section>`;
  }

  /** Wires the groups drawn in host. groups: [{id, fields}]. opts: widgets, onSaved(group, keys, result), onChange(field, value),
      onDiscard(group), redraw(group) -> markup (to draw a group again after a save), confirm(values, group) -> true to
      save, false to keep the changes unsaved, or {errors, message} to refuse them as the server would. */
  function wire(host, groups, opts = {}) {
    const byId = new Map(groups.map(g => [g.id, g]));
    const fieldOf = (g, key) => g.fields.find(f => f.key === key);
    const valueOf = r => { const f = r._f; const w = opts.widgets?.read?.[f.widget]; return w ? w(r) : typeOf(f).read(r); };
    /* A row is changed when its control no longer reads what it read when it was drawn. The control's own first
       reading is the baseline, not the server's value: a control may write a value another way (a number as text,
       a language tag its list words differently), and that alone is not a change someone made. */
    const prime = el => {
      const g = byId.get(el.dataset.group); if (!g) return;
      for (const r of $$('.st-row', el)) { r._f = fieldOf(g, r.dataset.key); r._first = r._f && !r.classList.contains('st-row--off') ? valueOf(r) : undefined; }
    };
    $$('.st-group', host).forEach(prime);
    const original = r => (r._first !== undefined ? r._first : r._f.type === 'secret' ? '' : r._f.value);
    const own = () => $$('.st-group', host).filter(el => byId.has(el.dataset.group));
    const refresh = el => {
      const dirty = $$('.st-row:not(.st-row--off)', el).filter(r => !same(valueOf(r), original(r)));
      $$('.st-row', el).forEach(r => r.toggleAttribute('data-dirty', dirty.includes(r)));
      const bar = $('.st-bar', el);
      if (bar) {
        bar.hidden = !dirty.length;
        $('.st-bar-count', el).textContent = dirty.length ? MQ.plural(dirty.length, 'change') : '';
      }
      return dirty;
    };
    function invalidCount(el) {
      const count = $$('.st-row[data-invalid]', el).length;
      const note = $('.st-bar-note', el);
      if (!note) return;
      if (count) {
        note.dataset.localErrors = '1';
        note.textContent = MQ.plural(count, 'invalid value');
      } else {
        note.innerHTML = String(html`${barNote(opts)}`);
        delete note.dataset.localErrors;
        delete note.dataset.tone;
      }
    }
    const changed = e => {
      const r = e.target.closest('.st-row'); const el = e.target.closest('.st-group');
      if (!r || !el || !r._f || !byId.has(el.dataset.group)) return;
      $('.st-err', r).textContent = ''; r.removeAttribute('data-invalid');
      if ($('.st-bar-note[data-local-errors]', el)) invalidCount(el);
      if (r._f.type === 'color') { const [pick, text] = $$('input', r); if (e.target === pick) text.value = pick.value; else if (/^#[0-9a-f]{6}$/i.test(text.value)) pick.value = text.value; }
      opts.onChange?.(r._f, valueOf(r), r);
      for (const dep of $$('.st-row', el).filter(x => x._f?.when)) {
        const now = Object.fromEntries(Object.keys(dep._f.when).map(k => { const src = $$('.st-row', el).find(x => x.dataset.key === k); return [k, src ? valueOf(src) : undefined]; }));
        dep.hidden = !shown(dep._f.when, now);
      }
      refresh(el);
    };
    host.addEventListener('input', changed);
    host.addEventListener('change', changed);
    host.addEventListener('keydown', e => {
      const inp = e.target.closest('.st-list-input'); if (!inp) return;
      if ((e.key === 'Enter' || e.key === ',') && inp.value.trim()) {
        e.preventDefault();
        const v = inp.value.trim().replace(/,$/, '');
        const list = inp.closest('[data-list]');
        if (!$$('[data-item]', list).some(x => x.dataset.item === v)) inp.before(MQ.el(html`<span class="mq-tag st-item" data-item="${v}"><span class="mono">${v}</span><button type="button" data-drop aria-label="Remove ${v}">${icon('x')}</button></span>`));
        inp.value = '';
        changed({ target: inp });
      } else if (e.key === 'Backspace' && !inp.value) {
        const last = $$('[data-item]', inp.closest('[data-list]')).pop();
        if (last) { last.remove(); changed({ target: inp }); }
      } else if (e.key === 'Enter') e.preventDefault();
    });
    host.addEventListener('click', async e => {
      const t = e.target;
      const credential = t.closest('[data-credential]');
      if (credential) {
        const field = credential.closest('.st-row')?._f;
        if (e.isTrusted && field?.type === 'secret') await credentialAction(credential, field);
        return;
      }
      const drop = t.closest('[data-drop]');
      if (drop && drop.closest('[data-list]')) { const list = drop.closest('[data-list]'); drop.closest('[data-item]').remove(); changed({ target: list }); return; }
      const browse = t.closest('[data-pick-setting]');
      if (browse) {
        MQ.pickSettingFolder(browse.previousElementSibling);
        return;
      }
      const addRow = t.closest('[data-addrow]');
      const dropRow = t.closest('[data-droprow]');
      if (addRow || dropRow) {
        const box = (addRow || dropRow).closest('[data-rows]'); const f = box?.closest('.st-row')?._f; if (!f) return;
        if (addRow) addRow.before(MQ.el(rowItem(f)));
        else dropRow.closest('[data-rowitem]').remove();
        $('[data-addrow]', box).hidden = fullRows(f, $$('[data-rowitem]', box).length);
        changed({ target: box });
        if (addRow) {
          const input = $$('[data-rowitem]', box).pop()?.querySelector('input');
          input?.focus();
          const bar = box.closest('[data-group="movieImports"]')?.querySelector('.st-bar');
          if (input && bar && !bar.hidden && matchMedia('(min-width: 721px)').matches
            && input.getBoundingClientRect().bottom > bar.getBoundingClientRect().top) {
            input.scrollIntoView({ block: 'center' });
          }
        }
        return;
      }
      const chip = t.closest('.st-chips [data-v]');
      if (chip && !chip.disabled) {
        const on = chip.getAttribute('aria-pressed') !== 'true';
        chip.setAttribute('aria-pressed', String(on));
        chip.innerHTML = String(html`${on ? icon('check') : ''}${chip.textContent}`);
        changed({ target: chip });
        return;
      }
      const reveal = t.closest('[data-reveal]');
      if (reveal) { const inp = reveal.previousElementSibling; inp.type = inp.type === 'password' ? 'text' : 'password'; reveal.innerHTML = String(icon(inp.type === 'password' ? 'eye' : 'eyeoff', 'mq-icon--sm')); return; }
      const el = t.closest('.st-group'); if (!el || !host.contains(el)) return;
      const g = byId.get(el.dataset.group); if (!g) return;
      if (t.closest('[data-discard]')) { redraw(el, g); opts.onDiscard?.(g); return; }
      if (t.closest('[data-save]')) await commit(el, g, t.closest('[data-save]'));
    });
    function redraw(el, g) {
      const next = MQ.el(String(opts.redraw ? opts.redraw(g) : group(g, opts)));
      el.replaceWith(next); prime(next); refresh(next);
      return next;
    }
    /* A save that did not happen: each field's reason under it, the message in the bar. */
    function refused(el, res) {
      for (const [k, why] of Object.entries(res.errors || {})) { const r = $$('.st-row', el).find(x => x.dataset.key === k); if (r) { $('.st-err', r).textContent = why; r.dataset.invalid = '1'; } }
      const note = $('.st-bar-note', el); delete note.dataset.localErrors;
      note.textContent = res.message || ''; note.dataset.tone = 'bad';
    }
    async function commit(el, g, btn) {
      const dirty = refresh(el);
      const values = {}; let bad = false;
      for (const r of dirty) {
        const v = valueOf(r); const why = check(r._f, v);
        if (why) { $('.st-err', r).textContent = why; r.dataset.invalid = '1'; bad = true; continue; }
        values[r._f.key] = v;
      }
      if (bad) { invalidCount(el); return; }
      const asked = opts.confirm ? await opts.confirm(values, g) : true;
      if (asked !== true) { if (asked) refused(el, asked); return; }
      btn.disabled = true; btn.innerHTML = String(html`${icon('refresh', 'mq-icon--sm')}Saving`);
      const res = await (opts.save || save)(values);
      btn.disabled = false; btn.innerHTML = String(html`${icon('check', 'mq-icon--sm')}Save`);
      if (!res.ok) { refused(el, res); return; }
      for (const k of res.saved) {
        const f = fieldOf(g, k); if (!f) continue;
        if (f.type === 'secret') f.set = values[k] !== '' && values[k] != null; else f.value = values[k];
        f.source = 'saved';
      }
      redraw(el, g);
      MQ.toast(res.demo ? `${MQ.plural(res.saved.length, 'change')} saved in this browser` : `${MQ.plural(res.saved.length, 'setting')} saved${res.restart ? ', restart to apply' : ''}`, 'ok');
      opts.onSaved?.(g, res.saved, res, values);
    }
    return {
      /** The number of unsaved changes in host. */
      dirty: () => own().reduce((n, el) => n + refresh(el).length, 0),
      discardAll: () => own().forEach(el => redraw(el, byId.get(el.dataset.group))),
      add(g) { byId.set(g.id, g); const el = $(`.st-group[data-group="${g.id}"]`, host); if (el) prime(el); },
    };
  }

  MQ.cfg = { TYPES, group, row, wire, save, demo, applyDemo, dur, took, mark, display, check, lockedWhy, zoneOffset, offsetText };
})();
