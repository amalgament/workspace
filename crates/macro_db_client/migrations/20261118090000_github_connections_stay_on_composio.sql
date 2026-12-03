-- Amalgament: upstream's 20261029152749_overlay_github_mcp added an overlay
-- row for `github`, so GitHub would connect through upstream's own MCP link
-- and every existing GitHub connection (and its shares) would stop being
-- read. Here GitHub stays on the connection provider (owner decision,
-- 2026-11-17), so that one row is removed again. Only the row upstream wrote
-- is touched: the same slug and the same server URL. Running this again, or
-- where the row is already gone, changes nothing. No connection could have
-- been made against the overlay between the two migrations: they apply in
-- the same run.
DELETE FROM mcp_overlays
WHERE app_slug = 'github'
  AND server_url = 'https://api.githubcopilot.com/mcp';
