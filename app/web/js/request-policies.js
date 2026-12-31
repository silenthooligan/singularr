/* Household rules, inheritance and the server-side simulator. */
(() => {
  'use strict';
  const { html, $, $$, raw } = MQ;
  const { checks, get, send, put, task, report, button, option } = MQ.requestAdmin;
  const types = [['movies', 'Movies'], ['seasons', 'Seasons'], ['episodes', 'Episodes']];
  const labels = { review:'Ask for approval', automatic:'Approve automatically', deny:'Do not allow' };
  const reasons = {
    blocked:'This viewer is blocked.', admissionRequired:'This viewer needs access first.',
    seerrManaged:'Seerr decides for this viewer.', disabled:'This type of request is disabled.',
    alreadyHeld:'Some seasons are already reserved.', importedReservation:'The old queue covers this selection.',
    seasonLimit:'The limit for this show applies.', rollingLimit:'The rolling quota applies.',
    sameSeason:'An existing reservation covers this episode.', manualReview:'An owner decides.',
    automaticApproval:'No owner review needed.',
  };
  function describe(d) {
    if (!d) return html`<span>Unmatched</span>`;
    return html`<div class="ra-decision" data-result="${d.verdict}">
      <b>${({automatic:'Automatic approval', review:'Owner review', decline:'Declined', external:'Handled by Seerr'})[d.verdict]}</b>
      ${d.keptSeasons?.length ? html`<span>Keep seasons ${d.keptSeasons.join(', ')}</span>` : ''}
      ${d.declinedSeasons?.length ? html`<span>Decline seasons ${d.declinedSeasons.join(', ')}</span>` : ''}
      <span>${d.reasons.map(r => reasons[r] || r).join(' ')}</span>
      <small>${d.remainingAfter == null ? 'No rolling limit' : d.remainingAfter + ' remaining after this request'}
        · ${d.charge} charged · ${d.actionSource === 'builtIn' ? 'Built-in rule' : d.actionSource + ' rule'}</small></div>`;
  }
  MQ.requestAdmin.describe = describe;
  const fields = [...types.flatMap(([key]) => [key, key + '4k']), 'seasonQuota','movieQuota','seasonsPerShow','seasonsPerShow4k'];
  const empty = () => Object.fromEntries(fields.map(k => [k, null]));
  const numeric = (name, title, n, max, placeholder = '', min = 0) => html`<label>${title}
    <input class="mq-input" name="${name}" type="number" min="${min}" max="${max}" step="1" value="${n ?? ''}" placeholder="${placeholder}"></label>`;
  function parseList(text) {
    if (!text.trim()) return [];
    const chunks = text.trim().split(/[,\s]+/);
    if (!chunks.every(c => /^\d{1,5}$/.test(c))) throw new Error('Enter season numbers separated by commas.');
    return chunks.map(Number);
  }
  let draft = null;
  MQ.requestAdmin.discardPolicy = () => { draft = null; };
  addEventListener('beforeunload', e => { if (draft) { e.preventDefault(); e.returnValue = ''; } });
  checks.policies = async function (root, status) {
    const [baseline, viewers, route] = await Promise.all([get('policies'), get('viewers'), get('viewers/policy')]);
    if (!root.isConnected) return;
    const restored = draft;
    if (restored) {
      if (restored.revision !== baseline.revision) {
        report(status,'Your draft is from an earlier revision. Refresh to review the latest rules before saving.',true);
      } else report(status,'Unsaved policy draft restored.');
    }
    const policy = structuredClone(restored?.policy || baseline.policy);
    policy.viewers ||= [];
    policy.groups ||= [];
    const accounts = new Map(viewers.map(v => [v.plexAccountId, v]));
    const ids = new Set([...accounts.keys(), ...policy.viewers.map(v => v.plexAccountId)]);
    const accountLabel = id => {
      const v = accounts.get(id);
      return v ? v.displayName + ' · ' + id + (!v.allowed ? ' · Blocked' : '') : 'Plex ' + id + ' · Check access';
    };
    const find = id => policy.viewers.find(v => v.plexAccountId === id);
    const group = id => policy.groups.find(g => g.id === id);
    put(root, html`<section class="ra-section ra-policy-bar">
      <div><h2>Household policies</h2><p>${baseline.enabled ? 'Active for Singularr requests.' : 'Off. Individual approval settings apply until you enable these rules.'}
      ${route.singularrOnly ? '' : ' Seerr decides for linked viewers.'} A block always wins.</p></div>
      <label class="ra-check"><input type="checkbox" data-enable${raw(baseline.enabled ? ' checked' : '')}>Use household policies</label></section>
      <div class="ra-policy-grid">
        <form class="ra-section" data-editor>
          <div class="ra-inline"><label>Edit rules for<select name="scope" class="mq-input"></select></label>
            ${button('group','New group')}</div>
          <div class="ra-inline" data-group-form hidden>
            <label>Group name<input class="mq-input" name="newName" maxlength="80" autocomplete="off"></label>
            ${button('add','Create group')}${button('cancel','Cancel')}</div>
          <div data-fields></div>
          <div class="ra-save"><span data-dirty></span><button type="submit" class="mq-btn mq-btn--primary" disabled>Review changes</button></div>
        </form>
        <form class="ra-section ra-sim" data-sim><h2>Test a request</h2>
          <p>Try the draft rules with example usage. No title will be added.</p>
          <label>Test as<select name="viewer" class="mq-input">${option('', 'Example invited viewer')}
            ${[...ids].map(id => option(id, accountLabel(id)))}</select></label>
          <div class="ra-grid2"><label>Request<select class="mq-input" name="media">
            ${option('movie','Movie')}${option('seasons','Seasons')}${option('episode','Episode')}</select></label>
            <label>Quality<select class="mq-input" name="quality">${option('hd','HD')}${option('4k','4K')}</select></label></div>
          <div data-show hidden><label>Seasons<input name="seasons" class="mq-input" value="1, 2, 3" maxlength="600"></label>
            <label>Already held for this show<input name="held" class="mq-input" placeholder="None" maxlength="600"></label></div>
          <div data-episode hidden>${numeric('episode','Episode number',1,100000,'',1)}</div>
          ${numeric('usage','Earlier charges in this window',0,10000)}
          <button type="submit" class="mq-btn">Test draft</button>
          <div data-result-box role="status">Choose a scenario to see how the decision is made.</div>
        </form>
      </div>`);
    const editor = $('[data-editor]', root), form = $('[data-sim]', root);
    const scope = editor.elements.scope, enabled = $('[data-enable]', root), host = $('[data-fields]', root);
    const outcome = $('[data-result-box]', form), save = $('button[type=submit]', editor);
    if (restored) enabled.checked = restored.enabled;
    let generation = 0;
    const invalidate = () => { generation++; outcome.textContent = 'Test the current draft to see the decision.'; };
    function dirty() {
      invalidate();
      const changed = JSON.stringify(policy) !== JSON.stringify(baseline.policy) || enabled.checked !== baseline.enabled;
      draft = changed ? { revision:restored?.revision ?? baseline.revision, enabled:enabled.checked, scope:scope.value, policy } : null;
      if (changed) root.parentElement.dataset.dirty = 'true';
      else delete root.parentElement.dataset.dirty;
      save.disabled = !changed || (draft && draft.revision !== baseline.revision);
      $('[data-dirty]', editor).textContent = changed ? 'Unsaved changes' : 'Saved revision ' + baseline.revision;
    }
    enabled.onchange = dirty;
    function choices(selected) {
      put(scope, html`${option('default','Household defaults', selected === 'default')}
        <optgroup label="Groups">${policy.groups.map(g => option('g:' + g.id, g.name, selected === 'g:' + g.id))}</optgroup>
        <optgroup label="Viewers">${[...ids].map(id => option('v:' + id, accountLabel(id), selected === 'v:' + id))}</optgroup>`);
      render();
    }
    function render() {
      const id = scope.value.slice(2), individual = scope.value.startsWith('v:'), shared = scope.value.startsWith('g:');
      const v = individual && find(id), g = group(shared ? id : v?.groupId);
      const rules = individual ? v?.rules || empty() : shared ? g.rules : policy.defaults;
      const layers = [individual && g?.rules, (individual || shared) && policy.defaults].filter(Boolean);
      const inherited = key => layers.find(l => l[key] != null)?.[key];
      const source = individual && g ? g.name + ', then household defaults' : individual || shared ? 'household defaults' : 'built-in rules';
      const action = (key,title,uhd) => {
        const fallback = inherited(key) || (uhd ? 'deny' : 'review');
        return html`<select name="${key}" aria-label="${title} ${uhd ? '4K' : 'HD'}" class="mq-input">
          ${option('', 'Inherit · ' + labels[fallback], rules[key] == null)}
          ${Object.entries(labels).map(([value,text]) => option(value,text,rules[key] === value))}</select>`;
      };
      const quota = (key, label) => {
        const q = rules[key], base = inherited(key);
        return html`<div class="ra-grid2">${numeric(key,label,q?.limit,10000,base?.limit ? 'Inherit ' + base.limit : 'Unlimited')}
          ${numeric(key + 'Days','Days',q?.days,365,String(base?.days || 7),1)}</div>`;
      };
      const cap = inherited('seasonsPerShow') ?? 2;
      const uhdCap = rules.seasonsPerShow ?? layers.map(l => l.seasonsPerShow4k ?? l.seasonsPerShow).find(x => x != null) ?? 2;
      put(host, html`${individual ? html`<label>Member of<select class="mq-input" name="assignment">
        ${option('','No group',!v?.groupId)}${policy.groups.map(x => option(x.id,x.name,v?.groupId === x.id))}</select></label>
        ${!accounts.get(id)?.allowed ? html`<p>Check viewer access. These rules cannot grant sign-in.</p>` : ''}` : ''}
        <p>Empty fields inherit from ${source}. An individual rule takes priority over a group.</p>
        <div class="ra-matrix"><span>Request</span><b>HD</b><b>4K</b>
          ${types.map(([key,title]) => html`<strong>${title}</strong>${action(key,title,false)}${action(key + '4k',title,true)}`)}</div>
        <h3>Limits per viewer</h3><p>Use 0 for unlimited. Each season counts once, even for several episodes.</p>
        ${quota('movieQuota','Movies per window')}${quota('seasonQuota','Seasons per window')}
        <div class="ra-grid2">${numeric('seasonsPerShow','Seasons per show',rules.seasonsPerShow,100,cap ? 'Inherit ' + cap : 'Unlimited')}
          ${numeric('seasonsPerShow4k','4K seasons per show',rules.seasonsPerShow4k,100,uhdCap ? 'Inherit ' + uhdCap : 'Unlimited')}</div>
        ${individual || shared ? button('reset', individual ? 'Remove personal settings' : 'Delete group') : ''}`);
      function update(e) {
        const input = e.target, key = input.name;
        if (!key) return;
        if (individual && !find(id)) policy.viewers.push({ plexAccountId:id, groupId:null, rules });
        if (key === 'assignment') {
          find(id).groupId = input.value || null;
          render();
          editor.elements.assignment.focus();
        } else if (key.includes('Quota')) {
          const k = key.replace(/Days$/, ''), limit = editor.elements[k], days = editor.elements[k + 'Days'];
          if (!limit.value && key === k) days.value = '';
          if (days.value && !limit.value) limit.value = String(inherited(k)?.limit ?? 0);
          rules[k] = limit.value ? { limit:Number(limit.value), days:Number(days.value || inherited(k)?.days || 7) } : null;
        } else rules[key] = input.value === '' ? null : input.type === 'number' ? Number(input.value) : input.value;
        if (key === 'seasonsPerShow') {
          const value = rules.seasonsPerShow ?? layers.map(l => l.seasonsPerShow4k ?? l.seasonsPerShow).find(x => x != null) ?? 2;
          editor.elements.seasonsPerShow4k.placeholder = value ? 'Inherit ' + value : 'Unlimited';
        }
        dirty();
      }
      host.oninput = update;
      const remove = $('[data-action=reset]', host);
      if (remove) remove.onclick = async () => {
        if (shared && policy.viewers.some(x => x.groupId === id)) {
          report(status, 'Move all members to another group or choose No group first.', true);
          return;
        }
        if (!await MQ.ask(remove.textContent + '?','The draft will inherit household defaults. Review it before saving.',remove.textContent) || !remove.isConnected) return;
        if (shared) policy.groups = policy.groups.filter(x => x.id !== id);
        else policy.viewers = policy.viewers.filter(x => x.plexAccountId !== id);
        choices('default'); dirty(); scope.focus();
      };
      form.elements.viewer.value = individual ? id : '';
      invalidate();
    }
    scope.onchange = render;
    const newGroup = $('[data-group-form]', editor);
    $('[data-action=group]', editor).onclick = () => { newGroup.hidden = false; editor.elements.newName.focus(); };
    $('[data-action=cancel]', editor).onclick = () => { newGroup.hidden = true; scope.focus(); };
    $('[data-action=add]', editor).onclick = () => {
      const name = editor.elements.newName.value.trim();
      if (!name || policy.groups.some(g => g.name.toLowerCase() === name.toLowerCase())) {
        report(status, 'Choose a unique group name.', true); return;
      }
      const id = 'group-' + MQ.newRequestKey();
      policy.groups.push({ id, name, rules:empty() });
      newGroup.hidden = true; editor.elements.newName.value = '';
      choices('g:' + id); dirty(); scope.focus();
    };
    choices(restored?.scope || 'default');
    dirty();

    const media = form.elements.media;
    media.onchange = () => {
      $('[data-show]', form).hidden = media.value === 'movie';
      $('[data-episode]', form).hidden = media.value !== 'episode';
      form.elements.seasons.value = media.value === 'episode' ? '1' : '1, 2, 3';
    };
    form.oninput = invalidate;
    form.onsubmit = e => {
      e.preventDefault();
      if (!editor.reportValidity()) return;
      const control = $('button', form);
      task(form, control, outcome, async () => {
        const run = ++generation;
        const who = form.elements.viewer.value, v = accounts.get(who);
        let example = '1';
        while (ids.has(example)) example = String(Number(example) + 1);
        const admission = !who ? 'individual' : !v ? 'unverified' : !v.allowed ? 'blocked' :
          v.seerrLinked === true || v.source === 'seerr' ? route.singularrOnly ? 'unverified' : 'seerr' :
          !route.singularrOnly && v.seerrLinked !== false ? 'unverified' :
          v.source === 'plex' ? route.active ? 'plexShare' : 'unverified' : 'individual';
        const at = new Date().toISOString();
        const isShow = media.value !== 'movie';
        const scenario = {
          plexAccountId: who || example, admission, at, media: media.value, quality: form.elements.quality.value,
          seasons: isShow ? parseList(form.elements.seasons.value) : [],
          heldSeasons: isShow ? parseList(form.elements.held.value) : [],
          usage: Array.from({length:Number(form.elements.usage.value)}, () => ({at, units:1})),
        };
        if (media.value === 'episode') scenario.episodeNumber = Number(form.elements.episode.value);
        const test = structuredClone(policy);
        // Test a group without altering any real membership.
        if (!who && scope.value.startsWith('g:')) test.viewers.push({ plexAccountId:example, groupId:scope.value.slice(2), rules:{} });
        const answer = await send('POST', 'policies/simulate', {policy:test, scenario});
        if (run !== generation || !root.isConnected) return;
        put(outcome, html`${describe(answer)}<small>${who ? accountLabel(who) :
          scope.value.startsWith('g:') ? 'Example member of ' + group(scope.value.slice(2)).name : 'Example viewer with household defaults'}</small>`);
      });
    };
    function differences() {
      const details = [];
      const describeRule = (key, value) => value == null ? 'inherit' :
        key.endsWith('Quota') ? value.limit ? value.limit + ' in ' + value.days + ' days' : 'unlimited' :
        labels[value] || (value === 0 ? 'unlimited' : String(value));
      const title = key => ({movieQuota:'Movie quota',seasonQuota:'Season quota',seasonsPerShow:'Seasons per show',
        seasonsPerShow4k:'4K seasons per show'})[key] || key.replace('4k',' 4K');
      function diff(name, before, after) {
        for (const key of fields) {
          if (JSON.stringify(before?.[key] ?? null) === JSON.stringify(after?.[key] ?? null)) continue;
          if (key === 'seasonsPerShow' && after?.seasonsPerShow4k == null) details.push(name + ' · 4K follows the regular cap on this layer unless overridden.');
          details.push(name + ' · ' + title(key) + ' · ' + describeRule(key,before?.[key]) + ' → ' + describeRule(key,after?.[key]));
        }
      }
      if (enabled.checked !== baseline.enabled) details.push(enabled.checked ?
        'Activate policies for new Singularr requests. Automatic approval can start downloads.' :
        'Turn off policies. Individual approval settings will take over.');
      diff('Household', baseline.policy.defaults, policy.defaults);
      for (const [collection,key] of [['groups','id'],['viewers','plexAccountId']]) {
        const before = new Map((baseline.policy[collection] || []).map(v => [v[key],v]));
        const after = new Map(policy[collection].map(v => [v[key],v]));
        for (const k of new Set([...before.keys(), ...after.keys()])) {
          const a = before.get(k), b = after.get(k);
          const name = collection === 'groups' ? (a || b).name : accountLabel(k);
          if (!a || !b) details.push((b ? 'Add ' : 'Remove ') + name + ' settings');
          if (a?.groupId !== b?.groupId && (a?.groupId || b?.groupId))
            details.push(name + ' · ' + (group(b?.groupId)?.name || 'No group'));
          diff(name, a?.rules, b?.rules);
        }
      }
      return details;
    }
    editor.onsubmit = e => {
      e.preventDefault();
      if (save.disabled) return;
      const changes = differences();
      if (!changes.length) { report(status, 'No effective changes.'); return; }
      const review = MQ.el(html`<section class="ra-section ra-review">
        <h2 tabindex="-1">Review changes</h2><p>${enabled.checked ?
          'New requests will follow these policies. Automatic approvals can start downloads.' :
          'Policies will be off. Individual approval settings apply.'}</p>
        <ul>${changes.map(text => html`<li>${text}</li>`)}</ul>
        <div class="ra-actions">${button('cancel','Keep editing')}${button('save','Confirm and save',true)}</div></section>`);
      editor.before(review);
      editor.hidden = true;
      enabled.disabled = true;
      $('h2',review).focus();
      const restore = () => { review.remove(); editor.hidden = false; enabled.disabled = false; save.focus(); };
      $('[data-action=cancel]',review).onclick = restore;
      const confirm = $('[data-action=save]',review);
      confirm.onclick = () => task(root, confirm, status, async () => {
        $('[data-action=cancel]',review).disabled = true;
        try {
          const updated = await send('PUT','policies',{ revision:baseline.revision, enabled:enabled.checked, policy, confirm:true });
          if (!root.isConnected) return;
          if (updated.revision !== baseline.revision + 1 || updated.enabled !== enabled.checked || !updated.policy) throw new Error('Refresh to check which settings were saved.');
          baseline.revision = updated.revision;
          if (restored) restored.revision = updated.revision;
          baseline.enabled = updated.enabled;
          baseline.policy = structuredClone(policy);
          $('.ra-policy-bar p',root).textContent = (updated.enabled ? 'Active for Singularr requests.' :
            'Off. Individual approval settings apply.') + (route.singularrOnly ? '' : ' Seerr decides for linked viewers.') + ' A block always wins.';
          dirty();
          report(status, 'Saved revision ' + updated.revision + '.');
        } finally {
          if (root.isConnected) restore();
        }
      });
    };
  };
})();
