// Copy of web/js/core.js. Edit the original and run web/tools/sync_portal.py.
/* Singularr web client, shared script. Everything hangs off window.MQ. Classic script, no dependencies.
   Sections: text and templates, icons, clock and formats, data, states, pieces, overlays,
   address state, shell (sidebar, top bar, search), page start. */
(() => {
  'use strict';
  const MQ = (window.MQ = {});
  const doc = document;
  const $ = (s, el = doc) => el.querySelector(s);
  const $$ = (s, el = doc) => [...el.querySelectorAll(s)];
  MQ.$ = $;
  MQ.$$ = $$;
  MQ.face = doc.body.dataset.face || 'workspace';
  MQ.root = doc.body.dataset.root || '';
  /** True when the server this page came from answers /api/v1; false in the demo, where the files under data/ answer. Settled by MQ.page. */
  MQ.live = false;

  /* ---------------------------------------------------------- text and templates */
  const ESC = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' };
  const esc = (MQ.esc = v => String(v ?? '').replace(/[&<>"']/g, c => ESC[c]));
  class Raw {
    constructor(s) { this.s = s; }
    toString() { return this.s; }
  }
  /** Marks a string as markup that is already safe. */
  const raw = (MQ.raw = s => new Raw(String(s ?? '')));
  const put = v => (v == null || v === false ? '' : v instanceof Raw ? v.s : Array.isArray(v) ? v.map(put).join('') : esc(v));
  /** Tagged template: values are escaped unless they are MQ.raw, MQ.html results, or arrays of those. */
  const html = (MQ.html = (strings, ...values) => new Raw(strings.reduce((out, s, i) => out + s + (i < values.length ? put(values[i]) : ''), '')));
  MQ.join = (list, sep = '') => raw(list.filter(x => x != null && x !== false && String(x) !== '').map(put).join(sep));
  MQ.el = markup => { const t = doc.createElement('template'); t.innerHTML = String(markup).trim(); return t.content.firstElementChild; };
  MQ.viewerAddress = address => {
    if (!address) return '';
    try {
      const url = new URL(address);
      // Share only a standalone portal address. Never copy login parameters.
      const host = url.hostname.toLowerCase().replace(/\.$/, '');
      if (url.protocol !== 'https:' || host === location.hostname.toLowerCase().replace(/\.$/, '') ||
          /(^|\.)localhost$|^127\.|^0\.0\.0\.0$|^\[::1?\]$/.test(host) ||
          /^\[::ffff:(?:7f[0-9a-f]{2}:[0-9a-f]{1,4}|0:0)\]$/.test(host) ||
          url.username || url.password || url.href.includes('?') || url.href.includes('#') || url.pathname !== '/') return '';
      return url.origin + '/';
    } catch { return ''; }
  };

  /** How far a file's running time is from the listed one: likely another edition. */
  MQ.offBy = n => `${fmtNum(Math.abs(n))} min ${n > 0 ? 'longer' : 'shorter'} than listed`;
  MQ.plural = (n, one, many) => `${fmtNum(n)} ${n === 1 ? one : many || one + 's'}`;

  /* ----------------------------------------------------------------------- icons */
  const ICONS = {
    brand: '<path d="M4 18.5V5.5l8 8.5 8-8.5v13" stroke-width="2.2"/>',
    home: '<path d="M4 11 12 4l8 7v8a1 1 0 0 1-1 1h-4v-6h-6v6H5a1 1 0 0 1-1-1z"/>',
    discover: '<circle cx="12" cy="12" r="9"/><path d="m15.5 8.5-2 5-5 2 2-5z"/>',
    movie: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M7.5 4v16M16.5 4v16M3 9h4.5M3 15h4.5M16.5 9H21M16.5 15H21"/>',
    show: '<rect x="3" y="5" width="18" height="12" rx="2"/><path d="M8 21h8M12 17v4"/>',
    music: '<path d="M9 18V5.5l11-2V16"/><circle cx="6.5" cy="18" r="2.5"/><circle cx="17.5" cy="16" r="2.5"/>',
    homevideo: '<rect x="3" y="7" width="12" height="10" rx="2"/><path d="m15 10.5 6-3v9l-6-3z"/>',
    video: '<rect x="3" y="5" width="18" height="14" rx="2"/><path d="m10 9 5 3-5 3z"/>',
    requests: '<path d="M4 13h4l1.5 3h5l1.5-3h4"/><path d="M6.5 5h11L20 13v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1v-5z"/>',
    activity: '<path d="M3 12h4l2.5-6 4 12 2.5-6h5"/>',
    calendar: '<rect x="3.5" y="5" width="17" height="15" rx="2"/><path d="M3.5 10h17M8 3v4M16 3v4"/>',
    rules: '<path d="M4 7h9M19 7h1M4 17h1M11 17h9"/><circle cx="16" cy="7" r="2.5"/><circle cx="8" cy="17" r="2.5"/>',
    journal: '<path d="M9 6h11M9 12h11M9 18h11"/><path d="M4.5 6h.01M4.5 12h.01M4.5 18h.01" stroke-width="2.4"/>',
    settings: '<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.9 2.9l-.1-.1a1.7 1.7 0 0 0-2.8 1.2V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-2.9-1.2l-.1.1a2 2 0 1 1-2.8-2.9l.1-.1A1.7 1.7 0 0 0 3.1 14H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.2-2.9l-.1-.1a2 2 0 1 1 2.9-2.8l.1.1a1.7 1.7 0 0 0 2.8-1.2V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 2.9 1.2l.1-.1a2 2 0 1 1 2.8 2.9l-.1.1a1.7 1.7 0 0 0 1.2 2.8h.1a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z" stroke-width="1.4"/>',
    search: '<circle cx="11" cy="11" r="6.5"/><path d="m16 16 4.5 4.5"/>',
    left: '<path d="m14.5 6-6 6 6 6"/>',
    right: '<path d="m9.5 6 6 6-6 6"/>',
    down: '<path d="m6 9.5 6 6 6-6"/>',
    up: '<path d="m6 14.5 6-6 6 6"/>',
    sort: '<path d="M12 5v14M6.5 10.5 12 5l5.500 5.500"/>',
    grid: '<rect x="4" y="4" width="6.5" height="6.5" rx="1"/><rect x="13.5" y="4" width="6.5" height="6.5" rx="1"/><rect x="4" y="13.5" width="6.5" height="6.5" rx="1"/><rect x="13.5" y="13.5" width="6.5" height="6.5" rx="1"/>',
    table: '<rect x="3.5" y="4.5" width="17" height="15" rx="2"/><path d="M3.5 9.500h17M3.500 14.500h17M9.500 9.500v10"/>',
    columns: '<rect x="3.5" y="4.5" width="17" height="15" rx="2"/><path d="M9.500 4.500v15M14.500 4.500v15"/>',
    density: '<path d="M4 6h16M4 10h16M4 14h16M4 18h16"/>',
    more: '<path d="M5 12h.01M12 12h.01M19 12h.01" stroke-width="2.6"/>',
    filter: '<path d="M4 6h16M7 12h10M10 18h4"/>',
    check: '<path d="m5 12.5 4.5 4.5L19 7.5"/>',
    x: '<path d="M6 6l12 12M18 6 6 18"/>',
    plus: '<path d="M12 5v14M5 12h14"/>',
    minus: '<path d="M5 12h14"/>',
    external: '<path d="M14 5h5v5M19 5l-8 8M11 7H6a1 1 0 0 0-1 1v10a1 1 0 0 0 1 1h10a1 1 0 0 0 1-1v-5"/>',
    star: '<path d="m12 3.5 2.6 5.4 5.9.8-4.3 4.1 1 5.8L12 16.9l-5.2 2.7 1-5.8-4.3-4.1 5.9-.8z"/>',
    play: '<path d="M8 5.500v13l11-6.500z"/>',
    pause: '<path d="M8 5v14M16 5v14"/>',
    download: '<path d="M12 4v11M7.5 10.5 12 15l4.500-4.500M5 20h14"/>',
    upload: '<path d="M12 20V9M7.500 13.500 12 9l4.500 4.500M5 4h14"/>',
    refresh: '<path d="M20 12a8 8 0 1 1-2.300-5.700"/><path d="M20 4v5h-5"/>',
    clock: '<circle cx="12" cy="12" r="8.5"/><path d="M12 7.500V12l3 2"/>',
    alert: '<path d="M12 4 2.500 20h19z"/><path d="M12 10v4.500M12 17.500h.01"/>',
    info: '<circle cx="12" cy="12" r="8.500"/><path d="M12 11v5.500M12 7.800h.01"/>',
    bell: '<path d="M6 16V11a6 6 0 1 1 12 0v5l1.500 2h-15z"/><path d="M10 20.500a2.200 2.200 0 0 0 4 0"/>',
    user: '<circle cx="12" cy="8.500" r="3.500"/><path d="M5 20a7 7 0 0 1 14 0"/>',
    users: '<circle cx="9" cy="8.500" r="3.200"/><path d="M3 19.500a6 6 0 0 1 12 0"/><path d="M16 5.500a3.200 3.200 0 0 1 0 6M17.500 14.200a6 6 0 0 1 3.500 5.300"/>',
    link: '<path d="M10 14a4 4 0 0 0 5.700 0l3-3a4 4 0 0 0-5.700-5.700l-1 1"/><path d="M14 10a4 4 0 0 0-5.700 0l-3 3a4 4 0 0 0 5.700 5.700l1-1"/>',
    code: '<path d="m8 7-5 5 5 5M16 7l5 5-5 5"/>',
    copy: '<rect x="8.500" y="8.500" width="11" height="11" rx="2"/><path d="M5 15.500v-9a2 2 0 0 1 2-2h8.500"/>',
    trash: '<path d="M5 7h14M10 7V4.500h4V7M7 7l1 12.500h8L17 7"/>',
    edit: '<path d="m4 20 1-4.500L16 4.500l3.500 3.500L8.500 19z"/>',
    eye: '<path d="M2.500 12S6 5.500 12 5.500 21.500 12 21.500 12 18 18.500 12 18.500 2.500 12 2.500 12z"/><circle cx="12" cy="12" r="3"/>',
    eyeoff: '<path d="M4 4l16 16M9.500 5.900A9 9 0 0 1 12 5.500c6 0 9.500 6.500 9.500 6.500a17 17 0 0 1-2.700 3.500M6 7.700A16 16 0 0 0 2.500 12S6 18.500 12 18.500a9 9 0 0 0 3.300-.600"/>',
    lock: '<rect x="5" y="10.500" width="14" height="9.500" rx="2"/><path d="M8 10.500V8a4 4 0 0 1 8 0v2.500"/>',
    shield: '<path d="M12 3.500 5 6v6c0 4 3 7 7 8.500 4-1.500 7-4.500 7-8.500V6z"/>',
    disk: '<ellipse cx="12" cy="6.500" rx="7.500" ry="3"/><path d="M4.500 6.500v11c0 1.700 3.400 3 7.500 3s7.500-1.300 7.500-3v-11M4.500 12c0 1.700 3.400 3 7.500 3s7.500-1.300 7.500-3"/>',
    plug: '<path d="M9 3.500V8M15 3.500V8M6.500 8h11v3a5.500 5.500 0 0 1-11 0zM12 16.500v4"/>',
    wand: '<path d="m5 19 10-10M14 5l1 2 2 1-2 1-1 2-1-2-2-1 2-1zM18.500 13l.6 1.400 1.400.6-1.400.6-.6 1.400-.6-1.400-1.400-.6 1.400-.6z"/>',
    layers: '<path d="m12 4 9 4.500-9 4.500-9-4.500z"/><path d="m3 13 9 4.500 9-4.500"/>',
    file: '<path d="M7 3.500h7l4 4V20a.5.500 0 0 1-.5.500h-10.500A.5.500 0 0 1 6.500 20V4a.5.500 0 0 1 .5-.500z"/><path d="M14 3.500v4h4"/>',
    folder: '<path d="M3.500 7a1.500 1.500 0 0 1 1.500-1.500h4l2 2.500h8a1.500 1.500 0 0 1 1.500 1.500v8a1.500 1.500 0 0 1-1.500 1.500H5A1.500 1.500 0 0 1 3.500 17.500z"/>',
    tag: '<path d="M3.500 12.500v-8h8l9 9-8 8z"/><path d="M8 8h.01" stroke-width="2.600"/>',
    flag: '<path d="M5 21V4M5 4.500h12l-2 4 2 4H5"/>',
    bolt: '<path d="M13 3 5 13.500h6L10 21l8-10.500h-6z"/>',
    sliders: '<path d="M5 4v6M5 14v6M12 4v2M12 10v10M19 4v9M19 17v3"/><path d="M3 10h4M10 6h4M17 13h4"/>',
    panel: '<rect x="3.500" y="4.500" width="17" height="15" rx="2"/><path d="M9 4.500v15"/>',
    help: '<circle cx="12" cy="12" r="8.500"/><path d="M9.500 9.500a2.500 2.500 0 1 1 3.500 2.300c-.700.400-1 .900-1 1.700M12 16.800h.01"/>',
    globe: '<circle cx="12" cy="12" r="8.500"/><path d="M3.500 12h17M12 3.500c3 3 3 14 0 17M12 3.500c-3 3-3 14 0 17"/>',
    ticket: '<path d="M4 8.500V6h16v2.500a2.500 2.500 0 0 0 0 5V18H4v-4.500a2.500 2.500 0 0 0 0-5z"/><path d="M14.500 6v12" stroke-dasharray="2 2.500"/>',
    person: '<circle cx="12" cy="8.500" r="3.500"/><path d="M5 20a7 7 0 0 1 14 0"/>',
    collection: '<rect x="7" y="7" width="13" height="13" rx="2"/><path d="M4 16V5.500A1.500 1.500 0 0 1 5.500 4H16"/>',
    album: '<circle cx="12" cy="12" r="8.500"/><circle cx="12" cy="12" r="2.500"/>',
    subtitles: '<rect x="3" y="5" width="18" height="14" rx="2"/><path d="M7 14.500h4M13.500 14.500H17M7 11h2.500M12 11h5"/>',
    hd: '<rect x="3" y="6" width="18" height="12" rx="2"/><path d="M7 9.500v5M7 12h3M10 9.500v5M13.500 9.500v5h1.500a2.500 2.500 0 0 0 0-5z"/>',
    sun: '<circle cx="12" cy="12" r="4"/><path d="M12 3v2M12 19v2M3 12h2M19 12h2M5.600 5.600 7 7M17 17l1.400 1.400M5.600 18.400 7 17M17 7l1.400-1.400"/>',
    menu: '<path d="M4 7h16M4 12h16M4 17h16"/>',
    api: '<path d="M8 4.500C6 4.500 5.500 5.500 5.500 7v2.500c0 1.300-.700 2.500-2 2.500 1.300 0 2 1.200 2 2.500V17c0 1.500.500 2.500 2.500 2.500M16 4.500c2 0 2.500 1 2.500 2.500v2.500c0 1.300.700 2.500 2 2.500-1.300 0-2 1.200-2 2.500V17c0 1.500-.500 2.500-2.500 2.500"/>',
  };
  MQ.icon = (name, cls = '') => raw(`<svg class="mq-icon ${cls}" viewBox="0 0 24 24" aria-hidden="true">${(ICONS[name] || ICONS.info).replace(/(\d)\.(\d)00\b/g, '$1.$2')}</svg>`);
  const icon = MQ.icon;

  /* ------------------------------------------------------------ clock and formats */
  /* Now: the real time when a server is behind the page; the sample set's own moment in the demo and on a page that still shows snapshot data. */
  let sampleNow = new Date('2026-11-23T14:00:00-05:00');
  Object.defineProperty(MQ, 'now', { get: () => (MQ.live && !MQ.sampled?.size ? new Date() : sampleNow), set: v => { sampleNow = v; } });
  const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
  const DAYS = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
  const toDate = v => (v instanceof Date ? v : typeof v === 'number' ? new Date(v < 2e10 ? v * 1000 : v) : /^\d{4}-\d\d-\d\d$/.test(v || '') ? new Date(v + 'T12:00:00') : new Date(v));
  const pad = n => String(n).padStart(2, '0');
  /* How dates and times are written. The workspace's settings decide (General, Dates and times): the time zone, the
     date format and the clock. Until the workspace is read, and in the demo: the browser's zone, day month year,
     24 hours. */
  let formats = { timeZone: null, date: 'D MMM YYYY', time: '24h' };
  MQ.setFormats = f => { if (f && typeof f === 'object') formats = { timeZone: f.timeZone || null, date: f.date || formats.date, time: f.time || formats.time }; };
  /* The parts of a moment in the zone in force. A day given without a time (2026-11-23) is that day in every zone. */
  const partsOf = v => {
    const whole = typeof v === 'string' && /^\d{4}-\d\d-\d\d$/.test(v);
    const d = toDate(v);
    const local = { y: d.getFullYear(), m: d.getMonth(), d: d.getDate(), h: d.getHours(), min: d.getMinutes(), wd: d.getDay(), ok: !isNaN(d) };
    if (whole || !formats.timeZone || !local.ok) return local;
    try {
      const p = Object.fromEntries(new Intl.DateTimeFormat('en-US', { timeZone: formats.timeZone, year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: 'numeric', weekday: 'short', hourCycle: 'h23' }).formatToParts(d).map(x => [x.type, x.value]));
      return { y: Number(p.year), m: Number(p.month) - 1, d: Number(p.day), h: Number(p.hour) % 24, min: Number(p.minute), wd: DAYS.indexOf(p.weekday), ok: true };
    } catch { return local; }
  };
  /* A date in the format in force. Without its year where the caller asks for the short form and the year is this one. */
  const writeDate = (p, noYear) => {
    switch (formats.date) {
      case 'MMM D, YYYY': return `${MONTHS[p.m]} ${p.d}${noYear ? '' : ', ' + p.y}`;
      case 'YYYY-MM-DD': return `${p.y}-${pad(p.m + 1)}-${pad(p.d)}`;
      case 'DD/MM/YYYY': return `${pad(p.d)}/${pad(p.m + 1)}${noYear ? '' : '/' + p.y}`;
      case 'MM/DD/YYYY': return `${pad(p.m + 1)}/${pad(p.d)}${noYear ? '' : '/' + p.y}`;
      default: return `${p.d} ${MONTHS[p.m]}${noYear ? '' : ' ' + p.y}`;
    }
  };
  const fmtNum = n => (n == null || n === '' ? '' : Number(n).toLocaleString('en-US'));
  const fmt = (MQ.fmt = {
    num: fmtNum,
    /** 23 Nov 2026 (the year is left out for dates in the current year when short is set). */
    date(v, short) { if (!v) return ''; const p = partsOf(v); if (!p.ok) return ''; return writeDate(p, !!short && p.y === partsOf(MQ.now).y); },
    day(v) { if (!v) return ''; const p = partsOf(v); if (!p.ok) return ''; return `${DAYS[p.wd]}${formats.date === 'MMM D, YYYY' ? ',' : ''} ${writeDate(p, true)}`; },
    time(v) { if (!v) return ''; const p = partsOf(v); if (!p.ok) return ''; return formats.time === '12h' ? `${p.h % 12 || 12}:${pad(p.min)} ${p.h < 12 ? 'AM' : 'PM'}` : `${pad(p.h)}:${pad(p.min)}`; },
    holdUntil(v) {
      const date = v && fmt.date(v);
      return date ? `Held until ${date}, ${fmt.time(v)}` : '';
    },
    attention(item) {
      const held = item.kind === 'processing' && item.tone === 'warn' && fmt.holdUntil(item.holdUntil);
      return held ? `Stuck · ${held}` : item.reason || item.detail || '';
    },
    datetime(v) { return v ? `${fmt.date(v, true)}, ${fmt.time(v)}` : ''; },
    year(v) { if (!v) return ''; const p = partsOf(v); return p.ok ? String(p.y) : ''; },
    /** 5 min ago, 3 h ago, 2 d ago, in 4 d; falls back to the date after 30 days. */
    rel(v) {
      if (!v) return ''; const d = toDate(v); const s = (MQ.now - d) / 1000; const a = Math.abs(s); const w = s >= 0 ? x => x + ' ago' : x => 'in ' + x;
      if (a < 60) return 'now'; if (a < 3600) return w(Math.round(a / 60) + ' min'); if (a < 86400) return w(Math.round(a / 3600) + ' h');
      if (a < 86400 * 30) return w(Math.round(a / 86400) + ' d'); return fmt.date(d, true);
    },
    size(b) { if (b == null || b === '') return ''; const u = ['B', 'KB', 'MB', 'GB', 'TB']; let i = 0; let n = Number(b); while (n >= 1024 && i < 4) { n /= 1024; i++; } return `${n >= 100 || i < 2 ? Math.round(n) : n >= 10 ? n.toFixed(1) : n.toFixed(2)} ${u[i]}`; },
    speed(b) { return b ? fmt.size(b) + '/s' : ''; },
    /** Minutes to "2 h 14 min". */
    dur(min) { if (!min && min !== 0) return ''; const m = Math.round(min); return m >= 60 ? `${Math.floor(m / 60)} h${m % 60 ? ' ' + (m % 60) + ' min' : ''}` : `${m} min`; },
    /** Seconds to "12 min", "3 h 20 min", "2 d". */
    eta(sec) { if (sec == null || sec === '' || sec < 0) return ''; if (sec < 90) return Math.max(1, Math.round(sec)) + ' s'; if (sec < 5400) return Math.round(sec / 60) + ' min'; if (sec < 172800) return `${Math.floor(sec / 3600)} h ${pad(Math.round((sec % 3600) / 60))} min`; return Math.round(sec / 86400) + ' d'; },
    clock(ms) { if (!ms) return ''; const s = Math.round(ms / 1000); return `${Math.floor(s / 60)}:${pad(s % 60)}`; },
    pct(n) { return n == null ? '' : Math.round(n) + '%'; },
    money(n) { if (!n) return ''; return n >= 1e9 ? `$${(n / 1e9).toFixed(2)} billion` : n >= 1e6 ? `$${(n / 1e6).toFixed(n >= 1e8 ? 0 : 1)} million` : '$' + fmtNum(n); },
    ep(season, number) { return `S${pad(season)}E${pad(number)}`; },
    /** "en", "eng" and "english" to "English"; anything else comes back as given. */
    lang(c) {
      const odd = { und: 'Unknown', mis: 'Unknown', mul: 'Multiple languages', zxx: 'No speech' }[c];
      if (odd) return odd;
      try { return /^[a-z]{2,3}$/.test(c || '') ? new Intl.DisplayNames(['en'], { type: 'language' }).of(c) : /^[a-z]{4,}$/.test(c || '') ? fmt.cap(c) : c || ''; } catch { return c || ''; }
    },
    /** A list of language codes in words, each once: "English, Spanish". Past `max` names it is a count: "5 languages". */
    langs(list, max = 3) {
      const words = [...new Set((Array.isArray(list) ? list : list ? [list] : []).map(c => fmt.lang(c)).filter(Boolean))];
      return words.length > max ? `${words.length} languages` : words.join(', ');
    },
    country(c) { try { return /^[A-Z]{2}$/.test(c || '') ? new Intl.DisplayNames(['en'], { type: 'region' }).of(c) : c || ''; } catch { return c || ''; } },
    cap(s) { s = String(s || ''); return s ? s[0].toUpperCase() + s.slice(1) : ''; },
    /** A manager's quality name in the product's order: "WEBDL-1080p" to "1080p WEB-DL", "Remux-2160p" to "4K Remux". */
    quality(q) {
      const m = /^(.*?)[- ]?(\d{3,4})p$/i.exec(String(q || '').trim()); if (!m) return q || '';
      const src = { webdl: 'WEB-DL', 'web-dl': 'WEB-DL', webrip: 'WEBRip', bluray: 'BluRay', remux: 'Remux', hdtv: 'HDTV', dvd: 'DVD', sdtv: 'SDTV', '': '' }[m[1].toLowerCase().replace(/\s+/g, '')] ?? m[1];
      return `${Number(m[2]) >= 2160 ? '4K' : m[2] + 'p'} ${src}`.trim();
    },
    initials(name) { return String(name || '?').split(/\s+/).map(w => w[0]).slice(0, 2).join('').toUpperCase(); },
  });

  /* ------------------------------------------------------------------------ data */
  /* One set of shapes, two sources. Live: the server this page came from answers /api/v1.
     Sample: no server is behind the page (the demo), so the files under data/ answer.
     A page asks by name; which source answers is decided here, never in a page. */
  const cache = new Map();
  /** Names answered from the sample set although a server is there: their route is not live yet. */
  MQ.sampled = new Set();
  /* One way to read JSON, for every page. A brief failure on the way (the network, a timeout, a gateway between the
     browser and the server) is tried again twice. A session that expired at a sign-in gate is told apart from an
     error, since trying again cannot help it, and so is a request stopped inside the browser (by a content blocker):
     it fails at once, every time, while the browser is online. The error carries `kind` (timeout, network, blocked,
     status, auth, parse), `status` and `url`, for the page's words and its Details. */
  const TRANSIENT = [408, 425, 429, 500, 502, 503, 504, 520, 521, 522, 523, 524];
  const fail = (kind, message, url, status) => Object.assign(new Error(message), { kind, url, status });
  async function getJson(url, timeout = 30000, tries = 3, cacheMode = 'default', signal) {
    const api = url.startsWith('/api/');
    let last = null; let instant = 0;
    for (let i = 0; i < tries; i += 1) {
      if (i) await new Promise(ok => setTimeout(ok, i === 1 ? 800 : 2500));
      const t0 = performance.now();
      let r;
      try {
        const deadline = AbortSignal.timeout(timeout);
        r = await fetch(url, { cache: cacheMode, signal: signal && AbortSignal.any ? AbortSignal.any([signal, deadline]) : deadline, headers: { Accept: 'application/json' }, redirect: api ? 'manual' : 'follow' });
      } catch (e) {
        if (signal?.aborted) throw e;
        if (e?.name === 'TimeoutError') { last = fail('timeout', `Timed out after ${Math.round(timeout / 1000)} s`, url); if (i) break; continue; }
        if (performance.now() - t0 < 40 && navigator.onLine !== false) instant += 1;
        last = instant === i + 1 && i + 1 === tries ? fail('blocked', 'Stopped in the browser (an extension or content blocker)', url) : fail('network', 'Network error', url);
        continue;
      }
      /* An API answer never redirects: a redirect, or a page where JSON was asked for, is a sign-in gate asking for a new session. */
      if (api && (r.type === 'opaqueredirect' || r.status === 401)) throw fail('auth', 'Session expired', url, r.status || 401);
      if (!r.ok) {
        last = fail('status', `Server error ${r.status}`, url, r.status);
        if (api && r.status === 422 && /json/.test(r.headers.get('content-type') || '')) {
          try {
            const problem = await r.json();
            if (problem?.code === 'singularr.profile_missing') last.profileMissing = problem.detail;
          } catch { /* Fall back to the status code on an incomplete response. */ }
        }
        if (TRANSIENT.includes(r.status)) continue;
        throw last;
      }
      if (api && !/json/.test(r.headers.get('content-type') || '')) throw fail('auth', 'Session expired', url, r.status);
      try { return await r.json(); } catch { last = fail('parse', 'Incomplete answer', url, r.status); }
    }
    throw last;
  }
  /** GET under /api/v1, the way a page reads a part of a record: tried again on a brief failure; throws a typed error a page can show (MQ.failed).
      o.timeout (ms) and o.tries for a read known to take long: a manager's search asks every indexer. */
  MQ.fetchJson = (path, o = {}) => getJson('/api/v1' + path, o.timeout, o.tries, o.cache, o.signal);
  /** The words of a failed read: {title, detail, auth}. The title is the visible line; the detail goes behind Details. */
  MQ.failure = (e, what) => ({
    auth: e?.kind === 'auth',
    title: e?.kind === 'auth' ? 'Session expired' : `Couldn't load ${what}`,
    detail: [e?.message || String(e || ''), e?.url ? String(e.url).replace(location.origin, '') : '', fmt.time(new Date().toISOString())].filter(Boolean).join(' · '),
  });
  /** An error state: the visible line, its action (Retry, or Sign in for an expired session), and the cause behind Details. */
  MQ.failed = (e, what) => {
    const f = MQ.failure(e, what);
    return html`<div class="mq-failed">${MQ.empty(f.title, '', 'alert', html`<button type="button" class="mq-btn mq-btn--primary" data-retry${raw(f.auth ? ' data-signin' : '')}>${icon('refresh', 'mq-icon--sm')}${f.auth ? 'Sign in' : 'Retry'}</button>`)}<details class="mq-failed-why"><summary>Details</summary><code>${f.detail}</code></details></div>`;
  };
  /* Sign in again: a reload goes through the gate, which asks for the account. */
  doc.addEventListener('click', e => { if (e.target.closest('[data-signin]')) { e.preventDefault(); e.stopPropagation(); location.reload(); } }, true);
  /** GET under /api/v1 when a server is there. Null in the demo, and when the route fails. */
  const api = (MQ.api = path => (MQ.live ? getJson('/api/v1' + path).catch(() => null) : Promise.resolve(null)));
  /** A fresh key for one call: an act asked for twice under one key is sent once. */
  const freshKey = () => Array.from(crypto.getRandomValues(new Uint8Array(16)), b => b.toString(16).padStart(2, '0')).join('');
  /** The CSRF token the server set for this browser (the cookie the page can read). Every write sends it back. */
  const csrfToken = (MQ.csrf = () => (doc.cookie.match(/(?:^|;\s*)singularr_csrf=([^;]+)/) || [])[1] || '');
  /** POST, PUT, PATCH or DELETE under /api/v1, each call with a fresh Idempotency-Key and the CSRF token. Resolves to {ok, status, data}; never rejects. */
  MQ.newRequestKey = freshKey;
  MQ.send = async (method, path, body, signal, transport = {}) => {
    try {
      const csrf = csrfToken();
      const r = await fetch('/api/v1' + path, { ...transport, method, signal, headers: { Accept: 'application/json', 'Idempotency-Key': transport.headers?.['Idempotency-Key'] || freshKey(), ...(csrf ? { 'X-CSRF-Token': csrf } : {}), ...(body === undefined ? {} : { 'Content-Type': 'application/json' }) }, body: body === undefined ? undefined : JSON.stringify(body) });
      let data = null; try { data = await r.json(); } catch { /* no body */ }
      return { ok: r.ok, status: r.status, data };
    } catch (e) { return { ok: false, status: 0, data: { detail: String(e.message || e) } }; }
  };
  /* Each name's live route, and a mark that tells this client's shape from an older answer.
     A name whose route is missing or answers another shape falls back to the sample file and
     the page says so (the snapshot note), so a page turns live the day its route does. */
  const ROUTES = [
    [/^workspace\.json$/, '/workspace', j => Array.isArray(j.libraries)],
    [/^home\.json$/, '/home', j => Array.isArray(j.stats)],
    [/^discover\.json$/, '/discover', j => Array.isArray(j.rows)],
    [/^browse\/(.+)\.json$/, m => '/discover/' + encodeURIComponent(m[1]), j => Array.isArray(j.items)],
    [/^library-(movies|shows)\.json$/, m => '/library/' + m[1], j => Array.isArray(j.columns)],
    [/^requests\.json$/, '/requests', j => Array.isArray(j.requests)],
    /* The queue part: the Activity page reads /activity/history and /activity/wanted itself. No address ends in
       /api/v1/activity, which EasyPrivacy blocks (tools/blockcheck.py). */
    [/^activity\.json$/, '/activity/queue', j => Array.isArray(j.queue)],
    [/^calendar\.json$/, '/calendar', j => Array.isArray(j.items) && 'from' in j],
    [/^music\.json$/, '/music', j => Array.isArray(j.albums) && Array.isArray(j.artists), j => fixCovers(j)],
    [/^homevideo\.json$/, '/library/videos', j => Array.isArray(j.recordings)],
    [/^rules\.json$/, '/rules', j => Array.isArray(j.profiles)],
    [/^profiles\.json$/, '/profiles', j => Array.isArray(j.profiles) && !!j.options && !!j.source],
    [/^lists\.json$/, '/lists', j => Array.isArray(j.lists) && !!j.source],
    [/^lists-unlisted\.json$/, '/lists/unlisted', j => Array.isArray(j.groups) && Array.isArray(j.services)],
    [/^naming\.json$/, '/naming', j => Array.isArray(j.conventions)],
    [/^journal\.json$/, '/journal', j => Array.isArray(j.events)],
    [/^settings\.json$/, '/settings', j => Array.isArray(j.sections)],
    [/^integrations\.json$/, '/integrations', j => Array.isArray(j.integrations)],
    [/^integrations\/(.+)\.json$/, m => '/integrations/' + encodeURIComponent(m[1]), j => !!j && typeof j.id === 'string' && Array.isArray(j.settings)],
    [/^libraries\.json$/, '/libraries', j => Array.isArray(j.libraries)],
    [/^people\.json$/, '/people', j => Array.isArray(j.people) && Array.isArray(j.roles)],
    [/^keys\.json$/, '/keys', j => Array.isArray(j.items)],
    [/^key-grants\.json$/, '/keys/grants', j => Array.isArray(j.areas)],
    [/^jobs\.json$/, '/jobs', j => Array.isArray(j.jobs)],
    [/^system\.json$/, '/system', j => Array.isArray(j.services)],
    [/^notifications\.json$/, '/notifications', j => Array.isArray(j.channels)],
    [/^collections\.json$/, '/collections', j => !!j && !Array.isArray(j) && !j.items],
    [/^monitoring\/((?:movie|show)-\d+)\.json$/, m => '/titles/' + m[1] + '/monitoring', j => Array.isArray(j.libraries)],
    [/^failed-releases\/((?:movie|show)-\d+)\.json$/, m => '/titles/' + m[1] + '/failed-releases', j => Array.isArray(j.failures)],
  ];
  /* A cover inside the client is {local: path}. The server may send {live: url} or a plain path: both are read into that. */
  const fixCovers = j => {
    for (const list of [j.albums, j.artists]) for (const x of list || []) {
      const c = x.cover;
      if (typeof c === 'string') x.cover = { local: c }; else if (c?.live && !c.local) c.local = c.live;
      if (x.photo == null && x.cover?.local && list === j.artists) x.photo = x.cover.local;
    }
    return j;
  };
  const fromSample = path => getJson(MQ.root + 'data/' + path);
  let noteTimer;
  function noteSampled(name) {
    MQ.sampled.add(name);
    clearTimeout(noteTimer);
    noteTimer = setTimeout(() => {
      const top = $('.mq-main .mq-top'); if (!top) return;
      let bar = $('.mq-snapshot'); if (!bar) { bar = MQ.el('<div class="mq-snapshot" role="note"></div>'); top.after(bar); }
      bar.innerHTML = String(html`${icon('info', 'mq-icon--sm')}<span><b>Sample data</b></span>`);
    }, 60);
  }
  /* A route that is not there yet answers 404, 405 or 501: its sample record stands in, and the page says so.
     Anything else that goes wrong (the server answered 500, it did not answer, it timed out) is a failure of a
     route that exists, and the page says that: it never shows sample data in place of an answer that failed. */
  const MISSING = [404, 405, 501];
  async function load(path) {
    if (!MQ.live) return fromSample(path);
    for (const [re, to, mark, fix] of ROUTES) {
      const m = re.exec(path); if (!m) continue;
      const route = typeof to === 'function' ? to(m) : to;
      let j = null;
      try { j = await getJson('/api/v1' + route); } catch (e) {
        if (!MISSING.includes(e.status)) throw e;
      }
      if (j && mark(j)) return fix ? fix(j) : j;
      break;
    }
    if (path === 'workspace.json') { const w = await workspaceFromParts(); if (w) return w; }
    noteSampled(path);
    try { return await fromSample(path); } catch { throw new Error(`No data for ${path}`); }
  }
  /** The record of a name ('activity.json', 'browse/trending.json'), asked once. */
  MQ.data = path => {
    if (!cache.has(path)) cache.set(path, load(path).catch(e => { cache.delete(path); throw e; }));
    return cache.get(path);
  };
  MQ.maybe = path => MQ.data(path).catch(() => null);
  /* Until the server answers /workspace in one piece, the same record is put together from the routes it has. */
  async function workspaceFromParts() {
    const [who, ints, libs, sum] = await Promise.all([api('/whoami'), api('/integrations'), api('/libraries'), api('/summary')]);
    if (!who) return null;
    const all = libs?.items || [];
    const managers = Object.fromEntries(all.filter(l => l.section_key == null).map(l => [l.id, l]));
    const order = { movie: 0, show: 1, music: 2 };
    const libraries = all.filter(l => l.section_key != null).map(l => {
      const m = managers[l.managed_by] || {};
      /* Plex identifies a section's kind independently of its manager. */
      const kind = l.kind;
      return { id: l.id, kind, name: l.name, plexKey: l.section_key, manager: l.managed_by, locations: l.locations, titles: m.titles ?? (l.titles || null), have: m.copies ?? (l.copies || null), size: m.size_bytes ?? (l.size_bytes || null) };
    }).sort((a, b) => (order[a.kind] ?? 3) - (order[b.kind] ?? 3) || a.name.localeCompare(b.name));
    return {
      name: 'Singularr', mode: 'observe', user: { name: who.name, role: who.kind }, libraries, integrations: ints?.integrations || [],
      counts: { requestsPending: sum?.requests_pending || 0, attention: (sum?.downloads_stuck || 0) + (sum?.downloads_orphans || 0) + (sum?.imports_attention || 0), queue: sum?.downloads_active || 0 },
    };
  }
  const bucket = (id, n) => [...id].reduce((s, c) => s + c.charCodeAt(0), 0) % n;
  /* The server's title record, read into this client's field names. The renames (files, inLibrary), the numeric
     resolution and the library's name are on their way into the server; until they land both spellings are read. */
  const fixLibrary = t => {
    const lib = t?.library;
    const nameOf = id => (MQ.workspace?.libraries || []).find(l => l.id === id || l.manager === id)?.name || id;
    if (lib) {
      if (typeof lib.plays === 'number') lib.plays = lib.plays ? { count: lib.plays, last: lib.lastPlayed } : null;
      if (lib.library) lib.library = nameOf(lib.library);
      for (const e of lib.editions || []) {
        if (!e.files && e.copies) e.files = e.copies;
        for (const f of e.files || []) {
          if (typeof f.resolution === 'string') f.resolution = parseInt(f.resolution, 10) || null;
          if (f.library) f.library = nameOf(f.library);
        }
      }
    }
    for (const s of t?.seasons || []) if (!s.inLibrary && s.held) s.inLibrary = s.held;
    return t;
  };
  /** A title's full record: metadata, people, related titles, and what the library has of it. */
  MQ.title = async id => {
    const m = /^(movie|show)-(\d+)$/.exec(id);
    if (MQ.live) return m ? fixLibrary(await api(`/metadata/titles/${m[1]}/${m[2]}`)) : null;
    return (await MQ.maybe(`titles/${bucket(id, 64)}.json`))?.[id] || null;
  };
  MQ.person = async id => (MQ.live ? api(`/metadata/people/${String(id).replace('person-', '')}`) : (await MQ.maybe(`people/${bucket(id, 16)}.json`))?.[id] || null);
  /** One season's episodes with what the library has of each; null in the demo (the title record carries them there). */
  MQ.season = async (showId, n) => {
    const r = await api(`/metadata/shows/${String(showId).replace('show-', '')}/seasons/${n}`);
    for (const e of r?.episodes || []) if (typeof e.file?.resolution === 'string') e.file.resolution = parseInt(e.file.resolution, 10) || null;
    return r;
  };
  MQ.collection = async id => {
    if (MQ.live && /^collection-\d+$/.test(id)) return api(`/metadata/collections/${id.replace('collection-', '')}`);
    return (await MQ.maybe('collections.json'))?.[id] || null;
  };
  MQ.album = async id => {
    if (MQ.live) { const a = await api(`/music/albums/${encodeURIComponent(id)}`); if (a && Array.isArray(a.tracks)) return a; noteSampled('albums'); }
    return (await fromSample(`albums/${bucket(id, 16)}.json`).catch(() => null))?.[id] || null;
  };
  // A title can belong to several media server sections. Older rows name one library by ID or name.
  MQ.heldState = state => ['available', 'partial', 'inPlex'].includes(state);
  MQ.libraryKeys = row => row.nativeLibraries?.length ? row.nativeLibraries : row.library ? [row.library] : [];
  MQ.inSection = (row, section) => row.nativeLibraries?.length
    ? row.nativeLibraries.includes(section.id) : row.library === section.id || row.library === section.name;
  /** Rows stored as {columns, rows} become objects. */
  MQ.rows = t => t.rows.map(r => Object.fromEntries(t.columns.map((c, i) => [c, r[i]])));
  /** A brand mark from brand/: 'horizon', the symbol, or 'requests', the Singularr Requests lockup. Both files come,
      the one for a dark surface and the one for a light surface; the theme shows one (--mark-dark, --mark-light). */
  MQ.mark = (kind = 'horizon', alt = '') => {
    const [w, h] = kind === 'requests' ? [1232, 178] : [165, 104];
    return html`<img class="mq-mark mq-mark--${kind} mq-mark--dark" src="${MQ.root}brand/${kind}-dark.svg" alt="${alt}" width="${w}" height="${h}"><img class="mq-mark mq-mark--${kind} mq-mark--light" src="${MQ.root}brand/${kind}-light.svg" alt="${alt}" width="${w}" height="${h}">`;
  };
  MQ.sessionPoster = path => typeof path === 'string' && /^\/api\/v1\/server\/sessions\/[a-z0-9-]{1,32}\.[A-Za-z0-9-]{1,64}\.\d{10}\.[a-f0-9]{64}\/poster$/.test(path) ? path : '';
  MQ.img = (path, size = 'w342') => {
    if (!path) return '';
    if (/^\/api\/v1\/library\/posters\/(movie|show)\/[1-9][0-9]*$/.test(path)) {
      const width = /^w[0-9]+$/.test(size) ? Number(size.slice(1)) : 1200;
      return path + '?size=' + Math.max(64, Math.min(1200, width));
    }
    if (path.startsWith('art/')) return MQ.root + path;
    if (/^(https?:|\.\.\/|\/)/.test(path) && !/^\/[A-Za-z0-9][A-Za-z0-9_.-]*\.(jpe?g|png|svg|webp)$/.test(path)) return path;
    return `https://image.tmdb.org/t/p/${size}${path}`;
  };
  /** The logo of a studio or network in two tones, so a filled mark keeps its lines on either surface. */
  MQ.logo = path => MQ.img(path, 'w300_filter(duotone,ffffff,bababa)');
  /** The address of a page of this client: MQ.to('title', {id}), MQ.to('activity', null, {kind: 'movie'}). */
  MQ.to = (page, query, hash) => {
    const enc = o => (o ? new URLSearchParams(Object.entries(o).filter(([, v]) => v != null && v !== '')).toString() : '');
    const q = enc(query); const h = enc(hash);
    return (MQ.live ? (page === 'index' ? '/' : '/' + page) : MQ.root + page + '.html') + (q ? '?' + q : '') + (h ? '#' + h : '');
  };
  /** Where an id leads. */
  MQ.link = id => {
    const k = String(id || '').split('-')[0];
    const page = { movie: 'title', show: 'title', person: 'person', collection: 'collection', album: 'album', artist: 'artist' }[k];
    return page ? MQ.to(page, { id }) : '#';
  };
  MQ.param = k => new URLSearchParams(location.search).get(k);

  /* ---------------------------------------------------------------------- states */
  const STATES = {
    inPlex: ['In the library', 'ok'], unverified: ['Unverified', 'mute', 1],
    available: ['Available', 'ok'], partial: ['Partial', 'ok', 1], requested: ['Requested', 'warn'], pending: ['Pending', 'warn'],
    approved: ['Approved', 'info'], searching: ['Searching', 'info'], downloading: ['Downloading', 'info'], importing: ['Importing', 'info'],
    processing: ['Processing', 'proc'], seeding: ['Seeding', 'mute'], completed: ['Completed', 'mute'], missing: ['Missing', 'mute', 1], unaired: ['Not aired', 'mute'],
    attention: ['Needs attention', 'bad'], stuck: ['Stuck', 'bad'], failed: ['Failed', 'bad'], declined: ['Declined', 'mute'], withdrawn: ['Withdrawn', 'mute'],
    unassigned: ['Unassigned', 'warn'], grabbed: ['Grabbed', 'info'], queued: ['Queued', 'info'], monitored: ['Monitored', 'info'], unmonitored: ['Unmonitored', 'mute', 1],
    ok: ['Healthy', 'ok'], warn: ['Degraded', 'warn'], down: ['Offline', 'bad'], continuing: ['Continuing', 'ok'], ended: ['Ended', 'mute'], upcoming: ['Upcoming', 'info'],
    /* A role Singularr fills itself: a dot of its own, never the dot of something switched off. */
    builtin: ['Built in', 'self'],
  };
  STATES.unreleased = ['Not released', 'mute'];
  STATES.upgrade = ['Can be upgraded', 'warn'];
  if (MQ.face === 'portal') STATES.processing = ['In progress', 'info'];
  /* What a media server holds is named after the server, where the workspace has exactly one. */
  MQ.inServer = () => {
    const names = [...new Set((MQ.workspace?.integrations || []).filter(i => i && MQ.MEDIA_SERVERS.includes(i.type) && i.configured !== false).map(i => i.name))];
    return names.length === 1 ? `In ${names[0]}` : 'In the library';
  };
  MQ.state = key => { const s = key === 'inPlex' ? [MQ.inServer(), 'ok'] : STATES[key] || [key ? String(key)[0].toUpperCase() + String(key).slice(1) : '', 'mute']; return { key, label: s[0], tone: s[1], outline: !!s[2] }; };
  /** A dot and a word: the status form for tables and text. */
  MQ.stateDot = (key, label) => { const s = MQ.state(key); return html`<span class="mq-state" data-tone="${s.tone}"${raw(s.outline ? ' data-outline="1"' : '')}><span class="mq-dot"></span>${label || s.label}</span>`; };
  /** A small solid badge: the status form on artwork and in headers. */
  MQ.badge = (key, label) => { const s = MQ.state(key); return html`<span class="mq-badge" data-tone="${s.tone}"${raw(s.outline ? ' data-outline="1"' : '')}>${label || s.label}</span>`; };
  const MARKS = { inPlex: 'library', available: 'check', partial: 'minus', requested: 'clock', pending: 'clock', approved: 'clock', searching: 'search', downloading: 'download', importing: 'download', processing: 'refresh', attention: 'alert', failed: 'alert' };

  /* ---------------------------------------------------------------------- pieces */
  /** An image with a plain fallback tile. cls adds classes to both. */
  /** The data-th attribute of an image with a ThumbHash (base64), or nothing. */
  MQ.th = hash => raw(typeof hash === 'string' && hash ? ` data-th="${esc(hash)}"` : '');
  MQ.art = (path, size, label, cls = '', hash = '') => path
    ? html`<img class="${cls}" src="${MQ.img(path, size)}" alt="" loading="lazy" data-l="${label || ''}"${MQ.th(hash)}>`
    : html`<span class="mq-noart ${cls}">${label || ''}</span>`;
  /* An image that fails to load becomes the plain tile. */
  doc.addEventListener('error', e => {
    const t = e.target;
    /* One with a ThumbHash keeps its picture. */
    if (t?.tagName !== 'IMG' || t.dataset.keep || (t.dataset.th != null && t.dataset.painted != null)) return;
    const s = doc.createElement('span'); s.className = ('mq-noart ' + t.className).trim(); s.textContent = t.dataset.l || ''; t.replaceWith(s);
  }, true);
  /** A poster card. opts: meta (text or markup under the title), flag (markup in the corner; '' for none), href, wide, square,
      progress (0 to 100) with progressTone, noKind (leave "Movie" or "Show" out of the meta line), quick: false (no plus). */
  MQ.card = (c, opts = {}) => {
    const s = c.state && MQ.state(c.state);
    const mark = opts.flag ?? (s && MARKS[c.state] ? html`<span class="mq-card-mark" data-tone="${s.tone}" data-tip="${s.label}">${icon(MARKS[c.state])}</span>` : '');
    const meta = opts.meta ?? MQ.join([c.year, opts.noKind ? '' : c.kind === 'show' ? 'Show' : c.kind === 'movie' ? 'Movie' : ''], raw('<span class="faint">·</span>'));
    const tag = raw(opts.href === false ? 'span' : 'a');
    const address = opts.href === false ? raw('tabindex="-1"') : raw(`href="${esc(opts.href || MQ.link(c.id))}"`);
    return html`<${tag} class="mq-card${opts.wide ? ' mq-card--wide' : ''}${opts.square ? ' mq-card--square' : ''}" ${address} data-id="${c.selectionId || c.id}">
      <span class="mq-card-art">${MQ.art(opts.wide ? c.backdrop || c.poster : c.poster || c.cover, opts.wide ? 'w500' : 'w342', c.title, '', opts.wide && c.backdrop ? c.backdropHash : c.posterHash)}${mark ? html`<span class="mq-card-flag">${mark}</span>` : ''}${opts.progress != null ? html`<span class="mq-card-bar"><span style="--p:${opts.progress}%"${raw(opts.progressTone ? ` data-tone="${opts.progressTone}"` : '')}></span></span>` : ''}${!c.state && opts.quick !== false && /^(movie|show)-\d+$/.test(c.id || '') ? html`<span class="mq-card-quick" role="button" tabindex="0" data-quickreq="${c.id}" data-tip="Request" aria-label="Request ${c.title}">${icon('plus')}</span>` : ''}</span>
      <span class="mq-card-title">${c.title || c.name}</span><span class="mq-card-meta">${meta}</span>${MQ.ratings(c, true)}</${tag}>`;
  };
  /** The first cell of a table row about a title: thumbnail, title with year, a second line. opts: href, mono, square, noYear, note (a red
      or amber line instead of sub), plain (the title is its own link inside a plain container, so the second line can hold links). */
  MQ.titleCell = (c, sub, opts = {}) => {
    /* The thumbnail has its own box, so its ThumbHash picture lies on it and not over the row. */
    const art = html`<span class="mq-cell-art">${MQ.art(c.poster || c.cover?.local || c.cover, 'w92', '', '', c.posterHash)}</span>`;
    const title = html`<b>${c.title || c.name}${c.year && !opts.noYear ? html`<i>${c.year}</i>` : ''}</b>`;
    const cls = 'mq-cell-title' + (opts.square ? ' mq-cell-title--square' : '');
    if (opts.plain) {
      const href = opts.href === false ? null : opts.href || MQ.link(c.id);
      return html`<span class="${cls}">${href ? html`<a href="${href}" tabindex="-1" aria-hidden="true">${art}</a>` : art}<span>
        ${href ? html`<a class="mq-cell-name" href="${href}">${title}</a>` : html`<span class="mq-cell-name">${title}</span>`}${sub ? html`<small>${sub}</small>` : ''}</span></span>`;
    }
    return html`<a class="${cls}" href="${opts.href || MQ.link(c.id)}">${art}<span>${title}${opts.note ? html`<span class="mq-cell-note"${raw(opts.noteTone ? ` data-tone="${opts.noteTone}"` : '')}>${opts.note}</span>` : sub ? html`<small class="${opts.mono ? 'mono' : ''}">${sub}</small>` : ''}</span></a>`;
  };
  MQ.personCard = (p, sub, href = MQ.link(p.id)) => html`<a class="mq-person" href="${href}"><span class="mq-person-art">${MQ.art(p.photo, 'w185', fmt.initials(p.name))}</span><b>${p.name}</b><small>${sub ?? p.role ?? p.job ?? ''}</small></a>`;
  let sliderSeq = 0;
  /** A titled row that scrolls sideways. items is a list of markup. opts: href and more (a link on the right), count. */
  MQ.slider = (title, items, opts = {}) => {
    if (!items || !items.length) return '';
    const id = 'sl' + ++sliderSeq;
    return html`<section class="mq-section mq-slider${opts.cls ? ' ' + opts.cls : ''}"><div class="mq-section-head"><h2>${title}${opts.count != null ? html`<span class="mq-count">${fmtNum(opts.count)}</span>` : ''}</h2>
      <div class="mq-section-tools">${opts.href ? html`<a class="mq-link" href="${opts.href}">${opts.more || 'See all'}</a>` : ''}<span class="mq-slider-nav"><button class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-slide="-1" data-for="${id}" aria-label="Scroll back">${icon('left')}</button><button class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-slide="1" data-for="${id}" aria-label="Scroll forward">${icon('right')}</button></span></div></div>
      <div class="mq-slider-track" id="${id}">${items}</div></section>`;
  };
  MQ.progress = (pct, tone, label) => html`<span class="mq-progress" data-tone="${tone || 'info'}"><span class="mq-progress-track"><span class="mq-progress-fill" style="--p:${Math.max(0, Math.min(100, pct || 0))}%"></span></span><small>${label ?? fmt.pct(pct)}</small></span>`;
  /** "1080p WEB-DL" with small marks for 4K and HDR. Takes anything with resolution, source, hdr, quality. */
  MQ.quality = q => {
    if (!q) return '';
    const res = q.resolution ? (q.resolution >= 2160 ? '4K' : q.resolution + 'p') : '';
    const text = [res, q.source].filter(Boolean).join(' ') || q.quality || '';
    return html`<span class="mq-qual"><b>${text}</b>${q.hdr ? html`<i data-k="hdr">${String(q.hdr).includes('DV') ? 'DV' : 'HDR'}</i>` : ''}</span>`;
  };
  /** What a file is, in the server's names (`media`: {video, bitDepth, range, audio, channels}): its video in the words
      of every table and page ("HEVC · 10-bit · DV HDR10"), its audio ("EAC3 Atmos 5.1"), the text a search reads (each
      name with the other words it is found by, `words` of the library tables) and the facets of a table whose rows
      carry their files' names (of(row) gives the list; a row matches when any of its files does). */
  MQ.media = {
    video: m => (m ? [m.video, m.bitDepth ? `${m.bitDepth}-bit` : '', m.range].filter(Boolean).join(' · ') : ''),
    audio: m => (m ? [m.audio, m.channels].filter(Boolean).join(' ') : ''),
    text: (list, words) => (list || []).flatMap(m => [m.video, m.range, m.audio, m.channels, m.bitDepth ? `${m.bitDepth}-bit` : '']
      .filter(Boolean).flatMap(n => [n, ...((words || {})[n] || [])])).join(' '),
    /** The words a search finds at the start of a word only (a table's `terms`): every word of the names in the rows
        and of `words`, so dv finds Dolby Vision and not adventure. lists: the rows' lists of names. */
    terms(words, lists) {
      const out = new Set();
      const add = n => String(n).toLowerCase().split(/\s+/).forEach(w => w && out.add(w));
      for (const [name, list] of Object.entries(words || {})) { add(name); (list || []).forEach(add); }
      for (const list of lists) for (const m of list || []) [m.video, m.range, m.audio].forEach(n => n && add(n));
      return out;
    },
    facets(of) {
      const vals = (r, f) => [...new Set((of(r) || []).map(f).filter(Boolean))];
      return [
        { key: 'video', label: 'Video codec', value: r => vals(r, m => m.video), sort: 'count' },
        { key: 'depth', label: 'Bit depth', value: r => vals(r, m => (m.bitDepth ? `${m.bitDepth}-bit` : '')) },
        { key: 'range', label: 'Dynamic range', value: r => vals(r, m => m.range), sort: 'count' },
        { key: 'audio', label: 'Audio codec', value: r => vals(r, m => m.audio), sort: 'count' },
        { key: 'channels', label: 'Channels', value: r => vals(r, m => m.channels) },
      ];
    },
    /** A table cell of a title's files (`media` of the library tables, each with its count of files): the words most
        of its files have, and "+N" for the others, which its tooltip lists with their counts. which: 'video' | 'audio'. */
    cell(list, which) {
      const files = new Map();
      for (const m of list || []) { const w = MQ.media[which](m); if (w) files.set(w, (files.get(w) || 0) + (m.files || 1)); }
      const words = [...files.keys()].sort((a, b) => files.get(b) - files.get(a));
      if (!words.length) return '';
      const tip = words.length > 1 ? words.map(w => `${w}: ${MQ.plural(files.get(w), 'file')}`).join(', ') : '';
      return html`<span class="mq-media"${raw(tip ? ` data-tip="${esc(tip)}"` : '')}>${words[0]}${words.length > 1 ? html` <span class="faint">+${words.length - 1}</span>` : ''}</span>`;
    },
  };
  const ratingSources = {
    rtCritics: { label: 'Rotten Tomatoes critics', short: 'RT critics', scale: 100, percent: true },
    rtAudience: { label: 'Rotten Tomatoes audience', short: 'RT audience', scale: 100, percent: true },
    imdb: { label: 'IMDb', scale: 10 }, tmdb: { label: 'TMDB', scale: 10 },
    metacritic: { label: 'Metacritic', scale: 100 }, trakt: { label: 'Trakt', scale: 10 },
    tvdb: { label: 'TheTVDB', scale: 10 },
  };
  const defaultSources = ['rtCritics', 'rtAudience', 'imdb'];
  const ratingCache = new WeakMap();
  const sourceIds = Object.keys(ratingSources);
  let cardSources;
  try {
    const saved = JSON.parse(localStorage.getItem('mq:card-ratings'));
    if (Array.isArray(saved)) cardSources = saved.filter(source => sourceIds.includes(source));
  } catch { /* Defaults apply when browser storage is unavailable. */ }

  // Older detail responses explicitly name their sources. An unlabeled library score has
  // different origins across managers, so only named facts can supply a provider rating.
  function scores(title) {
    if (!title || typeof title !== 'object') return [];
    if (ratingCache.has(title)) return ratingCache.get(title);
    const legacy = title.ratings || title;
    const facts = title.ratingSources ?? [
      { source: 'rtCritics', score: legacy.rt?.critics ?? (typeof title.rt === 'number' ? title.rt : null), scale: 100 },
      { source: 'rtAudience', score: legacy.rt?.audience, scale: 100 },
      { source: 'imdb', score: legacy.imdb?.score ?? (typeof title.imdb === 'number' ? title.imdb : null), votes: legacy.imdb?.votes, scale: 10 },
      { source: 'tmdb', score: legacy.tmdb?.score, votes: legacy.tmdb?.votes, scale: 10 },
      { source: 'metacritic', score: legacy.metacritic, scale: 100 },
    ];
    const known = Array.isArray(facts) ? facts.filter(f => f && Object.hasOwn(ratingSources, f.source) && Number.isFinite(f.score)
      && f.scale === ratingSources[f.source].scale && f.score >= 0 && f.score <= f.scale) : [];
    const ordered = sourceIds.map(source => known.find(f => f.source === source)).filter(Boolean);
    ratingCache.set(title, ordered);
    return ordered;
  }
  const ratingNumber = f => f.scale === 10 ? f.score.toFixed(1) : String(Number(f.score.toFixed(1)));
  const ratingValue = f => ratingSources[f.source].percent && f.scale === 100 ? `${ratingNumber(f)}%` : `${ratingNumber(f)}/${f.scale}`;
  const stripSources = ['rtCritics', 'rtAudience', 'imdb', 'tmdb'];
  const stripValue = f => f.source === 'tmdb' ? `${Math.round(100 * f.score / f.scale)}%`
    : f.source === 'imdb' ? ratingNumber(f) : ratingValue(f);
  function publisherMark(f) {
    if (f.source === 'rtCritics') {
      if (f.classification === 'rotten') return 'rt-rotten';
      if (['fresh', 'certifiedFresh'].includes(f.classification)) return 'rt-fresh';
      return f.score >= 60 ? 'rt-fresh' : 'rt-rotten';
    }
    if (f.source === 'rtAudience') {
      if (f.classification === 'spilled') return 'rt-stale';
      if (f.classification === 'upright') return 'rt-hot';
      return f.score >= 60 ? 'rt-hot' : 'rt-stale';
    }
    return f.source;
  }
  const providerNames = { seerr: 'Seerr', plex: 'Plex', radarr: 'Radarr', sonarr: 'Sonarr', tmdb: 'TMDB' };
  const publisherPages = {
    tmdb: ['www.themoviedb.org', /^\/(movie|tv)\/[1-9]\d{0,17}\/?$/],
    imdb: ['www.imdb.com', /^\/title\/tt\d{1,18}\/?$/],
    rtCritics: ['www.rottentomatoes.com', /^\/(m|tv)\/[a-z0-9_-]{1,200}\/?$/i],
    rtAudience: ['www.rottentomatoes.com', /^\/(m|tv)\/[a-z0-9_-]{1,200}\/?$/i],
    metacritic: ['www.metacritic.com', /^\/(movie|tv)\/[a-z0-9_-]{1,200}\/?$/i],
    trakt: ['trakt.tv', /^\/search\/tmdb\/[1-9]\d{0,17}\/?$/],
    tvdb: ['thetvdb.com', /^\/dereferrer\/series\/[1-9]\d{0,17}\/?$/],
  };
  function publisherLink(fact) {
    if (!fact.url) return null;
    try {
      const url = new URL(fact.url);
      const [domain, page] = publisherPages[fact.source];
      if (url.protocol !== 'https:' || url.username || url.password || url.port ||
          url.hostname !== domain || !page.test(url.pathname)) return null;
      const kinds = url.searchParams.getAll('id_type');
      url.hash = ''; url.search = '';
      if (fact.source === 'trakt') {
        if (kinds.length !== 1 || !['movie', 'show'].includes(kinds[0])) return null;
        url.searchParams.set('id_type', kinds[0]);
      }
      return url.href;
    } catch { return null; }
  }
  function ratingBadges(title, mode) {
    const compact = mode === 'card';
    const details = mode === 'details';
    let facts = scores(title);
    if (compact) {
      const preferred = facts.filter(f => (cardSources ?? defaultSources).includes(f.source));
      facts = !preferred.length && cardSources === undefined ? facts.slice(0, 1) : preferred;
    }
    if (mode === 'header') {
      const primary = facts.filter(f => stripSources.includes(f.source));
      facts = primary.length ? primary : facts;
    }
    if (!facts.length) return '';
    const items = facts.map(f => {
      const source = ratingSources[f.source], value = ratingValue(f);
      const votes = Number.isSafeInteger(f.votes) && f.votes >= 0 ? MQ.plural(f.votes, 'vote') : '';
      const observed = !compact && f.observedAt ? fmt.date(f.observedAt) : '';
      const recorded = observed ? 'Recorded ' + observed : '';
      const via = !compact && providerNames[f.via] ? 'Via ' + providerNames[f.via] : '';
      const label = [`${source.label} ${value}`, votes, via, recorded].filter(Boolean).join(', ');
      const mark = f.source === 'metacritic' ? html`<small class="mq-rating-name" aria-hidden="true">MC</small>`
        : html`<svg class="mq-publisher-mark" data-src="${f.source}" data-publisher="${f.source}" aria-hidden="true" focusable="false"><use href="brand/publisher-marks.svg?v=seerr-18a90b4#${publisherMark(f)}"></use></svg>`;
      const reading = [votes, via, recorded].filter(Boolean).join(' · ');
      const content = details ? html`${mark}<span class="mq-rating-publisher"><span>${source.label}</span>${reading ? html`<small>${reading}</small>` : ''}</span><b>${value}</b>`
        : html`${mark}<b>${stripValue(f)}</b>`;
      const url = !compact && publisherLink(f);
      return url ? html`<a class="mq-rating" href="${url}" aria-label="${label}" data-tip="${label}" target="_blank" rel="noopener noreferrer">${content}</a>`
        : mode === 'header' ? html`<span class="mq-rating" role="img" tabindex="0" aria-label="${label}" data-tip="${label}">${content}</span>`
        : html`<span class="mq-rating" aria-label="${label}" data-tip="${label}" title="${label}">${content}</span>`;
    });
    return html`<span class="mq-ratings mq-ratings--${mode}">${items}</span>`;
  }
  MQ.ratings = (title, compact = false) => ratingBadges(title, compact ? 'card' : 'header');
  MQ.ratingDetails = title => ratingBadges(title, 'details');
  MQ.ratingDisplay = {
    sources: ratingSources, scores, value: ratingValue,
    selected: () => cardSources ?? defaultSources,
    save(ids) {
      cardSources = ids.filter(id => sourceIds.includes(id));
      try { localStorage.setItem('mq:card-ratings', JSON.stringify(cardSources)); } catch { /* This page retains the selection. */ }
    },
  };
  MQ.metaline = parts => html`<div class="mq-metaline">${parts.filter(p => p != null && p !== false && String(p) !== '').map(p => html`<span>${p}</span>`)}</div>`;
  /** A definition list from [label, value] pairs; empty values are left out. */
  MQ.facts = (pairs, cls = '') => html`<dl class="mq-facts ${cls}">${pairs.filter(p => p && p[1] != null && p[1] !== false && String(p[1]) !== '').map(([k, v]) => html`<div><dt>${k}</dt><dd>${v}</dd></div>`)}</dl>`;
  MQ.kv = pairs => html`<dl class="mq-kv">${pairs.filter(p => p && p[1] != null && String(p[1]) !== '').map(([k, v]) => html`<dt>${k}</dt><dd>${v}</dd>`)}</dl>`;
  /* Numbers in words: "3", "1 and 2", "1 to 4", "1 to 3 and 5". */
  const numberWords = list => {
    const s = [...new Set(list)].sort((a, b) => a - b); const runs = [];
    for (let i = 0; i < s.length; i++) { let j = i; while (s[j + 1] === s[j] + 1) j++; runs.push(j > i + 1 ? `${s[i]} to ${s[j]}` : j === i + 1 ? `${s[i]} and ${s[j]}` : String(s[i])); i = j; }
    return runs.length > 1 ? runs.slice(0, -1).join(', ') + ' and ' + runs[runs.length - 1] : runs[0] || '';
  };
  MQ.numberWords = numberWords;
  /** What a request asks for, in words: "Movie", "Season 2", "Seasons 1 to 3", "Season 3, episodes 4 and 5". */
  MQ.what = w => {
    if (!w || w.type === 'movie') return 'Movie';
    if (w.type === 'seasons') {
      const s = w.seasons || [];
      if (!s.length) return { all: 'All seasons', first: 'First season', latest: 'Latest season' }[w.scope] || 'Seasons';
      return `${s.length === 1 ? 'Season' : 'Seasons'} ${numberWords(s)}`;
    }
    return (w.items || []).map(it => (!it.episodes || !it.episodes.length ? `Season ${it.season}` : `Season ${it.season}, ${it.episodes.length === 1 ? 'episode' : 'episodes'} ${numberWords(it.episodes)}`)).join('; ');
  };
  MQ.whatCount = w => (!w || w.type === 'movie' || (w.type === 'seasons' && w.scope && !(w.seasons || []).length) ? '' : w.type === 'seasons' ? MQ.plural((w.seasons || []).length, 'season') : MQ.plural((w.items || []).reduce((n, it) => n + (it.episodes?.length || 0), 0), 'episode'));
  MQ.avatar = (name, cls = '') => html`<span class="mq-avatar ${cls}" aria-hidden="true">${fmt.initials(name)}</span>`;
  MQ.user = by => html`<span class="mq-cell-user">${MQ.avatar(by?.name, 'mq-avatar--sm')}${by?.name || ''}</span>`;
  const PIPE = ['requested', 'approved', 'searching', 'downloading', 'importing', 'available'];
  const PIPE_LABEL = { requested: 'Requested', approved: 'Approved', searching: 'Searching', downloading: 'Downloading', importing: 'Importing', available: 'Available' };
  /** The pipeline as steps; status is where the item is now. */
  MQ.steps = (status, mini) => {
    const at = { pending: 0, processing: 4, partial: 5, attention: 3, failed: 3 }[status] ?? PIPE.indexOf(status);
    if (at < 0) return MQ.stateDot(status);
    const tone = ['attention', 'failed'].includes(status) ? 'bad' : status === 'available' ? 'ok' : 'info';
    return html`<span class="mq-steps${mini ? ' mq-steps--mini' : ''}" data-tip="${MQ.state(status).label}">${PIPE.map((k, i) => html`<span class="mq-step"${raw(i < at || status === 'available' ? ' data-done="1"' : i === at ? ` data-now="1" data-tone="${tone}"` : '')}>${PIPE_LABEL[k]}</span>`)}</span>`;
  };
  /** A labeled bar: used of total. opts: text (the right-hand words), tone. */
  MQ.meter = (label, used, total, opts = {}) => html`<div class="mq-meter"><div class="mq-meter-head"><span>${label}</span><small>${opts.text ?? (total == null ? `${fmt.num(used)}, no limit` : `${fmt.num(used)} of ${fmt.num(total)}`)}</small></div><div class="mq-meter-track"><span style="--p:${total ? Math.min(100, (100 * used) / total) : 0}%"${raw(opts.tone ? ` data-tone="${opts.tone}"` : '')}></span></div></div>`;
  MQ.empty = (title, text, iconName = 'info', action) => html`<div class="mq-empty">${icon(iconName)}<b>${title}</b>${text ? html`<p>${text}</p>` : ''}${action ? html`<div class="mq-empty-action">${action}</div>` : ''}</div>`;
  MQ.callout = (title, text, tone = 'info', action) => html`<div class="mq-callout" data-tone="${tone}">${icon(tone === 'bad' || tone === 'warn' ? 'alert' : 'info')}<div><b>${title}</b>${text ? html`<p>${text}</p>` : ''}</div>${action || ''}</div>`;
  /** A score trace: [{label, points, why}] as the "why" table. */
  MQ.trace = (trace, total) => !trace?.length ? '' : html`<table class="mq-trace"><tbody>${trace.map(t => html`<tr><td data-sign="${t.muted ? '0' : t.points > 0 ? '+' : t.points < 0 ? '-' : '0'}">${t.points > 0 ? '+' : ''}${fmtNum(t.points ?? 0)}</td><td>${t.label}<small>${t.why || ''}</small></td></tr>`)}</tbody>${total != null ? html`<tfoot><tr><td>${fmtNum(total)}</td><td>Score</td></tr></tfoot>` : ''}</table>`;

  /* -------------------------------------------------------------------- overlays */
  const closers = [];
  const closeTop = () => { const c = closers.at(-1); if (c) c(true); return !!c; };
  doc.addEventListener('keydown', e => { if (e.key === 'Escape' && closeTop()) e.stopPropagation(); });
  const modalLayers = [];
  const modalMenus = new WeakMap();
  const menuOpeners = new WeakMap();
  function inMenuTree(menu, target) {
    for (let current = target?.closest?.('.mq-menu'); current; current = menuOpeners.get(current)?.closest('.mq-menu')) {
      if (current === menu) return true;
    }
    return false;
  }
  const inertByModal = new Set();
  function refreshModal() {
    for (const el of inertByModal) el.inert = false;
    inertByModal.clear();
    const layer = modalLayers.at(-1);
    if (!layer) return;
    for (const el of doc.body.children) {
      if (el === layer.node || el === layer.scrim || modalMenus.get(el) === layer.node || el.inert) continue;
      el.inert = true;
      inertByModal.add(el);
    }
  }
  doc.addEventListener('keydown', e => {
    const layer = modalLayers.at(-1);
    if (!layer || e.key !== 'Tab') return;
    const roots = [layer.node, ...Array.from(doc.body.children).filter(el => modalMenus.get(el) === layer.node)];
    const selector = 'a[href], button, input, select, textarea, [tabindex], [contenteditable="true"]';
    const stops = roots.flatMap(root => Array.from(root.querySelectorAll(selector)))
      .filter(el => el.tabIndex >= 0 && !el.matches(':disabled') && !el.closest('[inert]') && el.getClientRects().length);
    const index = stops.indexOf(doc.activeElement);
    if (index < 0 || (e.shiftKey ? index === 0 : index === stops.length - 1)) {
      e.preventDefault();
      (stops[e.shiftKey ? stops.length - 1 : 0] || layer.node).focus();
    }
  });
  function overlay(node, { scrim = true, onClose, canClose } = {}) {
    const s = scrim ? MQ.el('<div class="mq-scrim"></div>') : null;
    if (s) doc.body.append(s);
    doc.body.append(node);
    // Choosing a menu command removes that menu. Its surviving opener is the return
    // target when the selected command (or a whole parent submenu) has disappeared.
    const triggers = [];
    for (let target = doc.activeElement; target; target = menuOpeners.get(target.closest('.mq-menu'))) {
      triggers.push(target);
    }
    const layer = { node, scrim: s };
    modalLayers.push(layer);
    node.tabIndex = -1;
    refreshModal();
    const close = () => {
      if (canClose && !canClose()) return;
      const index = modalLayers.indexOf(layer);
      if (index < 0) return;
      const wasTop = index === modalLayers.length - 1;
      modalLayers.splice(index, 1);
      const i = closers.indexOf(close);
      if (i >= 0) closers.splice(i, 1);
      for (const el of Array.from(doc.body.children)) {
        if (modalMenus.get(el) === node) el.closeMenu();
      }
      node.remove(); s?.remove();
      refreshModal();
      onClose?.();
      if (wasTop) {
        const opener = triggers.find(el => el.isConnected && !el.closest('[inert]') && !el.matches(':disabled') && el.getClientRects().length);
        (opener || modalLayers.at(-1)?.node)?.focus({ preventScroll: true });
      }
    };
    s?.addEventListener('click', close);
    node.addEventListener('click', e => { if (e.target.closest('[data-close]')) close(); });
    closers.push(close);
    (node.querySelector('[autofocus]') || node.querySelector('[data-close]'))?.focus();
    return close;
  }
  /** The side drawer. opts: title, sub, art (markup), head (markup under the title), body, foot (markup), wide, cls, canClose, onClose. Returns {el, close}. */
  MQ.drawer = opts => {
    MQ.drawer.current?.close();
    const el = MQ.el(html`<aside class="mq-drawer${opts.wide ? ' mq-drawer--wide' : ''}${opts.cls ? ' ' + opts.cls : ''}" role="dialog" aria-modal="true" aria-label="${opts.label || opts.title || 'Details'}">
      <header class="mq-drawer-head">${opts.art || ''}<div><h2>${opts.title}</h2>${opts.sub ? html`<p>${opts.sub}</p>` : ''}${opts.head || ''}</div><button class="mq-btn mq-btn--ghost mq-btn--icon" data-close aria-label="Close">${icon('x')}</button></header>
      <div class="mq-drawer-body">${opts.body || ''}</div>${opts.foot ? html`<footer class="mq-drawer-foot">${opts.foot}</footer>` : ''}</aside>`);
    const close = overlay(el, { canClose: opts.canClose, onClose: () => { MQ.drawer.current = null; opts.onClose?.(); } });
    return (MQ.drawer.current = { el, close });
  };
  MQ.dialog = opts => {
    const el = MQ.el(html`<div class="mq-dialog${opts.wide ? ' mq-dialog--wide' : ''}" role="dialog" aria-modal="true" aria-label="${opts.title}">
      <header class="mq-dialog-head"><h2>${opts.title}</h2><button class="mq-btn mq-btn--ghost mq-btn--icon" data-close aria-label="Close">${icon('x')}</button></header>
      <div class="mq-dialog-body">${opts.body || ''}</div>${opts.foot ? html`<footer class="mq-dialog-foot">${opts.foot}</footer>` : ''}</div>`);
    return { el, close: overlay(el, { onClose: opts.onClose, canClose: opts.canClose }) };
  };
  /** A menu under a button. items: [{label, icon, hint, href, tone, disabled, onClick}] | '-' | {heading}; or markup. Returns {el, close}. */
  MQ.menu = (anchor, items, opts = {}) => {
    if (anchor._menu) { anchor._menu(); return null; }
    /* On an installation an item that can never act (never) is left out, and a line never stands beside nothing. */
    if (Array.isArray(items) && MQ.live) items = items.filter(it => !it?.never)
      .filter((it, i, all) => it !== '-' || (i > 0 && i < all.length - 1 && all[i - 1] !== '-'));
    const body = Array.isArray(items) ? items.map((it, i) => it === '-' ? html`<div class="mq-menu-sep"></div>` : it.heading ? html`<div class="mq-menu-label">${it.heading}</div>`
      : html`<${raw(it.href ? 'a' : 'button')} class="mq-menu-item" ${raw(it.href ? `href="${esc(it.href)}"` : 'type="button"')} data-i="${i}"${raw(it.tone ? ` data-tone="${it.tone}"` : '')}${raw(it.disabled ? ' aria-disabled="true"' : '')}${raw(it.tip ? ` data-tip="${esc(it.tip)}"` : '')}>${it.icon ? icon(it.icon) : ''}<span>${it.label}</span>${it.hint != null ? html`<small>${it.hint}</small>` : ''}${it.checked ? icon('check') : ''}</${raw(it.href ? 'a' : 'button')}>`) : items;
    const el = MQ.el(html`<div class="mq-menu${opts.wide ? ' mq-menu--wide' : ''}" role="menu">${body}</div>`);
    doc.body.append(el);
    const r = anchor.getBoundingClientRect(); const w = el.offsetWidth; const whole = el.offsetHeight;
    el.style.left = Math.max(8, Math.min(opts.align === 'end' ? r.right - w : r.left, innerWidth - w - 8)) + 'px';
    /* A menu drops from its button; one with no room below rises from it (the stylesheet's motion reads data-above). */
    const below = innerHeight - r.bottom - 14; const over = r.top - 14;
    const above = whole > below && over > below;
    /* One too long for either side takes the larger and scrolls: its last item stays in the window. */
    if (whole > Math.max(below, over)) el.style.maxBlockSize = Math.max(160, below, over) + 'px';
    const h = el.offsetHeight;
    el.style.top = (above ? r.top - h - 6 : r.bottom + 6) + 'px';
    if (above) el.dataset.above = '';
    menuOpeners.set(el, anchor);
    const children = () => Array.from(doc.body.querySelectorAll(':scope > .mq-menu')).filter(menu => menuOpeners.get(menu)?.closest('.mq-menu') === el);
    const close = (restore = false) => {
      if (!el.isConnected) return;
      const hadFocus = inMenuTree(el, doc.activeElement);
      for (const child of children()) child.closeMenu();
      const i = closers.indexOf(close);
      if (i >= 0) closers.splice(i, 1);
      doc.removeEventListener('pointerdown', away, true);
      removeEventListener('scroll', scrolled, true);
      el.remove();
      anchor._menu = null;
      anchor.setAttribute('aria-expanded', 'false');
      if ((restore || hadFocus) && anchor.isConnected && !anchor.closest('[inert]')) anchor.focus({ preventScroll: true });
    };
    const away = e => { if (!inMenuTree(el, e.target) && !anchor.contains(e.target)) close(); };
    // Focusing an offscreen button scrolls it before we measure it. Its scroll event can
    // arrive after activation, while the menu is still at the correct position.
    let opening = true;
    requestAnimationFrame(() => { opening = false; });
    const scrolled = e => {
      if (inMenuTree(el, e.target)) return;
      // A fixed sidebar can receive late scroll events from the workspace or a closing dialog.
      if ((opening || opts.stickyAnchor) && anchor.isConnected) {
        const now = anchor.getBoundingClientRect();
        if (now.top === r.top && now.left === r.left) return;
      }
      close();
    };
    doc.addEventListener('pointerdown', away, true);
    addEventListener('scroll', scrolled, true);
    el.addEventListener('click', e => {
      const b = e.target.closest('.mq-menu-item'); if (!b) return;
      if (b.getAttribute('aria-disabled') === 'true') { e.preventDefault(); return; }
      const it = Array.isArray(items) ? items[b.dataset.i] : null;
      if (it?.onClick) it.onClick(e);
      if (!opts.keepOpen && !it?.keepOpen && children().length === 0) close();
    });
    el.closeMenu = close;
    const layer = modalLayers.at(-1);
    if (layer && (layer.node.contains(anchor) || modalMenus.get(anchor.closest('.mq-menu')) === layer.node)) modalMenus.set(el, layer.node);
    refreshModal();
    closers.push(close); anchor._menu = close; anchor.setAttribute('aria-expanded', 'true');
    return { el, close };
  };
  /** action: {href, label}, for a notice that leads somewhere: it stays longer, waits while it is pointed at or
      focused, and can be closed. */
  MQ.toast = (text, tone = 'info', action = null) => {
    let box = $('.mq-toasts'); if (!box) { box = MQ.el('<div class="mq-toasts" role="status"></div>'); doc.body.append(box); }
    const t = MQ.el(html`<div class="mq-toast" data-tone="${tone}"><span>${text}</span>${action ? html`<div class="mq-toast-act"><a class="mq-btn mq-btn--sm mq-btn--primary" href="${action.href}">${action.label}</a>
      <button type="button" class="mq-btn mq-btn--sm mq-btn--ghost" data-close>Close</button></div>` : ''}</div>`);
    box.append(t);
    if (!action) { setTimeout(() => t.remove(), 4200); return; }
    let timer;
    const go = () => { clearTimeout(timer); timer = setTimeout(() => t.remove(), 20000); }, wait = () => clearTimeout(timer);
    t.addEventListener('pointerenter', wait); t.addEventListener('focusin', wait);
    t.addEventListener('pointerleave', go); t.addEventListener('focusout', go);
    t.addEventListener('click', e => { if (e.target.closest('a, [data-close]')) t.remove(); });
    go();
  };
  /* A page left for another ends its follows, one kept by the browser to come back to included. */
  let pagesLeft = 0;
  addEventListener('pagehide', () => { pagesLeft += 1; });
  /** An act of the outbox read every 2 s until it rests: sent, confirmed, unconfirmed, failed or cancelled. A sent act
      is read `settle` more times, for the read that confirms it, an unconfirmed one `unknown` more times, for the reads
      that may settle it. `alive` says whether what shows the act is still on
      the page: once it is gone the reads end. It is required: no follow outlives its page. Null then, or after
      15 min. */
  MQ.follow = async (id, alive, { settle = 0, unknown = 0 } = {}) => {
    if (id == null || typeof alive !== 'function') return null;
    const end = Date.now() + 15 * 60000;
    const shown = pagesLeft;
    let sent = 0;
    let unclear = 0;
    while (Date.now() < end) {
      await new Promise(go => setTimeout(go, 2000));
      if (shown !== pagesLeft || !alive()) return null;
      const act = await api(`/acts/${encodeURIComponent(id)}`);
      if (!act || act.state === 'pending' || act.state === 'sending') continue;
      if (act.state === 'sent' && sent++ < settle) continue;
      if (act.state === 'unknown' && unclear++ < unknown) continue;
      return act;
    }
    return null;
  };
  /** A manager accepted the action and returned its durable outbox id. */
  MQ.managerReceipt = data => Number.isSafeInteger(data?.act_id) && data.act_id > 0
    && typeof data.manager === 'string' && data.manager.length > 0 && ['sent', 'confirmed'].includes(data.state);
  /** What a manager's route answers for an act at rest, in its shape ({ok, status, data}): the answer a page shows
      when it followed the act past the route's wait. */
  MQ.actAnswer = act => {
    const name = (MQ.workspace?.integrations || []).find(i => i.id === act.integration)?.name || act.integration;
    if (act.state === 'sent' || act.state === 'confirmed') return { ok: true, status: 200, data: { act_id: act.id, manager: act.integration, command: act.result?.command ?? null, state: act.state } };
    if (act.state === 'unknown') return { ok: false, status: 504, data: { code: 'singularr.unconfirmed', act: act.id, detail: `${name} gave no clear answer and may have taken it.` } };
    if (act.state === 'cancelled') return { ok: false, status: 409, data: { act: act.id, detail: 'Canceled' } };
    const status = { access: 403, refused: 422, not_offered: 409, sync_off: 409, stranded: 409, by_hand: 409, moved_on: 409, absent: 409, gone: 404 }[act.errorClass] || 502;
    /* One sentence a class. A refusal is in the service's own words, one line; a connection's error stays on the act. */
    const said = MQ.said(act.error);
    const words = { access: `Read-only on ${name}.`, refused: said ? `${name} refused: ${said}` : `${name} refused.`, not_offered: `Not supported by ${name}.`, sync_off: 'Integration sync is off.',
      stranded: `Never sent to ${name}.`, by_hand: 'Marked not sent.', moved_on: 'The worker moved on to another job.', gone: `The node is gone from ${name}.`,
      unavailable: `${name} is not configured.`, absent: `${name}: ${act.error || 'Not done'}.` }[act.errorClass];
    return { ok: false, status, data: { act: act.id, detail: words || `Could not reach ${name}.` } };
  };
  /** A service's own words fit for a toast: one line, no control character, 160 characters at most. */
  MQ.said = text => {
    const plain = [...String(text ?? '')].map(c => { const n = c.codePointAt(0); return n < 32 || (n >= 127 && n < 160) ? ' ' : c; }).join('');
    const line = plain.replace(/\s+/g, ' ').trim();
    return line.length > 160 ? `${line.slice(0, 159).trimEnd()}\u2026` : line;
  };
  /** The owner's word that an unconfirmed act did take place: it is confirmed by hand and what a confirmation
      records is recorded. `done` runs once it is marked. */
  MQ.markDone = (act, done) => {
    const ask = MQ.dialog({ title: 'Mark as done?', body: html`<p>For a change seen in the service. It is recorded as done by hand.</p>`,
      foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-yes>Mark done</button>` });
    $('[data-yes]', ask.el).addEventListener('click', async () => {
      const r = await MQ.send('POST', `/acts/${encodeURIComponent(act)}/done`);
      ask.close();
      if (r.ok) { MQ.toast('Marked done', 'ok'); done?.(); } else MQ.toast(r.data?.detail || "Couldn't mark done", 'bad');
    });
  };
  /** The owner's word that an unconfirmed send never reached the service: its file is free again, for the
      rules and for a new send. `done` runs once it is marked. */
  MQ.notSent = (act, done, line = 'It can be asked for again.') => {
    const ask = MQ.dialog({ title: 'Mark as not sent?', body: html`<p>${line}</p>`,
      foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-yes>Mark not sent</button>` });
    $('[data-yes]', ask.el).addEventListener('click', async () => {
      const r = await MQ.send('POST', `/acts/${encodeURIComponent(act)}/not-sent`);
      ask.close();
      if (r.ok) { MQ.toast('Marked not sent', 'ok'); done?.(); } else MQ.toast(r.data?.detail || "Couldn't mark not sent", 'bad');
    });
  };
  /** The owner's word that what the request site no longer lists is gone: the requests and accounts its passes
      hold back go now, the accounts with their portal sessions. `item` is the bell's item: its `holds` go back as
      they came, and only a hold that is still the same is applied (else 409, with the reason). `done` runs once they
      are gone. */
  MQ.applyRemovals = (item, done) => {
    const what = item?.detail || item?.reason || 'what is no longer listed';
    const ask = MQ.dialog({ title: `Remove ${what}?`, body: html`<p>Removed accounts lose portal access.</p>`,
      foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-yes>Remove</button>` });
    $('[data-yes]', ask.el).addEventListener('click', async () => {
      const r = await MQ.send('POST', '/requests/removals', { holds: item?.holds || [] });
      ask.close();
      if (r.ok) { MQ.toast('Removed', 'ok'); done?.(); } else MQ.toast(r.data?.detail || "Couldn't remove", 'bad');
    });
  };
  /* Tooltips: any element with data-tip. A control that cannot act carries aria-disabled, never the disabled
     attribute (a disabled button gets no pointer events in some browsers), so its tooltip shows under the pointer
     and on keyboard focus like any other. */
  let tip;
  const hideTip = () => { tip?.remove(); tip = null; };
  const showTip = t => {
    hideTip(); if (!t || !t.dataset.tip) return;
    tip = MQ.el(html`<div class="mq-tip" role="tooltip">${t.dataset.tip}</div>`); doc.body.append(tip);
    const r = t.getBoundingClientRect(); tip.style.left = Math.max(6, Math.min(r.left + r.width / 2 - tip.offsetWidth / 2, innerWidth - tip.offsetWidth - 6)) + 'px';
    tip.style.top = (r.top - tip.offsetHeight - 6 < 4 ? r.bottom + 6 : r.top - tip.offsetHeight - 6) + 'px';
  };
  doc.addEventListener('pointerover', e => showTip(e.target.closest?.('[data-tip]')));
  doc.addEventListener('pointerdown', hideTip, true);
  doc.addEventListener('focusin', e => { const t = e.target.closest?.('[aria-disabled="true"][data-tip]'); if (t?.matches(':focus-visible')) showTip(t); });
  doc.addEventListener('focusout', e => { if (e.target.closest?.('[aria-disabled="true"][data-tip]')) hideTip(); });
  /* A control that cannot act does nothing when pressed, and neither does whatever it sits in. */
  doc.addEventListener('click', e => { if (e.target.closest?.('[aria-disabled="true"]')) { e.preventDefault(); e.stopPropagation(); } }, true);
  /* Sliders, the plus on a card, and buttons that scan or copy. */
  doc.addEventListener('click', e => {
    const sl = e.target.closest('[data-slide]');
    if (sl) { const tr = doc.getElementById(sl.dataset.for); tr?.scrollBy({ left: Number(sl.dataset.slide) * tr.clientWidth * 0.85, behavior: 'smooth' }); return; }
    /* The plus on a card of a title outside the library: ask for it without leaving the page. */
    const quick = e.target.closest('[data-quickreq]');
    if (quick) {
      e.preventDefault(); e.stopPropagation();
      const id = quick.dataset.quickreq;
      if (MQ.request?.quick) { MQ.request.quick(id, quick); return; }
      if (!MQ.request) { location.href = MQ.link(id); return; }
      MQ.title(id).then(t => (t ? MQ.request.open(t, { onSend() { quick.replaceWith(MQ.el(html`<span class="mq-card-flag"><span class="mq-card-mark" data-tone="warn" data-tip="Requested">${icon('clock')}</span></span>`)); } }) : (location.href = MQ.link(id))));
      return;
    }
    /* A name with nothing to open (a download no title matched) is written as a link to "#". Following it would
       clear the page's tab and filters, so it does nothing. */
    if (e.target.closest('a[href="#"]')) e.preventDefault();
    /* A button that has the server read one of its own folders again: data-scan="/music/scan". */
    const scan = e.target.closest('[data-scan]');
    if (scan && !scan.disabled) { e.preventDefault(); MQ.scan(scan); return; }
    /* A button that copies the text it carries: data-copy="the text" data-copied="File name" (what the note calls it). */
    const copy = e.target.closest('[data-copy]');
    if (copy && copy.dataset.copy) { e.preventDefault(); e.stopPropagation(); MQ.copy(copy.dataset.copy, copy.dataset.copied); return; }
  });
  /** Asks the server to read a folder of its own again (the button names the route) and says what it found. Singularr's own
      catalog changes; no service does. In the demo, where no server can scan, the button becomes a control that cannot act.
      A button that scans libraries names their kinds (data-scan-kinds="homevideo video") and its page's library
      (data-scan-library): a scan one of them refused or failed says so in a few words with a link to that library's
      drawer in Settings, the page's own first, where the folder and the counts are. */
  MQ.scan = async btn => {
    if (!MQ.live) { btn.setAttribute('aria-disabled', 'true'); btn.dataset.tip = 'Not available'; showTip(btn); return; }
    btn.disabled = true;
    const r = await MQ.send('POST', btn.dataset.scan);
    btn.disabled = false;
    const kinds = (btn.dataset.scanKinds || '').split(' ').filter(Boolean);
    if (r.status === 502 && kinds.length) {
      const libs = ((await api('/libraries'))?.libraries || []).filter(l => kinds.includes(l.kind) && (l.scanRefused || l.scanError));
      const l = libs.find(x => x.id === btn.dataset.scanLibrary) || libs.find(x => x.scanRefused) || libs[0];
      if (l) {
        const to = MQ.to('settings', null, { tab: 'libraries', open: l.id });
        MQ.toast(html`${l.scanRefused ? 'Scan not applied' : 'Scan failed'} <a class="mq-link" href="${to}">Library settings</a>`, 'bad');
      } else MQ.toast("Couldn't scan", 'bad');
      return;
    }
    if (!r.ok) { MQ.toast(r.status === 403 ? 'Scan needs the library scope' : r.data?.detail || r.data?.title || "Couldn't scan", 'bad'); return; }
    const d = r.data || {};
    const parts = [d.added ? `${fmtNum(d.added)} added` : '', d.changed ? `${fmtNum(d.changed)} changed` : '', d.removed ? `${fmtNum(d.removed)} removed` : ''].filter(Boolean);
    MQ.toast(html`Scanned ${fmtNum(d.found ?? 0)}${parts.length ? html`: ${parts.join(', ')} <a class="mq-link" href="">Reload</a>` : ', no changes'}`, 'ok');
  };
  /** Puts text on the clipboard and says so: "File name copied" when the caller names what it is (a noun phrase), else "Copied". */
  MQ.copy = async (text, what = '') => {
    let ok = false;
    try { await navigator.clipboard.writeText(text); ok = true; } catch {
      /* A page that is not served over https has no clipboard API: copy from a field instead. */
      const box = MQ.el('<textarea readonly style="position:fixed;inset:0 auto auto 0;opacity:0"></textarea>');
      box.value = text; doc.body.append(box); box.select();
      try { ok = doc.execCommand('copy'); } catch { ok = false; }
      box.remove();
    }
    MQ.toast(ok ? (what ? `${fmt.cap(String(what).replace(/^(the|an?) /i, ''))} copied` : 'Copied') : "Couldn't copy", ok ? 'ok' : 'warn');
    return ok;
  };
  /** The media server types. */
  const MEDIA_SERVERS = (MQ.MEDIA_SERVERS = ['plex', 'jellyfin', 'emby']);
  /** The first media server among integrations (Plex, Jellyfin or Emby), or undefined. */
  MQ.mediaServer = list => (list || []).find(i => i && MEDIA_SERVERS.includes(i.type));
  /** The indexer managers, by type: each searches its indexers live. */
  MQ.INDEXER_MANAGERS = { prowlarr: 'Prowlarr', jackett: 'Jackett' };
  /** The configured ones, by type, each once. */
  MQ.indexerManagers = () => Object.keys(MQ.INDEXER_MANAGERS)
    .filter(type => (MQ.workspace?.integrations || []).some(i => i.type === type && i.configured !== false));
  /** The name of the workspace's media server, for a sentence about it. */
  MQ.serverName = () => MQ.mediaServer(MQ.workspace?.integrations)?.name || 'The media server';
  /** The number of a library on its media server. Plex counts them; the long id of a Jellyfin or Emby library says nothing
      to a reader and stays out. */
  MQ.sectionNumber = key => (/^\d{1,6}$/.test(String(key ?? '')) ? String(key) : '');
  /** A library's section in words, with its number where it has one. */
  MQ.sectionName = key => (MQ.sectionNumber(key) ? `Media server section ${key}` : 'Media server section');
  /* What a control needs before it can act: the integration of a group, found by the type of its record (or by its
     group, where the record carries one). The order is the one a name is taken in. */
  const NEED = { manager: ['radarr', 'sonarr'], requests: ['seerr'], downloads: ['qbittorrent', 'transmission', 'deluge', 'sabnzbd', 'nzbget'], server: MEDIA_SERVERS, processing: ['tdarr'], mediaServer: MEDIA_SERVERS };
  /** The tooltip of a control that cannot act. needs: 'manager' (kind 'movie' or 'show' picks the manager of that kind;
      without a kind every manager is named), 'requests', 'downloads', 'server', 'mediaServer' or 'processing'. action: the id of the
      act the control sends (grab, search, import, remove). It reads "Needs write access to Radarr" when an integration
      of that group is configured and that action of it is read-only, and "Not available" otherwise: nothing is named,
      no such integration is configured, it declares no such action, or the action has write access and the control is
      still not one that acts. Without an action an integration is named while none of its actions has write access.
      The name is the integration's own, from the workspace. */
  MQ.needTip = (needs, kind, action) => {
    const types = needs === 'manager' && kind ? [{ movie: 'radarr', show: 'sonarr' }[kind]] : NEED[needs] || [];
    const group = needs === 'manager' ? (kind ? '' : 'managers') : needs;
    const rank = i => { const n = types.indexOf(i.type); return n < 0 ? types.length : n; };
    const all = (MQ.workspace?.integrations || []).filter(i => i && i.name && (types.includes(i.type) || (group && i.group === group))).sort((a, b) => rank(a) - rank(b));
    if (needs === 'server') return all.length ? `Not on ${all[0].name}` : 'No media server';
    const readOnly = i => (action ? (i.actions || []).some(a => a.id === action && a.access !== 'act') : i.access !== 'act');
    const names = [...new Set((needs === 'manager' ? all : all.slice(0, 1)).filter(readOnly).map(i => i.name))];
    return names.length ? `Needs write access to ${names.join(' and ')}` : 'Not available';
  };
  /** The attributes of a control that cannot act, for a button a page writes itself:
      html`<button type="button" class="mq-btn"${MQ.off('requests')}>Approve</button>`. */
  MQ.off = (needs, kind, action) => raw(` aria-disabled="true" data-tip="${esc(MQ.needTip(needs, kind, action))}"`);

  /* --------------------------------------------------------------- address state */
  /* State that should survive a reload lives after the #: tab=queue&kind=movie */
  const readHash = () => Object.fromEntries(new URLSearchParams(location.hash.slice(1)));
  MQ.hash = {
    get: (k, d) => readHash()[k] ?? d,
    all: readHash,
    /** Merge keys in; null or '' removes one. Does not add a history entry. */
    set(patch) { const p = new URLSearchParams(location.hash.slice(1)); for (const [k, v] of Object.entries(patch)) (v == null || v === '' ? p.delete(k) : p.set(k, v)); const s = p.toString(); history.replaceState(null, '', location.pathname + location.search + (s ? '#' + s : '')); dispatchEvent(new CustomEvent('mq:hash')); },
  };
  /* A change of the address made by the browser (a link, back, forward) is announced the same way: pages listen to mq:hash only. */
  addEventListener('hashchange', () => dispatchEvent(new CustomEvent('mq:hash')));
  /** Tabs kept in the address. tabs: [{id, label, count, tone}]. Calls onChange(id) now and on every change. Returns markup; call MQ.tabs.wire(root, ...) after insert, or use MQ.tabs.mount. */
  MQ.tabs = {
    mount(host, tabs, onChange, { param = 'tab', sticky = false } = {}) {
      const ids = tabs.map(t => t.id);
      const cur = () => (ids.includes(MQ.hash.get(param)) ? MQ.hash.get(param) : ids[0]);
      const nav = MQ.el(html`<nav class="mq-tabs${sticky ? ' mq-tabs--sticky' : ''}" role="tablist">${tabs.map(t => html`<a class="mq-tab" role="tab" href="#${param}=${t.id}" data-tab="${t.id}">${t.label}${t.count != null ? html`<span class="mq-tab-count"${raw(t.tone ? ` data-tone="${t.tone}"` : '')}>${fmtNum(t.count)}</span>` : ''}</a>`)}</nav>`);
      host.append(nav);
      let shown;
      const paint = () => { const c = cur(); $$('.mq-tab', nav).forEach(a => a.setAttribute('aria-selected', String(a.dataset.tab === c))); if (c !== shown) { shown = c; onChange(c); } };
      nav.addEventListener('click', e => { const a = e.target.closest('.mq-tab'); if (!a) return; e.preventDefault(); MQ.hash.set({ [param]: a.dataset.tab === ids[0] ? null : a.dataset.tab }); });
      addEventListener('mq:hash', paint);
      paint();
      /* A count can arrive after the tabs are drawn (null takes it away); tone '' clears the tone. */
      const setCount = (id, n, tone) => {
        const a = $(`[data-tab="${id}"]`, nav); if (!a) return;
        let c = $('.mq-tab-count', a);
        if (n == null) { c?.remove(); return; }
        if (!c) { c = doc.createElement('span'); c.className = 'mq-tab-count'; a.append(c); }
        c.textContent = fmtNum(n);
        if (tone !== undefined) { if (tone) c.dataset.tone = tone; else delete c.dataset.tone; }
      };
      return { nav, current: cur, setCount };
    },
  };
  /** A segmented control. options: [{id, label, count}]. Returns the element; value in el.dataset.value. */
  MQ.seg = (options, value, onChange, label = 'View') => {
    const el = MQ.el(html`<div class="mq-seg" role="group" aria-label="${label}">${options.map(o => html`<button type="button" data-v="${o.id}" aria-pressed="${o.id === value}"${raw(o.tip ? ` data-tip="${esc(o.tip)}"` : '')}>${o.icon ? icon(o.icon) : ''}${o.label ?? ''}${o.count != null ? html`<small>${fmtNum(o.count)}</small>` : ''}</button>`)}</div>`);
    el.dataset.value = value;
    el.addEventListener('click', e => { const b = e.target.closest('button'); if (!b || b.dataset.v === el.dataset.value) return; el.dataset.value = b.dataset.v; $$('button', el).forEach(x => x.setAttribute('aria-pressed', String(x === b))); onChange(b.dataset.v); });
    return el;
  };

  /* ----------------------------------------------------------------------- shell */
  /* The product's map. A child is a place inside its page, kept in the address after the #. */
  /** On a desktop the owner sets up the request site under Requests, and Settings has no section for it. */
  MQ.requestSiteHome = () => MQ.live && MQ.face === 'workspace' && MQ.caller?.kind === 'owner' && matchMedia('(min-width: 901px)').matches;
  MQ.SETTINGS = [
    ['general', 'General', 'sliders'], ['integrations', 'Integrations', 'plug'], ['indexers', 'Indexers', 'search'], ['libraries', 'Libraries', 'layers'], ['people', 'People and access', 'users'],
    ['portal', 'Request site', 'globe'], ['notifications', 'Notifications', 'bell'], ['appearance', 'Appearance', 'sun'], ['jobs', 'Jobs and cache', 'clock'],
    ['api', 'API and webhooks', 'api'], ['system', 'System', 'disk'],
  ];
  // The sidebar is available on every page, including pages without the stack inventory.
  MQ.roleLabels = {
    server: 'Media server', downloads: 'Download clients', indexers: 'Indexers', catalog: 'Catalog',
    search: 'Search', import: 'Import', requests: 'Request sources', playback: 'Playback history',
    ratings: 'Ratings', upkeep: 'Subtitles and cleanup', processing: 'Processing',
    subtitles: 'Subtitles', speech: 'Speech recognition', ai: 'AI', metadata: 'Metadata providers',
  };
  const libPage = l => ({ movie: ['movies'], show: ['shows'], music: ['music'] }[l.kind] || ['library', { id: l.id }]);
  const libKey = l => ({ movie: 'movies', show: 'shows', music: 'music' }[l.kind] || 'library:' + l.id);
  MQ.folderRoutes = () => ['workspace', 'setup'].includes(MQ.face) && MQ.permits('settings') && MQ.permits('library');
  MQ.choiceName = (item, options = MQ.workspace?.libraries || []) => {
    const sameName = other => other.id !== item.id &&
      other.name?.trim().toLowerCase() === item.name?.trim().toLowerCase();
    return options.some(sameName) ? `${item.name} · ${item.id}` : item.name;
  };
  MQ.libraryOwner = (l, name, media = true) => {
    if (l.management === 'native') return l.ownerDefined ? 'Singularr' : 'Singularr · setup incomplete';
    if (l.management === 'catalog') return 'Catalog only';
    if (!l.manager) return 'Unassigned';
    const label = name(l.manager) || l.manager;
    if (!media) return label;
    const type = l.kind === 'movie' ? 'Radarr' : 'Sonarr';
    return label.toLowerCase() === type.toLowerCase() ? type : `${type} · ${label}`;
  };
  // Names can repeat across servers, including two instances with the same display name.
  MQ.libraryLabels = (libraries, name) => {
    const rows = libraries.filter(l => ['movie','show'].includes(l.kind))
      .map(l => ({l, owner: MQ.libraryOwner(l, name)}));
    const labels = new Map();
    for (const row of rows) {
      const {l, owner} = row;
      const peers = rows.filter(x => x.l.name === l.name);
      const ties = peers.filter(x => x.owner === owner);
      const uniqueManager = l.manager && ties.every(x => x === row || x.l.manager !== l.manager);
      const detail = ties.length === 1 ? owner : `${owner} · ${uniqueManager ? l.manager : l.id}`;
      labels.set(l.id, {detail, label: peers.length === 1 ? l.name : `${l.name} · ${detail}`});
    }
    return labels;
  };
  /** Who takes new requests, by name; empty when nobody does, or the answer does not say. */
  MQ.requestsOwner = (ws = MQ.workspace) => (ws?.requestsBy === 'singularr' ? 'Singularr'
    : (ws?.integrations || []).find(i => i.id === ws?.requestsBy)?.name || '');
  function navTree(ws, desktop = true) {
    const c = ws.counts || {};
    const sub = (label, hash) => ({ label, hash: hash || {} });
    const libraries = (ws.libraries || []).filter(l => !l.sidebarHidden);
    const labels = desktop && MQ.live ? MQ.libraryLabels(libraries, id =>
      (ws.integrations || []).find(i => i.id === id)?.name || id) : new Map();
    const mediaViews = [sub('Monitored', { view: 'monitored' }), sub('Missing', { view: 'missing' }),
      sub('Wanted', { view: 'wanted' }), sub('Can be upgraded', { view: 'below' })];
    const kinds = [sub('Movies', { kind: 'movie' }), sub('Shows', { kind: 'show' })];
    const views = kind => {
      if (!desktop) return [];
      if (kind === 'movie' || kind === 'show') return mediaViews;
      if (kind === 'music') return [sub('Albums'), sub('Artists', { tab: 'artists' })];
      return [sub('Timeline'), sub('Table', { tab: 'table' })];
    };
    const activity = [sub('Queue', { tab: 'queue' }), ...(desktop ? [] : [sub('History', { tab: 'history' })]), sub('Wanted', { tab: 'wanted' })];
    if (MQ.workspace?.counts?.moved) activity.push(sub('Compare', { tab: 'compared' }));
    if (desktop && MQ.permits('library')) activity.push(sub('Storage', { tab: 'storage' }));
    const watching = [
      { id: 'calendar', label: 'Calendar', icon: 'calendar', page: 'calendar' },
      { id: 'stats', label: desktop ? 'Playback' : 'Statistics', icon: 'play', page: 'stats', children: [...(MQ.live ? [sub('Now playing'), sub('Overview', { tab: 'overview' })] : [sub('Overview')]), sub(desktop ? 'Watch history' : 'History', { tab: 'history' }), sub('Users', { tab: 'users' }), sub('Libraries', { tab: 'libraries' }), sub('Players', { tab: 'players' }), sub('Graphs', { tab: 'graphs' })] },
    ];
    const acquisition = desktop && MQ.face === 'workspace' && MQ.permits('settings');
    const settings = (desktop && settingsSections ? settingsSections : MQ.SETTINGS).filter(([id]) => (!acquisition || id !== 'indexers') && (!desktop || id !== 'folders') && (id !== 'portal' || !MQ.requestSiteHome()));
    return [
      { id: 'home', label: 'Home', icon: 'home', page: 'index' },
      { id: 'discover', label: 'Discover', icon: 'discover', page: 'discover', children: kinds },
      ...(libraries.length ? [{ group: 'Library' }] : desktop ? [{ group: 'Media' }] : []),
      ...libraries.map(l => {
        /* With several libraries of one kind each entry names its library; the first stands for the kind's page as it is. */
        const twins = (ws.libraries || []).filter(x => x.kind === l.kind);
        const scoped = (twins.length > 1 || l.ownerDefined || (desktop && l.kind === 'movie' && l.manager)) && ['movie', 'show'].includes(l.kind);
        const identity = labels.get(l.id);
        return { id: libKey(l), label: identity?.label || l.name, libraryName: l.name, owner: identity?.detail, icon: l.kind, page: libPage(l)[0], query: scoped ? { library: l.id } : libPage(l)[1], library: scoped ? l.id : null, first: !l.ownerDefined && twins[0] === l,
          children: [...views(l.kind), ...(desktop && MQ.folderRoutes()
            ? [{label:'Manage library', page:'settings', hash:{tab:'libraries', [['movie','show'].includes(l.kind) ? 'library' : 'open']:l.id}}] : [])] };
      }),
      ...(desktop && MQ.live && MQ.caller?.kind === 'owner' && !(ws.libraries || []).length && MQ.folderRoutes()
        ? [{ id:'add-library', label:'Add library', icon:'plus', page:'settings', hash:{tab:'libraries', add:'library'} }] : []),
      ...(desktop && MQ.live && MQ.face==='workspace' && MQ.permits('library') ? [{ id:'subtitles', label:'Subtitles', icon:'subtitles', page:'library', query:{workspace:'subtitles',library:MQ.param('workspace')==='subtitles'?MQ.param('library'):null},
        children:[sub('Inventory'),...(MQ.caller?.kind==='owner'?[sub('Automatic search',{tab:'search'})]:[]),sub('File details',{tab:'preview'})] }] : []),
      ...(desktop && MQ.live && MQ.face==='workspace' && MQ.caller?.kind==='owner' ? [{ id:'lists', label:'Import lists', icon:'layers', page:'library', query:{workspace:'lists',library:MQ.param('workspace')==='lists'?MQ.param('library'):null} }] : []),
      ...(desktop && MQ.live && MQ.face==='workspace' && MQ.caller?.kind==='owner' ? [{ id:'cleanup', label:'Cleanup', icon:'trash', page:'library', query:{workspace:'cleanup',library:MQ.param('workspace')==='cleanup'?MQ.param('library'):null} }] : []),
      ...(desktop ? [{ id: 'history', label: 'History', icon: 'clock', page: 'activity', hash: { tab: 'history' } }, ...watching] : []),
      { group: desktop ? 'Acquire' : 'Manage' },
      { id: 'requests', label: 'Requests', libraryName: 'Requests', owner: desktop && MQ.live ? MQ.requestsOwner(ws) : '', icon: 'requests', page: 'requests', count: c.requestsPending, children: desktop && MQ.live && MQ.caller?.kind === 'owner' ? [
        sub('Overview', { tab: 'overview' }), sub('Pending approval', { view: 'waiting' }), sub('All requests'),
        sub('Needs attention', { view: 'attention' }), sub('Issues', { tab: 'issues' }), sub('People', { tab: 'members' }),
        sub('Policies', { tab: 'policies' }), sub('Request site', { tab: 'portal' }),
        ...(ws?.integrations?.some(i => i.type === 'seerr') ? [sub('From Seerr', { tab: 'migration' })] : []),
      ] : [...(desktop ? [sub('Needs attention', { view: 'attention' })] : kinds), sub('People', { tab: 'people' })] },
      ...(acquisition ? [
        {id:'indexers', label:'Indexers', icon:'search', page:'settings', hash:{tab:'indexers'},
          children: MQ.permits('library') ? libraries.filter(l => ['movie','show'].includes(l.kind))
            .map(l => sub(labels.get(l.id)?.label || l.name, {tab:'indexers',library:l.id})) : []},
        {id:'clients', label:'Download clients', icon:'download', page:'settings', hash:{tab:'integrations', role:'downloads'}},
      ] : []),
      { id: 'activity', label: desktop ? 'Downloads' : 'Activity', icon: 'activity', page: 'activity', count: c.attention || c.queue, tone: c.attention ? 'bad' : 'quiet', children: desktop ? activity : kinds },
      ...(desktop ? [{ group: 'Automate' }] : []),
      ...(desktop && MQ.live && MQ.face==='workspace' && MQ.caller?.kind==='owner' ? [{ id:'automations', label:'Automations', icon:'bolt', page:'library', query:{workspace:'automations'} }] : []),
      ...((desktop && (!MQ.live || MQ.permits('processing'))) || (ws.integrations || []).some(i => i.role === 'processing') ? [{ id: 'processing', label: 'Processing', icon: 'refresh', page: 'processing',
        children: desktop ? [sub('Setup and guide', {tab:'setup'}), sub('Queue'), sub('Nodes', {tab:'worker'}),
          sub('Libraries', {tab:'libraries'}), sub('Flows', {tab:'flows'}), sub('Rules', {tab:'rules'}), sub('History', {tab:'history'})]
          : [sub('Runs'), sub('Flows', { tab: 'flows' }), sub('Worker', { tab: 'worker' }), sub('Libraries', { tab: 'libraries' }), sub('Rules', { tab: 'rules' })] }] : []),
      ...(!desktop ? watching : []),
      ...(!desktop ? [{ group: 'Automate' }] : []),
      { id: 'rules', label: 'Rules', icon: 'rules', page: 'rules', children: [sub('Quality profiles'), ...(desktop ? [sub('Custom formats', {tab:'formats'}), sub('How scoring works', { tab: 'scoring' })] : []), sub('Lists', { tab: 'lists' }), sub('Naming', { tab: 'naming' }), sub('Guides', { tab: 'guides' }), sub('More', { tab: 'more' }), { label: 'Release lab', page: 'lab', hash: {} }] },
      { group: 'System' },
      { id: 'journal', label: 'Journal', icon: 'journal', page: 'journal' },
      { id: 'settings', label: 'Settings', icon: 'settings', page: 'settings', children: settings.map(([id, label], n) => sub(label, desktop || n ? { tab: id } : {})) },
    ];
  }
  const herePage = () => (location.pathname.split('/').pop() || 'index').replace(/\.html$/, '') || 'index';
  const stored = k => { try { return localStorage.getItem(k); } catch { return null; } };
  const store = (k, v) => { try { localStorage.setItem(k, v); } catch { /* private mode */ } };
  /* Integrations, Home and Setup share the same inventory. Other pages have just the workspace summary. */
  function servicesLine(ws, inventory) {
    const list = inventory ? inventory.services.filter(i => i.state !== 'off' && i.state !== 'configured') : (ws.integrations || []);
    const bad = inventory ? inventory.issues.length : list.filter(i => i.state !== 'ok').length;
    const roles = inventory?.gaps.length || 0;
    const unknown = inventory?.unavailable || inventory?.unknown.length || 0;
    const words = inventory?.unavailable ? 'Status unavailable' : bad && roles ? `${MQ.plural(bad + roles, 'issue')} across services`
      : bad ? `${MQ.plural(bad, 'integration')} ${bad === 1 ? 'needs' : 'need'} attention`
      : roles ? `${MQ.plural(roles, 'role')} ${roles === 1 ? 'needs' : 'need'} attention`
        : unknown ? 'Incomplete status' : list.length ? `${MQ.plural(list.length, 'integration')} healthy` : 'No integrations';
    return html`<span class="mq-dot" data-tone="${bad || roles || unknown || !list.length ? 'warn' : 'ok'}"></span><b>${ws.server?.name || 'Services'}</b><span>${words}</span>`;
  }
  MQ.servicesLine = (ws, inventory) => { const line = $('.mq-server'); if (line) line.innerHTML = String(servicesLine(ws, inventory)); };
  /* Always show the exact destination ahead of partial matches and their shortcuts. */
  function rankedPages(matches, query) {
    const q = query.trim().toLowerCase();
    const rank = p => p.label.toLowerCase() === q ? 0 : p.child ? 2 : 1;
    return matches.sort((a, b) => rank(a) - rank(b));
  }
  let settingsSections;
  const desktopNav = typeof matchMedia === 'function' ? matchMedia('(min-width: 901px)') : null;
  const wideRail = typeof matchMedia === 'function' ? matchMedia('(min-width: 1101px)') : null;
  // Stay in the document for sibling sections so Setup's return link and unsaved edits survive.
  const childHref = (parent, child) => parent.page === 'settings' && herePage() === 'settings' && desktopNav?.matches
    ? '#' + new URLSearchParams(child.hash) : MQ.to(child.page || parent.page, child.page ? null : parent.query, child.hash);
  MQ.integrationDestination = ({ role, view, panel }) => {
    if (role === 'managers') return 'catalog';
    if (Object.hasOwn(MQ.roleLabels, role)) return role;
    if (panel === 'movieImports') return 'config';
    if (view === 'takeover') return 'paths';
    return ['config', 'paths', 'roles'].includes(view) ? view : 'services';
  };
  MQ.downloadsLabel = () => desktopNav?.matches ? 'Downloads' : 'Activity';
  function integrationLinks(parent, main) {
    const entry = (label, view) => html`<a class="mq-nav-nested" href="${childHref(parent, { hash: { tab: 'integrations', view } })}" data-destination="${view}">${label}</a>`;
    const branch = (name, link, children) => {
      const open = stored('mq:branch:' + name) === '1';
      return html`<div class="mq-nav-branch">
        <div>${link}<button type="button" aria-expanded="${String(open)}" data-branch="${name}" aria-label="${name}">${icon('down', 'mq-icon--sm')}</button></div>
        <div${raw(open ? '' : ' hidden')}>${children}</div></div>`;
    };
    return branch('Integration pages', main, [
      entry('Who does what', 'paths'), entry('Configuration', 'config'),
      branch('Integration roles', entry('All roles', 'roles'),
        html`<nav aria-label="Integration roles">${Object.entries(MQ.roleLabels).map(([id, label]) =>
          html`<a class="mq-nav-nested" href="${childHref(parent, { hash: { tab: 'integrations', role: id } })}" data-role-nav="${id}" data-destination="${id}"><span>${label}</span></a>`)}</nav>`),
    ]);
  }
  function expandBranch(button, open) {
    button.setAttribute('aria-expanded', String(open));
    button.parentElement.nextElementSibling.hidden = !open;
  }
  /* Files are imported from the History's page: both are under its entry. */
  const ofHistory = h => ['history', 'import'].includes(h.tab);
  function navRows(ws, page) {
    const current = page === 'activity' && desktopNav?.matches && ofHistory(readHash()) ? 'history' : page;
    const child = (it, k) => {
      const link = html`<a class="mq-nav-subitem" href="${childHref(it, k)}" data-page="${k.page || it.page}" data-hash="${JSON.stringify(k.hash || {})}">${k.label}</a>`;
      return desktopNav?.matches && it.page === 'settings' && k.hash?.tab === 'integrations' ? integrationLinks(it, link) : link;
    };
    const row = it => {
      if (it.group) return html`<div class="mq-nav-label">${it.group}</div>`;
      const chosen = MQ.param('library');
      const cur = it.id === current && (!it.library || (chosen ? chosen === it.library : it.first)); const kids = it.children || [];
      const key = it.id + (it.library ? ':' + it.library : '');
      const saved = stored('mq:nav:' + key);
      const open = kids.length && (saved === '1' || (cur && (desktopNav?.matches || saved !== '0')));
      return html`<div class="mq-nav-group" data-nav="${key}"${raw(open ? ' data-open="1"' : '')}>
        <div class="mq-nav-row"><a class="mq-nav-item${kids.length ? ' mq-nav-item--parent' : ''}" href="${MQ.to(it.page, it.query, it.hash)}"${raw(cur ? ' aria-current="page"' : '')} aria-label="${it.label}" data-tip-rail="${it.label}"${it.owner ? html` aria-description="${it.owner}"` : ''}>${icon(it.icon)}${it.owner ? html`<span class="mq-library-name">${it.libraryName}<small>${it.owner}</small></span>` : html`<span>${it.label}</span>`}${it.count ? html`<span class="mq-nav-count"${raw(it.tone ? ` data-tone="${it.tone}"` : '')}>${fmtNum(it.count)}</span>` : ''}</a>
        ${kids.length ? html`<button type="button" class="mq-nav-caret" data-nav-toggle="${key}" aria-label="${it.label} pages" aria-expanded="${open ? 'true' : 'false'}">${icon('down', 'mq-icon--sm')}</button>` : ''}</div>
        ${kids.length ? html`<div class="mq-nav-sub">${kids.map(k => child(it, k))}</div>` : ''}</div>`;
    };
    return navTree(ws, desktopNav?.matches).map(row);
  }
  function sidebar(ws, current) {
    const portal = MQ.live ? ws.portal?.url : MQ.root + 'portal/index.html';
    return html`<aside class="mq-side" aria-label="Sections">
      <a class="mq-brand" href="${MQ.to('index')}">${MQ.mark('horizon')}<span>${ws.name || 'Singularr'}</span></a>
      <nav class="mq-nav" aria-label="Workspace">${navRows(ws, current)}</nav>
      <div class="mq-side-foot">
        <a class="mq-server" href="${MQ.to('settings', null, { tab: 'integrations' })}">${servicesLine(ws)}</a>
        <div class="mq-side-tools">${portal ? html`<a class="mq-btn mq-btn--ghost mq-btn--sm" href="${portal}">${icon('external', 'mq-icon--sm')}${ws.portal?.name || 'Request site'}</a>` : html`<span></span>`}
        <button class="mq-btn mq-btn--ghost mq-btn--icon mq-btn--sm" data-rail-toggle aria-label="Collapse sidebar" data-tip="Collapse sidebar">${icon('panel')}</button></div>
      </div></aside>`;
  }
  /* Which sub-page the address is on: the child whose hash keys all match; a child without keys stands for "none of them set". */
  function paintNav() {
    const h = readHash(); const here = herePage();
    const destination =
      h.tab === 'indexers' ? 'indexers' : h.tab === 'integrations' && h.role === 'downloads' ? 'clients' : 'settings';
    if (here === 'settings' && desktopNav?.matches && MQ.permits('settings')) {
      for (const id of ['indexers', 'clients', 'settings']) {
        const a = $('.mq-nav-group[data-nav="' + id + '"] .mq-nav-item');
        if (id === destination) a?.setAttribute('aria-current','page');
        else a?.removeAttribute('aria-current');
      }
    }
    if (here === 'activity' && desktopNav?.matches) {
      for (const id of ['activity', 'history']) {
        const a = $('.mq-nav-group[data-nav="' + id + '"] .mq-nav-item');
        if ((id === 'history') === ofHistory(h)) a?.setAttribute('aria-current', 'page');
        else a?.removeAttribute('aria-current');
      }
    }
    $$('.mq-nav-group').forEach(g => {
      const subs = $$('.mq-nav-subitem', g); if (!subs.length) return;
      const keys = new Set(subs.flatMap(a => Object.keys(JSON.parse(a.dataset.hash))));
      const library = $('.mq-nav-item', g);
      const active = !['movies', 'shows', 'library', ...(desktopNav?.matches ? ['activity'] : [])].includes(here) || library.hasAttribute('aria-current');
      const state = { ...h };
      if (desktopNav?.matches && here === 'settings' && h.tab === 'folders') state.tab = 'libraries';
      if (here === 'processing' && h.tab === 'runs') delete state.tab;
      if (here === 'stats' && MQ.live && h.tab === 'now') delete state.tab;
      if (here === 'activity' && !h.tab && !h.kind) state.tab = 'queue';
      if (here === 'requests' && desktopNav?.matches && MQ.live && MQ.caller?.kind === 'owner') {
        if (h.tab === 'people') state.tab = 'members';
        if (state.tab === 'requests') delete state.tab;
        if (state.tab || !['attention', 'waiting'].includes(state.view)) delete state.view;
        if (state.tab || state.view) delete state.kind;
      }
      if (here === 'settings' && g.dataset.nav === 'settings' && desktopNav?.matches && destination === 'settings' && !subs.some(a => JSON.parse(a.dataset.hash).tab === state.tab)) {
        state.tab = JSON.parse(subs[0].dataset.hash).tab;
      }
      let best = null; let most = -1;
      for (const a of subs) {
        if (a.dataset.page !== here || !active) continue;
        if (here === 'settings' && desktopNav?.matches && g.dataset.nav === 'settings' &&
            ['indexers','clients'].includes(destination) && MQ.permits('settings')) continue;
        const want = Object.entries(JSON.parse(a.dataset.hash));
        const ok = want.length ? want.every(([k, v]) => state[k] === v) : ![...keys].some(k => state[k]);
        if (ok && want.length > most) { best = a; most = want.length; }
      }
      const branch = $('.mq-nav-branch', g);
      if (branch) {
        const inside = (best && branch.contains(best)) || (here === 'settings' && destination === 'clients');
        const section = inside && MQ.integrationDestination(h);
        if (inside) expandBranch($('[data-branch]', branch), true);
        for (const a of $$('.mq-nav-nested', branch)) {
          if (a.dataset.destination === section) {
            if (a.dataset.roleNav || section === 'roles') expandBranch($('[data-branch="Integration roles"]', branch), true);
            if (section === 'downloads' && MQ.permits('settings')) a.removeAttribute('aria-current');
            else a.setAttribute('aria-current', a.dataset.roleNav ? 'page' : 'true');
            best = null;
          } else a.removeAttribute('aria-current');
        }
      }
      if (best && desktopNav?.matches && here === 'settings' && (destination === 'indexers' || (state.tab === 'libraries' && g.dataset.nav === 'settings'))) {
        g.dataset.open = '1';
        if (!g.closest('[data-compact]')) $('[data-nav-toggle]',g)?.setAttribute('aria-expanded','true');
      }
      subs.forEach(a => (a === best ? a.setAttribute('aria-current', 'true') : a.removeAttribute('aria-current')));
    });
  }
  function topbar(ws) {
    const n = ws.counts?.attention || 0;
    return html`<header class="mq-top">
      <button class="mq-btn mq-btn--ghost mq-btn--icon mq-top-menu" data-nav-open aria-label="Sections">${icon('menu')}</button>
      <div class="mq-search" role="search"><input type="search" id="mq-q" placeholder="Search movies, shows, people, collections" autocomplete="off" spellcheck="false" aria-label="Search" aria-controls="mq-q-pop">${icon('search')}<kbd>/</kbd><div class="mq-search-pop" id="mq-q-pop" hidden></div></div>
      <div class="mq-top-tools">
        ${ws.mode === 'observe' ? html`<span class="mq-mode">${icon('eye', 'mq-icon--sm')}Read-only</span>` : ''}
        <a class="mq-btn mq-btn--sm" href="${MQ.to('discover')}">${icon('plus', 'mq-icon--sm')}Request</a>
        <button class="mq-btn mq-btn--ghost mq-btn--icon" id="mq-bell" aria-label="${n ? `Needs attention, ${fmtNum(n)}` : 'Needs attention'}" data-tip="Needs attention">${icon('bell')}${n ? html`<span class="mq-btn-count" style="background:var(--bad);margin-inline-start:-8px;margin-block-start:-14px">${n}</span>` : ''}</button>
        <button class="mq-btn mq-btn--ghost mq-btn--icon" id="mq-help" aria-label="Keyboard shortcuts" data-tip="Keyboard shortcuts">${icon('help')}</button>
        <button id="mq-me" aria-label="Account">${MQ.avatar(ws.user?.name || 'Owner')}</button>
      </div><span class="mq-busy" aria-hidden="true"></span></header>`;
  }
  function tabbar(current) {
    const t = (page, label, ic, key) => html`<a href="${MQ.to(page)}"${raw(key === current ? ' aria-current="page"' : '')}>${icon(ic)}${label}</a>`;
    return html`<nav class="mq-tabbar" aria-label="Sections">${t('index', 'Home', 'home', 'home')}${t('discover', 'Discover', 'discover', 'discover')}${t('movies', 'Library', 'movie', 'movies')}${t('requests', 'Requests', 'requests', 'requests')}${t('activity', 'Activity', 'activity', 'activity')}</nav>`;
  }
  function wireShell(ws, current) {
    const app = $('.mq-app');
    if (stored('mq:rail') === '1') app.dataset.rail = '1';
    const nav = $('.mq-nav');
    const side = $('.mq-side');
    const toggle = $('[data-rail-toggle]');
    const navScroll = 'mq:nav-scroll';
    if (desktopNav?.matches) {
      const saveNav = () => {
        if (!wideRail?.matches || app.dataset.rail === '1') return;
        try { sessionStorage.setItem(navScroll,String(nav.scrollTop)); } catch { /* private mode */ }
      };
      nav.addEventListener('scroll', saveNav, {passive:true});
      addEventListener('pagehide', saveNav);
    }
    const compact = () => desktopNav?.matches && (!wideRail?.matches || app.dataset.rail === '1');
    // Scroll just the navigation list. Leave the workspace and its scroll position alone.
    const reveal = group => {
      if (!group || !wideRail?.matches || compact()) return;
      const box = nav.getBoundingClientRect();
      const active = $('.mq-nav-sub [aria-current]', group);
      const branch = active?.closest('.mq-nav-branch');
      const target = group.offsetHeight <= nav.clientHeight ? group : branch && branch.offsetHeight <= nav.clientHeight ? branch : active || $('.mq-nav-row', group);
      const focus = (active || $('.mq-nav-row', group)).getBoundingClientRect();
      if (active && focus.height && focus.top >= box.top && focus.bottom <= box.bottom) return;
      const row = target.getBoundingClientRect();
      if (row.bottom > box.bottom) nav.scrollTop += row.bottom - box.bottom + 3;
      else if (row.top < box.top) nav.scrollTop -= box.top - row.top + 3;
    };
    const paintRail = () => {
      const small = compact();
      const role = !small && doc.activeElement?.closest('.st-role-nav') ? doc.activeElement.dataset.roleNav : null;
      if (small && nav.contains(doc.activeElement) && doc.activeElement.closest('.mq-nav-sub')) {
        $('.mq-nav-item', doc.activeElement.closest('.mq-nav-group')).focus();
      }
      side.toggleAttribute('data-compact', !!small);
      const label = app.dataset.rail === '1' ? 'Expand sidebar' : 'Collapse sidebar';
      toggle?.setAttribute('aria-label', label);
      if (toggle) toggle.dataset.tip = label;
      for (const btn of $$('[data-nav-toggle]', nav)) {
        const group = btn.closest('.mq-nav-group');
        btn._menu?.();
        if (small) btn.setAttribute('aria-haspopup', 'menu');
        else btn.removeAttribute('aria-haspopup');
        btn.setAttribute('aria-expanded', String(!small && group.dataset.open === '1'));
      }
      if (role != null) {
        const target = $$('.mq-nav-nested', nav).find(a => a.dataset.destination === (role || 'roles'));
        const group = target?.closest('.mq-nav-group');
        if (group) {
          group.dataset.open = '1';
          $('[data-nav-toggle]', group).setAttribute('aria-expanded', 'true');
          for (const b of $$('[data-branch]', group)) expandBranch(b, true);
          target.focus();
        }
      }
      reveal($('.mq-nav-item[aria-current]', nav)?.closest('.mq-nav-group'));
    };
    toggle?.addEventListener('click', () => {
      const on = app.dataset.rail === '1';
      on ? delete app.dataset.rail : (app.dataset.rail = '1');
      store('mq:rail', on ? '0' : '1');
      paintRail();
    });
    // Compact sidebars use the same destinations and selection as the inline list.
    const openMenu = (button, group) => {
      const links = [...$$('.mq-nav-subitem', group), ...$$('.mq-nav-nested', group)];
      const active = links.findIndex(a => a.hasAttribute('aria-current'));
      const choices = [{ heading: $('.mq-nav-item', group).getAttribute('aria-label') }];
      links.forEach((a, i) => {
        if (a.dataset.destination === 'config') choices.push({ heading: 'Integrations' });
        if (a.dataset.destination === 'server') choices.push({ heading: 'Roles' });
        const label = a.dataset.roleNav ? 'Role · ' + MQ.roleLabels[a.dataset.roleNav] : a.textContent;
        choices.push({ label, href: a.getAttribute('href'), checked: i === active });
      });
      const menu = MQ.menu(button, choices, { stickyAnchor: true });
      if (!menu) return;
      const items = $$('.mq-menu-item', menu.el);
      items.forEach(a => a.setAttribute('role', 'menuitem'));
      items[active]?.setAttribute('aria-current', 'page');
      menu.el.setAttribute('aria-label', button.getAttribute('aria-label'));
      menu.el.style.left = side.getBoundingClientRect().right + 5 + 'px';
      menu.el.style.top = Math.max(8, Math.min(button.getBoundingClientRect().top, innerHeight - menu.el.offsetHeight - 8)) + 'px';
      (items[active] || items[0]).focus();
      menu.el.addEventListener('keydown', e => {
        const index = items.indexOf(e.target);
        const next = { Home: 0, End: items.length - 1, ArrowUp: index - 1, ArrowDown: index + 1 }[e.key];
        if (next == null) return;
        e.preventDefault();
        items[(next + items.length) % items.length].focus();
      });
      menu.el.addEventListener('focusout', e => {
        if (e.relatedTarget && e.relatedTarget !== button && !menu.el.contains(e.relatedTarget)) menu.close();
      });
    };
    nav.addEventListener('click', e => {
      const branch = e.target.closest('[data-branch]');
      if (branch) {
        const open = branch.getAttribute('aria-expanded') !== 'true';
        expandBranch(branch, open);
        store('mq:branch:' + branch.dataset.branch,open ? '1' : '0');
        if (open) {
          const tree = branch.closest('.mq-nav-branch');
          const target = tree.offsetHeight <= nav.clientHeight ? tree : $('a', branch.parentElement.nextElementSibling);
          nav.scrollTop += Math.max(0, target.getBoundingClientRect().bottom - nav.getBoundingClientRect().bottom + 6);
        }
        return;
      }
      const b = e.target.closest('[data-nav-toggle]'); if (!b) return;
      const g = b.closest('.mq-nav-group');
      if (compact()) { openMenu(b, g); return; }
      const open = g.dataset.open !== '1';
      open ? (g.dataset.open = '1') : delete g.dataset.open;
      b.setAttribute('aria-expanded', String(open)); store('mq:nav:' + b.dataset.navToggle, open ? '1' : '0');
      if (open) reveal(g);
    });
    const rebuild = () => {
      const focused = doc.activeElement;
      const previous = focused?.closest('.mq-nav-group');
      for (const btn of $$('[data-nav-toggle]', nav)) btn._menu?.();
      nav.innerHTML = String(html`${navRows(ws, current)}`);
      paintNav();
      paintRail();
      const group = previous && $$('.mq-nav-group', nav).find(g => g.dataset.nav === previous.dataset.nav);
      if (group) {
        const same = $$('a,button', group).find(a => a.href === focused.href && a.offsetWidth);
        (same || $('.mq-nav-item', group)).focus();
      }
    };
    MQ.setSettingsSections = sections => {
      settingsSections = sections.map(s => [s.id, s.label]);
      if (desktopNav?.matches) rebuild();
    };
    desktopNav?.addEventListener('change', rebuild);
    wideRail?.addEventListener('change', paintRail);
    paintNav();
    if (desktopNav?.matches && !compact()) {
      try { nav.scrollTop = Number(sessionStorage.getItem(navScroll)) || 0; } catch { /* private mode */ }
    }
    paintRail();
    addEventListener('mq:hash', () => {
      paintNav();
      if (herePage() === 'settings') reveal($('.mq-nav-item[aria-current]',nav)?.closest('.mq-nav-group'));
    });
    /* On a phone the sidebar is a sheet over the page. */
    $('[data-nav-open]')?.addEventListener('click', () => { app.dataset.nav = '1'; });
    app.addEventListener('click', e => { if (app.dataset.nav && (e.target === app || e.target.closest('.mq-nav a'))) delete app.dataset.nav; });
    /* The color scheme, kept in this browser and applied at once (MQ.setScheme): Dark, Light, or System. */
    $('#mq-me')?.addEventListener('click', e => {
      const now = MQ.scheme();
      /* Signed in with a password here: the account page, and sign-out that ends the session on the server. */
      const own = MQ.passwordSession;
      MQ.menu(e.currentTarget, [{ heading: ws.user?.name || MQ.caller?.name || 'Owner' }, ...(own ? [{ label: 'Account', icon: 'lock', href: MQ.to('account') }] : []), { label: 'People and access', icon: 'users', href: MQ.to('settings', null, { tab: 'people' }) }, { label: 'API and webhooks', icon: 'api', href: MQ.to('settings', null, { tab: 'api' }) }, '-',
        { heading: 'Color scheme' }, ...MQ.SCHEMES.map(([v, label]) => ({ label, checked: now === v, onClick: () => MQ.setScheme(v) })),
        ...(own ? ['-', { label: 'Sign out', icon: 'lock', onClick: MQ.signOut }] : ws.signOut ? ['-', { label: 'Sign out', icon: 'lock', href: ws.signOut }] : [])], { align: 'end' });
    });
    $('#mq-bell')?.addEventListener('click', async e => {
      const a = e.currentTarget; const list = ws.attention || (MQ.live ? [] : (await MQ.maybe('home.json'))?.attention || []);
      const all = MQ.to('activity', null, { state: 'attention' });
      /* An act's item leads to its title. An unconfirmed one carries the control that marks it not sent. Removals the
         request site's passes hold lead to Requests and carry the control that applies them. */
      const item = x => html`<a class="mq-menu-item" href="${x.href || (x.page ? MQ.link(x.page) : all)}" style="align-items:flex-start;flex:1"><span class="mq-dot" data-tone="${x.tone || 'bad'}" style="margin-top:6px"></span><span style="display:grid;white-space:normal"><b style="font-weight:550">${x.title}</b><span class="muted" style="font-size:12px">${fmt.attention(x)}</span></span></a>`;
      const row = x => (x.kind === 'removals' ? html`<div style="display:flex;align-items:flex-start">${item({ ...x, href: MQ.to('requests') })}<button type="button" class="mq-btn mq-btn--sm" data-removals style="margin:6px 8px 0 0">Remove</button></div>`
        : x.kind === 'act' && x.act && x.tone === 'warn' ? html`<div style="display:flex;align-items:flex-start">${item(x)}<button type="button" class="mq-btn mq-btn--sm" data-done="${x.act}" style="margin:6px 4px 0 0">Mark done</button><button type="button" class="mq-btn mq-btn--sm" data-notsent="${x.act}" style="margin:6px 8px 0 0">Mark not sent</button></div>` : item(x));
      const m = MQ.menu(a, list.length ? html`<div class="mq-menu-label">Needs attention</div>${list.slice(0, 8).map(row)}<div class="mq-menu-sep"></div><a class="mq-menu-item" href="${all}">Open ${MQ.downloadsLabel()}</a>`
        : html`<div class="mq-search-empty">${ws.counts?.attention ? html`<a class="mq-link" href="${all}">${MQ.plural(ws.counts.attention, 'item')} in ${MQ.downloadsLabel()}</a>` : 'Nothing needs attention'}</div>`, { align: 'end', wide: true });
      m?.el.addEventListener('click', ev => {
        if (ev.target.closest('[data-removals]')) { m.close(); MQ.applyRemovals(list.find(x => x.kind === 'removals'), () => location.reload()); return; }
        const d = ev.target.closest('[data-done]'); if (d) { m.close(); MQ.markDone(d.dataset.done, () => location.reload()); return; }
        const b = ev.target.closest('[data-notsent]'); if (!b) return;
        m.close(); MQ.notSent(b.dataset.notsent, () => location.reload());
      });
    });
    $('#mq-help')?.addEventListener('click', () => MQ.dialog({ title: 'Keyboard shortcuts', body: MQ.kv([['Command palette', raw('<kbd>Ctrl</kbd> <kbd>K</kbd>')], ['Search', raw('<kbd>/</kbd>')], ['Move between rows', raw('<kbd>J</kbd> <kbd>K</kbd> or arrow keys')], ['Open row', raw('<kbd>Enter</kbd>')], ['Select row', raw('<kbd>X</kbd>')], ['Close drawer or menu', raw('<kbd>Esc</kbd>')]]) }));
    search(ws);
  }
  /* ------------------------------------------------------------------ the command palette */
  /* Ctrl+K or Cmd+K on every page: go to any page, find any title, run the actions of the page in view; what was
     chosen lately comes first. Keyboard first: the arrows move, Enter opens, Esc closes and the focus goes back where
     it was. The portal gets the pages and the titles. A page's actions are its own buttons (its header, its title
     header, its section heads, a Retry), read before the palette makes the page inert and pressed for the person, so
     each does exactly what pressing it does; Refresh reads the page again. A page's script may add its own with
     MQ.palette.actions = () => [{label, icon, run}]. Recent items are kept for each face: the workspace's pages are
     no addresses of the portal. */
  const RECENT = `mq:palette:recent:${MQ.face}`;
  const recentItems = () => {
    try {
      const r = JSON.parse(localStorage.getItem(RECENT));
      return Array.isArray(r) ? r.filter(x => x && typeof x.href === 'string' && typeof x.label === 'string' && /^(\/|[a-z]+\.html|\?)/.test(x.href)).slice(0, 6) : [];
    } catch { return []; }
  };
  const remember = it => {
    // A same-document Settings link needs a page when opened from Recent on a different screen.
    const href = it.href.startsWith('#') ? MQ.to(herePage()) + it.href : it.href;
    const keep = { label: it.label, href, kind: it.kind || '', img: it.img || '', sub: it.sub || '', icon: it.icon || '', year: it.year || '' };
    try { localStorage.setItem(RECENT, JSON.stringify([keep, ...recentItems().filter(x => x.href !== href)].slice(0, 6))); } catch { /* private mode */ }
  };
  const paletteSource = { pages: () => [], find: async () => [] };
  function pageActions() {
    const seen = new Set(); const out = [];
    const own = typeof MQ.palette.actions === 'function' ? MQ.palette.actions() || [] : [];
    for (const a of own) if (a?.label && typeof a.run === 'function' && !seen.has(a.label.toLowerCase())) { seen.add(a.label.toLowerCase()); out.push({ kind: 'action', ...a }); }
    const zones = '.mq-page :is(.mq-head-actions, .mq-hero-actions, .mq-section-head .mq-section-tools, .mq-empty-action, .mq-failed) :is(button, a.mq-btn), .mq-page button[data-retry]';
    for (const el of $$(zones)) {
      if (!el.getClientRects().length || el.closest('[hidden], [inert], .mq-slider-nav')) continue;
      const label = (el.textContent || '').replace(/\s+/g, ' ').trim() || el.getAttribute('aria-label') || '';
      if (!label || label.length > 60 || seen.has(label.toLowerCase())) continue;
      seen.add(label.toLowerCase());
      out.push({ kind: 'action', label, svg: el.querySelector('svg.mq-icon'), off: el.matches(':disabled') || el.getAttribute('aria-disabled') === 'true', tip: el.dataset.tip || '', run: () => el.click() });
    }
    if (!seen.has('refresh')) out.push({ kind: 'action', label: 'Refresh', icon: 'refresh', run: () => location.reload() });
    return out;
  }
  /** Opens the palette; again while it is open, does nothing. */
  MQ.palette = () => {
    if ($('.mq-palette-scrim')) return;
    const scrim = MQ.el(html`<div class="mq-palette-scrim"><div class="mq-palette" role="dialog" aria-modal="true" aria-label="Command palette">
      <label class="mq-palette-field">${icon('search')}<input type="text" autofocus placeholder="${MQ.face === 'portal' ? 'Go to a page or find a title' : 'Go to a page, find a title or run an action'}" aria-label="Command" role="combobox" aria-expanded="true" aria-controls="mq-palette-list" aria-autocomplete="list" autocomplete="off" spellcheck="false"><kbd>Esc</kbd></label>
      <div class="mq-palette-list" id="mq-palette-list" role="listbox" aria-label="Results"></div>
      <div class="mq-palette-foot"><span><kbd>↑</kbd> <kbd>↓</kbd> Move</span><span><kbd>Enter</kbd> Open</span><span><kbd>Esc</kbd> Close</span></div></div></div>`);
    /* The page's buttons are read while the page can still be read: the overlay makes it inert. */
    const actions = MQ.face === 'portal' ? [] : pageActions();
    const close = overlay(scrim, { scrim: false });
    const field = $('input', scrim); const list = $('.mq-palette-list', scrim);
    let at = 0; let items = []; let titles = []; let asked = ''; let seq = 0; let timer;
    const pages = paletteSource.pages();
    const matches = (label, q) => { const l = label.toLowerCase(); return q.split(/\s+/).filter(Boolean).every(w => l.includes(w)); };
    const draw = () => {
      const q = field.value.trim().toLowerCase();
      const groups = q
        ? [['Titles', titles], ['Go to', rankedPages(pages.filter(p => matches(p.label, q)), q).slice(0, 8)], ['Actions on this page', actions.filter(a => matches(a.label, q))],
          ...(MQ.face === 'portal' ? [] : [['Search', [{ kind: 'search', label: `Search for "${field.value.trim()}"`, icon: 'search', href: MQ.to('search', { q: field.value.trim() }) }]]])]
        : [['Recent', recentItems()], ['Actions on this page', actions], ['Go to', pages.filter(p => !p.child)]];
      items = []; let markup = '';
      for (const [name, group] of groups) {
        if (!group.length) continue;
        markup += String(html`<div class="mq-palette-group" role="presentation">${name}</div>`);
        for (const it of group) {
          const i = items.push(it) - 1;
          const art = it.kind === 'title' || it.img ? MQ.art(it.img, 'w92', '') : it.svg ? html`<span data-svg></span>` : icon(it.icon || (it.kind === 'action' ? 'bolt' : 'right'));
          const hint = it.kind === 'title' ? it.sub : it.kind === 'page' ? 'Page' : it.kind === 'action' ? (it.off ? it.tip || 'Not available' : 'Action') : '';
          markup += String(html`<a class="mq-palette-item" role="option" id="mq-pi-${i}" data-i="${i}" aria-selected="${i === at}" href="${it.href || '#'}"${raw(it.off ? ' aria-disabled="true"' : '')}>${art}<span>${it.label}${it.year ? html`<i>${it.year}</i>` : ''}</span>${hint ? html`<small>${hint}</small>` : ''}</a>`);
        }
      }
      if (!items.length) markup = String(html`<div class="mq-palette-empty">${q && asked !== q ? 'Searching' : 'No results'}</div>`);
      list.innerHTML = markup;
      $$('.mq-palette-item', list).forEach(a => { const it = items[a.dataset.i]; if (it.svg) $('[data-svg]', a)?.replaceWith(it.svg.cloneNode(true)); });
      at = Math.max(0, Math.min(at, items.length - 1));
      field.setAttribute('aria-activedescendant', items.length ? `mq-pi-${at}` : '');
    };
    const mark = () => { $$('.mq-palette-item', list).forEach(a => a.setAttribute('aria-selected', String(Number(a.dataset.i) === at))); field.setAttribute('aria-activedescendant', `mq-pi-${at}`); $(`#mq-pi-${at}`, list)?.scrollIntoView({ block: 'nearest' }); };
    const ask = () => {
      const q = field.value.trim(); const mine = ++seq;
      clearTimeout(timer);
      if (!q) { titles = []; asked = ''; draw(); return; }
      timer = setTimeout(async () => {
        const found = await paletteSource.find(q).catch(() => []);
        if (mine !== seq || !scrim.isConnected) return;
        titles = (found || []).slice(0, 8); asked = q.toLowerCase(); draw();
      }, MQ.live ? 140 : 0);
    };
    const go = i => {
      const it = items[i]; if (!it || it.off) return;
      if (it.kind === 'title' || it.kind === 'page') remember(it);
      close();
      if (it.run) it.run(); else if (it.href) location.href = it.href;
    };
    field.addEventListener('input', () => { at = 0; draw(); ask(); });
    field.addEventListener('keydown', e => {
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); if (!items.length) return; at = (at + (e.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length; mark(); }
      else if (e.key === 'Home' && items.length && !field.value) { e.preventDefault(); at = 0; mark(); }
      else if (e.key === 'End' && items.length && !field.value) { e.preventDefault(); at = items.length - 1; mark(); }
      else if (e.key === 'Enter') { e.preventDefault(); go(at); }
    });
    list.addEventListener('pointermove', e => { const a = e.target.closest('.mq-palette-item'); if (a && Number(a.dataset.i) !== at) { at = Number(a.dataset.i); mark(); } });
    scrim.addEventListener('click', e => {
      const a = e.target.closest('.mq-palette-item');
      if (a) { e.preventDefault(); go(Number(a.dataset.i)); } else if (e.target === scrim) close();
    });
    draw(); field.focus();
  };
  /* Ctrl+K and Cmd+K belong to the palette on every page, before a page's own keys. */
  addEventListener('keydown', e => {
    if (e.key?.toLowerCase() !== 'k' || !(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey) return;
    e.preventDefault(); e.stopImmediatePropagation();
    MQ.palette();
  }, true);
  /* The portal's pages and its titles, read from its own shell. */
  if (MQ.face === 'portal') {
    paletteSource.pages = () => {
      const seen = new Set();
      return $$('.pt-nav a[href], .pt-tabbar a[href]').map(a => ({ kind: 'page', label: a.textContent.replace(/\s+/g, ' ').trim(), href: a.getAttribute('href'), icon: 'right' }))
        .filter(p => p.label && !seen.has(p.label) && seen.add(p.label));
    };
    paletteSource.find = async q => {
      const P = window.PORTAL; if (!P?.searchRows || !P.find) return [];
      const KIND = { movie: 'Movie', show: 'Show', person: 'Person', collection: 'Collection' };
      return P.find(await P.searchRows(), q).slice(0, 8).map(r => ({ kind: 'title', label: r[1], year: r[2] || '', img: r[3], href: MQ.link(r[0]), sub: KIND[r[4]] || '' }));
    };
  }

  /* One search field: what the library has, what it does not, people, collections, pages. Enter with nothing chosen opens every result. */
  function search(ws) {
    const input = $('#mq-q'); const pop = $('#mq-q-pop'); if (!input) return;
    let rows = null; let hits = []; let at = -1; let seq = 0; let timer;
    const KIND = { library: 'In the library', movie: 'Movies', show: 'Shows', title: 'Movies and shows', person: 'People', collection: 'Collections', album: 'Albums', artist: 'Artists', page: 'Pages' };
    const ORDER = ['library', 'movie', 'show', 'title', 'person', 'collection', 'album', 'artist', 'page'];
    const pages = navTree(ws).filter(it => !it.group).flatMap(it => [{ label: it.label, href: MQ.to(it.page, it.query, it.hash), icon: it.icon }, ...(it.children || []).map(k => ({ child: true, label: `${it.label}: ${k.label}`, href: childHref(it, k), icon: it.icon }))]);
    const all = () => MQ.to('search', { q: input.value.trim() });
    paletteSource.pages = () => pages.map(p => ({ kind: 'page', ...p }));
    /* The palette finds titles, people and collections the way this field does: the server's search, or the sample's index. */
    paletteSource.find = async q => {
      const SUB = { movie: 'Movie', show: 'Show', person: 'Person', collection: 'Collection' };
      const item = (id, label, year, img, kind) => ({ kind: 'title', label, year: year || '', img: img || '', href: MQ.link(id), sub: SUB[kind] || '' });
      if (MQ.live) {
        const r = await api('/search?q=' + encodeURIComponent(q)); const seen = new Set();
        return [...(r?.library || []), ...(r?.titles || [])].filter(x => x?.id && !seen.has(x.id) && seen.add(x.id)).map(x => item(x.id, x.title, x.year, x.poster, x.kind))
          .concat((r?.people || []).map(x => item(x.id, x.name, '', x.photo, 'person')), (r?.collections || []).map(x => item(x.id, x.name, '', x.poster, 'collection')));
      }
      if (!rows?.length) rows = (await fromSample('search.json').catch(() => null)) || [];
      const w = words(q); const ql = q.toLowerCase(); const scored = [];
      for (const r of rows) { const l = String(r[1]).toLowerCase(); if (!w.every(x => (l + ' ' + (r[2] || '')).includes(x))) continue; scored.push([(l.startsWith(ql) ? 0 : l.includes(' ' + ql) ? 1 : 2) + (r[5] ? 0 : 0.5), l.length, r]); }
      return scored.sort((a, b) => a[0] - b[0] || a[1] - b[1]).slice(0, 8).map(([, , r]) => item(r[0], r[1], r[2], r[3], r[4]));
    };
    const draw = found => {
      const q = input.value.trim();
      hits = ORDER.flatMap(k => found[k] || []); at = Math.min(at, hits.length - 1);
      let n = 0;
      pop.innerHTML = hits.length ? String(html`${ORDER.filter(k => found[k]?.length).map(k => html`<div class="mq-search-group">${KIND[k]}</div>${found[k].map(h => { const i = n++; return html`<a class="mq-search-hit" href="${h.href}" data-kind="${h.kind}" data-n="${i}" aria-selected="${i === at}">${h.kind === 'page' ? icon(h.icon) : MQ.art(h.img, 'w92', '')}<span><b>${h.label}</b><small>${h.kind === 'page' ? 'Page' : [h.year, h.sub].filter(Boolean).join(' · ')}</small></span>${h.state ? MQ.stateDot(h.state) : ''}</a>`; })}`)}<a class="mq-search-all" href="${all()}">${icon('search', 'mq-icon--sm')}All results for "${q}"<kbd>Enter</kbd></a>`)
        : String(html`<div class="mq-search-empty">No results</div>`);
      pop.hidden = false;
    };
    const words = q => q.toLowerCase().split(/\s+/).filter(Boolean);
    const pageHits = q => { const w = words(q); return rankedPages(pages.filter(p => w.every(x => p.label.toLowerCase().includes(x))), q).slice(0, 4).map(p => ({ kind: 'page', ...p })); };
    const WORD = { movie: 'Movie', show: 'Show' };
    const fromServer = async q => {
      const mine = ++seq; const r = await api('/search?q=' + encodeURIComponent(q)); if (mine !== seq) return;
      const t = x => ({ kind: x.kind, href: MQ.link(x.id), label: x.title, year: x.year, img: x.poster, sub: WORD[x.kind], state: x.state });
      draw({ library: (r?.library || []).slice(0, 6).map(t), title: (r?.titles || []).slice(0, 6).map(t),
        person: (r?.people || []).slice(0, 4).map(p => ({ kind: 'person', href: MQ.link(p.id), label: p.name, img: p.photo, sub: p.knownFor })),
        collection: (r?.collections || []).slice(0, 3).map(c => ({ kind: 'collection', href: MQ.link(c.id), label: c.name, img: c.poster, sub: 'Collection' })), page: pageHits(q) });
    };
    const fromIndex = q => {
      const w = words(q); const match = s => w.every(x => s.includes(x)); const ql = q.toLowerCase();
      const found = { page: pageHits(q) }; const scored = [];
      /* Titles that start with the words come first, then words that start with them, then the rest; library titles before outside ones. */
      for (const r of rows || []) { const l = String(r[1]).toLowerCase(); if (!match(l + ' ' + (r[2] || ''))) continue; scored.push([(l.startsWith(ql) ? 0 : l.includes(' ' + ql) ? 1 : 2) + (r[5] ? 0 : 0.5), l.length, r]); }
      scored.sort((a, b) => a[0] - b[0] || a[1] - b[1]);
      for (const [, , r] of scored) { const k = r[4]; if ((found[k] ||= []).length >= (k === 'movie' || k === 'show' ? 6 : 4)) continue; found[k].push({ kind: k, href: MQ.link(r[0]), label: r[1], year: r[2], img: r[3], state: r[5], sub: k === 'person' ? 'Person' : k === 'collection' ? 'Collection' : !r[5] && WORD[k] ? 'Not in the library' : '' }); }
      draw(found);
    };
    const paint = () => {
      const q = input.value.trim(); if (!q) { pop.hidden = true; return; }
      if (!MQ.live) { fromIndex(q); return; }
      clearTimeout(timer); timer = setTimeout(() => fromServer(q), 160);
    };
    input.addEventListener('focus', () => { if (!MQ.live && !rows) { rows = []; fromSample('search.json').then(r => { rows = r || []; paint(); }).catch(() => {}); } });
    input.addEventListener('input', () => { at = -1; paint(); });
    input.addEventListener('keydown', e => {
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); if (!hits.length) return; at = (at + (e.key === 'ArrowDown' ? 1 : -1) + hits.length + (at < 0 && e.key === 'ArrowUp' ? 1 : 0)) % hits.length; $$('.mq-search-hit', pop).forEach(a => a.setAttribute('aria-selected', String(Number(a.dataset.n) === at))); $(`[data-n="${at}"]`, pop)?.scrollIntoView({ block: 'nearest' }); }
      else if (e.key === 'Enter' && input.value.trim()) { location.href = at >= 0 && hits[at] ? hits[at].href : all(); }
      else if (e.key === 'Escape') { input.value = ''; pop.hidden = true; input.blur(); }
    });
    doc.addEventListener('pointerdown', e => { if (!e.target.closest('.mq-search')) pop.hidden = true; });
    doc.addEventListener('keydown', e => {
      const typing = /^(INPUT|TEXTAREA|SELECT)$/.test(doc.activeElement?.tagName) || doc.activeElement?.isContentEditable;
      if (e.key === '/' && !typing && !e.ctrlKey && !e.metaKey) { e.preventDefault(); input.focus(); input.select(); }
    });
  }

  /* ------------------------------------------------------------------ page start */
  /* The color scheme: one look, dark or light. A browser keeps its choice in mq:scheme, 'dark' or 'light'; with none it
     is System, which follows the device (prefers-color-scheme), also when the device changes while a page is open. */
  MQ.SCHEMES = [['dark', 'Dark'], ['light', 'Light'], ['system', 'System']];
  const deviceLight = typeof matchMedia === 'function' ? matchMedia('(prefers-color-scheme: light)') : null;
  /** The scheme chosen in this browser: 'dark', 'light' or 'system'. */
  MQ.scheme = () => { const v = stored('mq:scheme'); return v === 'dark' || v === 'light' ? v : 'system'; };
  function applyScheme() {
    const v = MQ.scheme(); const light = v === 'light' || (v === 'system' && !!deviceLight?.matches);
    light ? (doc.documentElement.dataset.scheme = 'light') : delete doc.documentElement.dataset.scheme;
    paintBar();
  }
  /** Applies and keeps the scheme: 'dark', 'light', or 'system' (the default: nothing is kept). The browser's bar takes the page's tone. */
  MQ.setScheme = scheme => {
    if (scheme === 'dark' || scheme === 'light') store('mq:scheme', scheme);
    else try { localStorage.removeItem('mq:scheme'); } catch { /* private mode */ }
    applyScheme();
  };
  function paintBar() {
    const tone = getComputedStyle(doc.documentElement).getPropertyValue('--bg').trim();
    if (tone) $('meta[name="theme-color"]')?.setAttribute('content', tone);
  }
  /* The person's appearance choices (Settings, Appearance): the scheme and row height apply before anything is drawn.
     The themes are retired (one look): a theme a browser kept is cleared. */
  try {
    localStorage.removeItem('mq:theme');
    if (localStorage.getItem('mq:density') === 'compact') doc.documentElement.dataset.density = 'compact';
  } catch { /* private mode */ }
  applyScheme();
  deviceLight?.addEventListener?.('change', applyScheme);
  /* The poster tone: a card and a title header take a tone from the title's poster. Its ThumbHash gives it at once
     (MQ.thumb, below). Otherwise, sample the loaded poster or a small CORS copy for remote art. The hue and chroma in
     OKLab, weighted toward the colorful pixels, become --tint-h and --tint-c on the card or the header, and the
     stylesheet fixes the lightness so text keeps its contrast. */
  {
    const lin = v => { v /= 255; return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; };
    const tones = new Map();
    const put = (host, t) => { host.style.setProperty('--tint-h', t[0]); host.style.setProperty('--tint-c', t[1]); };
    const hostOf = img => img.closest('.mq-card-art') ? img.closest('.mq-card') : img.closest('.mq-hero-poster, .pt-hero-poster') ? img.closest('.mq-hero, .pt-hero') : null;
    const toneOf = px => {
      let A = 0; let B = 0; let W = 0;
      for (let i = 0; i < px.length; i += 4) {
        const r = lin(px[i]); const gr = lin(px[i + 1]); const b = lin(px[i + 2]);
        const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * gr + 0.0514459929 * b);
        const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * gr + 0.1073969566 * b);
        const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * gr + 0.6299787005 * b);
        const a = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s; const bb = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s;
        const w = Math.hypot(a, bb) + 0.01; A += a * w; B += bb * w; W += w;
      }
      return [((Math.atan2(B, A) * 180 / Math.PI + 360) % 360).toFixed(1), Math.hypot(A / W, B / W).toFixed(3)];
    };
    /** Tones a card or a title header from its poster's ThumbHash picture ({rgba}); MQ.thumb's painter calls it. */
    MQ.tone = (img, pic) => {
      const host = hostOf(img); if (!host || !pic) return;
      const k = img.dataset.th; let t = tones.get(k);
      if (!t) { t = toneOf(pic.rgba); tones.set(k, t); }
      put(host, t);
    };
    /** Gives the cards and title headers in a node not yet drawn the tones their posters gave before: a long list makes
        a card again as it scrolls, and the card shows its tone at once instead of fading into it a second time. */
    MQ.toneKnown = node => {
      for (const img of node.querySelectorAll('img')) {
        const t = tones.get(img.dataset.th) || tones.get(new URL(img.getAttribute('src') || '', location.href).href);
        const host = t && hostOf(img);
        if (host) put(host, t);
      }
    };
    const tint = (img, host) => {
      const src = img.currentSrc || img.src;
      if (tones.has(src)) { put(host, tones.get(src)); return; }
      const sample = poster => {
        if ((img.currentSrc || img.src) !== src || hostOf(img) !== host) return;
        try {
          const c = doc.createElement('canvas'); c.width = 12; c.height = 18;
          const g = c.getContext('2d', { willReadFrequently: true }); g.drawImage(poster, 0, 0, 12, 18);
          const t = toneOf(g.getImageData(0, 0, 12, 18).data); tones.set(src, t); put(host, t);
        } catch { /* a canvas the image tainted: the card keeps the neutral ground */ }
      };
      // Library images can be served with no-store. Reuse the decoded pixels.
      if (new URL(src, location.href).origin === location.origin) { sample(img); return; }
      const probe = new Image(); probe.crossOrigin = 'anonymous';
      probe.onload = () => sample(probe);
      /* Its own small address: the poster on the page was fetched without CORS, and a CORS read of that cached
         response fails. TMDB answers w92 with the CORS header and ignores the query. */
      probe.src = /image\.tmdb\.org/.test(src) ? src.replace(/\/t\/p\/[a-z0-9]+\//, '/t/p/w92/') + '?tint' : src.replace(/([?&]size=)\d+/, '$164');
    };
    doc.addEventListener('load', e => {
      const img = e.target; if (img.tagName !== 'IMG' || !img.src || img.dataset.th != null) return;
      const host = hostOf(img);
      if (host) tint(img, host);
    }, true);
  }
  /* ThumbHash (Evan Wallace's format, MIT): a picture of about 25 bytes the server keeps beside each poster and
     backdrop and sends with the item. An image given one (MQ.art's hash) gets a canvas under it with that picture
     at once, and fades in over it when it arrives; if it never does, the picture stays. The hash also gives the
     poster tone at once. Canvas, not a data: address, so the portal's policy (no data: images) holds. */
  {
    const bytes = s => { try { return Uint8Array.from(atob(s), ch => ch.charCodeAt(0)); } catch { return null; } };
    const decode = hash => {
      const { PI, min, max, cos, round } = Math;
      const h24 = hash[0] | (hash[1] << 8) | (hash[2] << 16); const h16 = hash[3] | (hash[4] << 8);
      const lDc = (h24 & 63) / 63; const pDc = ((h24 >> 6) & 63) / 31.5 - 1; const qDc = ((h24 >> 12) & 63) / 31.5 - 1;
      const lScale = ((h24 >> 18) & 31) / 31; const alpha = h24 >> 23;
      const pScale = ((h16 >> 3) & 63) / 63; const qScale = ((h16 >> 9) & 63) / 63; const landscape = h16 >> 15;
      const lx = max(3, landscape ? (alpha ? 5 : 7) : h16 & 7); const ly = max(3, landscape ? h16 & 7 : alpha ? 5 : 7);
      const aDc = alpha ? (hash[5] & 15) / 15 : 1; const aScale = (hash[5] >> 4) / 15;
      const start = alpha ? 6 : 5; let at = 0;
      const channel = (nx, ny, scale) => {
        const ac = [];
        for (let cy = 0; cy < ny; cy++) for (let cx = cy ? 0 : 1; cx * ny < nx * (ny - cy); cx++) ac.push((((hash[start + (at >> 1)] >> ((at++ & 1) << 2)) & 15) / 7.5 - 1) * scale);
        return ac;
      };
      const lAc = channel(lx, ly, lScale); const pAc = channel(3, 3, pScale * 1.25); const qAc = channel(3, 3, qScale * 1.25); const aAc = alpha && channel(5, 5, aScale);
      const ratio = (landscape ? (alpha ? 5 : 7) : hash[3] & 7) / (landscape ? hash[3] & 7 : alpha ? 5 : 7);
      const w = round(ratio > 1 ? 32 : 32 * ratio); const h = round(ratio > 1 ? 32 / ratio : 32);
      const rgba = new Uint8ClampedArray(w * h * 4); const fx = []; const fy = [];
      for (let y = 0, i = 0; y < h; y++) {
        for (let x = 0; x < w; x++, i += 4) {
          let l = lDc; let p = pDc; let q = qDc; let a = aDc;
          for (let cx = 0, n = max(lx, alpha ? 5 : 3); cx < n; cx++) fx[cx] = cos(PI / w * (x + 0.5) * cx);
          for (let cy = 0, n = max(ly, alpha ? 5 : 3); cy < n; cy++) fy[cy] = cos(PI / h * (y + 0.5) * cy);
          for (let cy = 0, j = 0; cy < ly; cy++) for (let cx = cy ? 0 : 1, f2 = fy[cy] * 2; cx * ly < lx * (ly - cy); cx++, j++) l += lAc[j] * fx[cx] * f2;
          for (let cy = 0, j = 0; cy < 3; cy++) for (let cx = cy ? 0 : 1, f2 = fy[cy] * 2; cx < 3 - cy; cx++, j++) { const f = fx[cx] * f2; p += pAc[j] * f; q += qAc[j] * f; }
          if (alpha) for (let cy = 0, j = 0; cy < 5; cy++) for (let cx = cy ? 0 : 1, f2 = fy[cy] * 2; cx < 5 - cy; cx++, j++) a += aAc[j] * fx[cx] * f2;
          const b = l - 2 / 3 * p; const r = (3 * l - b + q) / 2; const g = r - q;
          rgba[i] = max(0, 255 * min(1, r)); rgba[i + 1] = max(0, 255 * min(1, g)); rgba[i + 2] = max(0, 255 * min(1, b)); rgba[i + 3] = max(0, 255 * min(1, a));
        }
      }
      return { w, h, rgba };
    };
    const pictures = new Map();
    /** The decoded picture of a base64 ThumbHash ({w, h, rgba}), or null; kept, since a long list draws the same ones again.
        A hash whose picture has no width or no height is no picture: the poster shows the plain tile. */
    MQ.thumb = s => {
      if (!s) return null;
      if (pictures.has(s)) return pictures.get(s);
      const b = bytes(s); let pic = null;
      if (b && b.length >= 5) try { pic = decode(b); } catch { pic = null; }
      if (pic && !(pic.w > 0 && pic.h > 0)) pic = null;
      if (pictures.size > 2000) pictures.clear();
      pictures.set(s, pic);
      return pic;
    };
    const paint = img => {
      img.dataset.painted = '';
      const pic = MQ.thumb(img.dataset.th);
      if (!pic) { img.removeAttribute('data-th'); return; }
      const c = doc.createElement('canvas'); c.className = 'mq-th'; c.width = pic.w; c.height = pic.h; c.setAttribute('aria-hidden', 'true');
      c.getContext('2d').putImageData(new ImageData(pic.rgba, pic.w, pic.h), 0, 0);
      img.before(c);
      MQ.tone?.(img, pic);
      if (img.complete && img.naturalWidth) img.dataset.shown = '';
    };
    const look = node => {
      if (node.nodeType !== 1) return;
      if (node.matches('img[data-th]:not([data-painted])')) paint(node);
      else for (const img of node.querySelectorAll('img[data-th]:not([data-painted])')) paint(img);
    };
    new MutationObserver(list => { for (const m of list) for (const n of m.addedNodes) look(n); }).observe(doc.documentElement, { childList: true, subtree: true });
    doc.addEventListener('load', e => { if (e.target.tagName === 'IMG' && e.target.dataset.th != null) e.target.dataset.shown = ''; }, true);
  }
  /* A page can declare the demo (data-source="sample"), and a page served with the sample
     workspace beside it is the demo. A failed API request in a product install stays a service error. */
  let unreached = null;
  async function hasSampleWorkspace() {
    try {
      const sample = await fromSample('workspace.json');
      return !!sample && Array.isArray(sample.libraries);
    } catch { return false; }
  }
  async function findServer(returning) {
    if (doc.body.dataset.source === 'sample') return 'sample';
    const url = '/api/v1/whoami';
    for (let i = 0; i < 3; i += 1) {
      if (i) await new Promise(ok => setTimeout(ok, i === 1 ? 800 : 2500));
      let r;
      try {
        r = await fetch(url, { headers: { Accept: 'application/json' }, cache: 'no-store', signal: AbortSignal.timeout(8000), redirect: 'manual' });
      } catch (e) {
        unreached = fail(e?.name === 'TimeoutError' ? 'timeout' : 'network', e?.name === 'TimeoutError' ? 'Timed out after 8 s' : 'Network error', url);
        continue;
      }
      if (r.type === 'opaqueredirect' || [401, 403].includes(r.status)) return 'closed';
      if (TRANSIENT.includes(r.status)) {
        unreached = fail('status', `Server error ${r.status}`, url, r.status);
        continue;
      }
      if (r.ok && /json/.test(r.headers.get('content-type') || '')) {
        MQ.caller = await r.json().catch(() => null);
        return 'live';
      }
      if (!returning && (r.ok || r.status === 404) && await hasSampleWorkspace()) return 'sample';
      unreached = fail('status', `Could not load the workspace (HTTP ${r.status})`, url, r.status);
      return 'down';
    }
    return 'down';
  }
  /* How the owner signs in here: {password, proxy, account, setup}, or null without a server. */
  const signInWay = () => fetch('/api/v1/signin', { headers: { Accept: 'application/json' }, cache: 'no-store' }).then(r => (r.ok ? r.json() : null)).catch(() => null);
  /** The sign-in page, coming back to this page after. */
  const signInAddress = () => {
    const here = location.pathname + location.search + location.hash;
    return here === '/' ? '/signin' : `/signin?next=${encodeURIComponent(here)}`;
  };
  /** True once the page knows the owner signed in here with a password (no proxy). */
  MQ.passwordSession = false;
  /** End this session on the server, then go to the sign-in page. */
  MQ.signOut = async () => {
    const r = await MQ.send('POST', '/signout');
    if (!r.ok && r.status !== 401) { MQ.toast(r.data?.detail || "Couldn't sign out", 'bad'); return; }
    try { localStorage.removeItem('mq:ws'); } catch { /* private mode */ }
    location.replace('/signin');
  };
  /* Every step the server keeps: Native walks downloads and indexers, Connected walks integrations. */
  MQ.setupSteps = ['path', 'server', 'downloads', 'indexers', 'integrations', 'libraries', 'people', 'review'];
  MQ.setupProgress = async () => {
    if (!MQ.live || MQ.caller?.kind !== 'owner') return null;
    try {
      const state = await getJson('/api/v1/setup', 8000, 2, 'no-store');
      if (state?.step === 'complete' || MQ.setupSteps.includes(state?.step)) return state.step;
      throw fail('parse', 'The server returned an unknown setup step', '/api/v1/setup');
    } catch (e) {
      if (e.status === 404 || e.status === 405) return null;
      throw e;
    }
  };
  /* The workspace record this browser saw last. It draws the frame of the next page at once; it never decides what
     a page shows, because the frame is drawn again from the server's answer before the page is. */
  const keptWorkspace = () => { try { const w = JSON.parse(stored('mq:ws') || 'null'); return w && Array.isArray(w.libraries) ? w : null; } catch { return null; } };
  const forgetWorkspace = () => { try { localStorage.removeItem('mq:ws'); } catch { /* private mode */ } };
  /* Held after a restore: a banner above each owner page, leading to the Resume page. Nothing is sent and every API
     key is refused until the owner resumes there. The page draws without waiting for it. */
  const holdBanner = page => {
    MQ.api('/hold').then(h => {
      if (!h?.held || !page.isConnected || $('.mq-hold')) return;
      const banner = MQ.el(html`<div class="mq-hold" role="status">${MQ.callout('Held after a restore', `Backup of ${fmt.datetime(h.backupTakenAt)}. Nothing is sent and API keys are refused.`, 'warn', html`<a class="mq-btn mq-btn--sm" href="${MQ.to('resume')}">Review and resume</a>`)}</div>`);
      page.before(banner);
    });
  };
  /* A connected service that does one of Singularr's jobs: the first page after says so once, with the way to take
     the job over. Services shows the same as a notice that stays. */
  const TAKES_OVER = { radarr: 'movies', sonarr: 'shows', seerr: 'requests', bazarr: 'subtitles', maintainerr: 'library cleanup', cleanuparr: 'download cleanup', tautulli: 'play history' };
  const offerTakeover = async services => {
    if (!MQ.live || MQ.face !== 'workspace' || MQ.caller?.kind !== 'owner' || !matchMedia('(min-width: 901px)').matches) return;
    let seen = [];
    try { seen = JSON.parse(stored('mq:takeover:seen') || '[]'); } catch { /* unreadable: as if nothing was seen */ }
    const fresh = (services || []).filter(i => Object.hasOwn(TAKES_OVER, i.type) && !seen.includes(i.id));
    if (!fresh.length || MQ.hash.get('tab') === 'integrations') return;
    const libraries = (await api('/libraries'))?.libraries;
    if (!Array.isArray(libraries)) return;
    const asked = fresh.some(x => x.type === 'seerr') ? (await api('/requests/cutover'))?.portal : null;
    const small = ['bazarr', 'maintainerr', 'cleanuparr'], working = fresh.some(x => small.includes(x.type)) ? await api('/takeovers') : null;
    store('mq:takeover:seen', JSON.stringify([...seen, ...fresh.map(i => i.id)]));
    const i = fresh.find(x => (x.type === 'seerr' ? asked?.singularrOnly === false : x.type === 'tautulli' ? true
      : small.includes(x.type) ? Array.isArray(working) && working.some(w => w.service === x.id && w.working) : libraries.some(l => l.management === 'connected' && l.manager === x.id)));
    if (i) MQ.toast(html`<b>${i.name}</b> is connected. Singularr can take your ${TAKES_OVER[i.type]} over from it.`, 'info', { href: MQ.to('settings') + '#tab=integrations&view=takeover&from=' + encodeURIComponent(i.id), label: 'See how' });
  };
  /** Starts a page. opts: id (the sidebar item), title, flush (no page padding), render(root, workspace), holdBanner
      (false: no banner while held, for the Resume page itself). */
  MQ.page = async opts => {
    /* A page used to stay blank for two round trips: who is signed in, then the workspace. With a kept workspace the
       frame stands at once and both questions go out together. */
    const kept = MQ.face === 'workspace' && doc.body.dataset.source !== 'sample' ? keptWorkspace() : null;
    /* Opened from outside (a bookmark, a typed address), Home hands over to the page the person chose as their start. */
    const startPage = () => {
      if (opts.id !== 'home' || location.hash || location.search) return null;
      const start = stored('mq:start');
      const inside = doc.referrer && new URL(doc.referrer, location.href).origin === location.origin;
      return start && !['home', 'index'].includes(start) && /^[a-z]+$/.test(start) && !inside ? start : null;
    };
    // Request the workspace alongside identity on a fresh Movies visit. Only a verified
    // live identity can use this response; the standard loader handles missing routes.
    const earlyWorkspace = !kept && opts.id === 'movies' && MQ.face === 'workspace' && doc.body.dataset.source !== 'sample'
      ? MQ.fetchJson('/workspace', { tries: 1 }).catch(() => null) : null;
    if (kept) {
      MQ.live = true;
      MQ.data('workspace.json').catch(() => null);
      doc.title = `${opts.title} · ${kept.name || 'Singularr'}`;
      doc.body.dataset.busy = '1';
      doc.body.innerHTML = String(html`<div class="mq-app"${raw(stored('mq:rail') === '1' ? ' data-rail="1"' : '')}>${sidebar(kept, opts.id)}<div class="mq-main">${topbar(kept)}<main class="mq-page${opts.flush ? ' mq-page--flush' : ''}"></main></div></div>${tabbar(opts.id)}`);
    }
    /* The workspace and its first-run setup read the server; the portal's pages are the demo until the request face serves them. */
    const source = ['workspace', 'setup'].includes(MQ.face) ? await findServer(!!kept) : 'sample';
    if (source === 'down') {
      const main = $('main.mq-page') || doc.body;
      main.innerHTML = String(html`<div class="mq-wrap">${MQ.failed(unreached, opts.title || 'this page')}</div>`);
      $('[data-retry]:not([data-signin])', main)?.addEventListener('click', () => location.reload());
      delete doc.body.dataset.busy;
      doc.body.dataset.ready = '1';
      return;
    }
    if (kept && source !== 'live') { MQ.live = false; cache.delete('workspace.json'); forgetWorkspace(); delete doc.body.dataset.busy; }
    if (source === 'closed') {
      /* Where the owner signs in with a password, the sign-in page asks and comes back here. */
      const way = await signInWay();
      if (way?.password && !way.proxy) { location.replace(signInAddress()); return; }
      doc.title = 'Sign in · Singularr';
      doc.body.innerHTML = String(html`<main class="mq-page" style="display:grid;place-items:center;min-block-size:100dvh">${MQ.empty('Not signed in', '', 'lock')}</main>`);
      doc.body.dataset.ready = '1';
      return;
    }
    MQ.live = source === 'live';
    doc.body.dataset.source = MQ.live ? 'live' : 'sample';
    if (MQ.live && MQ.caller?.kind === 'owner') signInWay().then(way => { MQ.passwordSession = !!(way?.password && !way.proxy && way.account); });
    if (MQ.live && MQ.face === 'workspace' && opts.id === 'home' && !location.hash && !location.search && MQ.caller?.kind === 'owner') {
      try {
        const step = await MQ.setupProgress();
        if (step && step !== 'complete') { location.replace(MQ.to('setup')); return; }
      } catch (e) {
        doc.body.innerHTML = String(html`<main class="mq-page"><div class="mq-wrap">${MQ.failed(e, 'setup progress')}<a class="mq-link" href="${MQ.to('index', { view: 'home' })}">Open Home</a></div></main>`);
        $('[data-retry]:not([data-signin])')?.addEventListener('click', () => location.reload());
        delete doc.body.dataset.busy;
        doc.body.dataset.ready = '1';
        return;
      }
    }
    if (startPage()) { location.replace(MQ.to(startPage())); return; }
    let ws = {};
    if (MQ.live && earlyWorkspace) {
      const first = await earlyWorkspace;
      if (Array.isArray(first?.libraries)) cache.set('workspace.json', Promise.resolve(first));
    }
    try { ws = await MQ.data('workspace.json'); } catch (e) { console.warn(String(e)); if (MQ.live && kept) ws = kept; }
    if (MQ.live && Array.isArray(ws.libraries) && !MQ.sampled.has('workspace.json') && ws !== kept) store('mq:ws', JSON.stringify(ws));
    MQ.workspace = ws;
    MQ.setFormats(ws.formats);
    offerTakeover(ws.integrations);
    if (ws.now && !MQ.live) MQ.now = new Date(ws.now);
    doc.title = `${opts.title} · ${ws.name || 'Singularr'}`;
    const page = MQ.el(html`<main class="mq-page${opts.flush ? ' mq-page--flush' : ''}" id="page"></main>`);
    if (MQ.face === 'workspace') {
      doc.body.innerHTML = String(html`<div class="mq-app">${sidebar(ws, opts.id)}<div class="mq-main">${topbar(ws)}</div></div>${tabbar(opts.id)}`);
      $('.mq-main').append(page);
      wireShell(ws, opts.id);
      if (MQ.live && MQ.caller?.kind === 'owner' && opts.holdBanner !== false) holdBanner(page);
    } else {
      doc.body.append(page);
    }
    /* While the page reads its records a thin bar runs under the top bar, so a slow record never looks like an empty page. */
    doc.body.dataset.busy = '1';
    try {
      await opts.render(page, ws);
      if (MQ.live && MQ.face === 'workspace' && opts.id === 'settings' && MQ.param('from') === 'setup' && MQ.setupSteps.includes(MQ.param('step'))) {
        page.prepend(MQ.el(html`<a class="mq-btn mq-btn--ghost mq-btn--sm" href="${MQ.to('setup', null, { step: MQ.param('step') })}">${icon('left', 'mq-icon--sm')}Return to setup</a>`));
      }
    } catch (e) {
      console.error(e);
      /* The page says what it could not do and offers the way on; the cause is behind Details. */
      page.innerHTML = String(html`<div class="mq-wrap">${MQ.failed(e, opts.title || 'this page')}</div>`);
      $('[data-retry]:not([data-signin])', page)?.addEventListener('click', () => location.reload());
    }
    delete doc.body.dataset.busy;
    doc.body.dataset.ready = '1';
  };
  /** The standard page header. opts: title, meta, sub, crumbs [{label, href}], actions (markup). */
  MQ.head = opts => html`${opts.crumbs ? html`<nav class="mq-crumbs" aria-label="Breadcrumb">${MQ.join(opts.crumbs.map(c => c.href ? html`<a href="${c.href}">${c.label}</a>` : html`<span>${c.label}</span>`), icon('right'))}</nav>` : ''}
    <header class="mq-head"><h1>${opts.title}${opts.meta != null ? html`<span class="mq-head-meta">${opts.meta}</span>` : ''}</h1>${opts.actions ? html`<div class="mq-head-actions">${opts.actions}</div>` : ''}${opts.sub ? html`<p class="mq-head-sub">${opts.sub}</p>` : ''}</header>`;
  /** The address of a service's own screen, where a browser can open it: a name without a dot (http://radarr:7878)
      is known to the server alone, and Tdarr's address is that of its API. */
  MQ.opens = i => {
    if (!i || i.configured === false || !['radarr', 'sonarr', 'seerr', 'bazarr', 'maintainerr', 'cleanuparr', 'tautulli', 'prowlarr', 'jackett', 'jellyfin', 'emby',
      'qbittorrent', 'transmission', 'deluge', 'sabnzbd', 'nzbget'].includes(i.type)) return '';
    let at;
    try { at = new URL(i.address); } catch { return ''; }
    if (!/^https?:$/.test(at.protocol) || !/[.:]/.test(at.hostname) || /^127\.|\.internal$/.test(at.hostname)) return '';
    at.username = at.password = at.search = at.hash = '';
    return at.href;
  };
  /** The way to a service of a type, as a button, for what is decided there. It leads to the service's place in
      Settings, and straight to its own screen once its address has been read: the workspace does not carry it. */
  const openAt = new Map();
  const readOpens = async id => {
    openAt.set(id, '');
    const to = MQ.opens(await MQ.api('/integrations/' + encodeURIComponent(id)));
    if (!to) return;
    openAt.set(id, to);
    for (const a of $$('[data-opens]')) if (a.dataset.opens === id) Object.assign(a, { href: to, target: '_blank', rel: 'noopener noreferrer' });
  };
  MQ.openIn = (label, type, o = {}) => {
    const i = (MQ.workspace?.integrations || []).find(x => x.type === type && x.configured !== false);
    if (!i || MQ.caller?.kind !== 'owner') return '';
    if (!openAt.has(i.id)) readOpens(i.id);
    const to = openAt.get(i.id);
    return html`<a class="mq-btn${o.sm ? ' mq-btn--sm' : ''}" data-opens="${i.id}" href="${to || MQ.to('settings', null, { tab: 'integrations', open: i.id })}"${raw(to ? ' target="_blank" rel="noopener noreferrer"' : '')}>${label} ${i.name}${icon('external', 'mq-icon--sm')}</a>`;
  };
  /** A control that cannot act: a disabled button whose tooltip says what it needs (MQ.needTip). On an installation it
      is drawn only for an act that exists and is not allowed now (gated); one that can never act is left out there, and
      only the demo shows it. o: needs, kind and action (what it needs), icon, primary, ghost, sm, danger, iconOnly (the label names the button and is not drawn). */
  MQ.act = (label, o = {}) => MQ.live && !o.gated ? '' : html`<button type="button" class="mq-btn${o.primary ? ' mq-btn--primary' : ''}${o.ghost ? ' mq-btn--ghost' : ''}${o.sm ? ' mq-btn--sm' : ''}${o.danger ? ' mq-btn--danger' : ''}${o.iconOnly ? ' mq-btn--icon' : ''}"${MQ.off(o.needs, o.kind, o.action)}${raw(o.iconOnly ? ` aria-label="${esc(label)}"` : '')}>${o.icon ? icon(o.icon, o.sm ? 'mq-icon--sm' : '') : ''}${o.iconOnly ? '' : label}</button>`;
  /** Whether a control may act now: a server is behind the page and the action of the integration it needs has write
      access (needs, kind and action as for MQ.needTip). Without an action: any action of it. */
  /* The read model shows the current caller's grants. The server checks every send again.
     Missing actions on a whole area are different from an explicitly empty action map. */
  MQ.permits = (area, integration, action) => {
    const caller = MQ.caller;
    if (!MQ.live || !caller) return false;
    if (caller.kind === 'owner') return true;
    if (caller.kind !== 'key' || !Array.isArray(caller.grants)) return false;
    return caller.grants.some(g => {
      if (g?.area === 'all') return true;
      if (g?.area !== area) return false;
      if (!action || g.actions === undefined) return true;
      const ids = g.actions?.[integration];
      return !!integration && Array.isArray(ids) && ids.includes(action);
    });
  };
  MQ.managerAction = (manager, action) => {
    if (action === 'manage-folders' && (MQ.caller?.kind !== 'owner' || manager?.type !== 'radarr')) return false;
    if (!manager?.id || !['radarr', 'sonarr'].includes(manager.type) || manager.configured === false) return false;
    const area = ['search', 'grab', 'import', 'remove'].includes(action) ? 'acquire' : 'processing';
    const enabled = id => manager.actions?.some(a => a.id === id && a.access === 'act') && MQ.permits(area, manager.id, id);
    return !!enabled(action) && (action !== 'import-edit' || !!enabled('edit'));
  };
  MQ.mayAct = (needs, kind, action) => {
    if (!MQ.live) return false;
    const types = needs === 'manager' && kind ? [{ movie: 'radarr', show: 'sonarr' }[kind]] : NEED[needs] || [];
    const acts = i => (action ? (i.actions || []).some(a => a.id === action && a.access === 'act') : i.access === 'act');
    return (MQ.workspace?.integrations || []).some(i => types.includes(i.type) && acts(i));
  };
  /** A button that acts when MQ.mayAct allows it, else the same button drawn as one that cannot act (MQ.act). o: as
      MQ.act, and data: the attribute markup the page's click handler finds it by ('data-search'). */
  MQ.actBtn = (label, o = {}) => (MQ.mayAct(o.needs, o.kind, o.action)
    ? html`<button type="button" class="mq-btn${o.primary ? ' mq-btn--primary' : ''}${o.ghost ? ' mq-btn--ghost' : ''}${o.sm ? ' mq-btn--sm' : ''}${o.danger ? ' mq-btn--danger' : ''}"${raw(o.data ? ' ' + o.data : '')}>${o.icon ? icon(o.icon, o.sm ? 'mq-icon--sm' : '') : ''}${label}</button>`
    : MQ.act(label, { ...o, gated: true }));
  /** Ask before an act: the title is the act as a question, one line of consequence, Cancel and the verb. Resolves true
      when the verb is pressed. */
  MQ.ask = (title, line, verb, o = {}) => new Promise(done => {
    let answered = false;
    const d = MQ.dialog({
      title, body: line ? html`<p>${line}</p>` : '',
      foot: html`<button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn${o.danger ? ' mq-btn--danger' : ' mq-btn--primary'}" data-yes>${verb}</button>`,
      onClose: () => { if (!answered) done(false); },
    });
    d.el.addEventListener('click', e => { if (e.target.closest('[data-yes]')) { answered = true; done(true); d.close(); } });
  });
})();
