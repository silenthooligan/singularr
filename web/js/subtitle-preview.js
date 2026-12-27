/* Offline examples only. No provider, player, filesystem or queue access. */
(() => {
  'use strict';
  const { html } = MQ;
  const hold = reason=>({ok:false,reason});
  // Media and caption cue timestamps in milliseconds. Only a consistent
  // fixed offset or small linear clock drift is eligible for a proposal.
  function alignment(audio, captions, duration) {
    const ordered=xs=>Array.isArray(xs) && xs.every((n,i)=>Number.isFinite(n) && n>=0 && n<=duration && (!i||n>xs[i-1]));
    if (!Number.isFinite(duration) || duration<=0 || !ordered(audio) || !ordered(captions) ||
        audio.length<3 || audio.length!==captions.length || audio.at(-1)-audio[0]<duration*0.6 ||
        !audio.some(n=>n>=duration*0.35 && n<=duration*0.65)) return hold('Insufficient timing evidence');
    const scale=(audio.at(-1)-audio[0])/(captions.at(-1)-captions[0]);
    const offset=audio[0]-scale*captions[0];
    const residual=Math.max(...audio.map((n,i)=>Math.abs(n-(scale*captions[i]+offset))));
    if (residual>80 || Math.abs(offset)>3000 || Math.abs(scale-1)>0.05) return hold('Inconsistent timing');
    return {ok:true,offset:Math.round(offset),scale,residual:Math.round(residual)};
  }

  function review(video,prefs,offer,excluded) {
    if(excluded.includes(offer.id)) return hold('Excluded on this device');
    if(!offer.supported) return hold('Unsupported provider');
    if(offer.health!=='ready') return hold('Provider unavailable');
    if(!Number.isInteger(offer.remaining)||offer.remaining<=0) return hold('Allowance exhausted');
    if(!Number.isFinite(video.duration) || video.duration<=0 || offer.duration<=0) return hold('Duration mismatch');
    if(!video.identity || !video.release || !video.version || offer.identity!==video.identity ||
       offer.release!==video.release || offer.version!==video.version) return hold('Different or unknown version');
    if(!Number.isFinite(offer.duration)||Math.abs(offer.duration-video.duration)>video.duration*0.005) return hold('Duration mismatch');
    if(typeof prefs.forced!=='boolean'||typeof prefs.sdh!=='boolean')return hold('Unknown policy');
    if (!MQ.subtitleLanguage(offer.lang,prefs.lang) || offer.forced!==prefs.forced || (prefs.sdh && offer.sdh!==true)) return hold('Language or flags differ');
    if(!Number.isInteger(offer.confidence)||offer.confidence<90||offer.confidence>100) return hold('Low confidence');
    if(video.current!=null && (!Number.isInteger(video.current)||video.current<0||offer.confidence-video.current<5)) return hold('Needs five more confidence points');
    return alignment(video.audio,offer.captions,video.duration);
  }
  function compare(video,prefs,offers,excluded=[]) {
    const ids=new Set(), repeated=new Set();
    for(const o of offers) {
      if(ids.has(o.id)) repeated.add(o.id);
      ids.add(o.id);
    }
    const rows=offers.map(offer=>({offer,check:!offer.id || repeated.has(offer.id)?
      hold('Ambiguous result identifier'):review(video,prefs,offer,excluded)}));
    const eligible=rows.filter(r=>r.check.ok).sort((a,b)=>b.offer.confidence-a.offer.confidence);
    const ambiguous=eligible.length>1 && eligible[0].offer.confidence===eligible[1].offer.confidence;
    return {rows,ambiguous,best:ambiguous?null:eligible[0]?.offer.id||null};
  }
  MQ.subtitleExamples={alignment,compare};
  MQ.subtitleComparison=(host,file,prefs,lib)=>{
    const isSeries=lib.kind==='show';
    const episode=isSeries && file.season!=null && file.episodes.length ? [file.season,...file.episodes].join('.') : null;
    const scope=isSeries ? episode : file.edition;
    const identity=file.tmdb && scope ? [lib.kind,file.tmdb,scope,file.copy].join('/') : null;
    const video={identity,version:file.stamp,release:file.file==='File name unavailable'?null:file.file,duration:12000,audio:[1000,6000,11000]};
    const first={id:'a',provider:'Example A',...prefs,identity,release:video.release,version:video.version,
      supported:true,health:'ready',remaining:2,duration:12000,confidence:98,captions:[1200,6200,11200]};
    const offers=[first,{...first,id:'b',provider:'Example B',confidence:93,captions:[1040,6240,11440]},
      {...first,id:'c',provider:'Example C',remaining:0},
      {...first,id:'d',provider:'Example D',version:'different'},
      {...first,id:'e',provider:'Example E',supported:false}];
    const key='mq:sample-subtitles:'+JSON.stringify([file.stamp,prefs.lang,prefs.forced,prefs.sdh]);
    let excluded=[],blocked=false;
    try{
      const read=JSON.parse(localStorage.getItem(key)||'[]');
      if(!Array.isArray(read)) throw new Error();
      excluded=offers.map(o=>o.id).filter(id=>read.includes(id));
    }catch{blocked=true;}
    const adjust=c=>c.ok ? (Math.abs(1-c.scale)<0.0001 ?
      (c.offset<0?'Advance ':'Delay ')+Math.abs(c.offset)+' ms' :
      'Scale cue times to '+(c.scale*100).toFixed(2)+'%') : c.reason;
    function draw() {
      const report=compare(video,prefs,offers,excluded);
      host.innerHTML=String(html`<h2>Provider preview</h2>
        <p>No provider is connected. These examples use three sample cues over 12 seconds. They do not measure your video or change its files.</p>
        <p role="status">${blocked?'Example choices are unavailable in this browser.':report.ambiguous?'Ambiguous matches. Review versions.':
          report.best?'Suggested example · '+offers.find(o=>o.id===report.best).provider:'No suitable example'}</p>
        ${report.rows.map(({offer:o,check:c})=>html`<div class="sub-evidence">
          <div class="sub-bar"><strong>${o.provider} · ${o.confidence}% confidence</strong>
          ${blocked?'':html`<button type="button" class="mq-btn mq-btn--sm" data-exclude="${o.id}" aria-pressed="${excluded.includes(o.id)}">${excluded.includes(o.id)?'Allow again':'Do not retry'}</button>`}</div>
          <span>${adjust(c)}</span>
          <small>${o.lang} · ${o.forced?'Forced':'Full dialogue'}${o.sdh?' · SDH':''} · ${o.version===video.version?'Same version':'Other version'} · ${o.remaining} queries left</small>
        </div>`)}
        <small>Exclusions apply only to these examples for this file and preference on this browser. Live subtitle downloads and placement are unavailable.</small>`);
      for(const button of host.querySelectorAll('[data-exclude]'))button.onclick=()=>{
        const id=button.dataset.exclude;
        const next=excluded.includes(id)?excluded.filter(x=>x!==id):[...excluded,id];
        try{localStorage.setItem(key,JSON.stringify(next));excluded=next;}catch{blocked=true;}
        draw();host.querySelector('[data-exclude="'+id+'"]')?.focus();
      };
    }
    draw();
  };
})();
