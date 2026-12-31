-- Only one active owner library can represent a Plex section. Archiving releases the link.
CREATE UNIQUE INDEX defined_library_plex_source ON defined_libraries ((definition->'plexSource'))
WHERE NOT archived AND definition ? 'plexSource';

CREATE VIEW linkable_plex_sections AS
SELECT s.* FROM owner_library_sections s JOIN engine_state e ON e.engine=s.source AND e.kind='plex';

CREATE VIEW defined_plex_sections AS
SELECT d.id, s.library, s.source, s.section, s.kind
FROM defined_libraries d JOIN linkable_plex_sections s
  ON d.definition->'plexSource' = jsonb_build_object(
      'source', s.source, 'machine', s.machine, 'section', s.section, 'kind', s.kind)
  AND d.definition->>'kind' = s.kind
WHERE NOT d.archived;

CREATE INDEX title_server_section_titles ON title_server (server, library_id, title_id);
CREATE VIEW defined_plex_titles AS
SELECT DISTINCT s.id, t.title_id
FROM defined_plex_sections s JOIN title_server t
  ON t.server=s.source AND t.library_id=s.library
JOIN titles c ON c.id=t.title_id AND c.kind=s.kind;
