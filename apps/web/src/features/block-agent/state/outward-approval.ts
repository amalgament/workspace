/**
 * Whether a held call leaves the workspace, mirroring `sends_outward` in
 * `crates/agent_egress/src/domain/approval/outward.rs`: the server asks for
 * each such call and never remembers an approval of one, so its card offers
 * no "Always allow". Arguments decide some Macro tools on the server
 * (`CreateCalendarEvent` with guests, a public `UpdateSharing`); by name
 * alone they are left to the server, which approves them once anyway.
 */

/** Macro tools that always reach outside the workspace. */
const MACRO_OUTWARD_TOOLS = new Set([
  'SendConfirmedEmail',
  'CreateConfirmedCalendarEvent',
  'UpdateCalendarEvent',
  'InviteTeamMember',
  'InviteOutsideTeamMember',
  'CallConnection',
  'PublishApp',
  // Changes the customer's live domain at their DNS provider.
  'AddDomainRecords',
  'WebFetch',
  'WebSearch',
]);

/** Whether `tool` on `serverSlug` leaves the workspace. */
export function sendsOutward(serverSlug: string, tool: string): boolean {
  // Any connected app or custom server: the server alone knows which of its
  // tools are exact, known reads, so the card treats every one as outward
  // (no "Always allow"); the server refuses a standing approval for it too.
  if (serverSlug !== 'macro') return true;
  return MACRO_OUTWARD_TOOLS.has(tool);
}
