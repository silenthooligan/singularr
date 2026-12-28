(() => {
  'use strict';
  const { $, html, raw } = MQ;
  const disabled = flag => raw(flag?' disabled':'');
  const transfer = async (library, name) => {
    if (!MQ.pathImpact?.enabled() || !library?.ownerDefined || library.management!=='native') return;
    const type = library.kind==='show'?'Sonarr':'Radarr';
    const limit = library.kind==='show'?10:500;
    let selection, busy = false, manager = '', catalog = [], receipts = [], managers = [];
    let saving = false;
    const dlg = MQ.dialog({wide:true,title:'Move monitoring · '+library.name,
      canClose:()=>!saving,
      body:html`<div class="mt-review"><div data-step></div><p role="status" aria-live="polite"></p></div>`,
      foot:html`<button type="button" class="mq-btn" data-close>Close</button>`});
    const status = $('[role=status]',dlg.el), step = $('[data-step]',dlg.el);
    const close = $('[data-close]',dlg.el);
    const send = async (body, text) => {
      if (busy) return null;
      saving = !!body.confirm;
      busy = true;
      step.inert = true;
      close.disabled = saving;
      status.textContent = text;
      try {
        const result = await MQ.send('POST','/setup/monitoring-transfer',{target:library.id,...body},undefined,{cache:'no-store'});
        if (!step.isConnected) return null;
        if (!result.ok || !result.data) {
          status.textContent = result.data?.detail || (saving ? 'Check Recovery before trying again. The response was lost.' : 'Could not read monitoring. Try again.');
          return null;
        }
        status.textContent = '';
        return result.data;
      } finally {
        step.inert = false;
        busy = saving = close.disabled = false;
      }
    };
    function heading(label) {
      return html`<h3 tabindex="-1">${label}</h3>`;
    }
    function start() { $('h3',step)?.focus(); }
    const text = (v, empty) => v===true?'On':v===false?'Off':empty;
    const key = row => [row.tmdb,row.season,row.episode].join('/');
    async function review(action) {
      const restore = !!action.restore, finalize=!!action.finalize;
      const plan = await send(action, restore?'Checking the saved recovery record…':'Checking current choices in '+type+'…');
      if (!plan) return;
      if (!plan.revision || !Array.isArray(plan.before) || !Array.isArray(plan.after) || !plan.titles?.length) {
        status.textContent = 'Incomplete preview. Refresh the library before continuing.';
        return;
      }
      const expected=action.titles?.map(id=>catalog.find(t=>t.source===id && t.uniqueMatch)?.tmdb);
      const source=managers.find(m=>m.id===manager);
      if (plan.target!==library.id || (!restore && (plan.source!==manager || plan.library!==source?.library ||
          expected.length!==plan.titles.length || expected.some((id,i)=>!id || id!==plan.titles[i])))) {
        status.textContent='The selected library or titles changed. Reopen Move monitoring and check the current catalog.';
        return;
      }
      const old = new Map(plan.before.map(x=>[key(x),x])), next = new Map(plan.after.map(x=>[key(x),x]));
      const names = new Map(catalog.filter(x=>x.uniqueMatch).map(x=>[x.tmdb,x.title]));
      const changes = [...new Map([...next,...old]).values()].sort((a,b)=>a.tmdb-b.tmdb ||
        (a.season??-1)-(b.season??-1) || (a.episode??-1)-(b.episode??-1));
      const label = finalize?'Keep current choices':restore?'Restore previous choices':'Apply monitoring';
      step.innerHTML = String(html`${heading(finalize?'End recovery for this batch':restore?'Review recovery':'Review before moving')}
        <div class="mt-destination"><span>${restore?'Saved choices · '+plan.source+' · #'+action.restore:name(manager)+' · '+manager+' / '+plan.library}</span><span>→</span>
        <strong>Singularr · ${plan.destination} (${plan.target}) · ${plan.profile || 'No quality profile'}</strong></div>
        ${finalize?html`<p>Keep all current choices. This permanently ends recovery for these ${plan.titles.length} titles. You can transfer them again later.</p>
          <p>TMDB IDs · ${plan.titles.join(', ')}</p>`:html`<p>${plan.titles.length} titles · ${changes.length} choices. This replaces monitoring for the selected titles, including overrides.
          ${library.kind==='show'?'Future regular seasons follow the show setting. Specials are separate. An episode without a choice follows its season.':''}</p>`}
        <div class="mt-scroll" tabindex="0"><table><thead><tr><th>Title</th><th>Scope</th><th>Now</th><th>After</th></tr></thead><tbody>
        ${changes.map(row=>{
          const before=old.get(key(row)), after=next.get(key(row));
          const scope=row.season==null?(library.kind==='show'?'Future seasons':'Whole title'):row.episode==null?'Season '+row.season:'S'+row.season+' E'+row.episode;
          return html`<tr><th scope="row">${names.get(row.tmdb) || ''} <small>TMDB ${row.tmdb}</small></th><td>${scope}</td>
            <td>${text(before?.monitored,'No choice')}</td><td data-different="${before?.monitored!==after?.monitored}">${text(after?.monitored,'Remove')}</td></tr>`;
        })}
        </tbody></table></div>
        <p>Files, manager settings, lists, exclusions, profiles, naming and history stay in place. No search or download starts here.</p>
        <label class="mt-ack"><input type="checkbox" data-paused> ${finalize?'I understand that this recovery option will be removed.':'I checked both queues and paused competing automation and imports.'}</label>
        <div class="mq-row"><button type="button" class="mq-btn" data-back>Back</button>
        <button type="button" class="mq-btn mq-btn--primary" data-confirm disabled>${label}</button></div>`);
      start();
      const ack=$('[data-paused]',step), apply=$('[data-confirm]',step);
      $('[data-back]',step).onclick=()=>load(manager);
      ack.onchange=()=>{apply.disabled=!ack.checked;};
      apply.onclick=async()=>{
        if (busy || !ack.checked) return;
        apply.disabled = true;
        const result=await send({...action,confirm:plan.revision,importerPaused:true},'Rechecking the preview and saving…');
        if (!result?.receipt) {
          ack.checked=false;
          ack.disabled=true;
          if (!status.textContent) status.textContent='Check Recovery before trying again.';
          return;
        }
        step.innerHTML=String(html`${heading(result.finalized?'Current monitoring kept':result.restored?'Previous monitoring restored':'Monitoring saved')}
          <p>${result.titles} titles · ${result.choices} choices in ${plan.destination}. ${result.restored || result.finalized?'':'Use Recovery to undo this batch before editing these choices.'}</p>
          <button type="button" class="mq-btn mq-btn--primary" data-more>Return to monitoring</button>`);
        start();
        $('[data-more]',step).onclick=()=>load(manager);
      };
    }

    function choose() {
      selection = new Set();
      step.innerHTML=String(html`${heading('Move monitoring from '+type)}
        <p>Choose a source and review the changes. Keep ${type} connected for verification. Only Singularr’s monitoring choices will change.</p>
        ${managers.length ? html`<label class="mq-field"><span>Source library</span><select class="mq-input" data-manager>
          <option value="">Choose a library</option>
          ${managers.map(m=>html`<option value="${m.id}"${raw(manager===m.id?' selected':'')}>${name(m.id)} · ${m.id} / ${m.library}</option>`)}
        </select></label>` : html`<p>Connect ${type} and sync its catalog to move monitoring.</p>`}
        ${manager && catalog.length ? html`<div class="mq-row"><input class="mq-input" type="search" aria-label="Find titles" placeholder="Find titles or TMDB ID">
          <button type="button" class="mq-btn mq-btn--sm" data-batch>Select next ${limit}</button>
          <button type="button" class="mq-btn mq-btn--sm" data-clear>Clear</button></div>
          <div data-list class="mt-scroll" tabindex="0"></div>
          <div class="mq-row"><button type="button" class="mq-btn mq-btn--primary" data-review disabled>Review choices</button>
            <span data-count aria-live="polite"></span></div>
          <small>${type==='Sonarr'?'Each show checks the season and episode list. Episode exceptions need matching TVDB and TMDB identities.':'Each batch checks current Radarr monitoring.'} Review up to ${limit} titles per batch. Ambiguous titles need a catalog correction.</small>` :
          manager?'No titles found. Sync this manager first.':''}
        ${receipts.length ? html`<section><h4>Recovery</h4><p>Restore a whole batch while its saved choices are unchanged.</p>
          ${receipts.map(r=>html`<div class="mt-receipt"><span>${r.manager} · ${r.count} titles · ${new Date(r.createdAt).toLocaleString()}</span>
          <div class="mq-row"><button type="button" class="mq-btn mq-btn--sm" data-restore="${r.id}">Review recovery</button>
          <button type="button" class="mq-btn mq-btn--sm" data-finalize="${r.id}">End recovery</button></div></div>`)}</section>` : ''}
      `);
      start();
      const picker=$('[data-manager]',step);
      if (picker) picker.onchange=async()=>{const id=picker.value;picker.value=manager;await load(id);};
      for (const button of step.querySelectorAll('[data-restore]')) button.onclick=()=>review({restore:Number(button.dataset.restore)});
      for (const b of step.querySelectorAll('[data-finalize]')) b.onclick=()=>review({restore:Number(b.dataset.finalize),finalize:true});
      const list=$('[data-list]',step);
      if (!list) return;
      const filter=$('input[type=search]',step), next=$('[data-batch]',step), preview=$('[data-review]',step);
      const ready=r=>r.uniqueMatch && !r.transferred;
      const matches=()=>catalog.filter(r=>(r.title+' '+r.tmdb).toLowerCase().includes(filter.value.trim().toLowerCase()));
      function update() {
        preview.disabled=!selection.size;
        $('[data-count]',step).textContent=selection.size+' selected · '+catalog.filter(ready).length+' available · '+catalog.filter(x=>x.transferred).length+' moved';
        next.disabled=selection.size>=limit || !matches().some(r=>ready(r) && !selection.has(r.source));
      }
      function draw() {
        const rows=matches();
        list.innerHTML=String(html`${rows.length?rows.map(r=>html`<label>
          <input type="checkbox" value="${r.source}"${disabled(!ready(r))}${raw(selection.has(r.source)?' checked':'')}>
          <span>${r.title}</span><small>${!r.uniqueMatch?'Check identity':r.transferred?'Moved':'TMDB '+r.tmdb}</small></label>`):'No matches'}`);
        update();
      }
      next.onclick=()=>{for(const r of matches()){if(selection.size===limit) break;if(ready(r)) selection.add(r.source);} draw();};
      $('[data-clear]',step).onclick=()=>{selection.clear();draw();};
      list.onchange=event=>{
        const box=event.target,id=Number(box.value);
        if (!box.checked) selection.delete(id);
        else if(selection.size<limit) selection.add(id);
        else {box.checked=false;status.textContent='Review this batch before adding more.';}
        update();
      };
      filter.oninput=draw;
      preview.onclick=()=>review({manager,titles:[...selection].sort((a,b)=>a-b)});
      draw();
    }
    async function load(id) {
      const result=await send(id?{manager:id}:{},'Reading the saved catalog…');
      if (!result) return;
      if (result.kind!==library.kind || !Array.isArray(result.managers) || !Array.isArray(result.items) || !Array.isArray(result.receipts)) {
        status.textContent='Catalog unavailable. Reload Libraries.';
        return;
      }
      managers=result.managers;
      receipts=result.receipts;
      catalog=result.items;
      manager=id;
      choose();
    }
    await load('');
  };
  MQ.transferMonitoring=transfer;
})();
