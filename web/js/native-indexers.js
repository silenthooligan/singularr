(() => {
  'use strict';
  const { $, html, raw } = MQ;
  const route = row => '/indexers/' + encodeURIComponent(row.id);
  const reason = result => result.data?.detail || result.data?.title || 'The request could not be completed.';

  const accountsPath = '/indexer-accounts';
  const accountPath = p => accountsPath + '/' + encodeURIComponent(p.route);
  const providerNames = {'1337x':'1337x',bitsearch:'BitSearch',glodls:'GloDLS',knaben:'Knaben',magnetcat:'Magnet Cat',
    nyaasi:'Nyaa.si',thepiratebay:'The Pirate Bay',torrentbyte:'TorrentByte',torrentcore:'Torrent[CORE]',
    torrentdownload:'TorrentDownload',torrenting:'Torrenting',torrentqq:'TorrentQQ',uindex:'Uindex',yts:'YTS'};
  const providerName = p => providerNames[p.adapter] || p.adapter;
  function account(row, provider, refresh) {
    const dlg = MQ.dialog({title: 'Tracker account · ' + row.name,
      body: html`<form id="tracker-account" class="mq-stack">
        <a href="${provider.origin}" target="_blank" rel="noopener noreferrer">Open ${providerName(provider)}</a>
        <label class="mq-field"><span>Session cookie</span><input class="mq-input" type="password" autocomplete="new-password" spellcheck="false" maxlength="8192" name="cookie" placeholder="${provider.credentialSet ? 'Leave blank to keep your saved session' : 'name=value; name=value'}" aria-describedby="tracker-session-help"></label>
        <p id="tracker-session-help">Sign in to Torrenting in your browser. Enter the cookie for your account as name=value pairs separated by semicolons.</p>
        <details><summary>Where do I find my session cookie?</summary><p>On the signed-in Torrenting tab, open your browser’s developer tools and choose Network. Reload the page, select the page request to Torrenting, and copy the value of Cookie under Request Headers. Paste the value in Session cookie.</p></details>
        ${provider.credentialSet ? html`<label><input type="checkbox" name="clear"> Remove saved session</label>` : ''}
        <label><input type="checkbox" name="free"${raw(provider.freeleechOnly ? ' checked' : '')}> Search freeleech releases only</label>
        <p role="status" aria-live="polite">${provider.credentialSet ? 'A tracker session is saved.' : 'A tracker session is required.'}</p></form>`,
      foot: html`<button type="button" class="mq-btn mq-btn--ghost" data-connection>Edit connection</button><button type="button" class="mq-btn" data-test>Test login</button><button type="submit" class="mq-btn mq-btn--primary" form="tracker-account">Save account</button>`});
    const form = $('form',dlg.el), f = form.elements, message = $('[role=status]',form);
    const test = $('[data-test]',dlg.el), save = $('[type=submit]',dlg.el);
    const connection = $('[data-connection]',dlg.el);
    let busy = false;
    function controls() {
      f.cookie.disabled = busy || !!f.clear?.checked;
      if (f.clear) f.clear.disabled = busy;
      f.free.disabled = connection.disabled = busy;
      test.disabled = busy || !!f.clear?.checked || (!provider.credentialSet && !f.cookie.value.trim());
      save.disabled = busy || (!f.clear?.checked && !f.cookie.value.trim() && f.free.checked === provider.freeleechOnly);
    }
    form.oninput = controls;
    connection.onclick = () => { dlg.close(); edit(row,refresh,provider); };
    async function submit(check) {
      if (busy) return;
      const body = {revision:provider.revision, freeleechOnly:f.free.checked};
      if (f.clear?.checked) body.clearCookie = true;
      else if (f.cookie.value.trim()) body.cookie = f.cookie.value.trim();
      busy = true; controls(); message.textContent = check ? 'Checking your tracker login…' : 'Saving account settings…';
      try {
        const result = await MQ.send(check ? 'POST' : 'PUT',accountPath(provider) + (check ? '/test' : ''),body);
        if (!result.ok) { message.textContent = reason(result); return; }
        if (check) { message.textContent = 'Torrenting confirmed your login.'; return; }
        f.cookie.value = ''; dlg.close(); MQ.toast('Tracker account saved','ok'); await refresh();
      } finally { busy = false; controls(); }
    }
    test.onclick = () => submit(true);
    form.onsubmit = ev => {ev.preventDefault(); submit(false);};
    controls();
  }

  function edit(row, refresh, provider, choices = []) {
    const dlg = MQ.dialog({
      title: row ? 'Edit direct indexer' : 'Add direct indexer',
      body: html`<form class="mq-stack" id="direct-indexer-form">
        ${!row && choices.length ? html`<label class="mq-field"><span id="indexer-provider-label">Provider</span><select class="mq-select" name="provider" aria-labelledby="indexer-provider-label"><option value="">Custom Newznab or Torznab feed</option>${choices.map(p=>html`<option value="${p.route}"${raw(p.added?' disabled':'')}>${p.label}${p.added?' · already added':''}</option>`)}</select></label>` : ''}
        <label class="mq-field"><span>Name</span><input class="mq-input" name="name" required maxlength="120" value="${row?.name || ''}"></label>
        <label class="mq-field"><span id="indexer-protocol-label">Protocol</span><select class="mq-select" name="protocol" aria-labelledby="indexer-protocol-label"><option value="newznab">Newznab · Usenet</option><option value="torznab">Torznab · Torrents</option></select></label>
        <label class="mq-field"><span>API endpoint</span><input class="mq-input" name="endpoint" type="url" required placeholder="https://indexer.example/api" value="${row?.endpoint || ''}"></label>
        <label class="mq-field" data-api-key${raw(provider ? ' hidden' : '')}><span>API key</span><input name="apiKey" class="mq-input" type="password" autocomplete="new-password" placeholder="${row?.keySet ? 'Leave blank to keep the saved key' : 'Optional for public feeds'}"></label>
        ${row?.keySet ? html`<label><input type="checkbox" name="clearKey"> Remove saved API key</label>` : ''}
        <label><input type="checkbox" name="enabled"${raw(row?.enabled === false ? '' : ' checked')}> Include in Native searches</label>
        <p data-message role="status"></p></form>`,
      foot: html`<button type="button" data-close class="mq-btn">Cancel</button><button class="mq-btn mq-btn--primary" form="direct-indexer-form" type="submit">Save indexer</button>`,
    });
    const form = $('form',dlg.el);
    form.elements.protocol.value = row?.protocol || 'newznab';
    if (provider) form.elements.endpoint.addEventListener('input', () => {
      $('[data-api-key]',form).hidden = form.elements.endpoint.value.trim() === provider.endpoint;
    });
    form.elements.provider?.addEventListener('change', () => {
      const f = form.elements, selected = choices.find(p=>p.route===f.provider.value);
      f.endpoint.readOnly = f.protocol.disabled = !!selected;
      f.endpoint.value = selected?.endpoint || ''; f.name.value = selected?.label || '';
      f.protocol.value = selected ? 'torznab' : 'newznab';
      f.apiKey.value = ''; $('[data-api-key]',form).hidden = !!selected;
    });
    form.elements.clearKey?.addEventListener('change', ev => { form.elements.apiKey.disabled = ev.target.checked; });
    form.addEventListener('submit', async ev => {
      ev.preventDefault();
      const f = form.elements;
      const body = { name:f.name.value.trim(), protocol:f.protocol.value, endpoint:f.endpoint.value.trim(), enabled:f.enabled.checked };
      if (row) body.revision = row.revision;
      if (f.clearKey?.checked || f.apiKey.value || !row?.keySet) body.apiKey = f.clearKey?.checked ? '' : f.apiKey.value;
      const button = $('[type=submit]',dlg.el);
      button.disabled = true;
      try {
        const result = await MQ.send(row ? 'PUT' : 'POST', row ? route(row) : '/indexers', body);
        if (!result.ok) { $('[data-message]',form).textContent = reason(result); return; }
        const selected = choices.find(p=>p.route===f.provider?.value);
        dlg.close(); MQ.toast('Indexer saved', 'ok'); await refresh();
        if (selected?.authentication === 'sessionCookie') account(result.data, selected, refresh);
      } finally { button.disabled = false; }
    });
  }

  function remove(row,refresh) {
    const dlg = MQ.dialog({title:'Remove ' + row.name + '?', body:html`<p>Singularr will remove this endpoint and its saved API key.</p><p role="status"></p>`,
      foot:html`<button type="button" data-close class="mq-btn">Cancel</button><button type="button" data-remove class="mq-btn">Remove indexer</button>`});
    $('[data-remove]',dlg.el).onclick = async ev => {
      const btn = ev.currentTarget; btn.disabled = true;
      try {
        const result = await MQ.send('DELETE',route(row) + '?revision=' + row.revision);
        if (!result.ok) { $('[role=status]',dlg.el).textContent = reason(result); return; }
        dlg.close(); await refresh();
      } finally { btn.disabled = false; }
    };
  }

  const availableChoices = (providers, rows) => providers.map(p=>({...p,
    label: providers.some(other=>other!==p && other.adapter===p.adapter) ? providerName(p)+' · '+p.route : providerName(p),
    added: rows.some(r=>r.endpoint===p.endpoint)}));
  async function add(refresh) {
    const [feeds, accounts] = await Promise.all(['/indexers',accountsPath].map(path=>MQ.send('GET',path,undefined,undefined,{cache:'no-store'})));
    const choices = Array.isArray(accounts.data) && Array.isArray(feeds.data) ? availableChoices(accounts.data,feeds.data) : [];
    edit(null, refresh, null, choices);
  }

  async function mount(host, onRows) {
    host.innerHTML = String(html`<div class="mq-section-head"><h3>Direct indexers</h3><button type="button" class="mq-btn mq-btn--sm" data-add>Add indexer</button></div>
      <p class="mq-section-note">Native search queries these providers directly for movies and individual episodes.</p>
      <div data-table></div><p role="status" aria-live="polite"></p>`);
    const message = $('[role=status]',host);
    const refresh = () => mount(host, onRows);
    const [result, catalog] = await Promise.all(['/indexers',accountsPath].map(path=>MQ.send('GET',path,undefined,undefined,{cache:'no-store'})));
    if (!host.isConnected || !message.isConnected) return;
    if (!result.ok) { message.textContent = reason(result); return; }
    const rows = result.data;
    if (!Array.isArray(rows)) { message.textContent='Could not read the direct indexer list.'; return; }
    const providers = Array.isArray(catalog.data) ? catalog.data : [];
    const byEndpoint = new Map(providers.map(p=>[p.endpoint,p]));
    const choices = availableChoices(providers,rows);
    $('[data-add]',host).onclick = () => edit(null, refresh, null, choices);
    if (!catalog.ok) message.textContent = 'Provider account settings are unavailable. Check the acquisition worker connection.';
    onRows?.(rows);
    const table = $('[data-table]',host);
    MQ.table(table,{id:'direct-indexers',rows,pageSize:10,search:r=>[r.name,r.protocol,r.endpoint].join(' '),searchPlaceholder:'Filter direct indexers',
      columns:[
        {key:'name',label:'Indexer',always:true,render:r=>html`<div class="mq-cell-two"><b>${r.name}</b><small>${r.endpoint}</small></div>`},
        {key:'protocol',label:'Protocol',m:'sub',render:r=>r.protocol === 'torznab' ? 'Torznab · Torrents' : 'Newznab · Usenet'},
        {key:'authentication',label:'Account',m:'sub',value:r=>{const p=byEndpoint.get(r.endpoint);return p?.authentication==='sessionCookie' ? (p.credentialSet?'Session saved':'Session required') : r.keySet?'API key saved':p?'Public':'No API key';}},
        {key:'enabled',label:'Search',m:'side',render:r=>r.enabled ? 'Enabled' : 'Paused'},
        {key:'actions',label:'Actions',m:'sub',sort:false,render:r=>html`<div class="mq-row">${['Test','Edit','Remove'].map(a=>html`<button type="button" class="mq-btn mq-btn--sm" data-feed="${r.id}" data-action="${a}" aria-label="${a} ${r.name}">${a}</button>`)}</div>`},
      ],empty:{title:'No direct indexers',sub:'Add a Newznab or Torznab API endpoint to search from Singularr.'}});
    table.onclick = async ev => {
      const btn = ev.target.closest('[data-feed]'); if (!btn) return;
      const row = rows.find(r=>r.id===btn.dataset.feed); if (!row) return;
      const provider=byEndpoint.get(row.endpoint);
      if (btn.dataset.action==='Edit') {if(provider?.authentication==='sessionCookie') account(row,provider,refresh);else edit(row,refresh,provider);return;}
      if (btn.dataset.action==='Remove') {remove(row,refresh);return;}
      btn.disabled=true; message.textContent='Checking '+row.name+'…';
      try {
        if (provider?.authentication==='sessionCookie') {
          const response=await MQ.send('POST',accountPath(provider)+'/test',{revision:provider.revision});
          message.textContent=response.ok ? row.name+' confirmed your tracker login.' : reason(response);
          return;
        }
        const response=await MQ.send('GET',route(row)+'/capabilities',undefined,undefined,{cache:'no-store'});
        const caps=response.data?.indexers?.[0];
        const supported=[caps?.movies && 'movies',caps?.episodes && 'individual episodes'].filter(Boolean);
        message.textContent=response.ok ? row.name+' connected. '+(supported.length ? 'Supports '+supported.join(' and ')+'.' : 'No compatible search modes advertised.') : reason(response);
      } finally { btn.disabled=false; }
    };
  }
  MQ.nativeIndexers = {mount,add};
})();
