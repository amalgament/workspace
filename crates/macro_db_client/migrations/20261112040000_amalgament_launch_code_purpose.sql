-- Which handoff a launch code belongs to (2026-11-11, review of MCP
-- sign-in): the console's browser session, or an MCP client's sign-in. A code
-- redeems only for the purpose it was minted for, so a console code can never
-- be redeemed as an MCP one or the other way round. Codes live a minute;
-- anything outstanding at migration time was minted by the console.
CREATE TYPE amalgament_launch_purpose AS ENUM ('console', 'mcp');

ALTER TABLE amalgament_launch_code
    ADD COLUMN purpose amalgament_launch_purpose NOT NULL DEFAULT 'console';
