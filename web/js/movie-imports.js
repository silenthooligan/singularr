/* A preview describes a recorded import. Never infer a send from a proposed change. */
(() => {
  'use strict';
  const { html } = MQ;
  const runtime = r => {
    const minutes = Number.isFinite(r.movieMinutes) ? `${r.movieMinutes} min expected` : '';
    const seconds = Number.isFinite(r.reportedMs) && r.reportedMs > 0 ? Math.floor(r.reportedMs / 1000) : null;
    const file = seconds === null ? '' : `${Math.floor(seconds / 60)} min ${seconds % 60} s reported`;
    const outcome = {
      missingRuntime: 'The expected length is unknown.',
      belowMinimum: `Skipped movies under ${r.minimumMinutes} minutes.`,
      missingDuration: 'Radarr supplied no usable duration.',
      longEnough: `Radarr's report meets the ${r.shortPercent}% threshold.`,
      shortReported: `Radarr's report is below ${r.shortPercent}%. Check the file before deciding.`,
      short: 'The file may be short. Check the original import.',
    }[r.outcome] || 'Check the recorded duration.';
    return MQ.join([minutes, file, outcome], ' · ');
  };
  const folder = f => {
    const outcome = {
      missingProfile: 'The quality profile is missing or ambiguous.',
      unmapped: 'No folder set for this profile.',
      unknownPath: 'The current folder is unknown.',
      inside: 'Already in the expected folder.',
      outside: `Would move to ${f.expectedRoot}.`,
    }[f.outcome] || 'Check the recorded folder.';
    return MQ.join([f.profile, outcome], ' · ');
  };
  const list = value => Array.isArray(value) ? value.join(', ') : '';
  const tags = t => {
    const facts = MQ.join([t.group, list(t.editions)], ' · ');
    const changes = [list(t.add) && `Would add ${list(t.add)}`, list(t.remove) && `Would remove ${list(t.remove)}`,
      list(t.unknown) && `Missing evidence for ${list(t.unknown)}`].filter(Boolean);
    return MQ.join([facts, changes.length ? changes.join('. ') : 'No tag changes.'], ' · ');
  };
  const owner = () => MQ.live && MQ.caller?.kind === 'owner';
  function managerChecks(seq, id) {
    if (!owner() || !Number.isSafeInteger(seq) || seq < 1 || !id) return '';
    return html`<span class="mq-import-check"><button type="button" class="mq-btn mq-btn--sm" data-movie-history="${seq}">Check import history</button><span role="status"></span></span>
      <span class="mq-import-check"><button type="button" class="mq-btn mq-btn--sm" data-movie-bin="${seq}">Check recycle bin</button><span role="status"></span></span>`;
  }
  document.addEventListener('click', async event => {
    const button = event.target.closest('.mq-import-check [data-movie-history], .mq-import-check [data-movie-bin]');
    if (!button || button.getAttribute('aria-disabled') === 'true' || !owner()) return;
    const bin = button.hasAttribute('data-movie-bin');
    const seq = Number(bin ? button.dataset.movieBin : button.dataset.movieHistory);
    if (!Number.isSafeInteger(seq) || seq < 1) return;
    const status = button.nextElementSibling;
    button.setAttribute('aria-disabled', 'true');
    const resource = bin ? 'movie-recycle-bin' : 'movie-history';
    status.textContent = bin ? 'Checking the Radarr recycle bin...' : 'Checking Radarr history...';
    try {
      const result = await MQ.fetchJson(`/journal/${seq}/${resource}`, { tries: 1, cache: 'no-store' });
      const labels = bin ? {
        configured: 'Radarr reports a recycle bin location. This check cannot tell whether Radarr can save or recover files there.',
        notConfigured: 'Radarr has no recycle bin location. The preview does not change the movie.',
      } : {
        missingFacts: 'The catalog lacks a file date or another detail needed for this comparison.',
        noImport: 'No matching import among the last 500 Radarr events.',
        ambiguous: 'The recent Radarr records conflict. Check the original import.',
        importOnly: 'Found an import by movie, path, size and time. Could not confirm a related grab in the last 500 Radarr events.',
        relatedGrab: 'Radarr lists an import with the same movie, path, size and time. A grab shares its download ID. This cannot confirm the contents of the current file.',
      };
      if (typeof result !== 'string' || !Object.hasOwn(labels, result)) throw new Error();
      status.textContent = labels[result];
    } catch (error) {
      status.textContent = error.status === 404 ? 'Catalog entry unavailable or changed.' :
        error.kind === 'auth' ? 'Sign in again to check these details.' :
        bin ? 'Could not check the Radarr recycle bin. Try again.' : 'Could not check Radarr history. Try again.';
    } finally {
      button.removeAttribute('aria-disabled');
    }
  });
  const measure = (seq, id) => !owner() || !Number.isSafeInteger(seq) || seq < 1 || !id ? '' :
    html`<span class="mq-import-check"><button type="button" class="mq-btn mq-btn--sm" data-movie-length="${seq}">Check file length</button><span role="status"></span></span>`;
  document.addEventListener('click', async event => {
    const button = event.target.closest('.mq-import-check [data-movie-length]');
    if (!button || button.getAttribute('aria-disabled') === 'true' || !owner()) return;
    const seq = Number(button.dataset.movieLength);
    if (!Number.isSafeInteger(seq) || seq < 1) return;
    const status = button.nextElementSibling;
    button.setAttribute('aria-disabled', 'true');
    status.textContent = 'Checking file...';
    try {
      const result = await MQ.fetchJson(`/journal/${seq}/movie-duration`, { tries: 1, timeout: 190000, cache: 'no-store' });
      const ms = result?.measuredMs;
      if (!Number.isSafeInteger(ms) || ms <= 0) throw new Error();
      const seconds = Math.floor(ms / 1000);
      status.textContent = seconds ? `${Math.floor(seconds / 60)} min ${seconds % 60} s measured` : 'Under 1 s measured';
    } catch (error) {
      status.textContent = error.status === 404 ? 'File unavailable or changed.' :
        error.status === 400 ? 'No readable video length.' :
        error.kind === 'auth' ? 'Sign in again to check the file.' : 'Could not check the file. Try again.';
    } finally {
      button.removeAttribute('aria-disabled');
    }
  });
  MQ.moviePreview = e => {
    const approval = e.body?.approval4k;
    if (approval?.mode === 'shadow' && e.body?.kind === 'movie' && e.body.is_4k === true &&
      ['request.created', 'request.approved'].includes(e.kind) && matchMedia('(min-width: 721px)').matches) {
      const proposal = approval.outcome === 'preview' && approval.search === true
        && typeof approval.changeProfile === 'boolean' && typeof approval.moveFolder === 'boolean';
      const result = proposal
        ? MQ.join([approval.changeProfile ? 'Would change the profile' : 'Profile already matches',
          approval.moveFolder ? 'Would move to the configured folder' : 'Folder already matches',
          'Would then search'], ' · ')
        : approval.outcome === 'missing' ? 'Movie missing from this manager. No change proposed'
          : approval.outcome === 'ambiguous' ? 'Multiple matching movies. No change proposed'
            : 'Incomplete movie details. No change proposed';
      return html`<dl class="mq-import-preview"><dt>4K approval</dt><dd>${approval.manager} · ${approval.profile}<br>${result}. No changes sent.</dd></dl>`;
    }
    const p = e.body?.movieImport;
    if (p?.mode !== 'shadow' || !['file.added', 'file.upgraded', 'file.replaced'].includes(e.kind)
      || !matchMedia('(min-width: 721px)').matches) return null;
    const rows = [['Length', p.runtime && runtime(p.runtime)], ['Folder', p.folder && folder(p.folder)],
      ['Tags', p.tags && tags(p.tags)]].filter(([, text]) => text);
    return !rows.length ? null : html`<dl class="mq-import-preview">${rows.map(([label, text]) => html`<dt>${label}</dt><dd>${text}${label === 'Length' ? [measure(e.seq, p.runtime?.sourceId), managerChecks(e.seq, p.runtime?.sourceId)] : ''}</dd>`)}</dl>`;
  };
})();
