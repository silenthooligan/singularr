/* The active deployment owns the destination. Only a provisioned read-only
   manager can store a local key. Nothing in this editor changes access. */
(() => {
  'use strict';
  const { html, $ } = MQ;
  const local = fields => fields.some(f => f.key.endsWith('.apiKey') && f.source === 'saved');
  const fn = (fields, key) => fields.find(f => f.key.endsWith('.' + key));
  function instructions(i, fields) {
    const file = i.source === 'file';
    const address = fn(fields, 'address');
    const variable = address?.env || i.type.toUpperCase() + '_URL';
    const key = fn(fields, 'apiKey')?.env;
    const name = fn(fields, 'name')?.env || variable.replace(/_URL$/, '_NAME');
    return html`<p class="st-fine">The installation controls this connection. Keep its current configuration for recovery.</p>
      <dl class="mc-source">
        <div><dt>Name</dt><dd>${file ? html`<code>name</code> in the instance file` : html`<code>${name}</code>`}</dd></div>
        <div><dt>Address</dt><dd>${file ? html`<code>url</code> in the instance file` : html`<code>${variable}</code>`}</dd></div>
        <div><dt>API key</dt><dd>${key ? html`<code>${key}</code> in the environment` : 'Use the key variable named in the installation.'}</dd></div>
      </dl>
      <ol><li>${file ? html`Find the <code>[[integration]]</code> entry with ID <code>${i.id}</code>.` : 'Edit the environment for Singularr.'} Change only the fields you need.</li>
        <li>Keep this ID when renaming or rotating the key. Confirm a moved address belongs to the same server. Give a different server a new ID and read-only access.</li>
        <li>Recreate Singularr with the updated configuration. Open Manage ${i.name} and select Test. If it fails, restore the previous values and restart. A revoked key needs a valid replacement.</li></ol>`;
  }

  function open(i, fields, drawer) {
    const path = '/manager-connections/' + encodeURIComponent(i.id);
    const writable = local(fields);
    const transport = { redirect: 'error', cache: 'no-store', credentials: 'same-origin' };
    let saving = false;
    const dialog = MQ.dialog({
      title: 'Edit connection · ' + i.name,
      canClose: () => !saving,
      onClose: () => { const key = $('[data-key-entry]', dialog.el); if (key) key.value = ''; },
      body: html`<div class="mc-editor">
        <div class="mc-target"><strong>${i.typeLabel || i.type}</strong><code>${i.id}</code><span>${i.address || fn(fields, 'address')?.value || 'No address configured'}</span></div>
        <section data-maintain>${writable ? 'Checking the saved connection…' : instructions(i, fields)}</section>
        <p role="status" data-feedback></p></div>`,
      foot: html`<button class="mq-btn mq-btn--ghost" type="button" data-close>${writable ? 'Cancel' : 'Close'}</button>
        <button class="mq-btn mq-btn--primary" type="button" data-proceed hidden></button>`,
    });
    const root = dialog.el;
    const feedback = $('[data-feedback]', root);
    const editor = $('[data-maintain]', root);
    const next = $('[data-proceed]', root);
    const step = (label, action) => {
      next.textContent = label;
      next.hidden = false;
      next.disabled = false;
      next.onclick = action;
    };
    if (!writable) {
      if (i.configured !== false) step('Test running connection', async () => {
        next.disabled = true;
        feedback.textContent = 'Checking the running service…';
        const answer = await MQ.send('POST', '/integrations/' + encodeURIComponent(i.id) + '/test', undefined, undefined, transport);
        next.disabled = false;
        feedback.textContent = answer.ok && answer.data?.ok === true ? 'Connection passed. The running service responded.'
          : 'Test failed. Check the address and key at their source and restart before testing again.';
      });
      return;
    }

    async function load() {
      next.hidden = true;
      feedback.textContent = '';
      editor.textContent = 'Checking the saved connection…';
      const reply = await MQ.send('GET', path, undefined, undefined, transport);
      if (!root.isConnected) return;
      const info = reply.data;
      if (!reply.ok || info?.id !== i.id || info?.kind !== i.type || !Number.isSafeInteger(info.revision)
          || !info.address || info.address !== fn(fields, 'address')?.value || typeof info.nameEditable !== 'boolean') {
        editor.textContent = 'Could not verify this instance. Check its installation entry and reopen Manage. A different server needs a new ID.';
        step('Retry', load);
        return;
      }
      if (info.keyUnavailable) {
        editor.innerHTML = String(html`<p>Saved revision ${info.revision} · Key unavailable</p>
          <p>Restore the original installation key from backup, restart Singularr and reopen Manage. The saved manager key cannot be read with the current installation key.</p>`);
        step('Reload connection', load);
        return;
      }
      editor.innerHTML = String(html`<p class="st-fine">Saved revision ${info.revision}</p><p>The instance file fixes the address and read-only access. To move this connection, review the installation entry. A different server needs a new ID.</p>
        ${info.pendingRestart ? html`<p class="mc-pending">Restart required. The running service is still using its previous configuration.</p>` : ''}
        ${info.nameEditable ? html`<label class="mq-field">Display name<input class="mq-input" maxlength="80" data-name-entry value="${info.name}"></label>`
          : html`<p>Display name · ${info.name} (instance file)</p>`}
        <label class="mq-field">API key<input type="password" autocomplete="new-password" class="mq-input" maxlength="1024" data-key-entry>
          <small>${info.keySet ? 'Saved, write-only. Leave blank to keep it.' : 'Enter the API key for this instance.'}</small></label>
        <div data-review-change hidden></div>`);
      const input = $('[data-name-entry]', root);
      const key = $('[data-key-entry]', root);
      const summary = $('[data-review-change]', root);
      const canProceed = () => {
        summary.hidden = true;
        feedback.textContent = '';
        step('Review changes', review);
        const name = input ? input.value.trim() : info.name;
        next.disabled = !name || (!key.value && (!info.keySet || name === info.name));
      };
      function review() {
        const name = input ? input.value.trim() : info.name;
        if (key.value && (name.includes(key.value) || /\s/.test(key.value))) {
          feedback.textContent = 'Check the display name and API key. Keep the key separate and remove spaces.';
          return;
        }
        summary.innerHTML = String(html`<strong>Changes in Singularr</strong>
          <p>${name !== info.name ? html`${info.name} → ${name}` : 'Keep the display name'} · ${key.value ? (info.keySet ? 'Replace the key' : 'Set the key') : 'Keep the saved key'}</p>
          ${!info.keySet || info.pendingRestart ? html`<p>Activating this manager on restart sets the workspace to Connected stack and keeps it there while a manager is configured. Each library keeps its assignment.</p>` : ''}
          <p>Test ${info.address} before saving. Restart Singularr to apply. Library mappings, history, access and manager settings stay unchanged.</p>`);
        summary.hidden = false;
        step('Test and save', submit);
      }
      async function submit() {
        if (saving || !drawer.isConnected || !root.isConnected) return;
        saving = true;
        next.disabled = key.disabled = true;
        if (input) input.disabled = true;
        feedback.textContent = 'Verifying the service before saving…';
        const data = { revision: info.revision, address: info.address, kind: info.kind };
        if (input) data.name = input.value.trim();
        if (key.value) data.apiKey = key.value;
        key.value = '';
        const reply = await MQ.send('PUT', path, data, undefined, transport);
        saving = false;
        if (!root.isConnected) return;
        summary.hidden = true;
        next.hidden = true;
        if (!reply.ok || reply.data?.id !== i.id || reply.data?.kind !== i.type || reply.data?.address !== info.address) {
          feedback.textContent = reply.status === 409 ? 'This connection changed. Reload and review the latest values.'
            : reply.status === 502 ? 'Service check failed. Check the key and address. The previous connection is unchanged.'
            : reply.status === 400 ? 'Check for a duplicate name or invalid key. The previous connection is unchanged.'
            : 'Could not confirm the result. Reload this connection before trying again.';
          step('Reload connection', load);
          return;
        }
        editor.textContent = reply.data.name + ' · Saved revision ' + reply.data.revision;
        feedback.textContent = reply.data.pendingRestart ? 'Saved and tested. Restart Singularr, then reopen Manage and select Test.'
          : 'The running connection is already up to date.';
        $('[data-close]', $('.mq-dialog-foot', root)).textContent = 'Done';
      }
      editor.oninput = canProceed;
      canProceed();
    }
    load();
  }
  MQ.managerConnection = { local, open };
})();
