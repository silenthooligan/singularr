-- A Plex section key is only unique within one server. Configuration lives independently
-- of the observations that discovery replaces and never owns a media file.
-- A downgrade retains a populated table so the owner's choices return on upgrade.
CREATE TABLE IF NOT EXISTS owner_library_configurations (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    source text NOT NULL,
    machine text NOT NULL CHECK (machine <> ''),
    section text NOT NULL,
    kind text NOT NULL CHECK (kind IN ('movie', 'show')),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    display_name text CHECK (length(display_name) BETWEEN 1 AND 160),
    mode text NOT NULL CHECK (mode IN ('discovery', 'native', 'connected', 'catalog')),
    manager text,
    profile text,
    visible boolean NOT NULL,
    UNIQUE (source, machine, section, kind),
    CHECK ((mode='connected') = (manager IS NOT NULL)),
    CHECK ((mode IN ('native', 'connected')) = (profile IS NOT NULL))
);

CREATE VIEW owner_library_sections AS
SELECT l.id AS library, l.name AS observed_name, l.integration AS source, l.machine_id AS machine,
       l.section_key AS section, l.kind, l.managed_by AS discovered_manager,
       c.id::text AS configuration_id, coalesce(c.revision,0) AS revision, c.display_name,
       coalesce(c.mode,'discovery') AS mode, c.manager, c.profile, coalesce(c.visible,true) AS visible
FROM libraries l LEFT JOIN owner_library_configurations c
  ON (c.source,c.machine,c.section,c.kind)=(l.integration,l.machine_id,l.section_key,l.kind)
WHERE l.integration IS NOT NULL AND l.machine_id <> '' AND l.section_key IS NOT NULL
  AND l.kind IN ('movie','show');

-- Names and managers for workspace presentation, including older, unbound observations.
CREATE VIEW workspace_library_sources AS
SELECT l.id, coalesce(c.display_name,l.name) AS name, l.section_key,
       CASE WHEN c.mode IS NULL OR c.mode='discovery' THEN l.managed_by ELSE c.manager END AS managed_by
FROM libraries l LEFT JOIN owner_library_configurations c
  ON (c.source,c.machine,c.section,c.kind)=(l.integration,l.machine_id,l.section_key,l.kind);
