-- Owner-defined libraries have no dependency on the latest connector inventory.
CREATE TABLE IF NOT EXISTS defined_libraries (
    id text PRIMARY KEY DEFAULT ('lib-' || gen_random_uuid()::text),
    creation_key text NOT NULL UNIQUE,
    definition jsonb NOT NULL,
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    archived boolean NOT NULL DEFAULT false,
    CHECK (definition->>'kind' IN ('movie','show')),
    CHECK (length(definition->'choices'->>'displayName') BETWEEN 1 AND 160),
    CHECK (jsonb_typeof(definition->'destinations')='array')
);

-- A queued job can keep the exact selection it was admitted against.
CREATE TABLE IF NOT EXISTS defined_library_revisions (
    library_id text NOT NULL REFERENCES defined_libraries(id),
    revision bigint NOT NULL,
    definition jsonb NOT NULL,
    archived boolean NOT NULL,
    PRIMARY KEY(library_id,revision)
);
CREATE FUNCTION keep_defined_library_revision() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO defined_library_revisions VALUES (NEW.id,NEW.revision,NEW.definition,NEW.archived);
    RETURN NEW;
END $$;
CREATE TRIGGER keep_defined_library_revision AFTER INSERT OR UPDATE ON defined_libraries
    FOR EACH ROW EXECUTE FUNCTION keep_defined_library_revision();
