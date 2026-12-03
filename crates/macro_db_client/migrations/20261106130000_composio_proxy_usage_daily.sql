-- Daily count of Composio proxy calls, each of which Composio bills.
--
-- One row per UTC day, email link, toolkit and operation label (`purpose`,
-- such as `GET gmail/users/me/messages`). `link_id` is null for calls that
-- serve no email link (imports, agent tools). Writers upsert, adding one to
-- `calls` and, for a failed call, one to `errors`.
--
-- The key includes a nullable column, so it is a unique constraint with
-- NULLS NOT DISTINCT rather than a primary key. There is deliberately no
-- foreign key to email_links: usage is a billing record that outlives the
-- link, and setting link_id to null on delete could collide with an existing
-- null row for the same day. Rows are never read on a hot path.
CREATE TABLE composio_proxy_usage_daily (
    day      DATE   NOT NULL,
    link_id  UUID,
    toolkit  TEXT   NOT NULL,
    purpose  TEXT   NOT NULL,
    calls    BIGINT NOT NULL DEFAULT 0 CHECK (calls >= 0),
    errors   BIGINT NOT NULL DEFAULT 0 CHECK (errors >= 0),
    CONSTRAINT composio_proxy_usage_daily_key
        UNIQUE NULLS NOT DISTINCT (day, link_id, toolkit, purpose)
);
