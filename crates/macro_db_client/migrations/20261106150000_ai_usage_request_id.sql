-- The user request (one chat message) an AI call served, so a platform rate
-- card can price per message rather than per call. NULL for calls that serve
-- no single request (agents, routines, background work); those are priced
-- at cost plus the fee. Nullable, no default: adding it is a catalog-only
-- change and takes no table rewrite.
SET LOCAL lock_timeout = '5s';

ALTER TABLE ai_usage ADD COLUMN request_id UUID;
