/* The services an installation brings: OpenSubtitles.com, a Whisper service and an AI service. Each is
   tried before it is saved. A saved key or password never comes back to the page, and connecting one
   allows nothing: the permissions stay where they were. */
(() => {
  'use strict';
  const { html, raw, icon, $, $$, fmt } = MQ;
  const PROGRAMS = {
    whisper: 'whisper-asr-webservice, Speaches, faster-whisper-server, LocalAI',
    ai: "Ollama, LM Studio, llama.cpp, vLLM, LiteLLM, LocalAI, OpenRouter, OpenAI's own",
  };
  const ownKey = small => ({ name: 'key', label: 'API key', type: 'password', saved: 'keySet', max: 1024, small });
  const KINDS = {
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
    opensubtitles: ['SINGULARR_OPENSUBTITLES_USER', 'SINGULARR_OPENSUBTITLES_PASSWORD', 'SINGULARR_OPENSUBTITLES_API_KEY'],
    whisper: ['SINGULARR_WHISPER_URL', 'SINGULARR_WHISPER_API_KEY', 'SINGULARR_WHISPER_MODEL'],
    ai: ['SINGULARR_AI_URL', 'SINGULARR_AI_API_KEY', 'SINGULARR_AI_MODEL'],
  };
  const transport = { redirect: 'error', cache: 'no-store', credentials: 'same-origin' };
  const handles = type => Object.hasOwn(KINDS, type);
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
      ${f.name === 'key' && saved ? html`<label class="se-clear"><input type="checkbox" name="clear"> Remove the saved key</label>` : ''}
      <span class="se-why" id="${about}-why" role="alert"></span></div>`;
  }
  const about = (id, k) => html`<p>${k.lead}${k.link ? html` <a class="mq-link" href="${k.link[1]}" target="_blank" rel="noopener noreferrer">${k.link[0]}</a>` : ''}</p>
    <ul class="se-adds" aria-label="What it adds">${k.adds.map(a => html`<li>${icon('check', 'mq-icon--sm')}${a}</li>`)}</ul>
    ${PROGRAMS[id] ? html`<p class="se-fits"><b>Works with</b> ${PROGRAMS[id]}</p>` : ''}`;

  /** Connect a service, or change how it is connected. onSaved gets the saved connection. */
  function open(id, { onSaved = () => {} } = {}) {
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
      fields.innerHTML = String(html`${info.unreadable ? MQ.callout('Saved key unavailable', 'It no longer opens with the key of this installation. Enter it again.', 'warn') : ''}${k.fields.map(f => field(id, f, info))}`);
      save.hidden = false;
      save.textContent = connected ? 'Test and save' : 'Test and connect';
      drop.hidden = !connected;
      drop.textContent = 'Disconnect';
      delete drop.dataset.sure;
      if (focus) $('.mq-input', fields)?.focus();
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
      if (id !== 'opensubtitles' && !value('address')) { why({ address: 'Enter an address.' }); return; }
      const body = { revision: info.revision };
      for (const f of k.fields) {
        const given = f.name === 'password' ? form.elements.password.value : value(f.name);
        if (given) body[f.name] = given;
      }
      if (!body.key && form.elements.clear?.checked) body.key = '';
      why({});
      work(true);
      tell(`Trying ${k.name}…`);
      const reply = await MQ.send('PUT', path, body, undefined, transport);
      work(false);
      if (!root.isConnected) return;
      tell('');
      changed(reply, view => {
        dialog.close();
        MQ.toast(html`<b>${k.name}</b> connected`, 'ok');
        onSaved(view);
      });
    });
    drop.addEventListener('click', async () => {
      if (busy) return;
      if (!drop.dataset.sure) {
        drop.dataset.sure = '1';
        drop.textContent = 'Disconnect now';
        tell('The saved key and password are removed. Finished subtitles stay.');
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

  /** The connection's part of the service's own page. */
  const section = (i, owner) => html`<section class="se-part"><h3>Connection</h3>${about(i.type, KINDS[i.type])}
    ${owner ? html`<button type="button" class="mq-btn${i.configured === false ? ' mq-btn--primary' : ''}" data-service-connect>${i.configured === false ? 'Connect' : i.editable === false ? 'View connection' : 'Edit connection'}</button>`
      : html`<p>Only the owner can connect this service.</p>`}
    ${i.configured !== false && (i.actions || []).some(a => a.access !== 'act') ? html`<p class="se-idle">${KINDS[i.type].idle}</p>` : ''}</section>`;

  MQ.serviceConnection = { handles, open, section, href, note: type => KINDS[type]?.adds.join('. ') };
})();
