(() => {
  'use strict';
  const { $, html, raw } = MQ;
  const get = path => MQ.send('GET',path,undefined,undefined,{cache:'no-store'});
  const list = result => result.ok && Array.isArray(result.data) ? result.data : null;
  const label = (value,fallback='Unnamed source') =>
    typeof value==='string' && /^[\p{L}\p{N} ·._+()&'-]{1,80}$/u.test(value) &&
      !/(?:api[ _-]?key|password|token|secret|bearer|[a-z0-9]{25,})/i.test(value) ? value : fallback;
  const title = (row,rows) => {
    const value=label(row.name,'');
    const position=rows.indexOf(row)+1;
    return !value ? 'Source '+position : rows.some(other=>other!==row && other.name===row.name)
      ? value+' · '+position : value;
  };
  const named = manager => MQ.INDEXER_MANAGERS[manager.type];
  const address = value => {
    try {
      const url = new URL(value);
      if (['http:','https:'].includes(url.protocol)) return url;
    } catch { /* Missing or masked address. */ }
    return null;
  };

  // Only the provider worker can positively identify a direct adapter. A host
  // mismatch alone cannot rule out an indexer manager behind a proxy or an alias.
  function source(row, accounts, managers) {
    const url = address(row.endpoint);
    const provider = accounts?.find(p => p.endpoint === row.endpoint && p.adapter && p.route);
    if (!url) return {label:'Unknown address'};
    const manager = managers?.find(m=>{
      const base=address(m.address);
      if (!base || base.origin!==url.origin) return false;
      const prefix=base.pathname.replace(/\/+$/,'');
      // Jackett's address of one indexer, Prowlarr's of one or of all.
      if (m.type==='jackett') return url.pathname.startsWith(prefix+'/api/v2.0/indexers/');
      return prefix ? url.pathname===prefix || url.pathname.startsWith(prefix+'/') : /^\/(?:\d+|all)\/api\/?$/i.test(url.pathname);
    });
    if (provider && row.protocol!=='torznab') return {label:'Wrong protocol', mismatch:true};
    if (manager)
      return {label:'Via '+named(manager), proxy:true};
    if (/(^|[./-])(prowlarr|jackett)([./-]|$)/i.test(url.hostname+url.pathname) || /\/(?:\d+|all)\/api\/?$/i.test(url.pathname)) return {label:'Possible proxy'};
    if (managers && provider) return {label:'Direct adapter', provider};
    return {label:'Verify source'};
  }

  function blocked(row, src, limits) {
    if (!row.enabled) return 'Disabled';
    if (!row.preferences?.interactive) return 'Live search off';
    if (src.mismatch) return 'Use Torznab';
    if (src.proxy) return 'Add a direct provider';
    if (src.provider?.authentication === 'sessionCookie' && !src.provider.credentialSet) return 'Sign in first';
    if (!limits) return 'Limits unavailable';
    if (Date.parse(limits.cooldownUntil) > Date.now()) return 'Cooling down';
    if (limits.liveRemaining === 0) return 'Limit reached';
    return '';
  }

  async function settings() {
    const [feeds,catalog,limits,services] = await Promise.all(
      ['/indexers','/indexer-accounts','/release-inbox/sources','/integrations'].map(get));
    const managers = services.ok && Array.isArray(services.data?.integrations)
      ? services.data.integrations.filter(i=>MQ.INDEXER_MANAGERS[i.type]) : null;
    const rows = list(feeds);
    const accounts = list(catalog);
    return {rows,accounts,managers,limits:list(limits),
      fingerprint:JSON.stringify([rows,accounts?.map(p=>[p.endpoint,p.route,p.adapter,p.revision,p.credentialSet]),
        managers?.map(m=>[m.id,m.address,m.configured])])};
  }

  async function review(refresh) {
    let checked=false;
    const dlg = MQ.dialog({onClose:()=>{if(checked && !busy) refresh();},title:'Indexer coverage',wide:true,
      body:html`<div class="ix-review"><div data-report></div></div>`,
      foot:html`<small role="status" class="ix-check-status">Reading saved connections…</small><button class="mq-btn" type="button" data-reload>Refresh settings</button>
        <button class="mq-btn" type="button" data-close>Done</button>`});
    const root = dlg.el, report = $('[data-report]',root), status = $('[role=status]',root);
    let state, busy = false;
    const probes = new Map(), inventories = new Map(), pairs = new Map();
    const columns = [['movies','Movies'],['episodes','Episodes']];
    const live = row => {
      const src = source(row,state.accounts,state.managers);
      const stop = blocked(row,src,state.limits?.find(s=>s.id===row.id));
      const probe = probes.get(row.id);
      const mode = key => {
        if (row.preferences?.[key] === false) return 'Excluded';
        if (stop) return 'Blocked';
        if (!probe) return 'Untested';
        if (!probe.caps) return 'Check failed';
        const supported = probe.caps[key];
        if (supported !== true) return supported === false ? 'Unsupported' : 'Unknown';
        return src.provider && row.preferences?.[key] === true ? 'Advertised' : 'Verify source';
      };
      return {src,stop,probe,mode};
    };
    function comparison(remote, key, enabled, manager) {
      const id = pairs.get(key);
      const protocol = {torrent:'torznab',usenet:'newznab'}[remote.protocol];
      const choices = state.rows.filter(r=>{
        const {src}=live(r);
        return protocol && r.protocol===protocol && !src.proxy && !src.mismatch;
      });
      const selected=choices.find(r=>r.id===id);
      const result = columns.map(([k,label])=>{
        const answer = remote[k] === null || remote[k] === undefined ? 'Unknown in '+named(manager)
          : !remote[k] ? 'Not advertised' : selected ? live(selected).mode(k) : 'Needs a source';
        return html`<span>${label} · ${answer}</span>`;
      });
      return html`<div class="ix-match">
        <div><strong>${title(remote,enabled)}</strong><small>${protocol?remote.protocol:'Unknown protocol'}${remote.unavailableUntil?' · Paused':''}${remote.automatic?' · Automatic':''}</small></div>
        <select class="mq-input" aria-label="Compare ${title(remote,enabled)} with" data-pair="${key}">
          <option value="">${choices.length?'Choose replacement':'No matching protocol'}</option>
          ${choices.map(r=>html`<option value="${r.id}"${raw(id===r.id?' selected':'')}>${title(r,state.rows)}</option>`)}
        </select><div>${result}</div></div>`;
    }
    function render() {
      if (!state.rows) {
        report.textContent = 'Could not load saved indexers. Refresh settings to try again.';
        return;
      }
      const rows = state.rows.map(r=>({r,...live(r)}));
      const direct = rows.filter(x=>x.src.provider);
      report.innerHTML = String(html`<div class="ix-overview">
          <strong>Direct adapters · ${direct.length} of ${rows.length}</strong>
          ${columns.map(([k,label])=>html`<span>${label} · ${direct.filter(x=>x.mode(k)==='Advertised').length} advertised</span>`)}
        </div>
        <p>Check movies and individual episodes. Each check uses provider allowance. Direct adapters provide search results only. Keep a working download source until you verify a grab.</p>
        ${!state.accounts || !state.managers ? html`<p>Connection details unavailable. Refresh settings before comparing providers.</p>` : ''}
        ${rows.length ? html`<table><thead><tr><th>Source</th><th>Movies</th><th>Episodes</th><th>Live search</th></tr></thead><tbody>
          ${rows.map(({r,src,stop,mode,probe})=>html`<tr><th scope="row">${title(r,state.rows)}<small>${src.label}</small></th>
            ${columns.map(([k])=>html`<td data-support="${mode(k)}">${mode(k)}</td>`)}
            <td>${stop || html`<button class="mq-btn mq-btn--sm" type="button" data-check="${r.id}" aria-label="Check ${title(r,state.rows)}">${probe?'Check again':'Check'}</button>`}
            ${probe?html`<small>${probe.time}</small>`:''}</td></tr>`)}
        </tbody></table>` : html`<p>Use Add indexer to connect your first provider.</p>`}
        <p>Verify custom endpoints bypass Prowlarr and Jackett. Advertised modes alone cannot confirm a login or download.</p>
        ${(state.managers || []).filter(m=>m.configured).map(m=>{
          const inv = inventories.get(m.id);
          const enabled = inv?.filter(r=>r.enabled);
          return html`<section><div class="mq-row"><h3>${title(m,state.managers)}</h3><button type="button" class="mq-btn mq-btn--sm" data-compare="${m.id}">Compare ${named(m)}</button></div>
            ${inv===null?`Could not read ${named(m)}. Check the connection and retry.`:!inv?'Read enabled indexers to compare live search modes.':
              !enabled.length?'No enabled indexers.':html`<p>Compare each provider with a replacement. Check automatic searches and collection separately.</p>
                ${enabled.map(r=>comparison(r,JSON.stringify([m.id,r.id]),enabled,m))}`}</section>`;
        })}
      `);
    }

    function focus(key,value) {
      Array.from(root.querySelectorAll('[data-'+key+']')).find(el=>el.dataset[key]===value)?.focus({preventScroll:true});
    }
    async function run(action, id, replacement) {
      if (busy) return;
      busy = true;
      status.textContent = action==='check' ? 'Checking search modes…' : action==='compare' ? 'Reading the indexer manager…' : 'Reading saved connections…';
      report.inert = true;
      $('[data-reload]',root).disabled = true;
      try {
        const latest = await settings();
        const stale = () => {
          state = null;
          report.replaceChildren();
          status.textContent = 'Settings changed or became unavailable. Refresh settings and check again.';
        };
        if (!root.isConnected) return;
        if (action === 'reload') {
          probes.clear(); inventories.clear(); pairs.clear();
          state = latest;
        } else {
          if (!state || state.fingerprint!==latest.fingerprint) return stale();
          state = latest;
          if (action==='pair') {
            pairs.set(id,replacement);
            status.textContent = '';
            render();
            return;
          }
          const row = state.rows.find(r=>r.id===id);
          if (action==='check' && (!row || live(row).stop)) {
            status.textContent = 'This provider is unavailable. Check its limits.';
            render();
            return;
          }
          if (action==='check') checked=true;
          const response = await get(action==='check' ? '/indexers/'+encodeURIComponent(id)+'/capabilities'
            : '/integrations/'+encodeURIComponent(id)+'/indexers');
          if (!root.isConnected) return;
          const current = await settings();
          if (state.fingerprint!==current.fingerprint) return stale();
          state = current;
          const result = response.ok && Array.isArray(response.data?.indexers) && response.data.connectorId === (action==='check'?'feed-'+id:id)
            ? response.data.indexers : null;
          if (action==='check') {
            probes.set(id,{caps:result?.length===1 ? result[0] : null,time:new Date().toLocaleTimeString()});
          } else {
            pairs.clear();
            inventories.set(id,result);
          }
        }
        status.textContent = action==='reload' ? '' : action==='check' ? (probes.get(id)?.caps ? 'Updated search modes.' : 'Check failed. Review the address and account.')
          : 'Updated comparison.';
        render();
      } finally {
        report.inert = false;
        $('[data-reload]',root).disabled = false;
        busy = false;
        if (root.isConnected && action!=='reload') focus(action,id);
        if (!root.isConnected && checked) refresh();
      }
    }
    $('[data-reload]',root).onclick = ()=>run('reload');
    report.onclick = event=>{
      const button = event.target.closest('button');
      if (button?.dataset.check) run('check',button.dataset.check);
      if (button?.dataset.compare) run('compare',button.dataset.compare);
    };
    report.onchange = event=>{
      const key = event.target.dataset.pair;
      if (key && !busy) {
        run('pair',key,event.target.value);
      }
    };
    await run('reload');
  }
  MQ.indexerCoverage = {review,label,title,host:row=>address(row.endpoint)?.host || 'Address unavailable'};
})();
