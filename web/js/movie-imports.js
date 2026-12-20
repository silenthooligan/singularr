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
      longEnough: `The file meets the ${r.shortPercent}% threshold.`,
      shortReported: `Below ${r.shortPercent}%. Check the file before deciding. Radarr supplied the duration.`,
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
  MQ.moviePreview = e => {
    const p = e.body?.movieImport;
    if (p?.mode !== 'shadow' || !['file.added', 'file.upgraded', 'file.replaced'].includes(e.kind)
      || !matchMedia('(min-width: 721px)').matches) return null;
    const rows = [['Length', p.runtime && runtime(p.runtime)], ['Folder', p.folder && folder(p.folder)],
      ['Tags', p.tags && tags(p.tags)]].filter(([, text]) => text);
    return !rows.length ? null : html`<dl class="mq-import-preview">${rows.map(([label, text]) => html`<dt>${label}</dt><dd>${text}</dd>`)}</dl>`;
  };
})();
