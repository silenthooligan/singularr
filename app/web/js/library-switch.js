/* One local assignment at a time. The workspace default and external automation
   are separate. Only the existing library editor can submit a change. */
(() => {
  'use strict';
  const {html, $, librarySetup: setup} = MQ;
  const service = l => l.kind === 'movie' ? 'Radarr' : 'Sonarr';
  const get = path => MQ.send('GET', path, undefined, AbortSignal.timeout(15000), {cache:'no-store'});
  const sourceOnly = (l, inventory) => setup.media(l) && !l.ownerDefined && !l.plexKey &&
    l.manager && !l.canConfigure && inventory.canCreate && MQ.permits('settings');
  const button = (l, inventory) => setup.canGuide(l,inventory) ?
    html`<button type="button" class="mq-btn mq-btn--sm lc-switch" data-switch-library="${l.id}">Switch manager</button>` :
    sourceOnly(l,inventory) ? html`<button type="button" class="mq-btn mq-btn--sm lc-switch" data-switch-library="${l.id}">Set up Singularr</button>` : '';
  const identity = (type, label, id) => [...new Set([type, label, id].filter(Boolean))].join(' · ');
  const current = (l, name) => l.manager ? identity(service(l),name(l.manager),l.manager) : setup.owner(l,name);
  const matches = (l, inventory) => {
    if (!Array.isArray(inventory?.libraries)) return false;
    const found = inventory.libraries.filter(x => x.id === l.id);
    return found?.length === 1 && ['kind','name','ownerDefined','management','manager','managerLibrary',
      'profile','plexKey','sourceLibrary','roots','canConfigure'].every(k => JSON.stringify(found[0][k]) === JSON.stringify(l[k]));
  };
  const mapping = () => html`<span>No matching profile. </span>${MQ.permits('rules') ?
    html`<a class="mq-link" href="${MQ.to('rules',null,{tab:'profiles'})}">Quality profiles</a> → Target → Manager profiles` :
    'Ask the owner to map a quality profile.'}`;
  /* Radarr's or Sonarr's own library: the guide brings what it holds along, step by step. */
  const guided = l => !!l.manager && l.management !== 'native' && !!MQ.takeover?.may();
  function compare(l) {
    if (!MQ.pathImpact?.enabled() || !l.manager || !l.managerLibrary) return;
    const section = l.plexKey ? l.sourceLibrary || (!l.ownerDefined && l.id) : null;
    MQ.pathImpact.review(null, false, {manager:l.manager, library:l.managerLibrary, selection:section ? {section} : {}});
  }
  function choose(l, inventory, name, next) {
    const separate = sourceOnly(l,inventory);
    if (!separate && !setup.canGuide(l,inventory)) return;
    const type = service(l);
    const local = l.ownerDefined && l.management === 'native';
    const picker = MQ.dialog({
      wide:true, title:(separate ? 'Set up Singularr' : 'Switch manager') + ' · ' + MQ.choiceName(l,inventory.libraries),
      body:html`<div class="lc-choice">
        <div class="lc-from"><span>Managed by</span><strong>${current(l,name)}</strong></div>
        ${separate ? html`<p>This catalog comes directly from ${type}. Create a separate library or link an available media server section. Existing titles and monitoring stay in ${type}.</p>` :
          html`<p>Choose a manager for this library. Existing files and titles stay with their original service.</p>`}
        <div class="lc-options" data-options role="status">Checking available managers…</div>
        ${guided(l) ? html`<p>To bring its titles and what you follow along, <a class="mq-link" data-guide href="${MQ.takeover.href(l.manager)}">${separate ? '' : 'switch here, then '}follow the takeover from ${current(l,name).split(' · ')[0]}</a>.</p>` : ''}
        ${!separate ? html`<p class="lc-muted">Other libraries and the workspace default stay the same.</p>` : ''}
        <a class="mq-link" href="/docs/managed-libraries" target="_blank" rel="noopener noreferrer">Guide to a library without ${type}</a>
        ${MQ.pathImpact?.enabled() && l.manager && l.managerLibrary ? html`<button type="button" class="mq-link" data-compare-library>Compare ${type} with Singularr</button>` : ''}
      </div>`,
      foot:html`<button type="button" class="mq-btn" data-close>Cancel</button>`,
    });
    $('[data-guide]',picker.el)?.addEventListener('click', () => picker.close());
    $('[data-compare-library]',picker.el)?.addEventListener('click', () => compare(l));
    const slot = $('[data-options]',picker.el);
    const go = (action, label) => html`<button type="button" class="mq-btn ${action === 'edit' ? '' : 'mq-btn--primary'}" data-target="${action}">${label}</button>`;
    const link = (href,label) => html`<a class="mq-btn" href="${href}">${label}</a>`;
    const card = (title, subtitle, description, action, active) => html`<section class="lc-option" data-current-manager="${!!active}">
      <small>${MQ.icon(title === 'Singularr' ? 'layers' : 'plug')} ${subtitle}</small><h3>${title}</h3><p>${description}</p><div>${action}</div></section>`;
    async function check() {
      const [snapshot, response] = await Promise.all([get('/libraries'),get('/libraries/options')]);
      if (!slot.isConnected) return;
      const options = response.data?.[l.kind];
      if (!snapshot.ok || !response.ok || !Array.isArray(options?.nativeProfiles) || !Array.isArray(options?.managers)) {
        slot.innerHTML = String(html`<p>Manager choices unavailable. <button type="button" class="mq-link" data-retry>Retry</button></p>`);
        $('[data-retry]',slot).onclick = () => { slot.textContent = 'Checking…'; check(); };
        return;
      }
      if (!matches(l,snapshot.data) || !snapshot.data.canCreate) {
        slot.innerHTML = String(html`<p>Library changed. <button type="button" class="mq-link">Reload libraries</button></p>`);
        $('button',slot).onclick = () => location.reload();
        return;
      }
      const managers = options.managers;
      const other = managers.some(m => m.id !== l.manager && m.profiles?.length);
      const connect = '#tab=integrations&configure=' + type.toLowerCase();
      const external = !managers.length ? link(connect,'Connect ' + type) :
        l.manager && !other ? link(connect,'Connect another ' + type) :
        managers.some(m => m.profiles?.length) ? go('connected',l.manager ? 'Change ' + type + ' instance' : 'Use ' + type) :
        mapping();
      slot.innerHTML = String(html`${card('Singularr',local ? 'Built in · Current' : 'Built in',
        'Choose a quality profile and folder here. Send downloads to an external client.',
        local ? go('edit','Edit library') : options.nativeProfiles.length ? go(separate ? 'create' : 'native',separate ? 'Create separate library' : 'Use Singularr') :
        MQ.permits('rules') ? link(MQ.to('rules',null,{tab:'profiles'}),'Set up a quality profile') : 'Ask the owner for a quality profile.',local)}
        ${!separate ? card(type,l.manager ? 'External · Current' : 'External',
          'Keep profiles, indexers and folders in ' + type + '. Use permitted actions from Singularr.',external,l.manager) : ''}`);
      for (const a of slot.querySelectorAll('a')) a.onclick = () => picker.close();
      for (const b of slot.querySelectorAll('[data-target]')) b.onclick = () => {
        picker.close();
        next(b.dataset.target);
      };
    }
    check();
  }

  // A change to monitoring or files is never part of the library assignment.
  async function review({l, name, title, from, to:choices, discovered, target, definition, profile, alive}) {
    const [snapshot, result] = await Promise.all([get('/libraries'), MQ.caller?.kind === 'owner' ? get('/setup/impact') : null]);
    if (!alive()) return false;
    if (!snapshot.ok || !matches(l,snapshot.data) || !snapshot.data.canCreate) return 'Library changed or unavailable. Reload libraries and try again.';
    const impact = result?.ok && result.data;
    const work = Array.isArray(impact?.work) && impact.work.find(w => w.library === l.id);
    const discovery = choices.mode === 'discovery';
    const destination = discovery ? discovered : choices.manager;
    const managers = [...new Set([l.manager,from.manager,destination].filter(Boolean))];
    const claims = Array.isArray(impact?.claims) && impact.claims.filter(c => managers.includes(c.manager));
    const unavailable = MQ.caller?.kind === 'owner' && (!Array.isArray(impact?.work) || !claims);
    const busy = work && (work.imports || work.activeDownloads || work.unsettledGrabs);
    const local = choices.mode === 'native';
    const label = local ? 'Singularr' : choices.mode === 'connected' ? service(l) :
      choices.mode === 'catalog' ? 'Catalog only' : 'Follow discovery';
    const next = discovery ? (destination ? identity(service(l),name(destination),destination) + ' · Discovery' : 'No matching manager · Discovery') :
      identity(label,target?.name,destination);
    const folders = local ? definition?.destinations.map(d => d.relative ? d.root.replace(/\/$/,'') + '/' + d.relative : d.root) : [];
    return new Promise(resolve => {
      let confirmed = false;
      const dialog = MQ.dialog({wide:true,title:'Review switch · ' + title,
        body:html`<div class="lc-choice">
          <div class="lc-change"><div><small>Current manager</small><strong>${current(l,name)}</strong></div>
            <span aria-hidden="true">→</span><div><small>New manager</small><strong>${next}</strong></div></div>
          <dl class="lc-summary">
            ${choices.profile ? html`<dt>${target ? 'Mapped quality profile' : 'Quality profile'}</dt><dd>${profile}</dd>` : ''}
            <dt>Imports</dt><dd>${local ? folders.map(p=>html`<code>${p}</code>`) : destination ? service(l) + ' root folders' : 'Off'}</dd>
            ${local && definition?.downloadCategory ? html`<dt>Download category</dt><dd>${definition.downloadCategory}</dd>` : ''}
            <dt>Saved in</dt><dd>Singularr · This library only</dd>
          </dl>
          <div class="lc-caution">
            <strong>${busy ? 'Finish pending work first' : 'Before switching'}</strong>
            ${busy ? html`<p>Open imports · ${work.imports} · Active downloads · ${work.activeDownloads} · Pending grabs · ${work.unsettledGrabs}</p>` :
              !Array.isArray(impact?.work) || !claims ? html`<p>${unavailable ? 'Queue check unavailable. Go back and retry.' : 'Check both queues. Pending work is checked again on save.'}</p>` :
              html`<p>No pending Singularr work recorded for this library.</p>`}
            ${claims ? claims.map(c => html`<p>${name(c.manager)} · ${c.manager} · Queue claims across all libraries · ${c.claims} · Overlapping · ${c.overlapping}</p>`) : ''}
            <p>Back up first. Check both queues and stop competing imports.</p>
          </div>
          <p>Files and existing title records stay with their original service. Each app keeps its monitoring, rules and history. Pause external automation in the original app.</p>
          ${local && MQ.pathImpact?.enabled() ? html`<p>After saving, open this Singularr library and choose <strong>Move monitoring</strong> to review choices from ${service(l)}. Keep the connection until you finish.</p>` : ''}
          <p class="lc-muted">To switch back, choose Switch manager and select the previous manager and profile.</p>
        </div>`,
        foot:html`<button type="button" class="mq-btn" data-close autofocus>Back</button>
          ${busy || unavailable ? '' : html`<button type="button" class="mq-btn mq-btn--primary" data-confirm-manager>${choices.mode === 'discovery' ? 'Use discovery defaults' : 'Switch to ' + label}</button>`}`,
        onClose:() => resolve(confirmed),
      });
      $('[data-confirm-manager]',dialog.el)?.addEventListener('click', () => { confirmed = true; dialog.close(); });
    });
  }
  MQ.librarySwitch = {button,choose,review,mapping};
})();
