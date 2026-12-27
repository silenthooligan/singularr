/* Owner desktop only. A grab is one attempt. Never infer a play from a download. */
(() => {
  'use strict';
  const { html, fmt } = MQ;
  const enabled = () => MQ.live && MQ.caller?.kind === 'owner' && matchMedia('(min-width: 901px)').matches;
  const positive = n => Number.isSafeInteger(n) && n > 0;
  const titleId = d => d.kind + '-' + d.tmdbId;
  const scope = d => d.season == null ? d.edition || 'Movie' :
    d.episodes.length ? d.episodes.map(e => fmt.ep(d.season, e)).join(', ') : 'Season ' + d.season;
  const historyLink = d => MQ.to('activity', null, {tab:'history', delivery:d.act});
  function returnFilters() {
    if (!/\/activity(?:\.html)?$/.test(location.pathname)) return {};
    return {back:MQ.hash.get('tab') === 'history' ? 'history' : 'queue', search:MQ.hash.get('q'),
      filter:MQ.hash.get('state'), media:MQ.hash.get('kind'), attempt:MQ.hash.get('delivery')};
  }
  const service = (id, text) => html`<a class="mq-link" href="${MQ.to('settings', null, {tab:'integrations',service:id,...returnFilters()})}">${text || id}</a>`;
  async function page(filters = {}, number = 1) {
    if (!enabled()) return {items:[], total:0};
    const query = new URLSearchParams({...filters, page:number, per_page:50});
    const data = await MQ.fetchJson('/activity/deliveries?' + query, {tries:1});
    if (!Array.isArray(data?.items) || !data.items.every(d => positive(d.act) && positive(d.tmdbId)
        && (filters.intent == null || filters.intent === d.intent) && (filters.act == null || filters.act === d.act)
        && (filters.library == null || filters.library === d.libraryId)
        && (filters.import == null || filters.import === d.importId))) throw new Error('Incomplete delivery history');
    return data;
  }
  const latest = d => [d.createdAt,d.sentAt,d.settledAt,d.listedAt,d.failedAt,d.reportedAt,d.updatedAt,d.placedAt,d.availableAt]
    .filter(Boolean).sort((a,b) => Date.parse(b) - Date.parse(a))[0];
  const imported = d => d.placedAt && ['placed','in_server','imported'].includes(d.importState);
  function status(d) {
    if (d.conflict) return ['Conflicting records', 'warn', 'Compare the client and job IDs before taking action.'];
    if (d.availableAt) return ['Available', 'ok', 'The media server confirmed the file. Check Watch history for plays.'];
    if (d.importState === 'cancelled') return ['Import canceled', 'mute', 'The download was left in place.'];
    if (['failed','refused','unmatched'].includes(d.importState)) return ['Import needs attention', 'bad', 'Review the file and destination before retrying.'];
    if (d.importState === 'not_needed') return ['No import needed', 'mute', 'Check the existing library file.'];
    if (imported(d)) return ['Imported', 'info', 'Waiting for the media server to confirm the file.'];
    if (d.clientState === 'failed' || (d.failedAt && !d.reportedAt && (!d.updatedAt || Date.parse(d.updatedAt) <= Date.parse(d.failedAt)))) {
      return ['Download failed','bad','Check the client and any later attempts for this request.'];
    }
    if (d.placedAt) return ['Partially imported','info','Check which files still need placement.'];
    if (d.importId) return ['Import in progress', 'info', 'Check the file match and destination.'];
    if (d.command === 'failed' || d.command === 'cancelled') return [d.command === 'failed' ? 'Send failed' : 'Send canceled','bad','Check the client before starting another search.'];
    if (d.command === 'unknown' && !d.listedAt) return ['Send unconfirmed','warn','Check the client for this job before sending again.'];
    if (d.clientOk === false) return ['Client offline','warn','Check the connection and wait for a fresh report.'];
    if (d.stalled) return ['Download stalled','warn','Check the job in the download client.'];
    if (d.completedAt) return ['Downloaded','info','Waiting for Singularr to examine the files.'];
    if (d.reportedAt) return ['Downloading','info','Follow progress in the queue.'];
    if (d.listedAt) return ['Job no longer listed','warn','Check the client before retrying.'];
    if (d.command === 'manual') return ['Marked done manually','warn','Check the client for this job. Acceptance is unconfirmed.'];
    if (d.acceptedAt) return ['Accepted','info','Waiting for a download report.'];
    return [d.sentAt ? 'Sent' : 'Pending', 'info', 'Waiting for the client to confirm the job.'];
  }
  function row(d) {
    const [label,tone] = status(d);
    return {id:'delivery-' + d.act, delivery:d, at:latest(d), kind:d.kind,
      title:{id:titleId(d), title:d.title, kind:d.kind},
      episode:d.episodes.length === 1 ? {season:d.season,number:d.episodes[0]} : null,
      source:d.client, detail:d.release, event:tone === 'bad' ? 'failed' : imported(d) ? 'imported' : 'delivery',
      label, tone};
  }
  const words = {import_started:'Import started', found:'Found', examined:'Files examined', matched:'Matched', unmatched:'No match',
    decided:'Profile checked', named:'Destination selected', placing:'Placement started', placed:'Placement recorded',
    failed:'Import failed', refused:'Import refused', cancelled:'Import canceled', not_needed:'No import needed',
    waiting:'Waiting', retry:'Retry requested', imported:'Import closed', in_server:'Media server checked', import_closed:'Import closed'};
  function trail(d) {
    const points = [[d.requestedAt,'Requested'],[d.decidedAt,'Request approved'],[d.createdAt,'Release selected'],
      [d.sentAt,'Sent to ' + d.client],[d.acceptedAt,'Accepted by ' + d.client],[d.listedAt,'Listed by client'],
      [d.failedAt,'Download failed'],[d.completedAt,'Downloaded'],
      [d.command === 'manual' && d.settledAt,'Marked done manually'],
      [!d.events.some(e => e.stage === 'import_started') && d.foundAt,'Import opened'],
      ...d.events.map(e => [e.at,words[e.stage] || 'Import updated']),
      [d.placedAt,imported(d) ? 'Imported · worker receipt' : 'File receipt · partial placement'],[d.availableAt,'Available · media server confirmed']];
    if (['failed','cancelled'].includes(d.command)) points.push([d.settledAt,d.command === 'failed' ? 'Send failed' : 'Send canceled']);
    const items = points.filter(p => p[0]).sort((a,b) => Date.parse(a[0]) - Date.parse(b[0]));
    return html`<details class="dl-log"><summary>Delivery timeline · ${items.length}</summary>
      <ol class="mq-timeline">${items.map(([at,label]) => html`<li><time>${fmt.datetime(at)}</time><div><b>${label}</b></div></li>`)}</ol></details>`;
  }
  function summary(d, full = false) {
    const [label,tone,next] = status(d);
    const id = titleId(d);
    const single = d.kind === 'show' && d.season != null && d.episodes.length === 1;
    const watch = { tab: 'history', title: id, range: 'all' };
    if (single) Object.assign(watch, { season: String(d.season), episode: String(d.episodes[0]) });
    const stamp = d.availableAt || d.updatedAt || d.reportedAt || latest(d);
    const responsible = d.availableAt ? 'Media server' : d.importId ? 'Singularr Native' : d.client;
    return html`<section class="dl-summary" data-delivery="${d.act}">
      <header><strong data-tone="${tone}">${label}</strong><small>${responsible} · ${fmt.datetime(stamp)}</small></header>
      <p>${d.conflict ? next : d.reason || next}</p>
      <div class="dl-detail">${scope(d)} · ${d.libraryName} · ${service(d.client)}${d.clientOk === false ? ' (offline)' : ''}</div>
      ${full ? html`<code>${d.release}</code><div>Job ${d.downloadId || 'unconfirmed'} · Attempt #${d.act}${d.importId ? ' · Import #' + d.importId : ''}</div>
        <small>Client report · ${d.reportedAt ? fmt.datetime(d.reportedAt) : 'No current matching job'}</small>
        ${d.checkedAt ? html`<small>Connection checked · ${fmt.datetime(d.checkedAt)}</small>` : ''}
        ${d.availableAt ? '' : html`<small>Availability unconfirmed</small>`}${trail(d)}` : ''}
      <nav>${full && d.intent ? html`<a class="mq-link" href="${MQ.to('requests', null, {kind:d.kind, id:'native-' + d.intent})}">Request #${d.intent}</a>` : ''}
        ${full ? '' : html`<a class="mq-link" href="${historyLink(d)}">Download history · #${d.act}</a>`}
        <a class="mq-link" href="${MQ.to('title',{id},{at:'library'})}">Files</a>
        <a class="mq-link" href="${MQ.to('stats', null, watch)}">${single ? fmt.ep(d.season, d.episodes[0]) + ' watch history' : d.kind === 'show' ? 'Show watch history' : 'Watch history'}</a>
      </nav></section>`;
  }
  async function attach(host, filters) {
    if (!host || !enabled()) return;
    try {
      const {items,total} = await page(filters);
      if (!host.isConnected) return;
      host.innerHTML = String(html`${items.map(d => summary(d))}
        ${!items.length ? html`<p class="muted">No linked download yet.</p>` : ''}
        ${total > items.length ? html`<small>Showing the latest ${items.length} of ${total} attempts.</small>` : ''}`);
    } catch { host.textContent = 'Delivery history unavailable.'; }
  }
  MQ.delivery = {enabled, page, row, summary, attach, service, status};
})();
