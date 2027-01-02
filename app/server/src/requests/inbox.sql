-- Keep the ranking projection narrow. Only the IDs in the two requested windows
-- go on to artwork, provider ratings, season rules and download enrichment.
/*CONNECTED*/, source AS NOT MATERIALIZED (
    SELECT r.id, concat('r-',r.id) AS row_key, r.kind, coalesce(m.title,t.title,'Unknown title') AS title,
           coalesce(m.year,t.year) AS year, r.requested_by AS person, r.requested_by_id AS person_id,
           r.requested_at AS at, CASE WHEN r.is_4k THEN '4K' ELSE 'HD' END AS target,
           r.title_id, r.seasons, NULL::integer AS episode,NULL::text AS receipt_label,
           CASE WHEN r.request_status = 'pending' THEN 'requested'
                WHEN r.request_status = 'withdrawn' THEN 'withdrawn'
                WHEN r.request_status = 'declined' THEN 'declined'
                WHEN r.request_status = 'failed' THEN 'failed'
                WHEN r.request_status NOT IN ('approved','completed') THEN 'pending'
                WHEN r.media_status = 'available' THEN 'available'
                WHEN r.title_id = ANY($2) THEN 'attention'
                WHEN r.title_id = ANY($3) THEN 'importing'
                WHEN r.title_id = ANY($4) THEN 'downloading'
                WHEN r.media_status = 'partially_available' THEN 'partial'
                WHEN r.request_status = 'completed' AND r.media_status IN ('deleted','unknown','blocklisted') THEN 'missing'
                ELSE 'approved' END AS status
      FROM requests r
      LEFT JOIN request_media m ON m.kind=r.kind AND m.tmdb_id=r.tmdb_id
      LEFT JOIN titles t ON t.id=r.title_id
     WHERE NOT $14 AND NOT EXISTS (SELECT FROM connected c WHERE c.synced_id=r.id)
       AND NOT EXISTS (SELECT FROM moved m WHERE m.request_id=r.seerr_id)
    UNION ALL
    SELECT -c.id,concat('connected-',c.id),c.kind,c.title,c.year,c.person,c.person_id,c.at,'HD',NULL,c.seasons,NULL,
           concat_ws(' ',c.label,c.detail),c.status FROM connected c
    UNION ALL
    SELECT -i.id,concat('episode-',i.id),'show',coalesce(i.title,'Show ' || i.tmdb_id),i.year,i.display_name,i.seerr_user_id,
           i.created_at,NULL,NULL,i.seasons,i.episode_number,NULL,f.state
      FROM request_intents i JOIN episode_fulfillment_facts f ON f.id=i.id
     WHERE $1 AND NOT $14 AND NOT i.is_4k AND i.tmdb_id>0 AND i.episode_number>0 AND i.seasons[1]>=0
       AND NOT EXISTS (SELECT FROM request_withdrawals w WHERE w.intent_id=i.id)
       -- A Native episode occupies one slot. It can still offer both actions.
       AND (NOT $15 OR NOT EXISTS (SELECT FROM native_request_states n WHERE n.id=i.id))
    UNION ALL
    SELECT -i.id,concat('native-',i.id),i.kind,coalesce(i.title,initcap(i.kind) || ' ' || i.tmdb_id),
           i.year,i.display_name,i.seerr_user_id,i.created_at,CASE WHEN i.is_4k THEN '4K' ELSE 'HD' END,
           NULL,coalesce(n.seasons,i.seasons),
           i.episode_number,NULL,CASE WHEN EXISTS(SELECT FROM request_withdrawals w WHERE w.intent_id=i.id)
              THEN 'withdrawn' WHEN n.status='removed' THEN 'missing' ELSE n.status END
      FROM request_intents i JOIN native_request_states n ON n.id=i.id
     WHERE $1 AND $15 AND NOT $14 AND i.tmdb_id>0 AND i.kind IN ('movie','show')
), indexed AS NOT MATERIALIZED (
    SELECT s.*,
           CASE WHEN status IN ('requested','pending') THEN 'waiting'
                WHEN status IN ('available','partial') THEN 'available'
                WHEN status IN ('failed','attention','missing') THEN 'attention'
                WHEN status IN ('declined','withdrawn') THEN status ELSE 'moving' END AS bucket,
           ($5::bigint IS NULL OR person_id=$5) AND (cardinality($6::text[]) = 0 OR NOT EXISTS (
               SELECT FROM unnest($6::text[]) word WHERE strpos(lower(concat_ws(' ',
                   title,year,person,kind,target,status,receipt_label,
                   CASE WHEN status IN ('requested','pending') THEN 'pending awaiting approval'
                        WHEN status='awaitingPlex' THEN 'awaiting Plex'
                        WHEN status IN ('failed','attention','missing') THEN 'needs attention'
                        WHEN status='declined' AND episode IS NOT NULL THEN 'outside request rules' END,
                   CASE WHEN kind='show' THEN concat('season',CASE WHEN cardinality(seasons)<>1 THEN 's' END,' ',array_to_string(seasons,' and ')) END,
                   CASE WHEN episode IS NOT NULL THEN concat('single episode ',episode,' S',lpad(seasons[1]::text,greatest(2,length(seasons[1]::text)),'0'),'E',lpad(episode::text,greatest(2,length(episode::text)),'0')) END
               )),word)=0)) AS matches
      FROM source s
), counts AS MATERIALIZED (
    SELECT kind,bucket,count(*) AS overall,count(*) FILTER (WHERE matches) AS matched
      FROM indexed GROUP BY kind,bucket
), pages AS (
    SELECT p.kind, p.size, least(p.page-1, greatest(0, (n.total-1)/nullif(p.size,0))) * p.size AS skip
      FROM (VALUES ('movie',$8::int,$9::bigint),('show',$10::int,$11::bigint)) p(kind,size,page)
      CROSS JOIN LATERAL (SELECT coalesce(sum(c.matched),0)::bigint AS total FROM counts c
                          WHERE c.kind=p.kind AND ($7='all' OR c.bucket=$7)) n
     WHERE p.size>0 AND n.total>0
), result AS (
SELECT kind,bucket,overall,matched,'{}'::text[] AS ids FROM counts
UNION ALL
SELECT p.kind,'page',0,0,CASE p.kind WHEN 'movie' THEN ARRAY(
    SELECT i.row_key FROM indexed i
     WHERE i.kind='movie' AND i.matches AND ($7='all' OR i.bucket=$7)
     ORDER BY /*MOVIE_SORT*/, abs(i.id) DESC,i.id DESC,i.row_key DESC
     LIMIT p.size OFFSET p.skip
) ELSE ARRAY(
    SELECT i.row_key FROM indexed i
      LEFT JOIN LATERAL (
          SELECT sum(sc.total_episode_count) AS asked,sum(sc.episode_file_count) AS held
            FROM seasons sc WHERE /*SEASON_SORT*/ AND sc.title_id=i.title_id
              AND (sc.season_number=ANY(i.seasons) OR (cardinality(i.seasons)=0 AND sc.season_number>0))
      ) library ON true
     WHERE i.kind='show' AND i.matches AND ($7='all' OR i.bucket=$7)
     ORDER BY /*SHOW_SORT*/, abs(i.id) DESC,i.id DESC,i.row_key DESC
     LIMIT p.size OFFSET p.skip
) END FROM pages p
UNION ALL
SELECT kind,'focus',0,0,ARRAY[concat('connected-',id)] FROM connected
WHERE id=$12 OR synced_id=$13
)
SELECT result.*, (
    SELECT coalesce(jsonb_agg(to_jsonb(c)-'synced_id'),'[]'::jsonb)
    FROM connected c WHERE concat('connected-',c.id)=ANY(result.ids)
) FROM result ORDER BY kind,bucket
