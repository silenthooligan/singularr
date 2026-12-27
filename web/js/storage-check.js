/* Storage observations from the owner API. A manager's path and the workspace's path
   describe different processes, even when the strings match. */
(() => {
  'use strict';
  const { $, fmt, html, icon } = MQ;
  const path = '/storage/preflight';
  const statuses = {
    blocked: ['Blocked', 'bad'], unknown: ['Unverified', 'warn'],
    ready: ['Ready', 'ok'], optional: ['Optional', 'mute'],
  };
  const purposes = { library: 'Import library', downloads: 'Download location', optional: 'Optional mount' };
  const number = value => Number.isFinite(value) && value >= 0;
  const observation = row => row && typeof row.library === 'string' && typeof row.observer === 'string'
    && Object.hasOwn(purposes, row.purpose) && Object.hasOwn(statuses, row.status)
    && (row.path === null || typeof row.path === 'string') && typeof row.detail === 'string'
    && (row.nextAction == null || typeof row.nextAction === 'string')
    && (row.availableBytes == null || number(row.availableBytes))
    && [row.visible, row.writable].every(v => v == null || typeof v === 'boolean');

  const capacity = bytes => fmt.size(bytes).replace(/([KMGT])B$/, '$1iB');

  function mount(host, initialBytes) {
    let downloadBytes = Number.isSafeInteger(initialBytes) && initialBytes > 0 ? initialBytes : null;
    const folderUrl = bytes => MQ.to('settings', MQ.face === 'setup' ? {from:'setup',step:'libraries'} : null, {tab:'folders', requiredBytes:bytes});
    const section = MQ.el(html`<section class="sc-panel" aria-labelledby="sc-title">
      <header><h2 id="sc-title">Storage check</h2>
        ${MQ.folderRoutes() && matchMedia('(min-width: 901px)').matches ? html`<a class="mq-link" data-storage-route href="${folderUrl(downloadBytes)}">Library folders</a>` : ''}<p>Compare the folders and free space reported by Singularr and your services before an import.</p></header>
      <form class="sc-form"><label for="sc-size">Size to import <small>(GiB, optional)</small></label>
        <div><input class="mq-input" id="sc-size" type="number" inputmode="decimal" step="any" min="0" placeholder="e.g. 4.5">
        <button type="submit" class="mq-btn">${icon('refresh', 'mq-icon--sm')}Check folders</button></div>
        ${downloadBytes === null ? '' : html`<small data-download-size>Download size: ${fmt.num(downloadBytes)} bytes</small>`}</form>
      <p role="status" class="sc-status" aria-live="polite"></p><div data-storage-results></div></section>`);
    host.replaceChildren(section);
    const form = $('form', section), size = $('#sc-size', section), button = $('button', form);
    const results = $('[data-storage-results]', section), message = $('[role=status]', section);
    if (downloadBytes !== null) size.value = String(Number((downloadBytes / 1024 ** 3).toPrecision(7)));
    let table = null;
    function show(rows) {
      if (table) { table.update(rows); return; }
      table = MQ.table(results, {
        id: 'storage-check', noun: 'folder', rows, pageSize: 12, sticky: false, mobileSort: true,
        api: 'GET /api/v1/storage/preflight', searchPlaceholder: 'Filter folders',
        sort: { key: 'status', dir: 'asc' },
        search: r => [r.library, r.path, r.observer, purposes[r.purpose], statuses[r.status][0], r.detail, r.nextAction].filter(Boolean).join(' '),
        facets: [{ key: 'status', label: 'Finding', value: r => statuses[r.status][0] },
          { key: 'purpose', label: 'Folder type', value: r => purposes[r.purpose] }],
        columns: [
          { key: 'library', label: 'Library or folder', always: true, m: 'main', td: 'c-wrap',
            render: r => html`<span class="sc-cell"><b>${r.library}</b><small>${purposes[r.purpose]}</small></span>` },
          { key: 'observer', label: 'Reported by', m: 'sub', td: 'c-wrap',
            render: r => html`<span class="sc-cell"><b>${r.observer}</b>${r.path ? html`<code>${r.path}</code>` : html`<small>Path unavailable</small>`}</span>` },
          { key: 'availableBytes', label: 'Free space', type: 'num', m: 'sub', td: 'c-wrap',
            render: r => html`<span class="sc-cell"><span>${r.availableBytes != null ? capacity(r.availableBytes) + ' free' : 'Free space unknown'}</span>
              <small>${r.visible === false ? 'Folder unavailable' : r.writable === false ? 'Read-only' : r.writable === true ? 'Writable' : r.visible === true ? 'Visible · write access unknown' : 'Access unknown'}</small></span>` },
          { key: 'status', label: 'Finding', m: 'side', width: '94px', sortValue: r => Object.keys(statuses).indexOf(r.status),
            render: r => html`<span class="sc-badge" data-tone="${statuses[r.status][1]}">${statuses[r.status][0]}</span>` },
          { key: 'detail', label: 'Details and next step', m: 'sub', td: 'c-wrap',
            render: r => html`<span class="sc-cell sc-advice">${r.detail}${r.nextAction ? html`<strong>${r.nextAction}</strong>` : ''}</span>` },
        ],
        empty: { title: 'No storage folders reported', text: 'Check the library and download folder configuration for this installation.', icon: 'disk' },
      });
    }
    const route = $('[data-storage-route]', section);
    const requiredSize = () => downloadBytes ?? (size.value !== '' ? Math.ceil(size.valueAsNumber * 1024 ** 3) : null);
    const syncRoute = () => {
      if (!route) return;
      const bytes = requiredSize();
      if (size.validity.badInput || (bytes !== null && (!Number.isSafeInteger(bytes) || bytes <= 0))) route.removeAttribute('href');
      else route.setAttribute('href', folderUrl(bytes));
    };
    async function check(e) {
      e?.preventDefault();
      if (button.disabled) return;
      const required = requiredSize();
      syncRoute();
      if (required !== null && (!Number.isSafeInteger(required) || required <= 0)) {
        size.setCustomValidity('Enter a positive file size in GiB.');
        size.reportValidity(); return;
      }
      button.disabled = true;
      message.textContent = 'Checking folders…';
      results.setAttribute('aria-busy', 'true');
      try {
        const data = await MQ.fetchJson(path + (required === null ? '' : '?requiredBytes=' + required), { timeout: 20000, tries: 1 });
        if (!section.isConnected) return;
        if (!['native','connected'].includes(data?.managementPath) || data.requiredBytes !== required
            || !Array.isArray(data.rows) || !data.rows.every(observation)) throw new Error();
        show(data.rows);
        const blocked = data.rows.filter(r => r.status === 'blocked').length;
        const unknown = data.rows.filter(r => r.status === 'unknown').length;
        message.textContent = [data.managementPath === 'native' ? 'Singularr Native' : 'Connected stack',
          required === null ? '' : capacity(required) + ' to import',
          blocked ? blocked + ' blocked' : '', unknown ? unknown + ' unverified' : ''].filter(Boolean).join(' · ');
      } catch (error) {
        if (!section.isConnected) return;
        results.replaceChildren(); table = null;
        message.textContent = error.status === 403 ? 'Your account needs Library access to check storage.' :
          'Could not verify the current storage report. Use Check folders to retry.';
      } finally {
        button.disabled = false;
        results.removeAttribute('aria-busy');
      }
    }
    form.addEventListener('submit', check);
    size.addEventListener('input', () => {
      size.setCustomValidity('');
      downloadBytes = null;
      syncRoute();
      $('[data-download-size]', form)?.remove();
    });
    check();
  }
  function available() {
    const who = MQ.caller;
    return MQ.live && (who?.kind === 'owner' || (who?.kind === 'key' && Array.isArray(who.grants)
      && who.grants.some(g => g.area === 'all' || g.area === 'library')));
  }
  MQ.storageCheck = { available, mount };
})();
