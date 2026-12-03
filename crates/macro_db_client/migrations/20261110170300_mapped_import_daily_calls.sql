-- Composio calls imports through a mapping make, per person, app and UTC
-- day, so one connection's imports stop at a daily cap
-- (`DAILY_IMPORT_CALLS`) instead of running up the bill. Each call is
-- counted before it is made; a count at the cap refuses the call.
CREATE TABLE import_mapped_calls_daily (
    day     DATE   NOT NULL,
    user_id TEXT   NOT NULL,
    toolkit TEXT   NOT NULL,
    calls   BIGINT NOT NULL DEFAULT 0 CHECK (calls >= 0),
    PRIMARY KEY (day, user_id, toolkit)
);
