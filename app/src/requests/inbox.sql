-- Keep the ranking projection narrow. Only the IDs in the two requested windows
-- go on to artwork, provider ratings, season rules and download enrichment.
WITH source AS (
    SELECT r.id, r.kind, coalesce(m.title,t.title,'Unknown title') AS title,
           coalesce(m.year,t.year) AS year, r.requested_by AS person, r.requested_by_id AS person_id,
           r.requested_at AS at, CASE WHEN r.is_4k THEN '4K' ELSE 'HD' END AS target,
           r.title_id, r.seasons, NULL::integer AS episode,
           CASE WHEN r.request_status = 'pending' THEN 'requested'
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
    UNION ALL
    SELECT -i.id,'show',coalesce(i.title,'Show ' || i.tmdb_id),i.year,i.display_name,i.seerr_user_id,
           i.created_at,NULL,NULL,i.seasons,i.episode_number,f.state
      FROM request_intents i JOIN episode_fulfillment_facts f ON f.id=i.id
     WHERE $1 AND i.tmdb_id>0 AND i.episode_number>0 AND i.seasons[1]>=0
), indexed AS (
    SELECT s.*,
           CASE WHEN status IN ('requested','pending') THEN 'waiting'
                WHEN status IN ('available','partial') THEN 'available'
                WHEN status='declined' THEN 'declined' ELSE 'moving' END AS bucket,
           ($5::bigint IS NULL OR person_id=$5) AND NOT EXISTS (
               SELECT FROM unnest($6::text[]) word WHERE strpos(lower(concat_ws(' ',
                   title,year,person,kind,target,status,
                   CASE WHEN status IN ('requested','pending') THEN 'pending awaiting approval'
                        WHEN status='awaitingPlex' THEN 'awaiting Plex'
                        WHEN status='attention' THEN 'needs attention'
                        WHEN status='declined' AND episode IS NOT NULL THEN 'outside request rules' END,
                   CASE WHEN kind='show' THEN concat('season',CASE WHEN cardinality(seasons)<>1 THEN 's' END,' ',array_to_string(seasons,' and ')) END,
                   CASE WHEN episode IS NOT NULL THEN concat('single episode ',episode,' S',lpad(seasons[1]::text,greatest(2,length(seasons[1]::text)),'0'),'E',lpad(episode::text,greatest(2,length(episode::text)),'0')) END
               )),word)=0) AS matches
      FROM source s
), counts AS (
    SELECT kind,bucket,count(*) AS overall,count(*) FILTER (WHERE matches) AS matched
      FROM indexed GROUP BY kind,bucket
), ranked AS (
    SELECT i.kind,i.id, paging.size,paging.page,
           count(*) OVER (PARTITION BY i.kind) AS total,
           row_number() OVER (PARTITION BY i.kind ORDER BY /*SORT*/, abs(i.id) DESC,i.id DESC) AS pos
      FROM indexed i
      CROSS JOIN LATERAL (SELECT CASE i.kind WHEN 'movie' THEN $8::int ELSE $10::int END AS size,
                                 CASE i.kind WHEN 'movie' THEN $9::bigint ELSE $11::bigint END AS page) paging
      LEFT JOIN LATERAL (
          SELECT sum(sc.total_episode_count) AS asked,sum(sc.episode_file_count) AS held
            FROM seasons sc WHERE /*SEASON_SORT*/ AND i.kind='show' AND sc.title_id=i.title_id
               AND (sc.season_number=ANY(i.seasons) OR (cardinality(i.seasons)=0 AND sc.season_number>0))
      ) library ON true
     WHERE i.matches AND ($7='all' OR bucket=$7) AND paging.size>0
), numbered AS (
    SELECT *,least(page-1,(total-1)/size)*size AS start FROM ranked
)
SELECT kind,bucket,overall,matched,'{}'::bigint[] AS ids FROM counts
UNION ALL
SELECT kind,'page',0,0,array_agg(id ORDER BY pos) FROM numbered
 WHERE pos>start AND pos<=start+size GROUP BY kind
