-- What a key may do beyond reading: its grants. A grant is an area whole, `{"area": "processing"}`,
-- or the area's reads and only the actions it lists by integration id, Singularr's own changes under
-- `singularr`: `{"area": "settings", "actions": {"singularr": ["settings"]}}`. The areas are
-- acquire, processing, library, settings and stats; `all` is every area. The owner chooses them
-- when making the key; a key never makes, widens or revokes a key.
--
-- The stored keys keep exactly what they could do. Their scopes were checked in a few places only:
-- `library` ran the folder scans, the home movies' annotations, a job or an integration's read now
-- and the guides' check (the library area, whole); `settings` saved the installation's settings and
-- showed the owners' addresses (the settings area narrowed to Singularr's settings); `admin` held
-- both, and every scope with them, `read` included; `acquire` was checked nowhere and gives
-- nothing. `scopes` keeps whether a key reads: an `admin` key without `read` read everything, so
-- it gains the word `read` here; any other key without `read` is refused every route, as before.
-- A key made from now on is stored with `read` alone. The one thing a stored key loses: an
-- `admin` key managed keys. No key does now.
ALTER TABLE api_keys ADD COLUMN grants jsonb NOT NULL DEFAULT '[]'::jsonb
    CHECK (jsonb_typeof(grants) = 'array');

UPDATE api_keys SET grants = (
    SELECT COALESCE(jsonb_agg(mapped.grant_of ORDER BY mapped.ord), '[]'::jsonb)
    FROM (
        SELECT 1 AS ord, '{"area": "library"}'::jsonb AS grant_of
         WHERE api_keys.scopes && ARRAY['library', 'admin']
        UNION ALL
        SELECT 2, '{"area": "settings", "actions": {"singularr": ["settings"]}}'::jsonb
         WHERE api_keys.scopes && ARRAY['settings', 'admin']
    ) mapped
);

-- An `admin` key read every route: it keeps reading.
UPDATE api_keys SET scopes = array_append(scopes, 'read')
 WHERE 'admin' = ANY(scopes) AND NOT 'read' = ANY(scopes);
