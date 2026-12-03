(() => {
  'use strict';
  const { $, html, raw } = MQ;
  const route = row => '/indexers/' + encodeURIComponent(row.id);
  const reason = result => result.data?.detail || result.data?.title || 'The request could not be completed.';

  function edit(row, refresh) {
    const dlg = MQ.dialog({
      title: row ? 'Edit direct indexer' : 'Add direct indexer',
      body: html`<form class="mq-stack" id="direct-indexer-form">
        <label class="mq-field"><span>Name</span><input class="mq-input" name="name" required maxlength="120" value="${row?.name || ''}"></label>
        <label class="mq-field"><span>Protocol</span><select class="mq-select" name="protocol"><option value="newznab">Newznab · Usenet</option><option value="torznab">Torznab · Torrents</option></select></label>
        <label class="mq-field"><span>API endpoint</span><input class="mq-input" name="endpoint" type="url" required placeholder="https://indexer.example/api" value="${row?.endpoint || ''}"></label>
        <label class="mq-field"><span>API key</span><input name="apiKey" class="mq-input" type="password" autocomplete="new-password" placeholder="${row?.keySet ? 'Leave blank to keep the saved key' : 'Optional for public feeds'}"></label>
        ${row?.keySet ? html`<label><input type="checkbox" name="clearKey"> Remove saved API key</label>` : ''}
        <label><input type="checkbox" name="enabled"${raw(row?.enabled === false ? '' : ' checked')}> Include in Native searches</label>
        <p data-message role="status"></p></form>`,
      foot: html`<button type="button" data-close class="mq-btn">Cancel</button><button class="mq-btn mq-btn--primary" form="direct-indexer-form" type="submit">Save indexer</button>`,
    });
    const form = $('form',dlg.el);
    form.elements.protocol.value = row?.protocol || 'newznab';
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
        dlg.close(); MQ.toast('Indexer saved', 'ok'); await refresh();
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

  async function mount(host, onRows) {
    host.innerHTML = String(html`<div class="mq-section-head"><h3>Direct indexers</h3><button type="button" class="mq-btn mq-btn--sm" data-add>Add indexer</button></div>
      <p class="mq-section-note">Native search queries these providers directly for movies and individual episodes.</p>
      <div data-table></div><p role="status" aria-live="polite"></p>`);
    const message = $('[role=status]',host);
    const refresh = () => mount(host, onRows);
    $('[data-add]',host).onclick = () => edit(null, refresh);
    const result = await MQ.send('GET','/indexers',undefined,undefined,{cache:'no-store'});
    if (!host.isConnected || !message.isConnected) return;
    if (!result.ok) { message.textContent = reason(result); return; }
    const rows = result.data;
    if (!Array.isArray(rows)) { message.textContent='Could not read the direct indexer list.'; return; }
    onRows?.(rows);
    const table = $('[data-table]',host);
    MQ.table(table,{id:'direct-indexers',rows,pageSize:10,search:r=>[r.name,r.protocol,r.endpoint].join(' '),searchPlaceholder:'Filter direct indexers',
      columns:[
        {key:'name',label:'Indexer',always:true,render:r=>html`<div class="mq-cell-two"><b>${r.name}</b><small>${r.endpoint}</small></div>`},
        {key:'protocol',label:'Protocol',m:'sub',render:r=>r.protocol === 'torznab' ? 'Torznab · Torrents' : 'Newznab · Usenet'},
        {key:'enabled',label:'Search',m:'side',render:r=>r.enabled ? 'Enabled' : 'Paused'},
        {key:'actions',label:'Actions',m:'sub',sort:false,render:r=>html`<div class="mq-row">${['Test','Edit','Remove'].map(a=>html`<button type="button" class="mq-btn mq-btn--sm" data-feed="${r.id}" data-action="${a}" aria-label="${a} ${r.name}">${a}</button>`)}</div>`},
      ],empty:{title:'No direct indexers',sub:'Add a Newznab or Torznab API endpoint to search from Singularr.'}});
    table.onclick = async ev => {
      const btn = ev.target.closest('[data-feed]'); if (!btn) return;
      const row = rows.find(r=>r.id===btn.dataset.feed); if (!row) return;
      if (btn.dataset.action==='Edit') {edit(row,refresh);return;}
      if (btn.dataset.action==='Remove') {remove(row,refresh);return;}
      btn.disabled=true; message.textContent='Checking '+row.name+'…';
      try {
        const response=await MQ.send('GET',route(row)+'/capabilities',undefined,undefined,{cache:'no-store'});
        const caps=response.data?.indexers?.[0];
        const supported=[caps?.movies && 'movies',caps?.episodes && 'individual episodes'].filter(Boolean);
        message.textContent=response.ok ? row.name+' connected. '+(supported.length ? 'Supports '+supported.join(' and ')+'.' : 'No compatible search modes advertised.') : reason(response);
      } finally { btn.disabled=false; }
    };
  }
  MQ.nativeIndexers = {mount,edit};
})();
