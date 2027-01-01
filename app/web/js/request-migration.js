/* Requests, "From Seerr": what came over from Seerr and is still open there. Taking the requests over is the guide
   under Settings (takeover-requests.js); this page shows its receipt: every copied request, and the reservations that
   keep someone from asking for the same twice. */
(() => {
  'use strict';
  const { $, html } = MQ;
  const { checks, get, send, put, task, report, button } = MQ.requestAdmin;
  const path = 'migrations/seerr/';
  const HELD = ['pending', 'approved', 'processing', 'available'];
  /* Of MQ.state; one that went away since is not a state of a request here. */
  const stateOf = status => (status === 'removed' ? MQ.stateDot('ended', 'Removed') : MQ.stateDot(status));

  const guide = () => (MQ.workspace?.integrations || []).find(i => i.type === 'seerr');
  function intro(cut) {
    const seerr = guide(), { portal, impact } = cut;
    const open = seerr ? html`<a class="mq-btn${impact.transfer ? '' : ' mq-btn--primary'}" href="${MQ.to('settings')}#tab=integrations&view=takeover&from=${encodeURIComponent(seerr.id)}">${impact.transfer || portal.singularrOnly ? 'Open the guide' : 'Take requests over'}</a>` : '';
    const text = !seerr && !impact.transfer ? 'Seerr is not connected. Connect it under Services to take its people, rules and requests over.'
      : impact.transfer ? portal.singularrOnly ? 'Singularr takes the requests. What came over is listed below.' : 'People, rules and requests are copied. Seerr still takes new requests.'
        : portal.singularrOnly ? 'Singularr takes the requests. Nothing was copied from Seerr.'
          : 'Seerr takes the requests. A guide copies its people, rules and requests, lets you look first, and has a way back.';
    return html`<section class="ra-section"><h2>Requests from Seerr</h2><p>${text}</p><div class="ra-actions">${open}${seerr || impact.transfer ? '' : html`<a class="mq-btn" href="${MQ.to('settings')}#tab=integrations&configure=seerr">Connect Seerr</a>`}</div></section>`;
  }

  checks.migration = async function (root, status) {
    put(root, html`<p role="status">Reading what came over…</p>`);
    let cut;
    try { cut = await get('cutover'); } catch {
      if (root.isConnected) report(status, 'This could not be read. Reload the page to try again.', true, true);
      return;
    }
    if (!root.isConnected) return;
    const id = cut.impact.transfer;
    put(root, html`${intro(cut)}${id ? html`<section class="ra-section" data-receipt></section>` : ''}`);
    if (!id) return;
    const saved = $('[data-receipt]', root);
    const [receipt, rules, rows] = await Promise.all([get(path + id), get('policies'), get(path + id + '/history?after=0')]);
    if (!root.isConnected) return;
    put(saved, html`<h2 tabindex="-1">What came over</h2>
      <p>Someone whose request is listed as held cannot ask for the same again. Release it when the work is settled.
        ${receipt.lastRevision === rules.revision ? '' : 'You changed the rules since, so going back keeps them as they are now.'}</p>
      <div data-list></div><div class="ra-actions">${button('more', 'Show more')}${button('retire', 'Release all and finish')}</div>`);
    const more = $('[data-action=more]', saved), list = $('[data-list]', saved);
    let cursor = 0;
    const add = next => {
      if (!next.length && !cursor) put(list, html`<p>No request came over.</p>`);
      for (const r of next) {
        cursor = r.requestId;
        const held = !r.releasedRevision && HELD.includes(r.status);
        list.append(MQ.el(html`<div class="ra-line"><span>${r.title || `${r.kind === 'movie' ? 'Movie' : 'Show'} ${r.tmdbId}`}${r.is4k ? ' · 4K' : ''}${r.seasons.length ? ` · ${r.seasons.length === 1 ? 'Season' : 'Seasons'} ${r.seasons.join(', ')}` : ''}<small>${[r.person, MQ.fmt.date(r.requestedAt), '#' + r.requestId].filter(Boolean).join(' · ')}</small></span>
          <span>${stateOf(r.status)}${held ? ' · Held' : ''}</span>
          ${held ? button('history/' + r.requestId + '/release', 'Release') : ''}</div>`));
      }
      more.hidden = next.length < 100;
    };
    add(rows);
    saved.onclick = e => {
      const b = e.target.closest('[data-action]');
      if (!b) return;
      task(root, b, status, async () => {
        const act = b.dataset.action;
        if (act === 'more') { add(await get(path + id + '/history?after=' + cursor)); return; }
        const all = act === 'retire';
        if (!await MQ.ask(all ? 'Release all and finish?' : 'Release this request?',
          all ? 'The rules stay. Everyone can ask for these titles again, and the guide no longer offers the way back to Seerr for them.' : 'This title can be asked for again. Nothing that is running stops.', 'Release') || !b.isConnected) return;
        const now = await get('policies');
        await send('POST', path + id + '/' + act, { revision: now.revision, confirm: true });
        await checks.migration(root, status);
        report(status, all ? 'Finished. Nothing is held any more.' : 'Released.');
      });
    };
  };
})();
