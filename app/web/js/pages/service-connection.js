/* The services the owner connects on the page. Those an installation brings (OpenSubtitles.com, Whisper, AI), those
   that do one of Singularr's own jobs (Radarr, Sonarr, Seerr, Tautulli, Bazarr, Maintainerr, Cleanuparr), and the
   programs it works with (download clients, indexer managers, Tdarr, Jellyfin, Emby), and TMDB and TVDB, which describe
   the titles. Each is tried before it is saved. A saved key or password never comes back to the page, and connecting one allows nothing: the permissions stay where they were. */
(() => {
  'use strict';
  const { html, raw, icon, $, $$, fmt } = MQ;
  const PROGRAMS = {
    whisper: 'whisper-asr-webservice, Speaches, faster-whisper-server, LocalAI',
    ai: "Ollama, LM Studio, llama.cpp, vLLM, LiteLLM, LocalAI, OpenRouter, OpenAI's own",
  };
  const ownKey = small => ({ name: 'key', label: 'API key', type: 'password', saved: 'keySet', max: 1024, small });
  const addressOf = (host, port) => ({ name: 'address', label: 'Address', type: 'url', max: 2048, required: true, example: `http://${host}:${port}`, small: 'As the server reaches it' });
  /* A service that does one of Singularr's jobs: it goes on working, and the job can be taken over from it. */
  const keeps = (name, { shows, job, port, key, optional = false, idle = '' }) => ({
    name, adds: [shows, `Singularr can take ${job} over from it later, with a way back`], idle, manages: true, listed: true,
    lead: `${name} goes on working as it does now. Connecting it only lets Singularr read it.`,
    gone: `The saved key is removed here. ${name} itself is not changed.`,
    fields: [
      addressOf(name.toLowerCase(), port),
      { ...ownKey(key), required: !optional },
    ],
  });
  /* A program Singularr works with. Its own settings stay as they are. */
  const works = (name, { lead, adds, port, fields, idle = '' }) => ({
    name, lead, adds, idle, listed: true, gone: `What is saved for the sign-in is removed here. ${name} itself is not changed.`,
    fields: [addressOf(name.toLowerCase(), port), ...fields],
  });
  const word = (small, required = false) => ({ name: 'password', label: 'Password', type: 'password', saved: 'passwordSet', max: 1024, small, required });
  const signIn = where => [{ name: 'user', label: 'User name', type: 'text', max: 200, small: where }, word('Blank when it asks for no sign-in')];
  const SENDS = 'Nothing is sent to it until Write access is on below.';
  const client = (kind, more) => ({ lead: `Downloads ${kind}. Singularr sends it what it picks and imports what is finished.`,
    adds: [`Takes the ${kind} Singularr picks`, 'Shows how far each download is'], idle: SENDS, ...more });
  const indexers = { lead: 'Keeps the indexers in one place. Singularr searches them through it.', adds: ['Searches every indexer it has', 'Brings in their newest releases'] };
  const plays = key => ({ lead: 'Plays your files. Singularr reads its libraries and what was watched.', port: 8096,
    adds: ['Brings its libraries, plays and ratings', 'Shows an imported file there at once'], idle: 'It is only read until Write access is on below.',
    fields: [{ ...ownKey(key), required: true }] });
  const IDLE = 'Singularr only reads it until Write access is on below.';
  const KINDS = {
    radarr: keeps('Radarr', { shows: 'Lists its movies and its downloads', job: 'the movies', port: 7878, key: 'In Radarr: Settings, General', idle: IDLE }),
    sonarr: keeps('Sonarr', { shows: 'Lists its shows and its downloads', job: 'the shows', port: 8989, key: 'In Sonarr: Settings, General', idle: IDLE }),
    seerr: keeps('Seerr', { shows: 'Lists its requests and who asked', job: 'the requests', port: 5055, key: 'In Seerr: Settings, General', idle: IDLE }),
    bazarr: keeps('Bazarr', { shows: 'Shows how it is set and what it fetched', job: 'the subtitles', port: 6767, key: 'In Bazarr: Settings, General, Security' }),
    maintainerr: keeps('Maintainerr', { shows: 'Shows its rules and what they removed', job: 'the cleanup', port: 6246, key: 'Optional. Only when Maintainerr asks for one', optional: true }),
    cleanuparr: keeps('Cleanuparr', { shows: 'Shows its rules and what they cleared', job: 'the download cleanup', port: 11011, key: 'In Cleanuparr: Settings, Account' }),
    tautulli: keeps('Tautulli', { shows: 'Copies its play history into the statistics', job: 'the play history', port: 8181, key: 'In Tautulli: Settings, Web Interface' }),
    qbittorrent: works('qBittorrent', client('torrents', { port: 8080, fields: signIn('In qBittorrent: Options, WebUI') })),
    transmission: works('Transmission', client('torrents', { port: 9091, fields: signIn('In Transmission: Remote access') })),
    deluge: works('Deluge', client('torrents', { port: 8112, fields: [word('The password of its web page', true)] })),
    sabnzbd: works('SABnzbd', client('Usenet releases', { port: 8080, fields: [{ ...ownKey('In SABnzbd: Config, General'), required: true }] })),
    nzbget: works('NZBGet', client('Usenet releases', { port: 6789, fields: signIn('In NZBGet: Settings, Security') })),
    prowlarr: works('Prowlarr', { ...indexers, port: 9696, fields: [{ ...ownKey('In Prowlarr: Settings, General'), required: true }] }),
    jackett: works('Jackett', { ...indexers, port: 9117, fields: [{ ...ownKey('In Jackett: at the top of its page'), required: true }] }),
    tdarr: works('Tdarr', { lead: 'Converts video files on its own nodes. The rules in Processing decide what it gets.', port: 8265,
      adds: ['Converts files and hands them back', 'Shows its nodes and what they work on'], idle: 'Nothing is sent to it until Write access is on below.',
      fields: [ownKey('Optional. Only when Tdarr asks for one')] }),
    jellyfin: works('Jellyfin', plays('In Jellyfin: Dashboard, API Keys')),
    emby: works('Emby', plays('In Emby: Manage Emby Server, Advanced, API Keys')),
    tmdb: {
      name: 'TMDB', adds: ['Names what is in the folders and finds new titles', 'Brings posters, descriptions, ratings and release dates'],
      lead: 'One token for movies and shows. An account is free.', gone: 'The saved token is removed here. Titles and artwork already here stay.',
      link: ['Get a token', 'https://www.themoviedb.org/settings/api'],
      fields: [{ ...ownKey('The longer of the two TMDB shows'), label: 'API Read Access Token', lacks: 'Enter its API Read Access Token.', required: true }],
    },
    tvdb: {
      name: 'TVDB', adds: ['Adds its own episode order', 'Describes shows TMDB does not have'],
      lead: 'Optional. Some shows are numbered differently there.', gone: 'The saved key is removed here. Titles and artwork already here stay.',
      link: ['Get a key', 'https://thetvdb.com/api-information'],
      fields: [{ ...ownKey('In TVDB: Account, API keys'), required: true }],
    },
    opensubtitles: {
      name: 'OpenSubtitles.com', adds: ['Finds subtitles that videos are missing', 'Downloads them on a schedule or by hand'],
      idle: 'Nothing is downloaded until Write access is on below.',
      lead: 'The account sets how many subtitles can be downloaded each day.',
      link: ['Create an account', 'https://www.opensubtitles.com/'],
      fields: [
        { name: 'user', label: 'User name', type: 'text', max: 200, small: 'The name, not the email address' },
        { name: 'password', label: 'Password', type: 'password', saved: 'passwordSet', max: 1024, small: '' },
        ownKey('Optional. Blank uses the built-in key'),
      ],
    },
    whisper: {
      name: 'Whisper service', adds: ['Makes the subtitles nobody offers', 'Names the language of an audio track'],
      idle: 'Nothing is made until Write access is on below.',
      lead: 'Speech recognition runs in a separate program, often on a graphics card.',
      fields: [
        { name: 'address', label: 'Address', type: 'url', max: 2048, required: true, example: 'http://whisper:9000', small: 'As the server reaches it' },
        ownKey('Optional. Only when the service asks for one'),
        { name: 'model', label: 'Model', type: 'text', max: 200, example: 'whisper-1', small: 'Optional. Most services choose one' },
      ],
    },
    ai: {
      name: 'AI service', adds: ['Translates a subtitle into another language'],
      idle: 'Nothing is translated until Write access is on below.',
      lead: "Any service that speaks OpenAI's interface, at home or online.",
      fields: [
        { name: 'address', label: 'Address', type: 'url', max: 2048, required: true, example: 'http://ollama:11434', small: 'As the server reaches it' },
        ownKey('Optional. Only when the service asks for one'),
        { name: 'model', label: 'Model', type: 'text', max: 200, example: 'llama3.1', small: 'Needed when the service has several' },
      ],
    },
  };
  const VARIABLES = {
    ...Object.fromEntries(Object.keys(KINDS).filter(id => KINDS[id].listed).map(id => [id, [`${id.toUpperCase()}_URL`, `${id.toUpperCase()}_API_KEY`]])),
    qbittorrent: ['QBIT_URL', 'QBIT_USER', 'QBIT_PASS'],
    transmission: ['TRANSMISSION_URL', 'TRANSMISSION_USER', 'TRANSMISSION_PASS'],
    deluge: ['DELUGE_URL', 'DELUGE_PASS'],
    nzbget: ['NZBGET_URL', 'NZBGET_USER', 'NZBGET_PASS'],
    tmdb: ['SINGULARR_TMDB_TOKEN'],
    tvdb: ['SINGULARR_TVDB_KEY'],
    opensubtitles: ['SINGULARR_OPENSUBTITLES_USER', 'SINGULARR_OPENSUBTITLES_PASSWORD', 'SINGULARR_OPENSUBTITLES_API_KEY'],
    whisper: ['SINGULARR_WHISPER_URL', 'SINGULARR_WHISPER_API_KEY', 'SINGULARR_WHISPER_MODEL'],
    ai: ['SINGULARR_AI_URL', 'SINGULARR_AI_API_KEY', 'SINGULARR_AI_MODEL'],
  };
  const transport = { redirect: 'error', cache: 'no-store', credentials: 'same-origin' };
  const handles = type => Object.hasOwn(KINDS, type);
  /* Whether a listed service is the one this form changes. Radarr, Sonarr and the others like them can also be listed
     in the environment or the instance file, which keep their own page. */
  const owns = i => !!i && handles(i.type) && (!KINDS[i.type].listed || i.source === 'saved');
  /* Whether the form is the way to add one. It keeps one of each; another Radarr is added in the instance file. */
  const adds = (type, services) => handles(type) && !(KINDS[type].listed && (services || []).some(i => i.type === type && i.configured !== false));
  /* Where a page that needs a service sends the owner. */
  const href = type => MQ.to('settings', null, { tab: 'integrations', configure: type });

  function field(id, f, info) {
    const saved = f.saved && info[f.saved];
    const about = `se-${id}-${f.name}`;
    const small = saved ? 'Saved. Blank keeps it' : f.small;
    return html`<div class="mq-field" data-field="${f.name}"><label for="${about}">${f.label}</label>
      <input class="mq-input" id="${about}" name="${f.name}" type="${f.type}" maxlength="${f.max}" value="${f.saved ? '' : info[f.name] || ''}"
        autocomplete="${f.type === 'password' ? 'new-password' : 'off'}" autocapitalize="off" spellcheck="false" aria-describedby="${about}-help ${about}-why"
        ${raw(f.example ? `placeholder="${f.example}"` : '')}${raw(f.required ? ' required' : '')}>
      <small id="${about}-help">${small}</small>
      ${f.saved && saved && !f.required && !(id === 'opensubtitles' && f.name === 'password') ? html`<label class="se-clear"><input type="checkbox" name="clear-${f.name}"> Remove the saved ${f.name}</label>` : ''}
      <span class="se-why" id="${about}-why" role="alert"></span></div>`;
  }
  const about = (id, k) => html`<p>${k.lead}${k.link ? html` <a class="mq-link" href="${k.link[1]}" target="_blank" rel="noopener noreferrer">${k.link[0]}</a>` : ''}</p>
    <ul class="se-adds" aria-label="What it adds">${k.adds.map(a => html`<li>${icon('check', 'mq-icon--sm')}${a}</li>`)}</ul>
    ${PROGRAMS[id] ? html`<p class="se-fits"><b>Works with</b> ${PROGRAMS[id]}</p>` : ''}`;

  /** Connect a service, or change how it is connected. onSaved gets the saved connection. `address`: where it was
      found, for one that is not connected yet. `quiet`: what opened this says itself that it is connected. */
  function open(id, { onSaved = () => {}, address = '', quiet = false } = {}) {
    const k = KINDS[id];
    const path = '/service-connections/' + id;
    let info = null, busy = false;
    const dialog = MQ.dialog({
      title: 'Connect ' + k.name,
      canClose: () => !busy,
      onClose: () => $$('input[type="password"]', dialog.el).forEach(i => { i.value = ''; }),
      body: html`<form class="se" id="se-${id}" novalidate>${about(id, k)}<div class="se-fields" data-fields></div><p class="se-says" role="status" data-says></p></form>`,
      foot: html`<button type="button" class="mq-btn mq-btn--ghost" data-disconnect hidden>Disconnect</button><span class="mq-spacer"></span>
        <button type="button" class="mq-btn" data-close>Cancel</button><button type="submit" form="se-${id}" class="mq-btn mq-btn--primary" data-save hidden>Test and connect</button>`,
    });
    const root = dialog.el;
    const form = $('form', root), fields = $('[data-fields]', root), says = $('[data-says]', root);
    const save = $('[data-save]', root), drop = $('[data-disconnect]', root);
    const tell = (text, bad = false) => { says.textContent = text; says.toggleAttribute('data-bad', bad); };
    const work = on => {
      busy = on;
      $$('input, button', root).forEach(b => { b.disabled = on; });
    };
    const why = errors => {
      let first = null, rest = [];
      $$('[data-field]', fields).forEach(row => {
        const text = errors[row.dataset.field] || '';
        $('.se-why', row).textContent = text;
        const input = $('.mq-input', row);
        input.toggleAttribute('aria-invalid', !!text);
        if (text) { input.setAttribute('aria-invalid', 'true'); first ||= input; }
      });
      for (const [name, text] of Object.entries(errors)) if (!$(`[data-field="${name}"]`, fields)) rest.push(text);
      tell(rest.join(' '), rest.length > 0);
      first?.focus();
    };
    function draw(focus = true) {
      const connected = info.source === 'saved';
      $('.mq-dialog-head h2', root).textContent = (connected || !info.editable ? k.name : 'Connect ' + k.name);
      if (!info.editable) {
        fields.innerHTML = String(html`<p>The server environment sets this connection. Change it there, or remove these variables to connect it here.</p>
          <ul class="se-env">${VARIABLES[id].map(v => html`<li><code>${v}</code></li>`)}</ul>`);
        save.hidden = drop.hidden = true;
        $('.mq-dialog-foot [data-close]', root).textContent = 'Close';
        return;
      }
      const shown = info.source === 'none' && address && !info.address ? { ...info, address } : info;
      fields.innerHTML = String(html`${info.unreadable ? MQ.callout('Saved key unavailable', 'It no longer opens with the key of this installation. Enter it again.', 'warn') : ''}${k.fields.map(f => field(id, f, shown))}`);
      save.hidden = false;
      save.textContent = connected ? 'Test and save' : 'Test and connect';
      drop.hidden = !connected;
      drop.textContent = 'Disconnect';
      delete drop.dataset.sure;
      if (focus) ($$('.mq-input', fields).find(input => !input.value) || $('.mq-input', fields))?.focus();
    }
    async function load() {
      tell('Reading the connection…');
      const reply = await MQ.send('GET', path, undefined, undefined, transport);
      if (!root.isConnected) return;
      if (!reply.ok || reply.data?.id !== id || !Number.isSafeInteger(reply.data.revision)) {
        tell(reply.status === 403 ? 'Only the owner can connect this service.' : 'The connection could not be read. Close this and try again.', true);
        return;
      }
      info = reply.data;
      tell('');
      draw();
    }
    /* What every answer to a change has in common. */
    function changed(reply, done) {
      if (reply.status === 409 && reply.data?.id === id) {
        info = reply.data;
        draw(false);
        tell('This connection changed somewhere else. The current values are shown.', true);
      } else if (reply.status === 422 && reply.data?.errors) why(reply.data.errors);
      else if (!reply.ok || reply.data?.id !== id) tell(reply.data?.detail || 'The change could not be confirmed. Close this and check the service.', true);
      else done(reply.data);
    }
    form.addEventListener('submit', async e => {
      e.preventDefault();
      if (busy || !info?.editable) return;
      const value = name => form.elements[name]?.value.trim() || '';
      const lacking = Object.fromEntries(k.fields.filter(f => f.required && !value(f.name) && !(f.saved && info[f.saved]))
        .map(f => [f.name, f.lacks || { key: 'Enter its API key.', password: 'Enter its password.' }[f.name] || 'Enter an address.']));
      if (Object.keys(lacking).length) { why(lacking); return; }
      const body = { revision: info.revision };
      for (const f of k.fields) {
        const given = f.name === 'password' ? form.elements.password.value : value(f.name);
        if (given) body[f.name] = given;
        else if (form.elements['clear-' + f.name]?.checked) body[f.name] = '';
      }
      why({});
      work(true);
      tell(`Trying ${k.name}…`);
      const reply = await MQ.send('PUT', path, body, undefined, transport);
      work(false);
      if (!root.isConnected) return;
      tell('');
      changed(reply, view => {
        dialog.close();
        if (quiet) { onSaved(view); return; }
        MQ.toast(k.manages && info.source !== 'saved' ? html`<b>${k.name}</b> is connected and goes on working` : html`<b>${k.name}</b> connected`, 'ok');
        onSaved(view);
      });
    });
    drop.addEventListener('click', async () => {
      if (busy) return;
      if (!drop.dataset.sure) {
        drop.dataset.sure = '1';
        drop.textContent = 'Disconnect now';
        tell(k.gone || 'The saved key and password are removed. Finished subtitles stay.');
        return;
      }
      work(true);
      const reply = await MQ.send('DELETE', path, { revision: info.revision }, undefined, transport);
      work(false);
      if (!root.isConnected) return;
      changed(reply, view => {
        dialog.close();
        MQ.toast(html`<b>${k.name}</b> disconnected`, 'ok');
        onSaved(view);
      });
    });
    load();
  }

  /** The connection's part of the service's own page. Where its job can move to Singularr, the way there stands beside it. */
  const section = (i, owner) => html`<section class="se-part"><h3>Connection</h3>${about(i.type, KINDS[i.type])}
    ${owner ? html`<div class="se-acts"><button type="button" class="mq-btn${i.configured === false ? ' mq-btn--primary' : ''}" data-service-connect>${i.configured === false ? 'Connect' : i.editable === false ? 'View connection' : 'Edit connection'}</button>
      ${KINDS[i.type].manages && MQ.takeover?.may() && MQ.takeover.takes(i) ? html`<a class="mq-btn" href="${MQ.takeover.href(i.id)}" data-takes-over>Let Singularr do it instead</a>` : ''}</div>`
      : html`<p>Only the owner can connect this service.</p>`}
    ${KINDS[i.type].idle && i.configured !== false && (i.actions || []).some(a => a.access !== 'act') ? html`<p class="se-idle">${KINDS[i.type].idle}</p>` : ''}</section>`;

  MQ.serviceConnection = { handles, owns, adds, open, section, href, fields: type => KINDS[type]?.fields || [], manages: type => !!KINDS[type]?.manages, note: type => KINDS[type]?.adds.join('. ') };
})();
