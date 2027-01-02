/* The product stack: the roles of an installation, what fills each one here (Singularr itself, or the integrations
   configured for it), what a role needs, and what adding an integration to it changes. One model for Settings,
   Setup and Home. MQ.stack.build is pure: a page gathers the facts (MQ.stack.facts) and draws the roles.

   On the Native path Singularr keeps the catalog, searches the indexers, sends grabs to the download client, takes
   requests in its portal and records plays: a media server, a download client and an indexer are what it needs from
   outside. Import is its own only where the server says it imports (nativeImport); until then a completed download
   stays in the download client. On the Connected path the managers keep the catalog, search and import. */
(() => {
  'use strict';
  const { fmt } = MQ;

  /* The roles in the order of the stack. groups: the integration groups (GET /api/v1/integrations) whose services
     fill or extend the role; types narrows them. adds: what adding one of those services changes, who decides and
     who writes files. */
  const ROLES = [
    { id: 'server', note: 'Libraries, sessions and music', groups: ['server'] },
    { id: 'downloads', note: 'Torrent and Usenet clients for grabs', groups: ['downloads'] },
    { id: 'indexers', note: 'Newznab and Torznab feeds searched for releases', groups: ['indexers'],
      adds: 'Indexers kept in an indexer manager' },
    { id: 'catalog', note: 'Titles, files and editions of each library', groups: ['managers'],
      adds: 'A manager decides what to grab and upgrade' },
    { id: 'search', note: 'Release search and the choice of a release', groups: ['managers'],
      adds: 'A manager searches its own indexers and grabs' },
    { id: 'import', note: 'Completed downloads placed in a library', groups: ['managers', 'placement'],
      adds: 'A manager imports, renames and writes files' },
    { id: 'requests', note: 'Requests from viewers and their approval', groups: ['requests'],
      adds: 'A request service takes requests and decides approvals' },
    { id: 'playback', note: 'Plays, devices and delivery details', groups: ['playback'],
      adds: 'Earlier plays and devices, nothing written' },
    { id: 'ratings', note: 'Publisher scores on titles', groups: ['requests'], types: ['seerr'],
      adds: 'IMDb and Rotten Tomatoes scores, nothing written' },
    { id: 'upkeep', note: 'Missing subtitles, watched titles and finished downloads', groups: ['upkeep'],
      adds: 'A service that does one of these instead of Singularr' },
    { id: 'processing', note: 'Files processed after import', groups: ['processing'],
      adds: 'A worker rewrites files after import' },
    { id: 'subtitles', note: 'Subtitles that videos are missing', groups: ['subtitles'],
      adds: 'Finds and downloads missing subtitles' },
    { id: 'speech', note: 'A Whisper service listens to the sound of a video', groups: ['speech'],
      adds: 'Makes subtitles nobody offers and names unknown audio tracks' },
    { id: 'ai', note: 'A language model, at home or online', groups: ['ai'],
      adds: 'Translates a subtitle a video already has' },
    { id: 'metadata', note: 'Titles, artwork, ratings and episode order', groups: ['metadata'] },
  ].map(r => ({ ...r, label: MQ.roleLabels[r.id] }));
  /* What each path requires from outside, and what Singularr fills itself on it. Import is Singularr's own on Native
     only where the server imports (nativeImport). */
  const REQUIRED = { native: ['server', 'downloads', 'indexers'], connected: ['server', 'catalog', 'search', 'import'] };
  const BUILT_IN = { native: ['catalog', 'search', 'import', 'requests', 'playback', 'ratings', 'upkeep'], connected: ['requests', 'playback', 'ratings', 'upkeep'] };
  /* The role an integration of a group is listed under once (Home, the add dialog's order). */
  const PRIMARY = { server: 'server', downloads: 'downloads', indexers: 'indexers', managers: 'catalog', requests: 'requests', playback: 'playback', upkeep: 'upkeep', processing: 'processing', subtitles: 'subtitles', speech: 'speech', ai: 'ai', metadata: 'metadata' };
  /* What an installation works without: Home counts these apart while they are off. */
  const OPTIONAL = ['metadata', 'subtitles', 'speech', 'ai'];
  /* Earlier addresses of a role: the managers' group was a role of its own. */
  const ALIAS = { managers: 'catalog' };
  /* A role's status in words, where it is not an integration's own (Healthy, Degraded, Offline). A role filled by
     direct indexers or by each manager's indexers has no status of its own: the line says what fills it. */
  const WORDS = { native: 'Built in', off: 'Off', missing: 'Not configured', gap: 'Read-only', paused: 'Paused', feeds: '', managed: '', unknown: '' };
  const DOT = { native: 'builtin', ok: 'ok', warn: 'warn', down: 'down', missing: 'warn', gap: 'warn', paused: 'warn', off: 'off' };

  const configured = i => i.configured !== false;
  const listWords = list => (list.length > 1 ? `${list.slice(0, -1).join(', ')} and ${list[list.length - 1]}` : list[0] || '');
  const names = list => listWords(list.map(i => i.name || i.typeLabel || i.type));
  const hostOf = url => { try { return new URL(url).host; } catch { return ''; } };
  const grab = i => (i.actions || []).find(a => a.id === 'grab');

  /** The path of an integrations answer: Native while the managers' group is Singularr's own. It is the default a new
      library starts with, not who manages the libraries there are. */
  const pathOf = d => ((d?.groups || []).some(g => g.id === 'managers' && g.native) ? 'native' : 'connected');
  /** The path the roles of an installation are read by: Native where a movie or show library that holds titles is
      Singularr's own, whatever the default for a new library says; else the default's. */
  const pathIn = (d, libraries) => ((libraries || []).some(l => l.management === 'native' && ['movie', 'show'].includes(l.kind) && (l.titles || 0) > 0) ? 'native' : pathOf(d));

  /** Each instance has its own status. A required capability with no configured instance is a role gap. */
  function stateOf(_role, i) {
    if (!configured(i)) return 'off';
    if (OPTIONAL.includes(i.group) && i.state === 'ok' && !i.lastCheck) return 'configured';
    return ['ok', 'down', 'warn'].includes(i.state) ? i.state : 'unverified';
  }

  /** What Singularr does in a built-in role today, in one line; nothing where a fact it rests on is unknown. */
  function builtInLine(id, f, ctx) {
    switch (id) {
      case 'catalog': return ctx.server ? 'Titles and files from the media server' : 'Needs a media server';
      case 'search': {
        const parts = [ctx.feeds > 0 ? MQ.plural(ctx.feeds, 'direct indexer') : '', ...ctx.indexerServices.map(i => i.name)].filter(Boolean);
        return parts.length ? `Release search across ${listWords(parts)}` : ctx.feedsKnown ? 'Needs an indexer' : '';
      }
      case 'import': return f.placementWorker ? 'Read-only' : 'Read-only until the placement worker is set up';
      case 'requests': return hostOf(f.portal?.url || '') ? `Request site at ${hostOf(f.portal.url)}` : 'Request site';
      case 'playback': return ctx.server ? 'Plays from the media server' : 'Needs a media server';
      case 'ratings': {
        const from = [ctx.tmdb ? 'TMDB' : '', ctx.server ? 'the media server' : '', ctx.managers ? 'the managers' : ''].filter(Boolean);
        return from.length ? `Scores from ${listWords(from)}` : 'Needs a media server';
      }
      default: return '';
    }
  }

  /** The roles of an installation from its facts: {path, integrations (each with group, state, configured,
      actions), types, feeds (the direct indexers, null when unknown), placementWorker, nativeImport, portal}. */
  function build(f) {
    const path = f.path === 'connected' ? 'connected' : 'native';
    const list = [...new Map((f.integrations || []).filter(i => i?.id).map(i => [i.id, i])).values()];
    const feeds = Array.isArray(f.feeds) ? f.feeds : [];
    const enabled = feeds.filter(x => x.enabled !== false).length;
    const live = group => list.filter(i => i.group === group && configured(i));
    const ctx = {
      feeds: enabled, feedsKnown: Array.isArray(f.feeds), indexerServices: live('indexers'),
      server: live('server').length > 0, managers: live('managers').length > 0,
      tmdb: list.some(i => i.type === 'tmdb' && configured(i)),
    };
    /* The client types a grab can be sent to: those whose one write is adding a release. */
    const takers = (f.types || []).filter(t => t.group === 'downloads' && (t.writes || []).length).map(t => t.label);
    return ROLES.map(r => {
      const services = list.filter(i => r.groups.includes(i.group) && (!r.types || r.types.includes(i.type)));
      const working = services.filter(configured);
      const builtIn = BUILT_IN[path].includes(r.id) && (r.id !== 'import' || !!f.nativeImport);
      const required = REQUIRED[path].includes(r.id);
      /* A role on Native that only types selecting the External managers would fill (Import, while the server imports
         nothing): adding one leaves Native, so the role is Off here, not a step to take. */
      const fillers = (f.types || []).filter(t => r.groups.includes(t.group) && (!r.types || r.types.includes(t.type)));
      const leavesNative = path === 'native' && !builtIn && !required && fillers.length > 0 && fillers.every(t => t.selectsConnected);
      const roleFeeds = r.id === 'indexers' ? feeds : [];
      let line = builtIn ? builtInLine(r.id, f, ctx) : '';
      const health = working.map(i => stateOf(r, i));
      let state = health.length ? (health.every(s => s === 'down') ? 'down'
        : health.every(s => s === 'ok') ? 'ok'
          : health.every(s => s === 'ok' || s === 'configured') ? 'configured' : 'warn') : '';
      if (state === 'down' && (builtIn || (r.id === 'indexers' && enabled))) state = 'warn';
      if (r.id === 'downloads' && path === 'native' && working.length) {
        const able = working.filter(grab);
        const acting = able.filter(i => grab(i).access === 'act');
        line = acting.length ? (typeof matchMedia === 'function' && matchMedia('(min-width: 901px)').matches ? `Send access · ${names(acting)}` : `Grabs sent to ${names(acting)}`) : able.length ? 'Grabs need write access' : takers.length ? `Grabs need ${takers.join(' or ')}` : '';
        if (!able.length && state === 'ok') state = 'gap';
      }
      /* Native imports nothing until the server does: a completed download stays where the client put it. */
      if (r.id === 'import' && path === 'native' && !builtIn && !working.length) line = 'Downloads stay in the download client';
      /* The placement worker places a Native import's files once the owner allows its Place. */
      const worker = r.id === 'import' && path === 'native' ? working.find(i => i.type === 'placement') : null;
      if (worker) {
        const allowed = (worker.actions || []).some(a => a.id === 'place' && a.access === 'act');
        const status = stateOf(r, worker);
        line = allowed ? 'Placement permission on' : 'Placing needs write access';
        line += status === 'ok' ? ' · Worker online' : status === 'down' ? ' · Worker offline' : ' · Check worker status';
      }
      if (!state && roleFeeds.length) { state = enabled ? 'feeds' : 'paused'; line = enabled ? `${fmt.num(enabled)} enabled` : ''; }
      if (!state && r.id === 'indexers' && path === 'connected' && ctx.managers) { state = 'managed'; line = 'Indexers kept in each manager'; }
      if (!state) state = builtIn ? 'native' : required ? (r.id === 'indexers' && !ctx.feedsKnown ? 'unknown' : 'missing') : 'off';
      /* Direct indexers that could not be read are neither none nor some. */
      if (state === 'unknown') line = "Couldn't load indexers";
      /* Missing configuration belongs to the role. An unused instance alongside a working one is optional. */
      const attention = ['down', 'warn', 'missing', 'gap', 'paused'].includes(state);
      return {
        ...r, path, services, working, feeds: roleFeeds, builtIn, required, leavesNative, line, state, attention,
        word: state in WORDS ? WORDS[state] : MQ.state(state).label,
        count: services.length + roleFeeds.length + Number(builtIn),
        checked: services.map(i => i.lastCheck).filter(Boolean).sort().at(-1) || null,
      };
    });
  }

  /** A role's status: a dot and its word, Singularr's own dot where it is built in; nothing for a role without a
      status of its own. */
  const status = r => (r.word ? MQ.stateDot(DOT[r.state] || 'off', r.word) : '');

  /** The required roles that need attention for what they hold, not for an integration that fails: empty, clients
      that take no grab, indexers all paused. One per kind of service: the managers fill Catalog, Search and Import,
      and are asked for once, under Catalog. Home lists these; the sidebar counts them. */
  const lacking = roles => (roles || []).filter(r => r.required && ['missing', 'gap', 'paused'].includes(r.state) && Object.values(PRIMARY).includes(r.id));

  /** One entry per instance, with all its roles. A check and a successful sync are independent timestamps.
      Keep unavailable readings separate from optional setup and a required role with no provider. */
  function inventory(roles) {
    const byId = new Map();
    for (const r of roles) for (const i of r.services) {
      let row = byId.get(i.id);
      if (!row) {
        const state = stateOf(r, i);
        row = { ...i, state, primary: PRIMARY[i.group] || r.id, roles: [], attention: !['ok', 'off', 'configured'].includes(state) };
        byId.set(i.id, row);
      }
      row.roles.push(r.id);
    }
    const services = [...byId.values()];
    const issues = services.filter(i => i.attention);
    const gaps = lacking(roles);
    const unknown = roles.filter(r => r.state === 'unknown');
    return { services, issues, gaps, unknown };
  }

  /** The facts of an installation for build: the integrations answer (read when not given), the direct indexers
      and the portal of the workspace record. In the demo the sample answer stands for the server's. Null when the
      integrations cannot be read. */
  async function facts(ws, answer) {
    const [d, feeds] = await Promise.all([
      answer !== undefined ? answer : MQ.live ? MQ.fetchJson('/integrations').catch(() => null) : MQ.maybe('integrations.json'),
      MQ.live ? MQ.send('GET', '/indexers').then(r => (r.ok && Array.isArray(r.data) ? r.data : null), () => null) : Promise.resolve([]),
    ]);
    if (!valid(d)) return null;
    const types = new Map((d.types || []).map(t => [t.type, t]));
    const integrations = d.integrations.map(i => ({ ...i, group: i.group || types.get(i.type)?.group || 'other', typeLabel: types.get(i.type)?.label || i.type }));
    return { path: pathIn(d, ws?.libraries), integrations, types: d.types || [], feeds, placementWorker: !!d.placementWorker, nativeImport: !!d.nativeImport, portal: ws?.portal || null, answer: d };
  }

  /* A change of management path. The External managers needs a configured manager, as the server says; a switch is
     asked about first, in the words of who decides what to grab and who writes the files on the path taken. A change
     of path removes no title. */
  const NEEDS_MANAGER = 'Needs a configured Radarr or Sonarr';
  /** The managers configured in an integrations answer: its integrations of a type that selects the External managers. */
  const managersOf = d => {
    const selecting = new Set((d?.types || []).filter(t => t.selectsConnected).map(t => t.type));
    return (d?.integrations || []).filter(i => selecting.has(i.type) && configured(i));
  };
  /** The managers to add where the External managers has none, as Setup offers them: a link to each one's form in
      Settings. types: the integrations answer's types. */
  const managerLinks = types => (types || []).filter(t => t.selectsConnected)
    .map(t => MQ.html`<a class="mq-chip" href="${MQ.to('settings')}#tab=integrations&configure=${encodeURIComponent(t.type)}">${t.label}</a>`);
  /** Whether a completed download is copied into a Native library now, as an integrations answer says: the placement
      worker is configured, answered its last check and may place (its Place is on). */
  const places = d => (d?.integrations || []).some(i => i.type === 'placement' && configured(i) && i.state === 'ok'
    && (i.actions || []).some(a => a.id === 'place' && a.access === 'act'));
  /** Asks before the management path changes to `to`; resolves true when the switch goes ahead. placed: the placement
      worker copies a completed download into the library (places); else it stays in the download client. */
  const confirmPath = (to, placed) => MQ.pathImpact?.enabled() ? MQ.pathImpact.review(to, placed) : MQ.ask(
    to === 'connected' ? 'Use Radarr or Sonarr by default?' : 'Use Singularr by default?',
    `${to === 'connected' ? 'Radarr and Sonarr decide what to grab and write the files'
      : placed ? 'Built-in search decides what to grab and completed downloads are copied into the library'
        : 'Built-in search decides what to grab and completed downloads stay in the download client'}; no title is removed`,
    'Switch path');

  const valid = d => Array.isArray(d?.integrations) && d.integrations.every(i => typeof i?.id === 'string' && i.id)
    && Array.isArray(d.groups) && d.groups.every(g => g?.id);

  MQ.stack = { valid, ROLES, PRIMARY, OPTIONAL, NEEDS_MANAGER, build, facts, inventory, lacking, pathOf, pathIn, status, stateOf, listWords, managersOf, managerLinks, places, confirmPath, role: id => ROLES.find(r => r.id === (ALIAS[id] || id)) };
})();
