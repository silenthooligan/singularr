/* Desktop library setup uses the same editor, permissions and revision checks as Settings.
   A section name, manager or folder can be shared by different libraries. */
(() => {
  'use strict';
  const { $, html, fmt } = MQ;
  const desktop = () => MQ.live && matchMedia('(min-width: 901px)').matches;
  const media = l => desktop() && ['movie', 'show'].includes(l?.kind);
  const eligible = l => media(l) && (l.ownerDefined || !!l.plexKey);
  const canGuide = (l, inventory) => eligible(l) && l.canConfigure && inventory.canCreate && MQ.permits('settings');
  const label = l => l.ownerDefined && l.management === 'native' ? 'Edit library' : 'Use Singularr';
  const managerName = (l,name) => {
    const label = name(l.manager) || l.manager;
    if (!media(l)) return label;
    const type = l.kind === 'movie' ? 'Radarr' : 'Sonarr';
    return label.toLowerCase() === type.toLowerCase() ? type : `${type} · ${label}`;
  };
  const owner = (l, name) => l.management === 'native' ? (l.ownerDefined ? 'Singularr' : 'Singularr · setup incomplete')
    : l.management === 'catalog' ? 'Catalog only' : l.manager ? managerName(l, name) : 'Unassigned';
  const get = path => MQ.send('GET', path, undefined, AbortSignal.timeout(20000), {cache:'no-store'});
  const route = id => '/libraries/' + encodeURIComponent(id);
  const key = b => b && JSON.stringify([b.source, b.machine, b.section, b.kind]);
  const exact = rows => rows?.length === 1 ? rows[0] : null;
  const report = async l => {
    const r = await get('/libraries/readiness');
    if (!r.ok) return null;
    return exact(r.data?.records?.filter(row => row.identity !== 'archived' && row.kind === l.kind &&
      (l.ownerDefined ? row.definitionId === l.id : row.sourceLibrary === l.id)));
  };
  const changed = 'This library or its Plex link changed. Reload Libraries and check the server and section.';
  const stale = row => row?.discovery?.state === 'stale' ? row.discovery.next || changed : '';
  const conflict = message => MQ.dialog({title: 'Check the library', body: html`<p>${message || changed}</p>`,
    foot: html`<button type="button" class="mq-btn" data-close>Close</button><button type="button" class="mq-btn mq-btn--primary" data-reload-libraries>Reload libraries</button>`});
  const load = async (l, inventory) => {
    if (!canGuide(l, inventory)) return null;
    const [row, options] = await Promise.all([report(l), get('/libraries/options')]);
    if (!options.ok || !row || !['active', 'sectionOnly'].includes(row.identity)) return null;
    if (stale(row)) return {error:stale(row)};
    const linked = row.link === 'matched';
    let section;
    const binding = row.observed;
    if (linked) {
      if (!binding?.machine || !binding.source || !binding.section || binding.kind !== l.kind ||
          binding.section !== l.plexKey || row.sourceLibrary !== (l.ownerDefined ? l.sourceLibrary : l.id)) return null;
      const source = exact(options.data.plexSources.filter(o => key(o.binding) === key(binding)));
      if (!source || (source.linkedLibrary || null) !== (row.definitionId || null)) return null;
      const result = await get(route(row.sourceLibrary) + '/configuration');
      if (!result.ok || key(result.data?.binding) !== key(binding) || !Number.isSafeInteger(result.data.revision)) return null;
      section = result.data;
    } else if (!l.ownerDefined || l.plexKey || row.link !== 'unbound') return null;
    if (row.identity === 'sectionOnly') {
      if (l.ownerDefined || row.definitionId || !section) return null;
      const c = section.choices;
      return {options, row, section, choices: {...c, displayName: c.displayName || section.observedName}};
    }
    const target = exact(inventory.libraries.filter(x => x.id === row.definitionId));
    if (!target?.ownerDefined || !canGuide(target, inventory) || target.kind !== l.kind) return null;
    const result = await get(route(target.id));
    const saved = result.data;
    if (!result.ok || saved.archived || saved.revision !== row.revision || saved.definition.kind !== l.kind ||
        (key(saved.definition.plexSource) || null) !== (key(binding) || null)) return null;
    return {target, options, row, section, result, choices: saved.definition.choices};
  };
  /* Recheck before submit for immediate feedback. The same source expectation
     travels with the save for enforcement while the server holds its lock. */
  const verify = async guide => {
    const row = await report(guide.source);
    if (stale(row)) return stale(row);
    if (!row || row.identity !== guide.row.identity || row.link !== guide.row.link ||
        row.definitionId !== guide.row.definitionId || row.revision !== guide.row.revision ||
        row.sourceLibrary !== guide.row.sourceLibrary || key(row.observed) !== key(guide.row.observed)) return changed;
    if (!guide.section) return '';
    const result = await get(route(row.sourceLibrary) + '/configuration');
    return result.ok && result.data?.revision === guide.section.revision && key(result.data.binding) === key(row.observed) ? '' : changed;
  };
  const expectation = guide => guide?.section ? '?' + new URLSearchParams({
    sourceLibrary:guide.row.sourceLibrary, sourceRevision:guide.section.revision,
  }) : '';
  const checks = async (host, l, name) => {
    host.textContent = 'Checking this library…';
    const row = await report(l);
    if (!host.isConnected) return;
    if (!row) {
      host.innerHTML = String(html`Library checks unavailable. <button type="button" class="mq-btn mq-btn--sm" data-retry-readiness>Retry</button>`);
      $('[data-retry-readiness]', host).onclick = () => checks(host, l, name);
      return;
    }
    const catalog = row.observed ? `${name(row.observed.source)} · Section ${row.observed.section}` :
      ({ unbound: 'No Plex section linked', ambiguous: 'More than one matching section', missing: 'Section missing' }[row.link] || 'Section unverified');
    const steps = [['Search', row.search], ['Download · Torrent', row.submission?.torrent],
      ['Download · Usenet', row.submission?.usenet], ['Import', row.import], ['Plex confirmation', row.discovery]];
    host.innerHTML = String(html`<div><b>Catalog source</b><span>${catalog}</span></div>
      ${steps.map(([title, step]) => html`<div><b>${title}</b><span data-state="${step?.state || 'unknown'}">${fmt.cap(step?.state || 'unknown')}</span>
        ${step?.next ? html`<small>${step.next}</small>` : ''}</div>`)}`);
  };
  MQ.librarySetup = {desktop, media, eligible, canGuide, label, owner, load, verify, expectation, checks, conflict, key};
})();
