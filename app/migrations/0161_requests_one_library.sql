-- One library takes HD and 4K requests (#769). It keeps a title in one quality, so what it holds
-- in 4K is there for a viewer who asks for HD too.
CREATE OR REPLACE VIEW public.face_target_parts WITH (security_barrier) AS
SELECT DISTINCT p.kind,p.tmdb_id,r.is_4k,p.season_number,e.episode_number
FROM public.face_request_targets f JOIN public.request_targets r USING(kind,is_4k,revision)
JOIN public.request_plex_parts p ON p.library=r.library_id AND p.kind=r.kind AND p.is_4k>=r.is_4k
LEFT JOIN LATERAL unnest(p.episode_numbers) AS e(episode_number) ON true
WHERE f.whole OR f.episode
UNION
-- A 4K-only destination must not consume the HD option on the same title.
SELECT p.kind,p.tmdb_id,false,p.season_number,e.episode_number
FROM public.request_plex_parts p
LEFT JOIN LATERAL unnest(p.episode_numbers) AS e(episode_number) ON true
WHERE NOT p.is_4k
  AND EXISTS (SELECT FROM public.face_request_targets f WHERE f.kind=p.kind AND f.is_4k)
  AND NOT EXISTS (SELECT FROM public.request_targets r WHERE r.kind=p.kind AND NOT r.is_4k AND r.library_id IS NOT NULL);
