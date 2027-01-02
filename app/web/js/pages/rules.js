/* Rules: five tabs (docs/profiles.md, Pages). Quality profiles (js/profiles.js), Lists (js/lists.js),
   Naming (js/naming.js), Guides (js/guides.js: the guide catalog, read) and More: editions,
   protections, request rules and the compiled policy. Over the tabs, where the policy comes from: the
   saved model with its version and history, or the pinned policy file, read-only, with Import. Nothing
   here knows this installation's profiles, groups or names: they come from the data. */
(() => {
  'use strict';
  const { html, raw, icon, fmt, $ } = MQ;
  /* Tabs of an earlier version of this page are sections of More now. */
  const LEGACY = { traits: 'more', editions: 'more', protections: 'more', requests: 'more', retention: 'more', processing: 'more' };
  const ACTION = {
    guide_import: 'TRaSH Guides added', seeded: 'Started from the policy file', imported: 'Policy file imported', restored: 'Restored',
    profile_saved: 'Quality profile saved', profile_deleted: 'Quality profile deleted', list_saved: 'List saved',
    list_deleted: 'List deleted', rule_saved: 'Advanced rule saved', rule_deleted: 'Advanced rule deleted', naming_saved: 'Naming saved',
    naming_adopted: 'Naming taken from the manager',
  };

  MQ.page({
    id: 'rules', title: 'Rules',
    async render(root) {
      const asked = MQ.hash.get('tab');
      if (LEGACY[asked]) MQ.hash.set({ tab: 'more', section: asked });
      const legacy = MQ.hash.get('open');
      if (legacy?.startsWith('profile:')) MQ.hash.set({ open: null, profile: legacy.slice('profile:'.length) });

      const [profiles, lists, inventory] = await Promise.all([MQ.data('profiles.json'), MQ.maybe('lists.json'),
        MQ.live && MQ.permits('library') ? MQ.api('/libraries') : null]);
      const ctx = {
        profiles, lists: lists || { lists: [] }, libraries: inventory?.libraries,
        source: profiles.source || {},
        editable: profiles.editable === true && MQ.live && !MQ.sampled.has('profiles.json'),
        /** Reads the records again after a change. */
        async reload() {
          if (!MQ.live) return;
          const [p, l] = await Promise.all([MQ.api('/profiles'), MQ.api('/lists')]);
          if (p) { ctx.profiles = p; ctx.source = p.source || {}; ctx.editable = p.editable === true; }
          if (l) ctx.lists = l;
          tabs.setCount('profiles', (ctx.profiles.profiles || []).length);
          tabs.setCount('lists', (ctx.lists.lists || []).length);
          paintSource();
        },
      };

      root.innerHTML = String(html`<div class="mq-wrap rl">${MQ.head({
        title: 'Rules',
        actions: html`<span class="rl-source-actions"></span><a class="mq-btn" href="${MQ.to('lab')}">${icon('wand', 'mq-icon--sm')}Release lab</a>`,
        sub: html`<span class="rl-source"></span>`,
      })}<div id="tabs"></div><div id="view"></div></div>`);
      let view = $('#view', root);

      /* Where the policy comes from, and what can be done about it. */
      function paintSource() {
        const s = ctx.source;
        const saved = s.kind === 'saved';
        const when = s.savedAt ? `, ${fmt.datetime(s.savedAt)}` : '';
        $('.rl-source', root).innerHTML = String(saved
          ? html`<span class="mq-badge" data-tone="ok">Saved</span> <span class="muted">${s.version ? `Version ${s.version}${when}` : ''}</span>`
          : html`<span class="mq-badge" data-tone="mute">Read-only</span> <span class="muted">Policy file</span> <code>${s.file || ''}</code>${s.fileEnv ? html` <span class="muted">(${s.fileEnv})</span>` : ''}`);
        const live = MQ.live;
        const fixed = s.settingEnv && !saved;
        $('.rl-source-actions', root).innerHTML = String(html`
          ${saved ? (live ? html`<button type="button" class="mq-btn" data-history>${icon('clock', 'mq-icon--sm')}History</button>` : html`<button type="button" class="mq-btn" aria-disabled="true" data-tip="Not available">${icon('clock', 'mq-icon--sm')}History</button>`) : ''}
          ${live ? html`<a class="mq-btn" href="/api/v1/policy/export" download>${icon('download', 'mq-icon--sm')}Export</a>` : html`<button type="button" class="mq-btn" aria-disabled="true" data-tip="Not available">${icon('download', 'mq-icon--sm')}Export</button>`}
          ${!saved ? (live && !fixed ? html`<button type="button" class="mq-btn mq-btn--primary" data-import>${icon('upload', 'mq-icon--sm')}Import</button>` : html`<button type="button" class="mq-btn mq-btn--primary" aria-disabled="true" data-tip="${fixed ? `Fixed by ${s.settingEnv}` : 'Not available'}">${icon('upload', 'mq-icon--sm')}Import</button>`) : ''}`);
      }
      paintSource();

      root.addEventListener('click', e => {
        if (e.target.closest('[data-import]')) importFile();
        if (e.target.closest('[data-history]')) history();
      });

      /* Import reads the file into the model. Exact: one list per distinct points, as the file scores.
         Tiers: groups whose points are close in every profile share a list, at their mean points. Before the owner confirms, the library's files are ranked both ways (a dry run). */
      function importFile() {
        let mode = 'exact';
        let seq = 0;
        const dlg = MQ.dialog({
          title: 'Import the policy file?', wide: true,
          body: html`<p><code>${ctx.source.file || ''}</code></p><div class="rl-import-mode"></div><div class="rl-import-report" aria-live="polite"></div><p class="muted">Saved as the next version and editable from then on</p>`,
          foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-go>Import</button>`,
        });
        const go = $('[data-go]', dlg.el);
        const out = $('.rl-import-report', dlg.el);
        const names = Object.fromEntries((ctx.profiles.profiles || []).map(p => [p.id, p.name]));
        const place = n => n == null ? 'Not taken' : fmt.num(n);
        $('.rl-import-mode', dlg.el).append(MQ.seg([
          { id: 'exact', label: 'Exact points', tip: 'Every release scores as in the file' },
          { id: 'tiers', label: 'Fewer lists', tip: 'Release groups with close points share a list and its mean points. Some releases then score differently, and files you have may be replaced' },
        ], mode, v => { mode = v; compare(); }, 'Lists'));
        async function compare() {
          const n = ++seq;
          go.setAttribute('aria-disabled', 'true');
          out.innerHTML = String(html`<p class="muted">Ranking the library's files both ways</p>`);
          const r = await MQ.send('POST', `/policy/import?mode=${mode}&dryRun=true`);
          if (n !== seq) return;
          go.removeAttribute('aria-disabled');
          if (!r.ok) { out.innerHTML = String(html`<p class="muted">${r.data?.detail || "Couldn't compare"}</p>`); return; }
          const d = r.data || {};
          const moves = d.moves || [];
          out.innerHTML = String(html`<p>${MQ.plural(d.lists || 0, 'list')}, ${MQ.plural(d.profiles || 0, 'quality profile')}</p>
            ${d.releases ? html`<p>${fmt.num(d.moved || 0)} of ${fmt.num(d.releases)} library files change place in their profile</p>
              <p class="muted">${d.acceptChanged ? `${fmt.num(d.acceptChanged)} taken or refused differently` : 'The same files taken and refused'}</p>` : html`<p class="muted">No library files to compare on</p>`}
            ${moves.length ? html`<p class="muted">Largest moves, by place among the files taken</p><ol class="rl-moves">${moves.map(m => html`<li><span class="rl-moves-name">${m.name}</span><small>${names[m.profile] || m.profile}</small><span class="num">${place(m.from)} → ${place(m.to)}</span></li>`)}</ol>` : ''}`);
        }
        compare();
        go.addEventListener('click', async () => {
          if (go.getAttribute('aria-disabled') === 'true') return;
          go.setAttribute('aria-disabled', 'true');
          const r = await MQ.send('POST', `/policy/import?mode=${mode}`);
          dlg.close();
          if (!r.ok) { MQ.toast(r.data?.detail || "Couldn't import", 'bad'); return; }
          MQ.toast(`Imported as version ${r.data.version}`, 'ok');
          await ctx.reload(); tabs.setCount('profiles', (ctx.profiles.profiles || []).length); tabs.setCount('lists', (ctx.lists.lists || []).length); show(tabs.current());
        });
      }

      async function history() {
        const data = await MQ.api('/policy/versions?limit=100');
        const rows = data?.versions || [];
        const subject = s => { const [kind, ...rest] = String(s || '').split(':'); const id = rest.join(':'); return kind === 'version' ? `Version ${id}` : id; };
        const dr = MQ.drawer({
          title: 'History', sub: MQ.plural(rows.length, 'version'),
          body: rows.length ? html`<ol class="rl-history">${rows.map(v => html`<li>
            <span class="rl-history-v num">${v.version}</span>
            <span class="rl-history-main"><b>${ACTION[v.action] || fmt.cap(String(v.action).replace(/_/g, ' '))}</b><small>${[subject(v.subject), fmt.datetime(v.savedAt), String(v.savedBy || '').replace(/^user:/, '')].filter(Boolean).join(' · ')}</small></span>
            ${v.inForce ? html`<span class="mq-badge" data-tone="ok">In force</span>` : ctx.editable ? html`<button type="button" class="mq-btn mq-btn--sm" data-restore="${v.version}">Restore</button>` : ''}</li>`)}</ol>` : MQ.empty('No versions', '', 'clock'),
        });
        dr.el.addEventListener('click', e => {
          const b = e.target.closest('[data-restore]'); if (!b) return;
          const n = b.dataset.restore;
          const dlg = MQ.dialog({
            title: `Restore version ${n}?`, body: html`<p class="muted">Saved as the next version</p>`,
            foot: html`<span class="mq-spacer"></span><button type="button" class="mq-btn" data-close>Cancel</button><button type="button" class="mq-btn mq-btn--primary" data-go>Restore</button>`,
          });
          $('[data-go]', dlg.el).addEventListener('click', async () => {
            const r = await MQ.send('POST', `/policy/versions/${encodeURIComponent(n)}/restore`);
            dlg.close(); dr.close();
            if (!r.ok) { MQ.toast(r.data?.detail || "Couldn't restore", 'bad'); return; }
            MQ.toast(`Version ${n} restored`, 'ok');
            await ctx.reload(); show(tabs.current());
          });
        });
      }

      /* ============================================================ More */
      function importHistory(previews) {
        if (!previews.length) return '';
        const checks = [['Length', 'runtime'], ['Folder', 'folder'], ['Tags', 'tags'], ['4K approvals', 'approval4k']];
        const dated = previews.map(([event]) => event)
          .filter(e => typeof e.at === 'string' && Number.isFinite(Date.parse(e.at)))
          .sort((a, b) => Date.parse(b.at) - Date.parse(a.at) || b.seq - a.seq);
        const when = e => html`<a href="${MQ.to('journal', null, { ev: e.id })}"><time datetime="${e.at}">${MQ.fmt.datetime(e.at)}</time></a>`;
        return html`<details class="mq-import-history">
          <summary>When did each check run?</summary>
          <p>Only dated previews in these events count. They can span different settings and libraries. They cannot confirm a continuous week of checks.</p>
          <table aria-label="Recorded movie import checks">
            <thead><tr><th scope="col">Check</th><th scope="col">Previews</th><th scope="col">Oldest</th><th scope="col">Newest</th></tr></thead>
            <tbody>${checks.map(([label, key]) => {
              const items = dated.filter(e => key === 'approval4k' ? e.body.approval4k : e.body.movieImport?.[key]);
              return html`<tr><th scope="row">${label}</th><td>${items.length}</td>
                ${items.length > 1 ? html`<td>${when(items.at(-1))}</td><td>${when(items[0])}</td>` :
                  html`<td colspan="2">${items.length ? when(items[0]) : 'No dated previews'}</td>`}</tr>`;
            })}</tbody>
          </table>
        </details>`;
      }
      const checkLabels = {
        runtime: ['Length', 'Check movie length'], folder: ['Folder', 'Profile folders'],
        tags: ['Tags', 'Release group tags / Edition tags'], approval4k: ['4K approvals', '4K movie approvals'],
      };
      const notices = {
        off: 'Off', invalidSettings: 'Invalid settings', missingRadarr: 'Radarr not configured',
        missingSeerr: 'Seerr not configured', movieInventory: 'Waiting for movie inventory',
        requestInventory: 'Waiting for request inventory', movieScheduleMissing: 'No movie schedule',
        requestScheduleMissing: 'No request schedule', movieSchedulePaused: 'Movie schedule paused',
        requestSchedulePaused: 'Request schedule paused', movieReadFailed: 'Movie read failed',
        requestReadFailed: 'Request read failed', requestReadIncomplete: 'Incomplete request list',
      };
      function interval(seconds) {
        if (!Number.isFinite(seconds) || seconds < 0) return 'Unavailable';
        if (seconds >= 86400) return `${Math.floor(seconds / 86400)} d ${Math.floor(seconds / 3600) % 24} h`;
        if (seconds >= 3600) return `${Math.floor(seconds / 3600)} h ${Math.floor(seconds / 60) % 60} min`;
        if (seconds >= 60) return `${Math.floor(seconds / 60)} min`;
        return `${Math.floor(seconds)} s`;
      }
      function completeCheck(c) {
        if (!Object.hasOwn(checkLabels, c?.rule) || !Array.isArray(c.notices)) return false;
        const r = c.observation;
        if (r === null) return c.notices.length > 0;
        if (r?.rule !== c.rule || typeof r.source !== 'string' || typeof r.manager !== 'string') return false;
        if (![r.passes, r.previews, r.largestGapSeconds].every(n => Number.isSafeInteger(n) && n >= 0)) return false;
        if (!r.passes) return r.firstAt === null && r.lastAt === null && r.previews === 0;
        return Date.parse(r.lastAt) >= Date.parse(r.firstAt);
      }
      function reviewTable({ checks, asOf }) {
        const inactive = checks.filter(c => !c.observation);
        const active = checks.filter(c => c.observation);
        const issues = c => c.notices.map(n => html`<span class="mq-state" data-tone="${n === 'off' ? 'mute' : 'warn'}"><span class="mq-dot"></span>${notices[n] || 'Unavailable'}</span>`);
        const jobs = checks.some(c => c.notices.some(n =>
          n.includes('Schedule') || n.endsWith('Failed') || n === 'requestReadIncomplete'));
        const time = value => html`<time datetime="${value}">${fmt.datetime(value)}</time>`;
        return html`${active.length ? html`<table aria-label="Automatic movie checks" class="mq-import-counts">
          <thead><tr><th scope="col">Check and source</th><th scope="col">Reads</th><th scope="col">Previews</th>
            <th scope="col">First read</th><th scope="col">Latest read</th><th scope="col">Read span</th><th scope="col">Longest gap</th>
          </tr></thead><tbody>${active.map(c => {
            const r = c.observation;
            // Measure only the interval between completed reads. An idle service adds no time.
            const span = (Date.parse(r.lastAt) - Date.parse(r.firstAt)) / 1000;
            const age = (Date.parse(asOf) - Date.parse(r.lastAt)) / 1000;
            return html`<tr>
              <th scope="row">${checkLabels[c.rule][0]}<small>${r.source}${r.manager !== r.source ? ' to ' + r.manager : ''}</small>
                ${c.notices.length ? html`<div class="mq-import-notices">${issues(c)}</div>` : ''}</th>
              <td>${fmt.num(r.passes)}</td><td>${fmt.num(r.previews)}</td>
              ${r.passes ? html`<td>${time(r.firstAt)}</td><td>${time(r.lastAt)}
                <small>${age < 0 ? 'Unavailable' : interval(age) + ' ago'}</small></td>
                ${r.passes > 1 ? html`<td>${interval(span)}</td><td>${interval(r.largestGapSeconds)}</td>`
                  : html`<td colspan="2">One read</td>`}`
                : html`<td colspan="4" class="muted">${c.notices.length ? 'No automatic reads' : 'Waiting for first read'}</td>`}
            </tr>`;
          })}</tbody></table>` : ''}
          ${inactive.length ? html`<table aria-label="Inactive movie checks" class="mq-import-inactive">
            <thead><tr><th scope="col">Check</th><th scope="col">Preview setting</th><th scope="col">Status</th></tr></thead>
            <tbody>${inactive.map(c => html`<tr><th scope="row">${checkLabels[c.rule][0]}</th>
              <td>${checkLabels[c.rule][1]}</td><td><div class="mq-import-notices">${issues(c)}</div></td></tr>`)}</tbody></table>` : ''}
          <div class="mq-import-stamp"><span>As of ${time(asOf)}</span>
            ${jobs ? html`<a href="${MQ.to('settings', null, { tab: 'jobs' })}">View jobs</a>` : ''}</div>`;
      }
      function observations(host) {
        const body = $('[data-import-observations]', host);
        if (!body || MQ.caller?.kind !== 'owner') return;
        body.innerHTML = String(html`<div class="mq-import-heading"><h4>Automatic checks with current settings</h4>
          <span class="mq-badge mq-badge--plain">Read-only</span><span class="muted">7-day review</span>
          <button type="button" class="mq-btn mq-btn--sm" data-read-checks>Refresh</button></div>
          <div data-check-results aria-live="polite"></div>`);
        const button = $('[data-read-checks]', body);
        const results = $('[data-check-results]', body);
        const read = async () => {
          if (button.hasAttribute('aria-disabled')) return;
          button.setAttribute('aria-disabled', 'true');
          results.textContent = 'Loading checks…';
          try {
            const data = await MQ.fetchJson('/processing/rules/movie-review', { cache: 'no-store' });
            if (!body.isConnected) return;
            if (!Array.isArray(data?.checks) || !Number.isFinite(Date.parse(data.asOf)) ||
                !data.checks.every(completeCheck) ||
                !Object.keys(checkLabels).every(key => data.checks.some(c => c.rule === key))) {
              throw new Error('Incomplete review');
            }
            results.innerHTML = String(reviewTable(data));
            button.textContent = 'Refresh';
          } catch {
            results.textContent = "Couldn't load checks";
            button.textContent = 'Retry';
          } finally {
            button.removeAttribute('aria-disabled');
          }
        };
        button.addEventListener('click', read);
        read();
      }
      function importsSection(pane) {
        if (!MQ.live || !matchMedia('(min-width: 721px)').matches) return;
        const host = $('#more-imports', pane);
        if (!host) return;
        observations(host);
        const body = $('[data-import-previews]', host);
        const read = async () => {
          body.textContent = 'Reading import previews…';
          // Journal limits the stored rows before it separates approvals from
          // other status changes. Even an empty page may have a continuation.
          const events = [];
          let before = '';
          let failed = false;
          while (events.length < 100) {
            const cursor = before ? '&before=' + encodeURIComponent(before) : '';
            const page = await MQ.api('/journal?limit=100&kind=file.added,file.upgraded,file.replaced,request.created,request.approved' + cursor).catch(() => null);
            if (!body.isConnected) return;
            if (!Array.isArray(page?.events)) { failed = true; break; }
            events.push(...page.events.slice(0, 100 - events.length));
            if (!page.next || events.length === 100) break;
            if (!/^e-[1-9][0-9]*$/.test(page.next) || (before && BigInt(page.next.slice(2)) >= BigInt(before.slice(2)))) {
              failed = true;
              break;
            }
            before = page.next;
          }
          if (failed) {
            body.innerHTML = String(html`<p class="muted">Could not read Journal</p><button type="button" class="mq-btn" data-retry-previews>Try again</button>`);
            $('[data-retry-previews]', body).addEventListener('click', read);
            return;
          }
          const previews = events.map(e => [e, MQ.moviePreview(e)]).filter(([, preview]) => preview);
          const recent = previews.slice(0, 5);
          body.innerHTML = String(html`<p class="muted">Up to 5 previews from the latest 100 file additions, replacements, new requests and approvals. These checks send no changes or searches to Radarr.</p>
            ${importHistory(previews)}
            ${recent.length ? recent.map(([e, preview]) => html`<article>
              <h4><a href="${MQ.to('journal', null, { ev: e.id })}">${e.body.title || e.subject?.label || 'Movie import'}</a></h4>
              <small>${MQ.fmt.datetime(e.at)}</small>${preview}
            </article>`) : html`<p>No previews in these events.</p>`}`);
        };
        read();
      }
      async function drawMore() {
        /* This draw's own view: after the reads below, `view` may be another tab's. */
        const pane = view;
        const rules = await MQ.maybe('rules.json');
        const policy = MQ.live ? await MQ.api('/policy') : null;
        const editions = rules?.editions || [];
        const protections = rules?.protections || [];
        const requestRules = rules?.requestRules || [];
        const sentence = c => Object.entries(c || {}).map(([k, v]) => `${k.replace(/_/g, ' ')} ${Array.isArray(v) ? v.join(', ') : typeof v === 'object' ? '(...)' : v}`).join('; ');
        pane.innerHTML = String(html`<div class="rl-more-grid">
          <section class="mq-panel" id="more-editions"><div class="mq-panel-head"><h3>Editions</h3><span class="mq-tag">${fmt.num(editions.length)}</span></div>
            <div class="mq-panel-body rl-editions">${editions.map(e => html`<span class="mq-tag" data-tip="${(e.aliases || []).join(', ')}">${e.label}${e.default ? html` <span class="mq-badge mq-badge--line">Default</span>` : ''}</span>`)}</div></section>
          <section class="mq-panel" id="more-protections"><div class="mq-panel-head"><h3>Protections</h3><span class="mq-tag">${fmt.num(protections.length)}</span></div>
            <div class="mq-panel-body">${protections.length ? html`<ul class="rl-plain">${protections.map(p => html`<li><b>${fmt.cap(p.label || p.id)}</b>
              <small>${[p.tags?.length ? `Tags ${p.tags.join(', ')}` : '', p.current ? sentence(p.current) : '', p.titles ? MQ.plural(p.titles, 'title') : ''].filter(Boolean).join(' · ')}</small></li>`)}</ul>` : html`<p class="muted">None</p>`}</div></section>
          <section class="mq-panel" id="more-requests"><div class="mq-panel-head"><h3>Request rules</h3>
            ${MQ.live && MQ.caller?.kind === 'owner' && matchMedia('(min-width: 901px)').matches ?
              html`<a class="mq-btn mq-btn--sm" href="${MQ.to('requests', null, { tab: 'policies' })}">Edit household policies</a>` : ''}</div>
            <div class="mq-panel-body">${requestRules.length ? html`<ul class="rl-plain">${requestRules.map(r => html`<li><b>${r.label}</b><small>${r.description || ''}</small>${MQ.stateDot(r.enabled === false ? 'declined' : 'available', r.enabled === false ? 'Off' : 'On')}</li>`)}</ul>` : html`<p class="muted">None</p>`}</div></section>
          <section class="mq-panel" id="more-policy"><div class="mq-panel-head"><h3>Compiled policy</h3></div>
            <div class="mq-panel-body">${policy ? html`${MQ.kv([['Name', policy.name], ['Version', policy.version], ['Source', policy.source], ['Hash', html`<code>${String(policy.hash || '').slice(0, 16)}</code>`], ['Traits', fmt.num((policy.policy?.traits || []).length)], ['Quality profiles', fmt.num((policy.policy?.lanes || []).length)]])}
              <details class="rl-text"><summary>Policy file form</summary><pre class="mq-code">${policy.text || ''}</pre></details>` : html`<p class="muted">Not available</p>`}</div></section>
          ${MQ.live && matchMedia('(min-width: 721px)').matches ? html`<section class="mq-panel" id="more-imports">
            <div class="mq-panel-head"><h3>Movie import checks</h3><a class="mq-btn mq-btn--sm" href="${MQ.to('settings', null, { tab: 'integrations', panel: 'movieImports' })}">Settings</a></div>
            <div class="mq-panel-body">
              <details>
                <summary>What can these checks change?</summary>
                <p>These checks only record previews in Journal. Even with Radarr write access, files, folders and tags stay unchanged. A short runtime cannot mark a download as failed or start a search. A 4K preview compares the catalog with the chosen profile and folder. It cannot verify that Radarr still offers them.</p>
              </details>
              <div data-import-observations></div>
              <div class="mt-3" data-import-previews></div>
            </div>
          </section>` : ''}
        </div>`);
        importsSection(pane);
        const section = MQ.hash.get('section');
        const at = { imports: 'more-imports', editions: 'more-editions', protections: 'more-protections', requests: 'more-requests', traits: 'more-policy' }[section];
        if (at) $(`#${at}`, pane)?.scrollIntoView({ block: 'start' });
      }

      /* ============================================================ tabs */
      const DRAW = {
        profiles: () => MQ.profiles.draw(view, ctx),
        scoring: () => MQ.profiles.scoring(view, ctx),
        formats: () => MQ.profiles.formats(view, ctx),
        lists: () => MQ.lists.draw(view, ctx),
        naming: () => MQ.naming.draw(view, ctx),
        guides: () => MQ.guides.draw(view, ctx),
        more: drawMore,
      };
      let shownProfile = null;
      const show = tab => {
        if (tab === 'profiles') shownProfile = MQ.hash.get('profile') || null;
        MQ.drawer.current?.close();
        /* Each draw of a tab gets a view of its own and wires it itself. The view of the draw before leaves the
           page with everything on it: an answer that comes late is written to a view nobody sees. */
        const next = document.createElement('div');
        next.id = 'view';
        view.replaceWith(next);
        view = next;
        DRAW[tab]?.();
      };
      MQ.profiles.protectNavigation();
      const tabs = MQ.tabs.mount($('#tabs', root), [
        { id: 'profiles', label: 'Quality profiles', count: (ctx.profiles.profiles || []).length },
        ...(matchMedia('(min-width: 901px)').matches ? [{ id:'formats', label:'Custom formats' }, { id: 'scoring', label: 'How scoring works' }] : []),
        { id: 'lists', label: 'Lists', count: (ctx.lists.lists || []).length },
        { id: 'naming', label: 'Naming' },
        { id: 'guides', label: 'Guides' },
        { id: 'more', label: 'More' },
      ], show);
      /* Opening or closing a profile is a change of the address within the tab. */
      addEventListener('mq:hash', () => {
        const p = MQ.hash.get('profile') || null;
        if (p !== shownProfile && tabs.current() === 'profiles') show('profiles');
      });
      addEventListener('beforeunload', e => { if (MQ.profiles.dirty()) { e.preventDefault(); e.returnValue = ''; } });
    },
  });
})();
