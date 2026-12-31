/* Desktop processing setup. Reading these panels never sends a run or grants access. */
(() => {
  'use strict';
  const { html, $, fmt } = MQ;
  const get = path => MQ.send('GET', path, undefined, AbortSignal.timeout(25000), { cache:'no-store' });
  const denied = r => r?.status === 401 || r?.status === 403;
  const clean = path => path?.replace(/\/+$/, '');
  const target = (label, tab) => html`<a class="mq-link" href="#tab=${tab}">${label}</a>`;
  const settings = (label, hash) => MQ.permits('settings')
    ? html`<a class="mq-link" href="${MQ.to('settings', null, {tab:'integrations', ...hash})}">${label}</a>` : 'Ask the owner to check Settings.';
  const config = () => settings('Queue and cache settings', {view:'config', panel:'processing'});
  const actionable = (p, action) => MQ.permits('processing', p.service.id, action) &&
    p.actions?.some(a => a.id === action && a.access === 'act');
  const slots = n => (n.limits?.healthCpu || 0) + (n.limits?.healthGpu || 0);
  const mount = r => r.path?.startsWith('/') && clean(r.path) && r.cache?.startsWith('/') &&
    clean(r.cache) && clean(r.path) !== clean(r.cache);

  const mapped = (r, libraries) => mount(r) && libraries.some(l =>
    clean(l.folder) === clean(r.path) || l.folder?.startsWith(clean(r.path) + '/'));

  const serves = (f,roots,page) => f?.workerFlow && Array.isArray(f.roots) &&
    roots.some(r => f.roots.includes(r.id) && (page?.service.libraries || []).some(l =>
      !l.held && l.flow?.id === f.workerFlow && mapped(r,[l])));

  async function previewFlow(worker,flow,roots,page) {
    const key = flow?.key;
    if (!key || key === '.' || key === '..') return {issue:'Choose a saved flow.'};
    const r = await get(`/processing/flows/${encodeURIComponent(key)}/tdarr`);
    const t = r.data;
    const issue = denied(r) ? 'Permission denied for this preview.' :
      !r.ok || !worker || t?.key !== key || t.worker?.id !== worker.id ? 'Could not verify this flow with the connected worker.' :
      t.writtenError ? 'Needs setup. The flow could not compile. Check the installed plugin versions and requirements in Flows.' :
      !t.read || t.state === 'unknown' ? 'Connection unavailable. Check the Tdarr API and sync.' :
      t.state !== 'available' || t.apply?.needed !== false || !t.appliedVersion ? 'Needs setup. Review this version and its mappings in Flows.' :
      !t.apply || t.pending ? 'Review the pending flow version in Flows.' :
      !serves(flow,roots,page) ? 'Check the flow and queue mapping in Libraries.' : '';
    return {issue, version:t?.appliedVersion};
  }

  function status(summary, worker, response, list, requested) {
    if (!summary) return ['Connection unavailable', 'Processing status unavailable. Check your access and reload.'];
    if (!worker) return requested ? ['Requires Tdarr', 'Add a separate Tdarr server and node to use Processing.']
      : ['Off', 'No connected worker. Processing is optional.'];
    if (worker.state === 'warn' && worker.detail?.startsWith('Not configured:')) {
      return ['Needs setup', 'Tdarr is not configured. Complete the connection in Settings and enable sync.'];
    }
    if (worker.state === 'off') return ['Off', 'The connection is disabled. Review the Tdarr connection and sync schedule.'];
    if (denied(response)) return ['Connection unavailable', 'Permission denied when reading the worker. Ask the owner for Processing access.'];
    const p = response?.data;
    if (!response?.ok || p?.service?.id !== worker.id || !Array.isArray(p.nodes)) {
      return ['Connection unavailable', 'The worker could not be read. Check its address, API key and sync.'];
    }
    if (p.unread?.length || ['bad','down'].includes(p.service.state)) {
      return ['Connection unavailable', p.unread?.length ? `Tdarr could not report ${p.unread.join(', ')}. Check the API key, network and sync.` : 'The last Tdarr connection check failed. Test the connection in Settings.'];
    }
    if (!p.nodes.length) return ['Needs setup', 'No nodes reported. Enable sync and connect a node to the server.'];
    if (p.service.state !== 'ok') return ['Needs setup', 'No healthy sync confirmed. Test and sync the Tdarr connection.'];
    if (!p.nodes.some(n => !n.paused && slots(n) > 0)) return ['Needs setup', 'Resume a node with a CPU or GPU health check slot.'];
    if (!actionable(p, 'enqueue') || !MQ.permits('processing','singularr','runs')) {
      return ['Read-only', 'Starting a run requires both Processing runs access and Tdarr enqueue access.'];
    }
    if (!list?.ok || !Array.isArray(list.data?.controller?.roots) || !Array.isArray(list.data.flows)) {
      return ['Connection unavailable', denied(list) ? 'Permission denied when reading flows.' : 'Could not read flows or queue paths.'];
    }
    const {controller, flows} = list.data;
    if (!controller.roots.length || !controller.roots.every(mount)) return ['Needs setup', 'Set a separate queue and cache path for each root.'];
    if (!controller.template) return ['Needs setup', 'Review the processing library template in Settings.'];
    if (!flows.some(f => f.tdarr === 'available' && !f.draft)) return ['Needs setup', 'No applied flow is available. Review the preview and plugin requirements in Flows.'];
    const flow = flows.find(f => f.tdarr === 'available' && !f.draft && serves(f,controller.roots,p));
    if (!flow) return ['Needs setup', 'No matching Tdarr queue library for the available flows. Check Libraries and sync.'];
    const busy = p.nodes.reduce((sum, n) => sum + (n.busy || 0), 0);
    return ['Ready', 'Tdarr is connected for processing.' + (busy ? ` ${MQ.plural(busy,'worker')} busy. New jobs may wait.` : '') + ' Check the selected flow and file paths before a trial.', flow];
  }

  function paths(roots, libraries) {
    return html`<section class="pr-card"><header><b>Files and storage</b>${config()}</header><div>
      <p>Singularr reads the source from the library. The separate Singularr placement service handles imports. Tdarr works on queued files.</p>
      ${MQ.permits('settings') && MQ.folderRoutes?.() ? html`<a class="mq-link" href="${MQ.to('settings', null, {tab:'folders'})}">Check library folders</a>` : ''}
      ${roots.length ? roots.map(r => html`<div class="pg-path"><b>${r.id}</b>
        <span>Queue <code>${r.path || 'Missing'}</code></span><span>Cache <code>${r.cache || 'Missing'}</code></span>
        <small>${!mount(r) ? 'Fix the queue and cache paths.' :
          mapped(r, libraries)
            ? 'Tdarr reports a library under this queue. Verify the mounts below.'
            : 'No matching Tdarr library reported. Check the mapping in Libraries.'}</small></div>`)
        : html`<p>No confirmed queue roots. Review the paths in Settings.</p>`}
      <details><summary>Verify mounts and free space</summary>
        <p>Use a disposable file. In the Singularr container check that its library mount is read-only and readable by the service user. Compare the device numbers with <code>stat -Lc %d</code> on the source and queue. They must match.</p>
        <p>Use the same queue path in Singularr, Tdarr server and node. Check writable access for each service user with <code>test -w</code>. Verify the node can write its cache and the server can see the result. Check space with <code>df -h</code> on the queue, cache and output. Allow room for input, temporary files and output.</p>
        <p>These checks require access to the hosts. A matching path alone cannot verify permissions or space. Fix the mount in the deployment and recreate affected containers if needed.</p>
        <fieldset><legend>Compare device numbers here</legend>
          <label>Source <input class="mq-input" data-source inputmode="numeric" maxlength="24"></label>
          <label>Queue <input class="mq-input" data-queue inputmode="numeric" maxlength="24"></label>
          <output role="status" data-result>Enter both device numbers.</output>
        </fieldset>
      </details></div></section>`;
  }

  function guide(worker, page, flows, roots) {
    return html`<div class="pg-grid"><section class="pr-card"><header><b>1. Connect a worker</b>${settings('I have Tdarr', {role:'processing'})}</header>
      <div><p>Install Tdarr separately if you want to process files. Keep your external download client and Plex. Libraries without a processing rule can import and play normally.</p>
      <details open><summary>Installation guide</summary><ol>
      <li>Run a Tdarr server and at least one node in your stack. Point the node at that server. Manage the server and its plugins in Tdarr.</li>
      <li>In Singularr, open I have Tdarr. Use the server API address reachable from Singularr. Copy the key from Tdarr server settings into the protected credential field or deployment secret.</li>
      <li>For deployment-managed values, update the service configuration and recreate the affected container. Test the connection and enable sync. Return to ${target('Setup and guide','setup')} and recheck.</li>
      <li>Check ${target('Nodes','worker')} for an active health check slot. Review the queue mapping under ${target('Libraries','libraries')}.</li>
      </ol></details>
      ${worker ? html`<p><b>${worker.name}</b> · ${worker.lastSync ? `Last sync ${fmt.rel(worker.lastSync)}` : 'No saved sync time'} · ${page ? MQ.plural(page.nodes.length, 'node') : 'Nodes unavailable'}</p>` : ''}
      </div></section>
      ${paths(roots,page?.service?.libraries || [])}
      <section class="pr-card"><header><b>2. Check one disposable file</b>${target('Flows','flows')}</header>
        <div><p>Start with a stock health check. Choose a check-only flow, review its version, plugin compatibility and queue in the preview. Apply changes only after reviewing what will be written to Tdarr.</p>
          ${flows.length ? html`<label>Check an existing flow <select class="mq-select" data-preview><option value="">Choose a flow</option>${flows.map(f => html`<option value="${f.key}">${f.name}</option>`)}</select></label>
            <div role="status" data-preview-result></div>` : ''}
          <p>Open Files on a tracked disposable movie or episode and review its plan. A folder-only file lacks the required copy ID. Confirm the destination and start the check only when ready. Check-only keeps the source and produces no replacement.</p>
        </div></section>
      <section class="pr-card"><header><b>3. Verify the result</b>${target('History','history')}</header>
        <div><p>Follow the run in ${target('Queue','runs')}. Open its details for steps, logs, retries and output verification. If the worker disconnects, recheck the run before sending anything again.</p>
        <p>Check the output path and playback before using ${target('Rules','rules')}. Start with a preview. Required processing waits for the worker and verification. For a manager import, confirm the Radarr movie or Sonarr episode handoff in the run.</p>
      </div></section></div>`;
  }

  function bind(view, worker, flows, roots, page, report) {
    let pathIssue = '', flowIssue = '';
    const update = () => report(pathIssue || flowIssue);
    const result = $('[data-result]', view);
    const inputs = [$('[data-source]',view), $('[data-queue]',view)];
    for (const input of inputs) input.oninput = () => {
      const [a,b] = inputs.map(i => i.value.trim());
      const complete = [a,b].every(x => /^\d+$/.test(x));
      pathIssue = complete && BigInt(a) !== BigInt(b) ? 'Different devices. Move the queue to the source filesystem.' : '';
      result.textContent = pathIssue || (complete ? 'Same device. Check access and space on each host.' : 'Enter both device numbers.');
      update();
    };
    const preview = $('[data-preview]',view);
    if (!preview) return;
    const out = $('[data-preview-result]',view);
    let request = 0;
    preview.onchange = async () => {
      const current = ++request, key = preview.value;
      flowIssue = key ? 'Checking flow…' : '';
      out.textContent = flowIssue;
      update();
      if (!key || key === '.' || key === '..') return;
      const {issue, version} = await previewFlow(worker,flows.find(f => f.key === key),roots,page);
      if (current !== request || !preview.isConnected) return;
      flowIssue = issue;
      out.textContent = flowIssue || `Version ${version} matches Tdarr. Review the file plan before a trial.`;
      update();
    };
  }

  MQ.processingSetup = { get, status, guide, bind, previewFlow };
})();
