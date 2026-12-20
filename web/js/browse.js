/* Movies and Shows share the table's remote page, filter and selection protocol. */
MQ.libraryBrowse = (kind, library, loaded) => {
  function path(s, ids = false) {
    const params = new URLSearchParams({ view: s.view, sort: s.sort.key, dir: s.sort.dir, page: s.page, size: s.size });
    if (s.q) params.set('q', s.q);
    if (library) params.set('library', library);
    if (Object.keys(s.f).length) params.set('filters', JSON.stringify(s.f));
    if (ids) params.set('select', 'ids');
    if (ids || s.facets === false) params.set('facets', 'false');
    return '/library/' + kind + 's/browse?' + params;
  }
  return {
    api: s => ({ req: 'GET /api/v1' + path(s) }),
    loaded,
    async page(s, signal) {
      const reply = await MQ.fetchJson(path(s), { tries: 1, cache: 'no-store', signal });
      if (reply?.ready === false) return { ready: false };
      if (reply?.ready !== true || !Array.isArray(reply.rows) || !Array.isArray(reply.columns)
          || !Array.isArray(reply.sources) || !Number.isSafeInteger(reply.total) || !Number.isSafeInteger(reply.libraryTotal))
        throw new Error(`Incomplete ${kind} browse response`);
      return { ...reply, rows: MQ.rows(reply) };
    },
    async ids(s, signal) {
      const reply = await MQ.fetchJson(path(s, true), { tries: 1, cache: 'no-store', signal });
      if (!reply?.ready || !Array.isArray(reply.ids) || reply.ids.length !== reply.total)
        throw new Error(`Incomplete ${kind} selection`);
      return reply.ids;
    },
  };
};
