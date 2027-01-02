/* Singularr subtitle inventory, and the subtitles Singularr wrote. What it checks for stays in this desktop tab. The
   owner's search for missing ones is subtitle-search.js. */
(() => {
  'use strict';
  const { html, fmt, $ } = MQ;
  const codes = ['ar','bg','bn','bs','ca','cs','da','de','el','en','es','et','eu','fa','fi','fr','gl','he','hi','hr','hu','id','is','it','ja','ka','ko','lt','lv','mk','ml','ms','nl','no',
    'pl','pt','pt-BR','pt-PT','ro','ru','si','sk','sl','sq','sr','sv','ta','te','th','tr','uk','ur','vi','zh','zh-CN','zh-TW'];
  function language(code) {
    if (!code) return 'Unknown';
    // Some files give a language by its name, in small letters.
    try { return fmt.cap(new Intl.DisplayNames(['en'], { type:'language' }).of(code)); }
    catch { return fmt.lang(code); }
  }
  MQ.subtitleLanguageName=language;
  /** The languages to choose from by name, with `now` among them whatever it is. */
  MQ.subtitleLanguages=now=>[...new Set([...codes,now].filter(Boolean))].map(c=>[c,language(c)]).sort((a,b)=>a[1].localeCompare(b[1],'en'));
  const kindOf = t => t.external === false ? 'Embedded' : t.disk ? 'Separate file' :
    t.external === true ? 'Server report' : 'Origin unknown';
  const flags = t => [t.forced && 'Forced', t.sdh && 'SDH'].filter(Boolean);
  const scope = f => f.season == null ? f.edition || 'No cut listed' :
    f.episodes.map(n=>fmt.ep(f.season,n)).join(', ') || 'Episode unknown';
  const phrase = prefs => [language(prefs.lang), ...flags(prefs)].join(' · ');
  function matches(code, wanted) {
    if (!code || !wanted) return false;
    const norm = s => String(s).trim().replaceAll('_','-').toLowerCase();
    const name = s => norm(language(s) || s);
    const lc = norm(code), target = name(wanted);
    return lc === target || name(lc) === target ||
      (!wanted.includes('-') && name(lc.split('-')[0]) === target);
  }
  MQ.subtitleLanguage=matches;
  const WROTE = {waiting:'Waiting',written:'Written',left_out:'Left out',removing:'Removing',removed:'Removed',aside:'Deleted with its video'};
  /** A subtitle Singularr wrote or left out, in words: its language and flags, its state and why. */
  MQ.writtenSubtitle = s => [language(s.language), ...flags(s), WROTE[s.state] || s.state].join(' · ')
    + (s.reason ? ': ' + s.reason : '');
  function assess(file, prefs) {
    const checked = Array.isArray(file.folder?.tracks);
    const reported = file.readable && Array.isArray(file.server);
    const local = (file.folder?.tracks || []).map(t=>({...t,disk:true,external:true}));
    const tracks = [...local,...(file.server || []).filter(t=>t.external!==true)];
    const external = (file.server || []).filter(t=>t.external===true);
    const all = [...tracks,...external];
    const known = tracks.filter(t=>t.disk || file.readable && t.external===false);
    const unused = local.slice();
    const unconfirmed = external.some(r=>{
      const at=unused.findIndex(t=>matches(t.language,r.language)
        && r.codec && r.codec.toLowerCase()===t.codec?.toLowerCase() && (r.forced==null || r.forced===t.forced));
      if(at<0) return true;
      unused.splice(at,1);
      return false;
    });
    const preferred = known.some(t=>matches(t.language,prefs.lang) && t.forced===prefs.forced
      && (!prefs.sdh || t.sdh===true));
    const unsure = known.some(t=>!t.language || ['und','mul','mis'].includes(t.language) || (matches(t.language,prefs.lang)
      && (prefs.sdh && t.sdh==null || t.forced==null)));
    const state = preferred ? 'Preferred' : file.folder && !checked ? 'Unreadable' :
      unconfirmed || unsure || tracks.some(t=>t.external==null) ? 'Unknown' :
      known.length ? 'Present' : checked && reported ? 'Missing' : 'Unknown';
    const reason = {Preferred:'Has what you check for',Present:'Other tracks found',Unknown:'More evidence needed',
      Missing:'No tracks or sidecars',Unreadable:'Folder check failed'}[state];
    return {all,known,state,reason,checked,reported,unconfirmed};
  }

  MQ.subtitleAssessment = assess;
  MQ.subtitleWorkspace = async function(root) {
    const q = MQ.param('q') || '';
    const page = Number(MQ.param('page') || 1);
    const copy = MQ.param('copy');
    const args = new URLSearchParams();
    for (const key of ['library','page','copy','stamp','q']) if (MQ.param(key)) args.set(key,MQ.param(key));
    const answer = await MQ.send('GET','/library/subtitles?' + args,undefined,undefined,{cache:'no-store'});
    const link = (library, tab, extra={})=>MQ.to('library',{workspace:'subtitles',library,...extra},{tab});
    const data=answer.data;
    const lib=data?.libraries?.find(l=>l.id===data.library);
    if (!answer.ok || !lib) {
      root.innerHTML=String(html`<div class="mq-wrap">${MQ.head({title:'Subtitles'})}
        ${MQ.empty(!answer.ok ? 'Could not open this inventory' : 'No libraries managed by Singularr',
        !answer.ok ? 'This file may have changed. Check your access or choose the file again from the inventory.' : 'Connect a movie or series library to its media server section to review tracks.',
        'subtitles',html`<a class="mq-btn" href="${!answer.ok?link(null):MQ.to('settings',null,{tab:'libraries'})}">${!answer.ok?'All libraries':'Library settings'}</a>`)}</div>`);
      return;
    }
    const prefKey='mq:subtitle-preview:'+lib.id;
    const prefs={lang:'en',forced:false,sdh:false};
    try {
      const old=JSON.parse(sessionStorage.getItem(prefKey));
      if (/^[a-z]{2}(-[A-Z]{2})?$/.test(old?.lang)) Object.assign(prefs,{lang:old.lang,forced:old.forced===true,sdh:old.sdh===true});
    } catch {}
    root.innerHTML=String(html`<div class="mq-wrap sub-work">${MQ.head({title:'Subtitles'})}
      <div class="sub-bar"><label>Library <select class="mq-select" data-library>
        ${data.libraries.map(l=>html`<option value="${l.id}">${l.name.toLowerCase()===(l.kind==='show'?'series':'movies')?l.name:l.name+' · '+(l.kind==='show'?'Series':'Movies')}</option>`)}</select></label></div>
      <div data-tabs></div><section data-body></section></div>`);
    const choice=$('[data-library]',root), body=$('[data-body]',root);
    choice.value=lib.id;
    choice.onchange=()=>location.assign(link(choice.value,MQ.hash.get('tab')));
    const owner=()=>MQ.live && MQ.caller?.kind==='owner';
    const clear=()=>{body.replaceChildren();return document.createElement('div');};
    let filter='All';
    const facts = f => html`<div class="sub-name"><strong>${f.title}</strong><span>${scope(f)}</span>
      <small title="${f.file}">${f.file}</small></div>`;
    const fileLink=(f,tab)=>link(lib.id,tab,{copy:f.copy,stamp:f.stamp});
    const titleLink=f=>MQ.to('title',{id:lib.kind+'-'+f.tmdb,library:lib.id},
      {tab:lib.kind==='movie'?'files':'episodes',season:f.season,copy:f.copy,stamp:f.stamp,episode:f.episodes[0]});
    function inventory(){
      if (!lib.linked) {
        body.innerHTML=String(MQ.empty('Media server section required','Link this Singularr library to the matching media server section before checking its files.','plug'));
        return;
      }
      const rows=data.files.map(f=>({f,...assess(f,prefs)}));
      const filters=['All','Preferred','Present','Missing','Forced','SDH','Unreadable','Unknown'];
      const has=(r,key)=>key==='All'||r.state===key||r.known.some(t=>flags(t).includes(key));
      const visible=rows.filter(r=>has(r,filter));
      const back=link(lib.id);
      const go=n=>link(lib.id,null,{q,page:n});
      body.innerHTML=String(html`<div class="sub-bar">
        ${copy ? html`<a class="mq-link" href="${back}">All files in ${lib.name}</a>` :
          html`<form class="mq-row" data-search><input type="search" value="${q}" class="mq-input" aria-label="Title" placeholder="Find a title"><button class="mq-btn">Search</button></form>`}
        <form class="mq-row sub-check" data-check aria-label="Check for"><label>Check for <select name="lang" class="mq-select" aria-label="Language or dialect">${MQ.subtitleLanguages(prefs.lang).map(([c,name])=>html`<option value="${c}">${name}</option>`)}</select></label>
          <label><input name="forced" type="checkbox"> Forced dialogue</label><label data-tip="Captions for deaf and hard of hearing viewers"><input name="sdh" type="checkbox"> SDH</label></form></div>
        <div class="mq-row sub-filters" aria-label="Filter this page">${filters.map(k=>html`<button class="mq-btn mq-btn--sm" data-filter="${k}" aria-pressed="${k===filter}">${k} <span>${rows.filter(r=>has(r,k)).length}</span></button>`)}</div>
        <div class="sub-bar muted"><span>${visible.length} of ${rows.length} files on this page</span>
        <div class="mq-row">${page>1?html`<a class="mq-link" href="${go(page-1)}">Previous</a>`:''}${!copy?'Page '+page:''}
        ${data.more?html`<a class="mq-link" href="${go(page+1)}">Next</a>`:''}</div></div>
        ${!visible.length?MQ.empty('No files in this view','Change the filter or search another title.','subtitles'):
          html`<div class="mq-panel sub-list"><div class="sub-line sub-label"><span>Title and file</span><span>Subtitle tracks</span><span>Check</span><span>Review</span></div>
            ${visible.map(r=>html`<div class="sub-line">
              ${facts(r.f)}
              <div>${r.known.length?r.known.map(t=>html`<div>${language(t.language)} ${flags(t).join(' · ')} <small>${kindOf(t)}</small></div>`):
                html`<span class="muted">${r.all.length?'Reported only':'No confirmed tracks'}</span>`}</div>
              <div><strong class="mq-row"><i class="mq-dot" data-tone="${r.state==='Preferred'?'ok':r.state==='Present'?'quiet':'warn'}"></i>${r.state}</strong><small>${r.reason}</small></div>
              <div class="mq-stack"><a class="mq-link" href="${fileLink(r.f,'preview')}">Details</a>
                ${r.f.tmdb?html`<a class="mq-link" href="${titleLink(r.f)}">Open title</a>`:''}</div>
            </div>`)}</div>`}
        <details class="muted"><summary>How files are checked</summary>
          <p>A language accepts its regional dialects. A dialect needs the same region. Without Forced dialogue, tracks for foreign dialogue only do not count. With both boxes checked, one track must be both.</p>
          <p>Embedded tracks come from the media server. Separate files come from the video's folder on disk. Missing needs an empty track list and a checked folder. A file name alone cannot verify subtitle timing.</p></details>`);
      const check=$('[data-check]',body);
      check.elements.lang.value=prefs.lang; check.elements.forced.checked=prefs.forced; check.elements.sdh.checked=prefs.sdh;
      check.onsubmit=e=>e.preventDefault();
      check.onchange=e=>{
        const fields=check.elements,name=e.target.name;
        Object.assign(prefs,{lang:fields.lang.value,forced:fields.forced.checked,sdh:fields.sdh.checked});
        try{sessionStorage.setItem(prefKey,JSON.stringify(prefs));}catch{}
        inventory();
        $(`[data-check] [name="${name}"]`,body).focus();
      };
      const form=$('[data-search]',body);
      if(form)form.onsubmit=e=>{e.preventDefault();location.assign(link(lib.id,null,{q:$('input',form).value.trim()}));};
      body.querySelectorAll('[data-filter]').forEach(btn=>btn.onclick=()=>{filter=btn.dataset.filter;inventory();$('[data-filter][aria-pressed=true]',body).focus();});
    }

    function preview(){
      if (!data.files.length) { body.innerHTML=String(MQ.empty('No files listed','Check the library link or clear the search.','subtitles',html`<a class="mq-link" href="${link(lib.id)}">Inventory</a>`));return; }
      if (!copy) {
        body.innerHTML=String(html`<h2>Choose a file to review</h2><p class="muted">One edition or episode at a time.</p>
          <div class="mq-panel sub-list">${data.files.map(f=>html`<a class="sub-choose" href="${fileLink(f,'preview')}">${facts(f)} ${MQ.icon('right')}</a>`)}</div>
          ${data.more?html`<a class="mq-link" href="${link(lib.id,'preview',{q,page:page+1})}">Next page</a>`:''}`);
        return;
      }
      const file=data.files[0], r=assess(file,prefs);
      body.innerHTML=String(html`<div class="sub-bar"><a class="mq-link" href="${link(lib.id)}">All files in ${lib.name}</a>
        ${file.tmdb?html`<a class="mq-link" href="${titleLink(file)}">Open title</a>`:''}</div>
        <div class="sub-split">
          <div class="mq-panel mq-stack">${facts(file)}
            <span class="muted">${fmt.size(file.size)} · Copy ${file.copy}</span>
            <h2>${r.state}</h2><p>${r.reason} · ${phrase(prefs)}</p>
            <h3>Track evidence</h3>
            ${r.all.map(t=>html`<div class="sub-evidence"><strong>${language(t.language)} · ${t.codec||'Format unknown'} ${flags(t).join(' · ')}</strong>
              <small>${kindOf(t)}${t.sdh==null?' · SDH unknown':''}${t.forced==null?' · Forced status unknown':''}</small></div>`)}
            <p class="muted">${!file.readable?'The media server has not confirmed a readable video. Its tracks are unverified.':r.reported?'The media server supplied a track list.':'The media server did not report tracks.'}
              ${r.checked?'Checked the video folder.':file.folder?'Could not verify the video or its folder.':'No local root configured.'}
              ${r.unconfirmed?'A reported external track could not be matched on disk.':''}</p>
            <section class="mq-stack" data-written aria-label="Written by Singularr"></section>
          </div>${owner()?html`<div class="mq-panel mq-stack"><h2>Find subtitles</h2>
            ${file.folder?html`<div data-finder></div>`:html`<p class="muted">Set a library folder to search for this file.</p>`}<p role="status" data-came></p></div>`:''}
        </div>`);
      written($('[data-written]',body),file);
      const finder=$('[data-finder]',body);
      if(finder)MQ.subtitleFinder(finder,{library:lib.id,copy:file.copy,language:prefs.lang,form:prefs.sdh?'sdh':prefs.forced?'forced':'full'},(act,maker)=>came(finder,act,maker));
    }
    /* What the owner asked for, a download or one made by a service: read until it came, then the page with the new file. */
    async function came(finder,act,maker){
      const said=$('[data-came]',body),m=MQ.subtitleMakers[maker];
      said.textContent=m?`${m.now} the subtitle. It is listed here when it is done.`:'Downloading';
      const end=await MQ.subtitleTaken(act,()=>finder.isConnected,m);
      if(!end)return;
      if(end.ok)MQ.subtitleWorkspace(root);
      else said.textContent=`Not ${m?m.made:'downloaded'}: `+end.why;
    }
    /* The files Singularr wrote beside this video. The owner can remove each. */
    function written(host,file){
      const list=file.written||[];
      const under=l=>l.some(s=>['waiting','removing'].includes(s.state));
      host.hidden=!list.length;
      host.innerHTML=String(list.length?html`<h3>Written by Singularr</h3>${list.map(s=>html`<div class="sub-evidence sub-wrote">
        <div><strong>${s.name}</strong><small>${MQ.writtenSubtitle(s)}</small>
          <small>${s.carried?'Kept from the replaced file':s.source==='whisper'?'Made from the sound with Whisper':s.source==='ai'?`Translated from ${s.origin} with AI`:(s.source==='opensubtitles'?'From OpenSubtitles.com: ':'From the download: ')+s.origin}${s.score==null?'':' · Score '+s.score}</small>
          ${s.timing&&!MQ.subtitleMakers[s.source]?html`<small>${MQ.subtitleTimed(s.timing,s.timingNote)}</small>`:''}</div>
        ${owner()&&s.state==='written'?html`<button type="button" class="mq-btn mq-btn--sm" data-remove="${s.id}" aria-label="Remove ${s.name}">Remove</button>`:''}</div>`)}`:'');
      host.querySelectorAll('[data-remove]').forEach(b=>b.onclick=()=>remove(list.find(s=>s.id===b.dataset.remove)));
      if(!under(list))return;
      setTimeout(async()=>{
        if(!host.isConnected)return;
        const next=await MQ.send('GET','/library/subtitles?'+args,undefined,undefined,{cache:'no-store'});
        const now=next.ok&&next.data?.files?.length===1?next.data.files[0]:null;
        if(!host.isConnected)return;
        // Once all is done the page is read again: the tracks on disk changed too.
        if(now&&!under(now.written||[]))MQ.subtitleWorkspace(root);
        else written(host,now||file);
      },3000);
    }
    function remove(s){
      let sending=false;
      const dialog=MQ.dialog({title:'Remove subtitle',canClose:()=>!sending,
        body:html`<div class="mq-stack"><p><b>${s.name}</b></p><p>The file is removed for good.</p><p role="alert"></p></div>`,
        foot:html`<button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--danger" data-go>Remove</button>`});
      const go=$('[data-go]',dialog.el);
      go.onclick=async()=>{
        sending=go.disabled=true;
        const r=await MQ.send('POST','/acquire/subtitles/'+encodeURIComponent(s.id)+'/remove');
        sending=go.disabled=false;
        if(!r.ok){$('[role=alert]',dialog.el).textContent=r.data?.detail||'Not removed. Check the connection and try again.';return;}
        dialog.close();
        MQ.subtitleWorkspace(root);
      };
    }
    MQ.tabs.mount($('[data-tabs]',root),[{id:'inventory',label:'Inventory'},...(owner()?[{id:'search',label:'Automatic search'}]:[]),{id:'preview',label:'File details'}],
      id=>({inventory,preview,search:()=>MQ.subtitleSearch(body.appendChild(clear()),lib.id)})[id]());
  };
})();
