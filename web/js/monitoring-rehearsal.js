/* Desktop only. The owner report is read separately from the fictional transfer.
   No editor, persistence, connector or work queue is available in this module. */
(() => {
  'use strict';
  const { html } = MQ;
  const positive = n => Number.isSafeInteger(n) && n > 0;
  const id = s => typeof s === 'string' && /^[a-z0-9_-]+$/.test(s);
  const stop = reason => ({ blocked: reason });
  const equal = (a,b) => JSON.stringify(a) === JSON.stringify(b);
  const snapshot = value => JSON.parse(JSON.stringify(value));
  const sourceKey = (m,r) => [m.manager,m.source,m.kind,r.managerId].join('/');
  const targetKey = (m,n) => [m.library,m.kind,n].join('/');
  function exclusive(r, owner) {
    // The fixtures supply canonical folder and client identities. A live
    // installation needs mount resolution before it can make this claim.
    if (!Array.isArray(r.claims) || !r.claims.every(c=>id(c.client) && id(c.category) && id(c.owner) &&
        typeof c.folder==='string' && /^\/[a-z0-9_-]+(\/[a-z0-9_-]+)*$/.test(c.folder))) return false;
    if (!id(r.client) || !id(r.category) || !/^\/[a-z0-9_-]+(\/[a-z0-9_-]+)*$/.test(r.folder)) return false;
    const overlaps = p => p===r.folder || p.startsWith(r.folder+'/') || r.folder.startsWith(p+'/');
    const claims = r.claims.filter(c=>overlaps(c.folder) || c.client===r.client && c.category===r.category);
    return claims.length===1 && claims[0].owner===owner && claims[0].folder===r.folder &&
      claims[0].client===r.client && claims[0].category===r.category;
  }

  // The only callers supply complete, synthetic exports. In particular,
  // an unreported episode choice must never turn into a false override.
  function forward(m) {
    if (m.complete!==true || m.manager==='native' || !['movie','show'].includes(m.kind) || ![m.library,m.manager,m.source].every(id) ||
        !Array.isArray(m.history) || !Array.isArray(m.list) || !Array.isArray(m.excluded) ||
        !m.titles?.length || m.paused!==true || m.pending!==0 || !exclusive(m,m.manager))
      return stop('Check the snapshot, pause both importers and clear competing claims.');
    const bindings={}, choices={}, versions={}, episodes={}, retained=[], lost=[];
    const excluded=new Set(m.excluded);
    if (![...m.list,...excluded].every(positive)) return stop('Resolve list and exclusion identities.');
    const files=new Set();
    for (const t of m.titles) {
      const key=targetKey(m,t.tmdb), from=sourceKey(m,t);
      if (typeof t.keep!=='boolean' || !positive(t.tmdb) || !positive(t.managerId) || key in choices || from in bindings ||
          typeof t.monitored!=='boolean' || !Array.isArray(t.cuts) || !Array.isArray(t.overrides))
        return stop('Resolve duplicate or incomplete title identities.');
      if (m.kind==='show' && t.cuts.length || m.kind==='movie' && t.overrides.length)
        return stop('Check the media type for every scope.');
      bindings[from]=key;
      choices[key]=t.monitored;
      (t.keep ? retained : lost).push(key);
      for (const cut of t.cuts) {
        const file=from+'/file/'+cut.file;
        const version=key+'/cut/'+cut.edition;
        if (files.has(cut.file) || !positive(cut.file) || !id(cut.edition) || file in versions || Object.values(versions).includes(version))
          return stop('Review duplicate or ambiguous cuts separately.');
        files.add(cut.file);
        versions[file]=version;
      }
      for (const c of t.overrides) {
        const season=key+'/season/'+c.season;
        const scope=c.episode==null ? season : season+'/episode/'+c.episode;
        if (!Number.isSafeInteger(c.season) || c.season<0 || scope in choices || typeof c.monitored!=='boolean')
          return stop('Check season choices.');
        if(c.episode!=null) {
          if (!positive(c.episode) || !positive(c.providerId) || Object.values(episodes).includes(c.providerId))
            return stop('Check episode numbers and provider identities.');
          episodes[scope]=c.providerId;
        }
        choices[scope]=c.monitored;
      }
    }
    if (m.history.some(e=>!bindings[[m.manager,m.source,m.kind,e.managerId].join('/')]))
      return stop('Resolve history entries without a title.');
    // An existing narrower scope can override the transferred season or title
    // even when the explicit keys themselves do not collide.
    const moved=Object.values(bindings);
    if (!m.native || Object.keys(m.native).some(k=>moved.some(t=>k===t||k.startsWith(t+'/')) &&
        (!Object.hasOwn(choices,k) || m.native[k]!==choices[k])))
      return stop('Compare the existing Singularr overrides first.');
    const watch=[...new Set(m.list)].filter(n=>!excluded.has(n)).map(n=>targetKey(m,n));
    const original=snapshot(m);
    const after=snapshot(m);
    after.claims.find(c=>c.folder===m.folder).owner='native';
    after.native={...m.native,...choices};
    after.history=after.history.filter(e=>retained.includes(bindings[[m.manager,m.source,m.kind,e.managerId].join('/')]));
    return {original,after,bindings,versions,episodes,choices,watch,lost,retained};
  }

  // A rollback restores both sets of choices only if neither has diverged.
  // Keep later receipts for review. Never infer how to apply them to a manager.
  function reverse(plan,now) {
    if (!plan?.original || now?.paused!==true || now.pending!==0 || !exclusive(now,'native'))
      return stop('Pause and drain both sides. Check ownership before returning.');
    const baseline=forward(plan.original).after;
    if(!baseline) return stop('The original snapshot is incomplete.');
    const changes=[];
    for(const [field,label] of [['titles','Manager choices or version identities'],['native','Singularr monitoring'],
      ['list','Watch list'],['excluded','Exclusions'],['history','History'],['claims','Importer assignments']])
      if(!equal(now[field],baseline[field])) changes.push(label);
    for(const key of ['source','manager','library','kind','folder','client','category','complete'])
      if(now[key]!==baseline[key]) changes.push('Library or route identity');
    if(changes.length) return {blocked:'Reconcile changes before returning.',changes};
    return {restored:snapshot(plan.original)};
  }
  function sample(kind) {
    const series=kind==='show';
    const movie={managerId:7,tmdb:201,monitored:true,keep:true,
      cuts:[{file:72,edition:'theatrical'},{file:73,edition:'extended'}],overrides:[]};
    const show={managerId:7,tmdb:201,monitored:true,keep:true,cuts:[],
      overrides:[{season:0,monitored:false},{season:1,monitored:false},
        {season:1,episode:2,providerId:9002,monitored:true}]};
    const route={folder:'/examples/media',client:'external',category:'sample'};
    return {kind,manager:'previous',source:'sample',library:'example',complete:true,paused:true,pending:0,
      ...route,claims:[{...route,owner:'previous'}],list:[202,203,203,204],excluded:[204],
      history:[{managerId:7,event:'import'},{managerId:8,event:'decline'}],native:{},
      titles:[series?show:movie,{managerId:8,tmdb:202,monitored:false,keep:false,cuts:[],overrides:[],state:'missing'},
        {managerId:9,tmdb:203,monitored:true,keep:false,cuts:[],overrides:[],state:'upcoming'}]};
  }
  MQ.monitoringExample={forward,reverse,sample};

  const fact=(name,value)=>html`<div><dt>${name}</dt><dd>${value}</dd></div>`;
  const state=s=>s ? html`<b>${MQ.fmt.cap(s.state)}</b> · ${s.next || s.reason || 'Review the saved route.'}` : 'Unknown';
  function assessment(r,section) {
    if(!r.section || !section) return '';
    const s=r.section;
    const fresh=r.managerCurrent && r.listingComplete && s.discovery?.state==='ready';
    const unavailable=r.filesTruncated || r.scopesTruncated;
    const mapped=new Set(), repeated=new Set();
    for(const t of r.titles) {
      if(mapped.has(t.tmdbId)) repeated.add(t.tmdbId);
      mapped.add(t.tmdbId);
    }
    const relevant=r.titles.filter(t=>t.managerIds.length);
    const unique=relevant.filter(t=>positive(t.tmdbId) && positive(t.id) && t.managerIds.length===1 &&
      positive(t.managerIds[0]) && !repeated.has(t.tmdbId) && ['shared','managerOnly'].includes(t.group));
    const known=r.scopes.filter(c=>typeof c.manager==='boolean' && unique.some(t=>t.id===c.titleId));
    const different=known.filter(c=>typeof c.native==='boolean' && c.manager!==c.native);
    const unsettled=r.queueTruncated || r.queue.length || r.schedules.some(j=>j.pending);
    return html`<details data-rehearsal>
      <summary>Monitoring transfer · Review required</summary>
      <p>${r.manager} / ${r.library} to ${section.name}. This page shows observations only. No settings move.</p>
      <dl class="pi-facts">
        ${fact('Selected titles', !fresh || unavailable ? 'Incomplete evidence. Check both readings and open one title at a time.' :
          unique.length+' of '+relevant.length+' manager titles have a single identity here. '+relevant.filter(t=>!t.retained).length+' at risk on removal.')}
        ${fact('Saved choices',fresh && !unavailable ? known.length+' explicit choices here. '+different.length+' disagree with Singularr.' : 'Review the incomplete scope list.')}
        ${fact('Import ownership',unsettled ? 'Check queued work and let both sides finish.' : 'Confirm one importer per folder and client category. An empty queue cannot verify ownership.')}
        ${fact('Target',s.mode==='native' && r.nativeProfile ? 'Singularr profile '+r.nativeProfile : 'No verified Singularr destination and profile. Check Library settings.')}
      </dl>
      <details><summary>Current section · Workflow checks</summary>
      <p>These checks apply to the saved mode. A delegated step depends on the manager.</p>
      <dl class="pi-facts">
        ${fact('Monitoring',state(s.monitoring))}
        ${fact('Search',state(s.search))}
        ${fact('Torrent client',state(s.submission?.torrent))}
        ${fact('Usenet client',state(s.submission?.usenet))}
        ${fact('Import',state(s.import))}
        ${fact('Plex discovery',state(s.discovery))}
        ${fact('Playback',state(s.playback))}
        ${fact('Requests','Review pending and approved requests separately. Requester access needs a fresh check.')}
        ${fact('Subtitles','Inventory and examples only. Keep any existing subtitle service until placement is verified.')}
        ${fact('Processing',state(s.processing))}
      </dl></details>
      <p class="pi-loss">To transfer monitoring, open the destination in Settings → Libraries after switching to Singularr. Choose Move monitoring. Export watch lists, exclusions and history separately. Verify every cut and episode before resuming automation.</p>
      <div class="pi-evidence" data-exercise></div>
    </details>`;
  }
  function exercise(host,kind) {
    if(!host) return;
    let plan;
    function draw(note,conflict=false) {
      const isShow=kind==='show';
      const base=sample(kind);
      host.innerHTML=String(html`<h3>Practice with a sample ${isShow?'series':'movie'} library</h3>
        <p>Fictional data only. Both importers are paused. The queue is empty. Changes disappear when you leave.</p>
        <div class="mq-row pi-tools">
          <button type="button" class="mq-btn mq-btn--sm" data-practice="switch">Try ${isShow?'movies':'series'}</button>
          ${plan?html`<button type="button" class="mq-btn mq-btn--sm" data-practice="change">Simulate a later edit</button>
            <button type="button" class="mq-btn mq-btn--primary mq-btn--sm" data-practice="return">Rehearse return</button>`:
          html`<button type="button" class="mq-btn mq-btn--primary mq-btn--sm" data-practice="start">Rehearse transfer</button>`}
          <button type="button" class="mq-btn mq-btn--sm" data-practice="reset">Reset sample</button>
        </div>
        <div role="status" aria-live="polite"><b>${note}</b></div>
        ${conflict?html`<div class="pi-file"><p>Upcoming title · Previous manager on · Singularr off</p>
          <button type="button" class="mq-btn mq-btn--sm" data-practice="resolve">Restore original choice</button></div>`:''}
        <dl class="pi-facts">
          ${fact('Importer',plan?'Singularr owns the sample folder and client category.':'Previous manager owns both routes.')}
          ${fact('Monitoring',isShow?'Series on · Specials and season 1 off · S01E02 on':'Movie on · Theatrical and Extended tracked separately')}
          ${fact('No files yet','Missing title off · Upcoming title '+(plan?.after.native[targetKey(base,203)]===false?'off':'on'))}
          ${fact('List entries',plan?plan.watch.length+' distinct after exclusion. List membership does not override monitoring.':'Four entries include one duplicate and one exclusion.')}
          ${fact('History',plan?plan.after.history.length+' of '+base.history.length+' records visible. Original snapshot kept for return.':'Two records in the sample export.')}
        </dl>`);
    }
    host.onclick=e=>{
      const action=e.target.closest('[data-practice]')?.dataset.practice;
      if(!action) return;
      if(action==='start') {
        const next=forward(sample(kind));
        if(next.blocked) return draw(next.blocked);
        plan=next;
        draw('Sample transferred. The previous manager is disconnected.');
      } else if(action==='change' && plan) {
        plan.after.native[targetKey(plan.original,203)]=false;
        draw('The upcoming title is now off in Singularr. Try returning.');
      } else if(action==='resolve' && plan) {
        const key=targetKey(plan.original,203);
        plan.after.native[key]=plan.choices[key];
        draw('Upcoming title restored to on. Rehearse return to check for other changes.');
      } else if(action==='return' && plan) {
        const result=reverse(plan,plan.after);
        if(result.blocked) draw(result.blocked,result.changes?.includes('Singularr monitoring'));
        else {plan=null;draw('Sample restored. The previous manager has its original choices and history.');}
      } else {
        if(action==='switch') kind=kind==='show'?'movie':'show';
        plan=null;draw('Original sample');
      }
      (host.querySelector('[data-practice="resolve"]') || host.querySelector('[data-practice="'+(plan?'return':'start')+'"]'))?.focus();
    };
    draw('Original sample');
  }
  MQ.monitoringRehearsal={assessment,exercise};
})();
