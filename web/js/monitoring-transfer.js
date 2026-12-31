(() => {
  'use strict';
  const { $, html, raw } = MQ;
  const disabled = flag => raw(flag?' disabled':'');
  const transfer = async (library, name) => {
    if (!MQ.pathImpact?.enabled() || !library?.ownerDefined || library.management!=='native') return;
    const type = library.kind==='show'?'Sonarr':'Radarr';
    const limit = library.kind==='show'?10:500;
    let selection, busy = false, manager = '', catalog = [], receipts = [], managers = [];
    /* The manager's quality profiles with their counts, the ones a title here can have, the library's own, and
       what each of the manager's stands for: nothing where its titles follow the library. */
    let theirs = [], ours = [], standard = '', matched = {};
    let saving = false;
    const dlg = MQ.dialog({wide:true,title:'Move monitoring · '+library.name,
      canClose:()=>!saving,
      body:html`<div class="mt-review"><div data-step></div><p role="status" aria-live="polite"></p></div>`,
      foot:html`<button type="button" class="mq-btn" data-halt hidden>Stop after this batch</button>
        <button type="button" class="mq-btn" data-close>Close</button>`});
    const status = $('[role=status]',dlg.el), step = $('[data-step]',dlg.el);
    const close = $('[data-close]',dlg.el), halt = $('[data-halt]',dlg.el);
    const ask = body => MQ.send('POST','/setup/monitoring-transfer',{target:library.id,...body},undefined,{cache:'no-store'});
    const send = async (body, text) => {
      if (busy) return null;
      saving = !!body.confirm;
      busy = true;
      step.inert = true;
      close.disabled = saving;
      status.textContent = text;
      try {
        const result = await ask(body);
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
    const label = id => ours.find(p=>p.id===id)?.label || id || 'No quality profile';
    const profiles = () => Object.fromEntries(Object.entries(matched).filter(([,id])=>id));
    /* What titles keep of their own, in one line for each profile and folder. */
    const keeps = rows => {
      const groups = new Map();
      for (const r of rows) {
        const what = [r.profile?label(r.profile):'',r.folder||''].filter(Boolean).join(' · ');
        groups.set(what,(groups.get(what)||0)+1);
      }
      return groups.size?html`<section data-own><h4>Profiles and folders of their own</h4><ul>${[...groups].sort((a,b)=>b[1]-a[1])
        .map(([what,n])=>html`<li><strong>${many(n,'title')}</strong> · ${what}</li>`)}</ul></section>`:'';
    };
    const text = (v, empty) => v===true?'On':v===false?'Off':empty;
    // The manager whose naming Singularr saves as its own with the first confirmed move.
    const named = manager => html`<p data-naming>New files are named as ${manager} names them. Change it in Rules, Naming.</p>`;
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
      const verb = finalize?'Keep current choices':restore?'Restore previous choices':'Apply monitoring';
      step.innerHTML = String(html`${heading(finalize?'End recovery for this batch':restore?'Review recovery':'Review before moving')}
        <div class="mt-destination"><span>${restore?'Saved choices · '+plan.source+' · #'+action.restore:name(manager)+' · '+manager+' / '+plan.library}</span><span>→</span>
        <strong>Singularr · ${plan.destination} (${plan.target}) · ${label(plan.profile)}</strong></div>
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
        ${finalize?'':keeps(plan.own||[])}
        ${!restore&&plan.naming?named(plan.naming):''}
        <p>Files, manager settings, lists, exclusions, naming and history stay in place. No search or download starts here.</p>
        <label class="mt-ack"><input type="checkbox" data-paused> ${finalize?'I understand that this recovery option will be removed.':'I checked both queues and paused competing automation and imports.'}</label>
        <div class="mq-row"><button type="button" class="mq-btn" data-back>Back</button>
        <button type="button" class="mq-btn mq-btn--primary" data-confirm disabled>${verb}</button></div>`);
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

    /* A whole library goes batch by batch, each one a saved batch of its own: a stop, a lost connection or
       a closed page leaves every finished batch in place, and the next run takes the rest. */
    async function each(title, unit, batches, work, writes) {
      if (busy) return null;
      busy = true;
      saving = close.disabled = !!writes;
      status.textContent = '';
      let halted = false, done = 0;
      const total = batches.reduce((n,b)=>n+b.size,0);
      const show = () => { const bar=$('[data-bar]',step); if (bar) bar.innerHTML=String(MQ.progress(total?100*done/total:100,'info',num(done)+' of '+num(total)+' '+unit)); };
      step.innerHTML = String(html`${heading(title)}<div data-bar></div>`);
      start();
      show();
      halt.hidden = false;
      halt.disabled = false;
      halt.onclick = () => { halted = halt.disabled = true; };
      let failure = '';
      try {
        for (const batch of batches) {
          if (halted) break;
          failure = await work(batch) || '';
          if (!step.isConnected) return null;
          if (failure) break;
          done += batch.size;
          show();
        }
      } finally {
        halt.hidden = true;
        busy = saving = close.disabled = false;
      }
      return { halted: halted && done<total, failure };
    }
    const many = (n, one) => MQ.plural(n, one), num = n => Number(n).toLocaleString('en-US');
    const plainList = (rows, head) => html`<div class="mt-scroll" tabindex="0"><table><thead><tr><th>Title</th><th>${head}</th></tr></thead><tbody>
      ${rows.map(r=>html`<tr><th scope="row">${r.title}</th><td>${r.reason}</td></tr>`)}</tbody></table></div>`;
    const lost = result => result.data?.detail || 'The response was lost.';

    async function whole() {
      const waiting = catalog.filter(r=>!r.transferred), names = new Map(waiting.map(r=>[r.source,r]));
      const source = managers.find(m=>m.id===manager), batches = [];
      for (let i=0;i<waiting.length;i+=limit) {
        const titles = waiting.slice(i,i+limit).map(r=>r.source);
        batches.push({titles,size:titles.length});
      }
      const plans = [], left = [], notes = [], bare = [], own = [], chosen = profiles();
      let on = 0, off = 0, destination = library.name, profile = '', naming = '';
      const read = await each('Reading '+type,'titles',batches,async batch=>{
        const {ok,data} = await ask({manager,titles:batch.titles,partial:true,profiles:chosen}).then(r=>({...r,data:r.data||{}}));
        if (!ok) return data.detail || 'Could not read monitoring. Try again.';
        const {sources,titles,after} = data;
        if (data.target!==library.id || data.source!==manager || data.library!==source?.library || !Array.isArray(sources) ||
            !Array.isArray(titles) || !Array.isArray(data.left) || sources.length!==titles.length ||
            sources.some((id,i)=>!batch.titles.includes(id) || names.get(id).tmdb!==titles[i]) ||
            sources.length+data.left.length!==batch.size || (sources.length && (!data.revision || !Array.isArray(after))))
          return 'The catalog changed. Reopen Move monitoring.';
        left.push(...data.left);
        notes.push(...data.notes||[]);
        own.push(...data.own||[]);
        if (!sources.length) return '';
        const watched = new Set(after.filter(x=>x.monitored).map(x=>x.tmdb)), absent = new Set(data.absent||[]);
        titles.forEach((id,i)=>{
          if (!watched.has(id)) { off++; return; }
          on++;
          if (absent.has(id)) bare.push({title:names.get(sources[i]).title,reason:'TMDB '+id});
        });
        destination = data.destination;
        profile = data.profile;
        naming = data.naming || naming;
        plans.push({sources,revision:data.revision,size:sources.length});
        return '';
      });
      if (!read) return;
      if (read.failure || read.halted) {
        await load(manager);
        status.textContent = read.failure || 'Stopped. No changes were made.';
        return;
      }
      const count = on+off;
      step.innerHTML = String(html`${heading('Review the whole library')}
        <div class="mt-destination"><span>${name(manager)} · ${manager} / ${source.library}</span><span>→</span>
          <strong>Singularr · ${destination} (${library.id}) · ${label(profile)}</strong></div>
        <p data-sum>${count ? html`<strong>${many(count,'title')}</strong> can move: ${num(on)} monitored, ${num(off)} not monitored.` : 'No title can move now.'}</p>
        ${count?html`<section data-bare><h4>${bare.length?many(bare.length,'monitored title')+' without a file in '+destination:'Every monitored title has a file in '+destination}</h4>
          ${bare.length?html`<p>${bare.length*2>on?'Most titles have no file here. Check the folder and the media server library before moving.':'These count as missing once automatic searches are on.'}</p>${plainList(bare,'ID')}`:''}</section>`:''}
        ${count?keeps(own):''}
        ${left.length?html`<section data-left><h4>${many(left.length,'title')} staying with ${type}</h4>${plainList(left,'Reason')}</section>`:''}
        ${notes.length?html`<section data-notes><h4>Changes to know about</h4>${plainList(notes,'Change')}</section>`:''}
        ${count&&naming?named(naming):''}
        <p>Files, manager settings, lists, exclusions, naming and history stay in place. No search or download starts here.</p>
        ${count?html`<label class="mt-ack"><input type="checkbox" data-paused> I checked both queues and paused competing automation and imports.</label>`:''}
        <div class="mq-row"><button type="button" class="mq-btn" data-back>Back</button>
        ${count?html`<button type="button" class="mq-btn mq-btn--primary" data-confirm disabled>Move ${many(count,'title')}</button>`:''}</div>`);
      start();
      $('[data-back]',step).onclick=()=>load(manager);
      const ack=$('[data-paused]',step), apply=$('[data-confirm]',step);
      if (!apply) return;
      ack.onchange=()=>{apply.disabled=!ack.checked;};
      apply.onclick=async()=>{
        if (busy || !ack.checked) return;
        let moved = 0, kept = 0;
        const saved = await each('Moving monitoring','titles',plans,async plan=>{
          const result = await ask({manager,titles:plan.sources,confirm:plan.revision,importerPaused:true,profiles:chosen});
          if (result.ok && result.data?.receipt) { moved+=result.data.titles; return ''; }
          // A batch whose choices or downloads changed since the review stays; the others go on.
          if (result.status===409 || result.status===400) { kept+=plan.size; return ''; }
          return lost(result);
        },true);
        if (!saved) return;
        const open = count-moved-kept;
        finish(saved.failure||saved.halted?'Move stopped':'Monitoring moved',html`<p><strong>${many(moved,'title')}</strong> moved to ${destination}.${left.length?' '+many(left.length,'title')+' stayed with '+type+'.':''}</p>
          ${kept?html`<p>${many(kept,'title')} changed since the review and stayed. Review the whole library again to move them.</p>`:''}
          ${open?html`<p>${many(open,'title')} not reached${saved.failure?': '+saved.failure:'.'} Review the whole library again to continue.</p>`:''}
          <p>Recovery brings the previous choices back while they are unchanged.</p>`);
      };
    }

    function finish(title, body) {
      step.innerHTML=String(html`${heading(title)}${body}
        <button type="button" class="mq-btn mq-btn--primary" data-more>Return to monitoring</button>`);
      start();
      $('[data-more]',step).onclick=()=>load(manager);
    }

    /* The newest batch first, so a title moved twice goes back the way it came. */
    function undoAll() {
      const mine = receipts.filter(r=>r.manager===manager).sort((a,b)=>b.id-a.id), titles = mine.reduce((n,r)=>n+r.count,0);
      step.innerHTML=String(html`${heading('Restore every batch')}
        <p><strong>${many(titles,'title')}</strong> in ${MQ.plural(mine.length,'batch','batches')} from ${name(manager)} go back to the choices before the move. A batch edited since then stays as is.</p>
        <p>Files, downloads and ${type} are not touched.</p>
        <label class="mt-ack"><input type="checkbox" data-paused> I checked both queues and paused competing automation and imports.</label>
        <div class="mq-row"><button type="button" class="mq-btn" data-back>Back</button>
        <button type="button" class="mq-btn mq-btn--primary" data-confirm disabled>Restore ${many(titles,'title')}</button></div>`);
      start();
      const ack=$('[data-paused]',step), apply=$('[data-confirm]',step);
      $('[data-back]',step).onclick=()=>load(manager);
      ack.onchange=()=>{apply.disabled=!ack.checked;};
      apply.onclick=async()=>{
        if (busy || !ack.checked) return;
        let back = 0, kept = 0;
        const saved = await each('Restoring previous choices','titles',mine.map(r=>({id:r.id,size:r.count})),async batch=>{
          const plan = await ask({restore:batch.id});
          const result = plan.ok && plan.data?.revision ? await ask({restore:batch.id,confirm:plan.data.revision,importerPaused:true}) : plan;
          if (result.ok && result.data?.restored) { back+=result.data.titles; return ''; }
          if (result.status===409 || result.status===400) { kept+=batch.size; return ''; }
          return lost(result);
        },true);
        if (!saved) return;
        const open = titles-back-kept;
        finish(saved.failure||saved.halted?'Restore stopped':'Previous monitoring restored',html`<p><strong>${many(back,'title')}</strong> restored.</p>
          ${kept?html`<p>${many(kept,'title')} changed since the move or still download, and stayed. Recovery lists their batches.</p>`:''}
          ${open?html`<p>${many(open,'title')} not reached${saved.failure?': '+saved.failure:'.'}</p>`:''}`);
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
        ${manager && theirs.length && ours.length>1 ? html`<section data-profiles><h4>Quality profiles</h4>
          ${theirs.map(p=>html`<label class="mq-field"><span>${p.name} · ${many(p.count,'title')}</span><select class="mq-input" data-profile="${p.name}">
            <option value="">Library profile · ${label(standard)}</option>
            ${ours.filter(o=>o.id!==standard).map(o=>html`<option value="${o.id}"${raw(matched[p.name]===o.id?' selected':'')}>${o.label}</option>`)}</select></label>`)}</section>` : ''}
        ${manager && catalog.some(r=>!r.transferred) ? html`<div class="mq-row"><button type="button" class="mq-btn mq-btn--primary" data-whole>Review the whole library</button>
          <span>${many(catalog.filter(r=>!r.transferred).length,'title')} left in ${type}</span></div>` : ''}
        ${manager && catalog.length ? html`<h4>Or choose titles</h4><div class="mq-row"><input class="mq-input" type="search" aria-label="Find titles" placeholder="Find titles or TMDB ID">
          <button type="button" class="mq-btn mq-btn--sm" data-batch>Select next ${limit}</button>
          <button type="button" class="mq-btn mq-btn--sm" data-clear>Clear</button></div>
          <div data-list class="mt-scroll" tabindex="0"></div>
          <div class="mq-row"><button type="button" class="mq-btn" data-review disabled>Review choices</button>
            <span data-count aria-live="polite"></span></div>
          <small>${type==='Sonarr'?'Each show checks the season and episode list. Episode exceptions need matching TVDB and TMDB identities.':'Each batch checks current Radarr monitoring.'} Review up to ${limit} titles per batch. Ambiguous titles need a catalog correction.</small>` :
          manager?'No titles found. Sync this manager first.':''}
        ${receipts.length ? html`<section><h4>Recovery</h4><p>Restore a whole batch while its saved choices are unchanged.</p>
          ${receipts.filter(r=>r.manager===manager).length>1?html`<div class="mq-row"><button type="button" class="mq-btn" data-undo-all>Restore every batch</button></div>`:''}
          ${receipts.map(r=>html`<div class="mt-receipt"><span>${r.manager} · ${r.count} titles · ${new Date(r.createdAt).toLocaleString()}</span>
          <div class="mq-row"><button type="button" class="mq-btn mq-btn--sm" data-restore="${r.id}">Review recovery</button>
          <button type="button" class="mq-btn mq-btn--sm" data-finalize="${r.id}">End recovery</button></div></div>`)}</section>` : ''}
      `);
      start();
      const picker=$('[data-manager]',step);
      if (picker) picker.onchange=async()=>{const id=picker.value;picker.value=manager;await load(id);};
      for (const button of step.querySelectorAll('[data-restore]')) button.onclick=()=>review({restore:Number(button.dataset.restore)});
      for (const b of step.querySelectorAll('[data-finalize]')) b.onclick=()=>review({restore:Number(b.dataset.finalize),finalize:true});
      for (const pick of step.querySelectorAll('[data-profile]')) pick.onchange=()=>{matched[pick.dataset.profile]=pick.value;};
      const all=$('[data-whole]',step), undo=$('[data-undo-all]',step);
      if (all) all.onclick=whole;
      if (undo) undo.onclick=undoAll;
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
      preview.onclick=()=>review({manager,titles:[...selection].sort((a,b)=>a-b),profiles:profiles()});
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
      theirs=result.profiles||[];
      ours=result.choices||[];
      standard=result.profile||'';
      /* A choice made here stays while the same library is read again. */
      if (id!==manager) matched={};
      for (const p of theirs) if (!(p.name in matched))
        matched[p.name]=p.suggested!==standard && ours.some(o=>o.id===p.suggested)?p.suggested:'';
      manager=id;
      choose();
    }
    await load('');
  };
  MQ.transferMonitoring=transfer;
})();
