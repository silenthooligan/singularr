/* The browser reads only the reduced export. Never submit raw settings or account pages. */
(() => {
  'use strict';
  const { html, $, $$, raw } = MQ;
  const { checks, get, send, put, task, report, button, link, describe } = MQ.requestAdmin;
  const path = 'migrations/seerr/';
  const notes = {
    duplicateOrInvalidUser:'Correct duplicate or invalid Seerr user numbers.',
    duplicatePlex:'One Plex account is linked more than once. Resolve the duplicate first.',
    invalidReplacement:'Verify which Plex accounts have existing rules to replace.',
    invalidBridgeExemptionsOrLimit:'Check the season cap and exempt Seerr user numbers.',
    bridgeSeasonLimit:'Apply the imported limit to eligible HD season requests. Automatic series, 4K and exempt viewers bypass this cap.',
    approvePendingHdSeasons:'Automatically approve pending HD seasons that fit. Decline the rest.',
    administratorDefaults:'Choose household defaults without administrator permissions.',
    otherDefaultPermissions:'Some default permissions have no approval equivalent.',
    replaceHouseholdDefaults:'Change household defaults, including future viewers and anyone inheriting them.',
    identityMismatch:'Plex and Seerr numbers disagree with the saved sync. Reconcile the accounts.',
    skipUnlinked:'Skip members without a verified Plex account number.',
    retainInheritedAccessSeparately:'Keep access for linked viewers under People before disconnecting Seerr.',
    verifyPlexAdmission:'Check access under Portal settings. Rules alone cannot grant access.',
    blockedViewer:'Review blocked viewers. Portal access stays separate from approval settings.',
    administratorsRequireReview:'Imported administrators require manual approval and receive no owner privileges.',
    unsupportedPermissions:'Review the unmapped permission flags below.',
    reviewWatchlists:'Check watchlists separately. No subscriptions will be created.',
    verifyRecipientsAgain:'Verify email recipients again. No notification addresses will be copied.',
    reviewIssueAccess:'Review issue permissions separately. No issue management rights will be granted.',
    keepPersonalSettings:'Keep existing personal settings for viewers marked as skipped.',
    blockedViewerHasLocalRules:'A selected block conflicts with personal rules. Explicitly replace that account in the file.',
    exactEpisodesOff:'Exact episodes start disabled for imported accounts.',
    noMappedAccounts:'No eligible accounts to import. Review account numbers and existing exceptions.',
    unsupportedPolicy:'The selected quotas, limits or assignments are unsupported. Check the file.',
    transferAlreadyActive:'Finish the earlier transfer using its receipt before applying another.',
    enableHouseholdRules:'Enable household policies at apply. Automatic approval can start downloads.',
    cannotDisableActiveRules:'Household policies are already active. Prepare a file with activation enabled.',
    incompleteExport:'Some synced users are absent from the file. Check the source count.',
    finishUnmatchedRequests:'Resolve unfinished requests with unknown owners or incomplete scope in Seerr, then sync again.',
    leaveInFlightWithSeerr:'Leave unfinished deliveries with Seerr. Keep their reservations until you reconcile them.',
    skipUnmatchedHistory:'Skip history that cannot be matched safely.',
    noSyncedHistory:'No synced history. Check the old queue and reconcile unfinished requests first.',
  };
  function reducedFile(input) {
    const safe = (o, keys) => {
      if (!o || typeof o !== 'object' || Array.isArray(o) || Object.keys(o).some(k => !keys.split(' ').includes(k))) throw new Error();
    };
    const numeric = (o, flags = []) => {
      for (const [key, value] of Object.entries(o)) {
        if (flags.includes(key) ? typeof value !== 'boolean' : value != null && !Number.isSafeInteger(value)) throw new Error();
      }
    };
    const numbers = list => Array.isArray(list) && list.every(Number.isSafeInteger);
    safe(input, 'export enable samples');
    const e = input.export;
    safe(e,'version defaultPermissions defaultQuotas users bridge useDefaults replace');
    if (e.version !== 1 || !Number.isSafeInteger(e.defaultPermissions) || !Array.isArray(e.users) ||
      typeof input.enable !== 'boolean' || typeof e.useDefaults !== 'boolean' || !numbers(e.replace)) throw new Error();
    safe(e.defaultQuotas,'movie tv');
    for (const q of [e.defaultQuotas.movie,e.defaultQuotas.tv]) { safe(q,'quotaLimit quotaDays'); numeric(q); }
    if (e.bridge) {
      safe(e.bridge,'seasonsPerShow exemptUsers approvePending');
      if (!numbers(e.bridge.exemptUsers) || typeof e.bridge.approvePending !== 'boolean' ||
        !Number.isSafeInteger(e.bridge.seasonsPerShow)) throw new Error();
    } else if (e.bridge != null) throw new Error();
    for (const u of e.users) {
      safe(u,'id plexId permissions movieQuotaLimit movieQuotaDays tvQuotaLimit tvQuotaDays blocked notifications watchlist');
      numeric(u,['blocked','notifications','watchlist']);
    }
    if (!Array.isArray(input.samples)) throw new Error();
    for (const s of input.samples) {
      safe(s,'plexAccountId admission at media quality seasons episodeNumber');
      if (s.admission !== 'individual' || !/^[1-9]\d{0,18}$/.test(s.plexAccountId) || typeof s.plexAccountId !== 'string' ||
        !['movie','seasons','episode'].includes(s.media) || !['hd','4k'].includes(s.quality) ||
        typeof s.at !== 'string' || !/^\d{4}-\d\d-\d\dT[\d:+.Z-]+$/.test(s.at) ||
        (s.seasons != null && !numbers(s.seasons)) || (s.episodeNumber != null && !Number.isSafeInteger(s.episodeNumber))) throw new Error();
    }
    return input;
  }
  function limits(r) {
    if (!r) return '';
    const action = key => ({ automatic:'Automatic', deny:'Blocked', review:'Owner review' })[r[key]] || 'Inherit';
    const quota = q => !q ? 'Inherit' : q.limit ? q.limit + ' in ' + q.days + ' days' : 'Unlimited';
    const cap = n => n == null ? 'Inherit' : n || 'Unlimited';
    return html`<div class="ra-policy-facts">
      <span>Movies · ${action('movies')} / 4K ${action('movies4k')}</span>
      <span>Seasons · ${action('seasons')} / 4K ${action('seasons4k')}</span>
      <span>Episodes · ${action('episodes')} / 4K ${action('episodes4k')}</span>
      <span>Movies · ${quota(r.movieQuota)}</span><span>Seasons · ${quota(r.seasonQuota)}</span>
      <span>Per show · ${cap(r.seasonsPerShow)} / 4K ${cap(r.seasonsPerShow4k)}</span></div>`;
  }
  function mappings(plan,input) {
    return html`<h3>Account mapping and exceptions</h3>
      ${input.export.useDefaults ? html`<h3>New household defaults</h3>${limits(plan.policy.defaults)}` : ''}
      <div class="ra-scroll">${plan.members.map(m => html`<article class="ra-account">
        <h3>Seerr ${m.user} · Plex ${m.account || 'unlinked'} · ${m.included ? m.group || 'Individual rules' : 'Skipped'}
          ${input.export.replace.some(id => String(id) === m.account) ? ' · Replace personal settings' : ''}</h3>
        <p>${m.membership}${m.exempt ? ' · Exempt' : ''}${m.unsupportedPermissions ? ' · Unmapped flags ' + m.unsupportedPermissions : ''}</p>
        <div class="ra-grid3">${[['Seerr permissions',m.seerr],['Saved rules',m.previous],['Proposed',m.proposed]]
          .map(([name,r]) => html`<div><b>${name}</b>${limits(r)}</div>`)}</div></article>`)}</div>`;
  }
  checks.migration = function (root, status) {
    put(root, html`<section class="ra-section"><h2>Move requests from Seerr</h2>
      <p>Keep Seerr running while you compare. Applying a transfer leaves sign-in, portal routing and existing downloads alone.</p>
      <ol class="ra-grid3 ra-steps"><li><b>Prepare a private file</b><p>Back up Singularr. Run the offline helper using saved settings and all user pages.</p></li>
        <li><b>Compare the rules</b><p>Check people, seasons, approvals and in-flight work. Confirm only changes you understand.</p></li>
        <li><b>Test and switch</b><p>Test policies, check delivery and keep viewer access. Switch the service in <a class="mq-link" href="#tab=portal">Portal settings</a>.</p></li></ol>
      <details><summary>Prepare the file on your computer</summary>
        <p>Use a private folder. Supply local settings.json and complete user pages from GET /api/v1/user. Only the reduced preview belongs here.</p>
        <code>python tools/prepare_seerr_import.py --settings settings.json --users users.json --output preview.json</code>
        <p>For a two-season pending HD approval rule, add <code>--bridge-limit 2 --approve-pending</code>. To exempt one Seerr user add <code>--exempt-user 1</code> with their actual number. See docs/household-requests.md for replacements and recovery.</p>
      </details>
      <form data-prepare class="ra-inline"><label>Reduced preview file<input type="file" accept=".json,application/json" required></label>
        <button class="mq-btn mq-btn--primary">Preview transfer</button></form>
      <p>Never select settings.json, tokens or raw user pages. Exact account numbers are required.</p>
    </section>
    <section data-plan hidden class="ra-section"></section>
    <section class="ra-section"><h2>Recover a transfer</h2>
      <form data-open class="ra-inline"><label>Transfer number<input name="receipt" class="mq-input" type="number" min="1" required></label>
        <button class="mq-btn">Open receipt</button></form><div data-receipt></div></section>`);
    const prepare = $('[data-prepare]', root), panel = $('[data-plan]', root), saved = $('[data-receipt]', root);
    const field = $('input[type=file]', prepare), find = $('[data-open]', root);
    const clear = () => { panel.hidden = true; panel.replaceChildren(); };
    field.onchange = clear;
    const show = async id => {
      const [receipt, current, rows] = await Promise.all([get(path + id),get('policies'),get(path + id + '/history?after=0')]);
      if (!root.isConnected) return;
      const closed = receipt.revertedRevision != null;
      const changed = current.revision !== receipt.lastRevision;
      put(saved, html`<h3 tabindex="-1">Transfer #${id} · ${closed ? receipt.keptPolicy ? 'Ended with current rules' : 'Rolled back' : 'Open'}</h3>
        <p>Applied at revision ${receipt.appliedRevision}. Current policy revision ${current.revision}.
        ${changed && !closed ? 'Later edits prevent automatic rollback. End the transfer to keep current settings.' : ''}</p>
        <p>Ending a transfer releases imported reservations for future requests. Confirm the old queue is settled.
        Audit records, account numbers and copied history remain private on this server.</p>
        ${closed ? '' : html`<div class="ra-actions">${changed ? '' : button('rollback','Restore previous rules')}
          ${button('retire','End transfer and keep rules')}</div>`}
        <h3>Previous requests</h3><div data-list></div>${button('more','More history')}`);
      const more = $('[data-action=more]', saved);
      let cursor = 0;
      const add = list => {
        const history = $('[data-list]',saved);
        if (!list.length && !cursor) put(history, html`<p>No matching synced requests.</p>`);
        for (const item of list) {
          cursor = item.requestId;
          const action = !closed && !item.releasedRevision && ['pending','approved','processing','available'].includes(item.status);
          history.append(MQ.el(html`<div class="ra-line"><span>#${item.requestId} · ${item.kind} ${item.tmdbId} · ${item.is4k ? '4K' : 'HD'}
            ${item.seasons.length ? ' · Seasons ' + item.seasons.join(', ') : ''}</span>
            <span>${item.releasedRevision ? 'Released' : item.status}</span>
            ${action ? button('history/' + item.requestId + '/release', 'Release reservation') : ''}</div>`));
        }
        more.hidden = list.length < 100;
      };
      add(rows);
      saved.onclick = e => {
        const control = e.target.closest('[data-action]');
        if (!control) return;
        task(root, control, status, async () => {
          const action = control.dataset.action;
          if (action === 'more') { add(await get(path + id + '/history?after=' + cursor)); return; }
          const text = action === 'rollback' ? 'Restore earlier rules and release all imported reservations.' :
            action === 'retire' ? 'Keep current rules and release all imported reservations.' : 'Release only this reservation.';
          if (!await MQ.ask(control.textContent + '?',text + ' This can allow new downloads. Existing work will continue.', 'Confirm') || !control.isConnected) return;
          await send('POST', path + id + '/' + action, {revision:current.revision, confirm:true});
          clear();
          await show(id);
          report(status, 'The transfer has been updated.');
        });
      };
      $('h3', saved).focus();
    };
    find.onsubmit = e => {
      e.preventDefault();
      task(root,$('button',find),status,() => show(Number(find.elements.receipt.value)));
    };
    prepare.onsubmit = e => {
      e.preventDefault();
      task(root,$('button',prepare),status,async () => {
        clear();
        const file = field.files[0];
        let input;
        try {
          if (file.size > 2 * 1024 * 1024) throw new Error();
          input = reducedFile(JSON.parse(await file.text()));
        } catch { throw new Error('Use a reduced preview.json from the offline helper. This file was not uploaded.'); }
        if (!root.isConnected || field.files[0] !== file) return;
        const view = await send('POST',path + 'preview',input);
        if (!root.isConnected || field.files[0] !== file) return;
        report(status,'');
        const plan = view.plan;
        const enabled = view.enable ? 'Enforce on apply' : 'Stage with enforcement off';
        panel.hidden = false;
        put(panel, html`<h2 tabindex="-1">Compare settings</h2>
          <p>${enabled} · ${plan.members.filter(m => m.included).length} of ${plan.members.length} included · ${MQ.plural(view.history, 'history row')} · ${view.inFlight} unfinished · ${view.unmatchedHistory} unmatched</p>
          ${plan.blockers.map(k => html`<p class="ra-warn">${notes[k] || k}</p>`)}
          ${view.unmatchedInFlight?.length ? html`<p>Finish Seerr requests ${view.unmatchedInFlight.join(', ')} first.</p>` : ''}
          ${view.active ? html`<p>Open transfer #${view.active} below to review your options.</p>` : ''}
          ${mappings(plan,input)}
          <p>Saved policies are ${view.currentlyEnabled ? 'active' : 'off'}. These examples assume an invited viewer and no previous usage. They do not check actual access.</p>
          ${view.samples.map((row,i) => html`<h3>Plex ${row.account} · ${input.samples[i].media} · ${input.samples[i].quality.toUpperCase()}</h3>
            <div class="ra-grid3">${[['Seerr permissions',row.seerr],['Saved rules',row.previous],['Proposed',row.proposed]]
              .map(([title,d]) => html`<div><b>${title}</b>${describe(d)}</div>`)}</div>`)}
          <h3>Check every difference before applying</h3>
          ${plan.warnings.map(k => html`<label class="ra-check"><input type="checkbox" value="${k}">${notes[k] || k}</label>`)}
          <button type="button" class="mq-btn mq-btn--primary" disabled>Apply transfer</button>`);
        if (view.active) find.elements.receipt.value = view.active;
        $('h2', panel).focus();
        const apply = $('button',panel);
        const ready = () => !plan.blockers.length && !panel.querySelector('input:not(:checked)');
        panel.onchange = () => { apply.disabled = !ready(); };
        panel.onchange();
        apply.onclick = () => task(root,apply,status,async () => {
          if (!ready() || !await MQ.ask('Apply these rules?',enabled + '. The portal and existing downloads stay as they are.', 'Apply transfer')) return;
          if (!apply.isConnected || !ready() || field.files[0] !== file) return;
          const result = await send('POST',path + 'apply',{input,previewHash:view.previewHash,revision:view.revision,acknowledge:plan.warnings,confirm:true});
          if (!root.isConnected) return;
          clear(); prepare.reset();
          find.elements.receipt.value = result.id;
          report(status, 'Transfer #' + result.id + ' saved. Keep this number for recovery.');
          await show(result.id);
        });
      });
    };
  };
})();
