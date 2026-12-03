-- Runs in the install window with every service stopped.
SET LOCAL lock_timeout = '5s';

-- The link name each app was published at, kept after it is taken down, so
-- publishing it again brings back the same link and shared, printed or
-- indexed links keep working. Rows go only with the app.
CREATE TABLE app_publication_slugs (
    app_id uuid PRIMARY KEY REFERENCES app_entities (id) ON DELETE CASCADE,
    slug text NOT NULL UNIQUE CHECK (slug ~ '^[a-z2-7]{12}$')
);

INSERT INTO app_publication_slugs (app_id, slug)
SELECT app_id, slug FROM app_publications;
