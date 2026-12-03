-- Apps published at a link for people outside the workspace. One live
-- publication per app; it pins one version and holds only what the owner
-- approved (policy). user_id is the owner who published it. Deleting the
-- app, its owner or the publication removes its codes and visitor sessions.
CREATE TABLE app_publications (
    id uuid PRIMARY KEY,
    app_id uuid NOT NULL UNIQUE REFERENCES app_entities (id) ON DELETE CASCADE,
    slug text NOT NULL UNIQUE CHECK (slug ~ '^[a-z2-7]{12}$'),
    version integer NOT NULL CHECK (version >= 1),
    user_id text NOT NULL REFERENCES "User" (id) ON DELETE CASCADE ON UPDATE CASCADE,
    team_id uuid,
    audience text NOT NULL CHECK (audience IN ('public', 'invite')),
    policy jsonb NOT NULL,
    invites text[] NOT NULL DEFAULT '{}',
    published_at timestamptz NOT NULL
);

-- Sign-in codes for invite publications: only a hash is kept.
CREATE TABLE app_publication_codes (
    publication_id uuid NOT NULL REFERENCES app_publications (id) ON DELETE CASCADE,
    email text NOT NULL,
    code_hash bytea NOT NULL,
    expires_at timestamptz NOT NULL,
    tries integer NOT NULL DEFAULT 0,
    PRIMARY KEY (publication_id, email)
);

-- Signed-in visitors, by the hash of their bearer token.
CREATE TABLE app_publication_visitors (
    token_hash bytea PRIMARY KEY,
    publication_id uuid NOT NULL REFERENCES app_publications (id) ON DELETE CASCADE,
    email text NOT NULL,
    expires_at timestamptz NOT NULL
);

CREATE INDEX app_publication_visitors_publication_id_idx
    ON app_publication_visitors (publication_id);
