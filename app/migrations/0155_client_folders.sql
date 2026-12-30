-- A download client can name its folders by other paths than Singularr sees. What a finished
-- download showed: the folder as the client names it, and the same folder here.
CREATE TABLE client_folders (
    client   text        NOT NULL,
    named    text        NOT NULL,
    folder   text        NOT NULL,
    found_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (client, named)
);
