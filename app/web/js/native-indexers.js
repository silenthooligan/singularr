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
  function openEditor(row, provider, settings, refresh, initial = 'connection') {
    const sections = [['connection','Connection'],['search','Live search']];
    if (provider?.searchFields?.length) sections.push(['provider','Provider options']);
    if (provider?.authentication === 'sessionCookie') sections.push(['account','Tracker account']);
    if (settings) sections.push(['limits','Collection & limits']);
    const dialog = MQ.dialog({title:'Edit '+row.name,wide:true,body:html`
      <nav aria-label="Indexer settings" class="ix-nav">${sections.map(([id,label])=>html`<button type="button" class="mq-btn mq-btn--sm" data-section="${id}">${label}</button>`)}</nav>
      <p data-notice hidden aria-live="polite">Save these changes before switching, or <button type="button" class="mq-link" data-discard>discard changes</button>.</p>
      <div data-panels></div>`});
    const panels=$('[data-panels]',dialog.el), notice=$('[data-notice]',dialog.el);
    const group=id=>['connection','search','provider'].includes(id)?'core':id;
    let active='', pending='', baseline;
    const values=()=>JSON.stringify(Array.from(new FormData($('form',panels)).entries()));
    function present(options) {
      panels.innerHTML=String(html`${options.body}<div class="mq-dialog-foot ix-foot">${options.foot}</div>`);
      return {el:panels,close:dialog.close};
    }
    function select(id, discard=false) {
      if (active && active!==id && panels.querySelector('[data-saving="true"]')) return;
      if (active && group(id)!==group(active) && values()!==baseline && !discard) {
        pending=id;notice.hidden=false;return;
      }
      notice.hidden=true;
      if (!active || group(active)!==group(id)) {
        if (id==='account') account(row,provider,refresh,present);
        else if (id==='limits') collection(row,provider,settings,refresh,present);
        else edit(row,refresh,provider,[],present);
        baseline=values();
      }
      active=id;
      for (const section of panels.querySelectorAll('[data-view]')) section.hidden=section.dataset.view!==id;
      for (const b of dialog.el.querySelectorAll('[data-section]')) {
        if(b.dataset.section===id)b.setAttribute('aria-current','page');else b.removeAttribute('aria-current');
      }
    }
    dialog.el.querySelector('nav').onclick=ev=>{const b=ev.target.closest('[data-section]');if(b)select(b.dataset.section);};
    $('[data-discard]',dialog.el).onclick=()=>select(pending,true);
    dialog.el.addEventListener('invalid',ev=>{const section=ev.target.closest('[data-view]');if(section)select(section.dataset.view);},true);
    select(sections.some(([s])=>s===initial)?initial:'connection');
  }
  function account(row, provider, refresh, present=MQ.dialog) {
    const dlg = present({title: 'Tracker account · ' + row.name,
      body: html`<form id="tracker-account" class="mq-stack">
        <a href="${provider.origin}" target="_blank" rel="noopener noreferrer">Open ${providerName(provider)}</a>
        <label class="mq-field"><span>Session cookie</span><input class="mq-input" type="password" autocomplete="new-password" spellcheck="false" maxlength="8192" name="cookie" placeholder="${provider.credentialSet ? 'Leave blank to keep your saved session' : 'name=value; name=value'}" aria-describedby="tracker-session-help"></label>
        <p id="tracker-session-help">Sign in to Torrenting in your browser. Enter the cookie for your account as name=value pairs separated by semicolons.</p>
        <details><summary>Where do I find my session cookie?</summary><p>On the signed-in Torrenting tab, open your browser’s developer tools and choose Network. Reload the page, select the page request to Torrenting, and copy the value of Cookie under Request Headers. Paste the value in Session cookie.</p></details>
        ${provider.credentialSet ? html`<label><input type="checkbox" name="clear"> Remove saved session</label>` : ''}
        <label><input type="checkbox" name="free"${raw(provider.freeleechOnly ? ' checked' : '')}> Search freeleech releases only</label>
        <p role="status" aria-live="polite">${provider.credentialSet ? 'A tracker session is saved.' : 'A tracker session is required.'}</p></form>`,
      foot: html`<button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn" data-test>Test login</button><button type="submit" class="mq-btn mq-btn--primary" form="tracker-account">Save account</button>`});
    const form = $('form',dlg.el), f = form.elements, message = $('[role=status]',form);
    const test = $('[data-test]',dlg.el), save = $('[type=submit]',dlg.el);
    let busy = false;
    function controls() {
      f.cookie.disabled = busy || !!f.clear?.checked;
      if (f.clear) f.clear.disabled = busy;
      f.free.disabled = busy; save.dataset.saving=String(busy);
      test.disabled = busy || !!f.clear?.checked || (!provider.credentialSet && !f.cookie.value.trim());
      save.disabled = busy || (!f.clear?.checked && !f.cookie.value.trim() && f.free.checked === provider.freeleechOnly);
    }
    form.oninput = controls;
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

  function edit(row, refresh, provider, choices = [], present=MQ.dialog) {
    const prefs=row?.preferences || {}, checked=v=>raw(v ? ' checked' : '');
    const dlg = present({
      title: row ? 'Edit direct indexer' : 'Add direct indexer',
      body: html`<form class="mq-stack" id="direct-indexer-form">
        <div class="mq-stack" data-view="connection">
        ${provider ? html`<div class="mq-cell-two"><b>${providerName(provider)}</b><small>Provider worker · <a class="mq-link" href="${provider.origin}" target="_blank" rel="noopener noreferrer">${provider.origin}</a></small></div>` : ''}
        ${!row && choices.length ? html`<label class="mq-field"><span id="indexer-provider-label">Provider</span><select class="mq-select" name="provider" aria-labelledby="indexer-provider-label"><option value="">Custom Newznab or Torznab feed</option>${choices.map(p=>html`<option value="${p.route}"${raw(p.added?' disabled':'')}>${p.label}${p.added?' · already added':''}</option>`)}</select></label>` : ''}
        <label class="mq-field"><span>Name</span><input class="mq-input" name="name" required maxlength="120" value="${row?.name || ''}"></label>
        <label class="mq-field"><span id="indexer-protocol-label">Protocol</span><select class="mq-select" name="protocol" aria-labelledby="indexer-protocol-label"><option value="newznab">Newznab · Usenet</option><option value="torznab">Torznab · Torrents</option></select></label>
        <label class="mq-field"><span>API endpoint</span><input class="mq-input" name="endpoint" type="url" required placeholder="https://indexer.example/api" value="${row?.endpoint || ''}"></label>
        <label class="mq-field" data-api-key${raw(provider ? ' hidden' : '')}><span>API key</span><input name="apiKey" class="mq-input" type="password" autocomplete="new-password" placeholder="${row?.keySet ? 'Leave blank to keep the saved key' : 'Optional for public feeds'}"></label>
        ${row?.keySet ? html`<label><input type="checkbox" name="clearKey"> Remove saved API key</label>` : ''}
        <label><input type="checkbox" name="enabled"${raw(row?.enabled === false ? '' : ' checked')}> Enable this indexer</label></div>
        ${row ? html`<div class="mq-stack" data-view="search" hidden>
          <label><input type="checkbox" name="interactive"${checked(prefs.interactive!==false)}> Include in live searches</label>
          <fieldset class="ix-group"><legend>Media</legend><div class="mq-row">
            <label><input type="checkbox" name="movies"${checked(prefs.movies!==false)}> Movies</label>
            <label><input type="checkbox" name="episodes"${checked(prefs.episodes!==false)}> TV episodes</label></div></fieldset>
          <div class="ix-grid">
            <label class="mq-field"><span>Search priority</span><input class="mq-input" type="number" name="priority" required min="1" max="50" value="${prefs.priority??25}"><small>1 is highest. Quality and profile score take precedence.</small></label>
            <label class="mq-field"><span>Query timeout (seconds)</span><input class="mq-input" type="number" name="timeout" min="2" max="45" value="${prefs.timeoutSeconds??''}" placeholder="Installation default"></label>
            <label class="mq-field" data-seeders><span>Minimum seeders</span><input class="mq-input" type="number" name="seeds" required min="0" max="1000000" value="${prefs.minimumSeeders??0}"><small>0 accepts releases with an unknown seeder count.</small></label>
            <label class="mq-field"><span>Tags</span><input class="mq-input" name="tags" value="${(prefs.tags||[]).join(', ')}" placeholder="Separate tags with commas"><small>Filter your indexer list by tag.</small></label>
          </div>
          ${!provider?html`<fieldset class="ix-group"><legend>Newznab / Torznab category IDs</legend>
            <p>Leave blank to use the feed defaults. Separate multiple IDs with commas.</p><div class="ix-grid">
            <label class="mq-field"><span>Movie categories</span><input class="mq-input" name="movieCats" value="${(prefs.movieCategories||[]).join(', ')}"></label>
            <label class="mq-field"><span>Episode categories</span><input class="mq-input" name="episodeCats" value="${(prefs.episodeCategories||[]).join(', ')}"></label></div></fieldset>`:''}</div>`:''}
        ${row && provider?.searchFields?.length?html`<div class="mq-stack" data-view="provider" hidden>
          <p>These options apply to live searches on ${providerName(provider)}. Background collection keeps the full recent feed.</p>
          <div class="ix-grid">${provider.searchFields.map(f=>html`<label class="mq-field"><span>${f.label}</span>
          ${f.choices.length?html`<select class="mq-select" data-pref="${f.key}"><option value="">Provider default</option>${f.choices.map(c=>html`<option value="${c.value}">${c.label}</option>`)}</select>`:
          html`<input class="mq-input" data-pref="${f.key}" maxlength="80" placeholder="Any uploader">`}</label>`)}</div></div>`:''}
        <p data-message role="status"></p></form>`,
      foot: html`<button type="button" data-close class="mq-btn">Cancel</button>${row ? html`<button type="button" class="mq-btn" data-test-edit>Test connection</button>` : ''}<button class="mq-btn mq-btn--primary" form="direct-indexer-form" type="submit">Save indexer</button>`,
    });
    const form = $('form',dlg.el);
    form.elements.protocol.value = row?.protocol || 'newznab';
    for (const field of form.querySelectorAll('[data-pref]')) {
      field.name='provider_'+field.dataset.pref;
      field.value=prefs.providerOptions?.[field.dataset.pref] || '';
    }
    const protocolChanged=()=>{if(row)$('[data-seeders]',form).hidden=form.elements.protocol.value!=='torznab';};
    form.elements.protocol.addEventListener('change',protocolChanged);protocolChanged();
    if (provider) {
      const matchProvider=()=>{
        const matched=form.elements.endpoint.value.trim()===provider.endpoint;
        $('[data-api-key]',form).hidden=matched;
        form.elements.protocol.disabled=matched;
        if(matched) {
          form.elements.protocol.value='torznab';
          form.elements.apiKey.value='';
        }
        form.elements.apiKey.disabled=matched || !!form.elements.clearKey?.checked;
        protocolChanged();
      };
      form.elements.endpoint.addEventListener('input',matchProvider);
      matchProvider();
    }
    form.elements.provider?.addEventListener('change', () => {
      const f = form.elements, selected = choices.find(p=>p.route===f.provider.value);
      f.endpoint.readOnly = f.protocol.disabled = !!selected;
      f.endpoint.value = selected?.endpoint || ''; f.name.value = selected?.label || '';
      f.protocol.value = selected ? 'torznab' : 'newznab';
      f.apiKey.value = ''; f.apiKey.disabled=!!selected; $('[data-api-key]',form).hidden = !!selected;
    });
    form.elements.clearKey?.addEventListener('change', ev => { form.elements.apiKey.disabled = ev.target.checked; });
    async function submit(check) {
      const f = form.elements;
      const body = { name:f.name.value.trim(), protocol:f.protocol.value, endpoint:f.endpoint.value.trim(), enabled:f.enabled.checked };
      if (row) {
        body.revision=row.revision;
        const split=s=>s.split(',').map(v=>v.trim()).filter(Boolean);
        const movieIds=split(f.movieCats?.value||''), episodeIds=split(f.episodeCats?.value||'');
        if ([...movieIds,...episodeIds].some(id=>!/^[0-9]{1,6}$/.test(id) || Number(id)<1)) {
          $('[data-message]',form).textContent='Enter positive numeric category IDs separated by commas.';return;
        }
        const options=provider?.searchFields?.length ? Object.fromEntries(Array.from(form.querySelectorAll('[data-pref]')).filter(el=>el.value.trim()).map(el=>[el.dataset.pref,el.value.trim()])) : (prefs.providerOptions||{});
        body.preferences={priority:f.priority.valueAsNumber,interactive:f.interactive.checked,movies:f.movies.checked,episodes:f.episodes.checked,
          timeoutSeconds:f.timeout.value?f.timeout.valueAsNumber:null,minimumSeeders:body.protocol==='torznab'?f.seeds.valueAsNumber:0,
          tags:split(f.tags.value),movieCategories:movieIds.map(Number),episodeCategories:episodeIds.map(Number),
          providerOptions:row.endpoint===body.endpoint?options:{}};
      }
      const managed=$('[data-api-key]',form).hidden || (provider && body.endpoint===provider.endpoint);
      if (f.clearKey?.checked) body.apiKey='';
      else if (!managed && (f.apiKey.value || !row?.keySet)) body.apiKey=f.apiKey.value;
      const button = $('[type=submit]',dlg.el);
      const test=$('[data-test-edit]',dlg.el);
      if(test)test.disabled=true;
      button.disabled = true;button.dataset.saving='true';
      try {
        const result = await MQ.send(check?'POST':row?'PUT':'POST', check?route(row)+'/test':row?route(row):'/indexers', body);
        if (!result.ok) { $('[data-message]',form).textContent = reason(result); return; }
        if(check){
          const caps=result.data.indexers?.[0], modes=[caps?.movies?'movies':'',caps?.episodes?'episodes':''].filter(Boolean);
          $('[data-message]',form).textContent='Connection verified'+(modes.length?' · '+modes.join(' and '):'')+'.';return;
        }
        const selected = choices.find(p=>p.route===f.provider?.value);
        dlg.close(); MQ.toast('Indexer saved', 'ok'); await refresh();
        if (selected?.authentication === 'sessionCookie') openEditor(result.data, selected, null, refresh, 'account');
      } finally { button.disabled = false;button.dataset.saving='false';if(test)test.disabled=false; }
    }
    form.onsubmit=ev=>{ev.preventDefault();submit(false);};
    const testButton=$('[data-test-edit]',dlg.el);
    if(testButton)testButton.onclick=()=>{if(form.reportValidity())submit(true);};
  }

  function browseReleases() {
    const dlg=MQ.dialog({title:'Collected releases',wide:true,body:html`<div class="mq-stack"><label class="mq-field"><span>Search release history</span><input class="mq-input" type="search" maxlength="240" placeholder="Release title" autofocus></label><p role="status"></p><div data-releases></div></div>`,foot:html`<button type="button" class="mq-btn" data-close>Close</button>`});
    const field=$('input',dlg.el), list=$('[data-releases]',dlg.el), status=$('[role=status]',dlg.el);
    let generation=0, timer;
    async function read(current) {
      const reply=await MQ.send('GET','/release-inbox?q='+encodeURIComponent(field.value.trim()),undefined,undefined,{cache:'no-store'});
      if(!dlg.el.isConnected || current!==generation) return;
      if(!reply.ok){status.textContent=reason(reply);return;}
      const rows=reply.data.releases || [];
      status.textContent=rows.length===100?'Showing the first 100 releases. Refine your search for more specific results.':'';
      MQ.table(list,{id:'release-inbox',rows,pageSize:20,columns:[
        {key:'name',label:'Release',always:true,cls:'c-wrap'},
        {key:'source',label:'Indexer',m:'sub'},{key:'seen',label:'Last seen',type:'rel',m:'sub'}
      ],empty:{title:field.value?'No matching collected releases':'No releases collected yet',sub:'Use a live search or enable collection on a supported indexer.'}});
    }
    field.oninput=()=>{const current=++generation;clearTimeout(timer);timer=setTimeout(()=>read(current),180);};
    read(++generation);
  }

  function collection(row, provider, settings, refresh, present=MQ.dialog) {
    const nyaa=provider?.supportsAnnounce;
    const dlg = present({ title: 'Release collection · ' + row.name, body: html`<form id="feed-collection" class="mq-stack">
      <label class="mq-field"><span>Delivery method</span><select name="mode" class="mq-select">
        <option value="off">Search only</option>
        ${!provider || provider.supportsRecent ? html`<option value="recent">Poll recent releases</option>` : ''}
        ${nyaa ? html`<option value="announce">Nyaa IRC announcements</option>` : ''}</select></label>
      <label class="mq-field"><span>Account budget group</span><input class="mq-input" name="account" maxlength="100" pattern="[a-zA-Z0-9_-]*" placeholder="Use this source’s own allowance" value="${settings.account===row.id?'':settings.account}"></label>
      <label class="mq-field"><span>Queries per rolling 24 hours</span><input class="mq-input" name="dailyLimit" type="number" required min="1" max="100000" value="${settings.dailyLimit}"></label>
      <label class="mq-field"><span>Hourly query cap</span><input class="mq-input" name="hourlyLimit" type="number" min="1" max="100000" value="${settings.hourlyLimit || ''}" placeholder="No hourly cap"><small>Counts live searches and collection across the account group.</small></label>
      <label class="mq-field"><span>Queries reserved for manual use</span><input class="mq-input" name="manualReserve" type="number" required min="0" value="${settings.manualReserve}"></label>
      <label class="mq-field" data-interval><span>Minimum polling interval (minutes)</span><input class="mq-input" name="intervalMinutes" type="number" required min="1" max="1440" value="${settings.intervalMinutes}"></label>
      <p data-info></p><p data-reserve></p><p role="status" aria-live="polite"></p></form>`,
      foot:html`<button type="button" data-close class="mq-btn">Cancel</button><button type="submit" form="feed-collection" class="mq-btn mq-btn--primary">Save collection</button>`});
    const form=$('form',dlg.el), fields=form.elements;
    fields.mode.value=settings.mode;
    function explain() {
      fields.manualReserve.max=String(Number(fields.dailyLimit.value)-1);
      const hourly=fields.hourlyLimit.valueAsNumber, reserved=fields.manualReserve.valueAsNumber;
      const cap=Math.min(hourly||Infinity,fields.dailyLimit.valueAsNumber);
      $('[data-reserve]',form).textContent=cap<2 ? 'A fresh search needs two queries for capabilities and a title. Raise the daily or hourly cap.' :
        reserved===0 ? 'Without a reserve, polling can use the full account allowance.' :
        cap===2 ? 'Both queries are reserved for live use. Raise the cap to allow polling.' :
        'Polling leaves at least two queries for live use. A fresh connection needs one for capabilities and one for the title.';
      $('[data-interval]',form).hidden=fields.mode.value!=='recent';
      $('[data-info]',form).textContent=fields.mode.value==='announce' ? 'Listen on Rizon through the acquisition VPN. Interruptions appear in coverage.' :
        fields.mode.value==='recent' ? 'Use a newest-first feed that supports recent releases. Reads share this account’s allowance.' :
        'Live searches remain available. Save matching budget groups on sources that share an account.';
    }
    form.oninput=explain; explain();
    form.onsubmit=async ev=>{
      ev.preventDefault();
      const save=$('[type=submit]',dlg.el);save.disabled=true;save.dataset.saving='true';
      try {
        const body={revision:settings.revision,mode:fields.mode.value,account:fields.account.value.trim(),dailyLimit:fields.dailyLimit.valueAsNumber,hourlyLimit:fields.hourlyLimit.value?fields.hourlyLimit.valueAsNumber:0,manualReserve:fields.manualReserve.valueAsNumber,intervalMinutes:fields.intervalMinutes.valueAsNumber};
        const result=await MQ.send('PUT','/release-inbox/sources/'+encodeURIComponent(row.id),body);
        if(!result.ok){$('[role=status]',form).textContent=reason(result);return;}
        dlg.close();await refresh();
      } finally { save.disabled=false;save.dataset.saving='false'; }
    };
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
    const desktop = MQ.acquisitionRoutes && MQ.live && matchMedia('(min-width: 901px)').matches;
    const editable = !desktop || MQ.permits('settings', 'singularr', 'indexers');
    host.innerHTML = String(html`<div class="mq-section-head ix-head"><h3>Direct indexers</h3><div class="mq-row">${desktop && editable && MQ.indexerCoverage ? html`<button type="button" class="mq-btn mq-btn--sm" data-coverage>Review coverage</button>` : ''}${!desktop || MQ.permits('acquire') ? html`<button class="mq-btn mq-btn--sm" type="button" data-browse>Collected releases</button>` : ''}${editable ? html`<button type="button" class="mq-btn mq-btn--sm" data-add disabled>Add indexer</button>` : 'Read-only'}</div></div>
      <p class="mq-section-note">Connect providers for movie and episode searches. Check each source before retiring an indexer manager.</p>
      ${desktop ? html`<div data-sources></div>` : ''}<div data-table></div><p role="status" aria-live="polite"></p>`);
    const message = $('[role=status]',host);
    const refresh = () => mount(host, onRows);
    const label = value=>desktop && MQ.indexerCoverage ? MQ.indexerCoverage.label(value) : value;
    $('[data-coverage]',host)?.addEventListener('click',()=>MQ.indexerCoverage.review(async()=>{
      if (!message.isConnected) return;
      await refresh();
      $('[data-coverage]',host)?.focus({preventScroll:true});
    }));
    $('[data-browse]',host)?.addEventListener('click', browseReleases);
    const [result, catalog, sync] = await Promise.all(['/indexers',accountsPath,'/release-inbox/sources'].map(path=>MQ.send('GET',path,undefined,undefined,{cache:'no-store'})));
    if (!host.isConnected || !message.isConnected) return;
    if (!result.ok) {
      message.textContent = reason(result);
      const retry = MQ.el(html`<button type="button" class="mq-btn mq-btn--sm">Retry indexers</button>`);
      retry.onclick = refresh;
      message.append(' ', retry);
      return;
    }
    const rows = result.data;
    const title = row=>desktop && MQ.indexerCoverage ? MQ.indexerCoverage.title(row,rows) : row.name;
    if (!Array.isArray(rows)) { message.textContent='Could not read the direct indexer list.'; return; }
    const providers = Array.isArray(catalog.data) ? catalog.data : [];
    const collectors = new Map((Array.isArray(sync.data) ? sync.data : []).map(s=>[s.id,s]));
    const byEndpoint = new Map(providers.map(p=>[p.endpoint,p]));
    const choices = availableChoices(providers,rows);
    const add = $('[data-add]', host);
    if (add) { add.disabled = false; add.onclick = () => edit(null, refresh, null, choices); }
    if (desktop) MQ.acquisitionRoutes($('[data-sources]',host), 'sources', {});
    if (!catalog.ok) message.textContent = 'Provider account settings are unavailable. Check the acquisition worker connection.';
    onRows?.(rows);
    const table = $('[data-table]',host);
    MQ.table(table,{id:'direct-indexers',rows,pageSize:10,search:r=>[r.name,r.protocol,r.endpoint,...(r.preferences?.tags||[])].join(' '),searchPlaceholder:'Filter direct indexers',
      columns:[
        {key:'name',label:'Indexer',always:true,render:r=>html`<div class="mq-cell-two">${editable ? html`<button type="button" class="mq-link ix-name" data-action="Edit" data-feed="${r.id}">${title(r)}</button>` : title(r)}<small>${r.preferences?.tags?.length?r.preferences.tags.map(label).join(' · '):desktop && MQ.indexerCoverage ? MQ.indexerCoverage.host(r) : r.endpoint}</small></div>`},
        {key:'protocol',label:'Protocol',m:'sub',render:r=>r.protocol === 'torznab' ? 'Torznab · Torrents' : 'Newznab · Usenet'},
        {key:'authentication',label:'Account',m:'sub',value:r=>{const p=byEndpoint.get(r.endpoint);return p?.authentication==='sessionCookie' ? (p.credentialSet?'Session saved':'Session required') : r.keySet?'API key saved':p?'Public':'No API key';}},
        {key:'collection',label:'Collection',m:'sub',sort:false,render:r=>{
          const s=collectors.get(r.id);
          if(!s) return 'Unavailable';
          const capability=byEndpoint.get(r.endpoint);
          const desc=s.mode==='off'?(capability?.supportsAnnounce?'IRC available':capability?.supportsRecent?'Recent feed available':'Search only'):s.coverage;
          return html`<div class="mq-cell-two">${editable ? html`<button type="button" class="mq-btn mq-btn--sm" data-action="Collection" data-feed="${r.id}" aria-label="Collection settings for ${title(r)}">${desc}</button>` : desc}
            ${s.revision?html`<small>${s.used}/${s.dailyLimit} daily${s.hourlyLimit?' · '+s.hourlyUsed+'/'+s.hourlyLimit+' hourly':''}</small>`:''}
            ${s.liveRemaining!=null?html`<small>${s.cooldownUntil?'Rate limited until '+new Date(s.cooldownUntil).toLocaleString():
              s.liveRemaining+(s.liveRemaining===1?' query':' queries')+' left now'+(s.mode!=='off'?', up to '+s.collectionRemaining+' for polling':'')}</small>`:''}
            ${s.downloads===false?html`<small>No download links, shows what is out</small>`:''}
            ${s.quietSince?html`<small class="tone-warn">Nothing new since ${MQ.fmt.datetime(s.quietSince)}</small>`:''}
            ${s.mode!=='off'?html`<small>${s.lastSuccess?'Checked '+new Date(s.lastSuccess).toLocaleTimeString():'Awaiting first check'}</small><small>${s.gapSince?'Coverage gap since '+new Date(s.gapSince).toLocaleString():'Next check '+new Date(s.nextCheck).toLocaleTimeString()}</small>`:''}</div>`;
        }},
        {key:'priority',label:'Priority',m:'sub',value:r=>r.preferences?.priority??25},
        {key:'enabled',label:'Live search',m:'side',render:r=>!r.enabled?'Paused':r.preferences?.interactive===false?'Off':'Enabled'},
        {key:'actions',label:'Actions',m:'sub',sort:false,render:r=>html`<div class="mq-row">${(editable ? ['Test','Edit','Remove'] : []).map(a=>html`<button type="button" class="mq-btn mq-btn--sm" data-feed="${r.id}" data-action="${a}" aria-label="${a} ${title(r)}">${a}</button>`)}</div>`},
      ],empty:{title:'No direct indexers',sub:'Add a Newznab or Torznab API endpoint to search from Singularr.'}});
    table.onclick = async ev => {
      const btn = ev.target.closest('[data-feed]'); if (!btn) return;
      const row = rows.find(r=>r.id===btn.dataset.feed); if (!row) return;
      const provider=byEndpoint.get(row.endpoint);
      if (btn.dataset.action==='Collection') {openEditor(row,provider,collectors.get(row.id),refresh,'limits');return;}
      if (btn.dataset.action==='Edit') {openEditor(row,provider,collectors.get(row.id),refresh);return;}
      if (btn.dataset.action==='Remove') {remove(row,refresh);return;}
      btn.disabled=true; message.textContent='Checking '+title(row)+'…';
      try {
        if (provider?.authentication==='sessionCookie') {
          const response=await MQ.send('POST',accountPath(provider)+'/test',{revision:provider.revision});
          message.textContent=response.ok ? title(row)+' confirmed your tracker login.' : reason(response);
          return;
        }
        const response=await MQ.send('GET',route(row)+'/capabilities',undefined,undefined,{cache:'no-store'});
        const caps=response.data?.indexers?.[0];
        const supported=[caps?.movies && 'movies',caps?.episodes && 'individual episodes'].filter(Boolean);
        message.textContent=response.ok ? title(row)+' connected. '+(supported.length ? 'Supports '+supported.join(' and ')+'.' : 'No compatible search modes advertised.') : reason(response);
      } finally { btn.disabled=false; }
    };
  }
  MQ.nativeIndexers = {mount,add};
})();
