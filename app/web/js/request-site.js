/* Requests, "Request site": the one home of everything about the site people ask on. Who takes new
   requests (Singularr's site or Seerr), the site's name and address, and what people can ask for
   there, read from the request policies. Access itself is portal-viewers.js. */
(() => {
  'use strict';
  const { html, $ } = MQ;
  const { checks, get } = MQ.requestAdmin;

  const KINDS = [['movies', 'Movies'], ['seasons', 'Whole seasons'], ['episodes', 'Single episodes']];
  const ACTION = { automatic: ['ok', 'Approved at once'], review: ['pending', 'You approve'], deny: ['declined', 'Not offered'] };

  /** What everyone without rules of their own may ask for. A choice nobody made is the server's: HD waits
      for the owner, 4K is not offered. */
  function offer(baseline) {
    const d = baseline.policy?.defaults || {};
    return KINDS.map(([key, label]) => ({
      key, label,
      hd: baseline.enabled ? d[key] || 'review' : 'review',
      fourK: baseline.enabled ? d[key + '4k'] || 'deny' : 'deny',
    }));
  }
  /** Who may ask for 4K: 'everyone', 'some' (a group or a person has it) or 'nobody'. */
  function fourK(baseline) {
    if (!baseline.enabled) return 'nobody';
    const allows = r => KINDS.some(([key]) => r?.[key + '4k'] && r[key + '4k'] !== 'deny');
    if (allows(baseline.policy?.defaults)) return 'everyone';
    return [...(baseline.policy?.groups || []), ...(baseline.policy?.viewers || [])].some(x => allows(x.rules)) ? 'some' : 'nobody';
  }

  function ask(baseline) {
    const d = baseline.policy?.defaults || {};
    const own = (baseline.policy?.viewers || []).length, groups = (baseline.policy?.groups || []).length;
    /* Two is the server's own limit where nobody set one; 0 takes it away. */
    const perShow = baseline.enabled ? d.seasonsPerShow ?? 2 : 0;
    const reach = fourK(baseline);
    const others = [own ? MQ.plural(own, 'person', 'people') + (own === 1 ? ' has' : ' have') + ' rules of their own' : '',
      groups ? MQ.plural(groups, 'group') + (groups === 1 ? ' has' : ' have') + (groups === 1 ? ' its own' : ' their own') : ''].filter(Boolean).join(', ');
    const state = key => MQ.stateDot(...ACTION[key]);
    return html`<section class="mq-panel rs-ask" aria-labelledby="rs-ask-title">
      <header class="st-ghead"><div><h3 id="rs-ask-title">What people can ask for</h3>
        <p>${baseline.enabled ? 'For everyone without rules of their own.' : 'Request policies are off, so every request waits for you.'}</p></div>
        <a class="mq-btn mq-btn--sm" href="#tab=policies">Change in Policies</a></header>
      <table class="rs-offer"><thead><tr><td></td><th scope="col">HD</th><th scope="col">4K</th></tr></thead>
        <tbody>${offer(baseline).map(r => html`<tr><th scope="row">${r.label}</th><td>${state(r.hd)}</td><td>${state(r.fourK)}</td></tr>`)}</tbody></table>
      <p class="rs-notes">${[perShow ? `At most ${MQ.plural(perShow, 'season')} of one show per person.` : '', baseline.enabled && others ? others + (reach === 'some' ? ', 4K included.' : '.') : '',
        reach === 'nobody' ? 'Nobody may ask for 4K yet.' : ''].filter(Boolean).join(' ')}</p></section>`;
  }

  /** The site's name and address, saved like every other setting. */
  async function site(host) {
    const url = MQ.viewerAddress(MQ.workspace?.portal?.url);
    const all = await MQ.fetchJson('/settings', { tries: 1 });
    const groups = (all.sections || []).find(s => s.id === 'portal')?.groups || [];
    if (!host.isConnected) return;
    const tools = url ? html`<span class="rs-tools"><button type="button" class="mq-btn mq-btn--sm" data-copy-site>${MQ.icon('copy', 'mq-icon--sm')}Copy link</button>
      <a class="mq-btn mq-btn--sm" href="${url}" target="_blank" rel="noopener noreferrer">${MQ.icon('external', 'mq-icon--sm')}Open</a></span>` : '';
    host.innerHTML = String(html`${groups.map(g => MQ.cfg.group(g, { tools }))}
      ${url ? '' : html`<div class="rs-address">${MQ.callout('Nobody can open the request site yet',
        'It needs an https address of its own, apart from this one. People sign in there with Plex.', 'warn')}</div>`}`);
    MQ.cfg.wire(host, groups, { onSaved: () => location.reload() });
    $('[data-copy-site]', host)?.addEventListener('click', () => MQ.copy(url, 'Link'));
  }

  checks.portal = async function (root) {
    MQ.portalViewers(root, false, true);
    const rest = $('[data-rest]', root);
    rest.innerHTML = '<div data-site></div><div data-ask></div>';
    await Promise.all([
      site($('[data-site]', rest)),
      get('policies').then(baseline => { const host = $('[data-ask]', rest); if (host) host.innerHTML = String(ask(baseline)); }),
    ]);
  };
  MQ.requestSite = { offer, fourK };
})();
