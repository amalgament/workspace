import { brand } from './brand';

/**
 * Identity for the first-party "Macro" system bot. Mirrors
 * `bot_id::MACRO_AI_BOT_ID` on the backend. Macro is a global system bot
 * available in every channel; mentioning it triggers an AI reply in a thread.
 */
export const MACRO_AGENT_BOT_ID = '00000000-0000-0000-0000-00000000a1a1';

/**
 * Canonical principal id for Macro, matching the `bot|<uuid>` form used for
 * bot senders and participants everywhere else. New mentions must always use
 * this form; the bare UUID is only accepted for historical content.
 */
export const MACRO_AGENT_PRINCIPAL_ID = `bot|${MACRO_AGENT_BOT_ID}`;

/**
 * Display name for the built-in AI bot (the brand's AI name). Only what users
 * see; the id stays as it is because mentions persist it in documents and
 * messages.
 */
export const MACRO_AGENT_NAME = brand().aiName;

/**
 * User-facing name for Macro's built-in harness (`in-memory` / `macro-inmem`).
 * Wire slugs stay as they are; this is only what the UI prints.
 */
export const MACRO_HARNESS_NAME = `${brand().name} Agent`;

/**
 * The built-in AI's `@` handle (`@ai`). Mirrors `bot_id::MACRO_AI_HANDLE`.
 * Stored mentions carry the bot id, not the handle, so mentions written as
 * `@macro` before the rename still resolve.
 */
export const MACRO_AGENT_HANDLE = 'ai';

/**
 * Whether an id refers to the Macro bot. Accepts both the bare UUID and
 * the `bot|<uuid>` participant/sender form.
 */
export function isMacroAgentId(id: string | undefined): boolean {
  if (!id) return false;
  const bare = id.startsWith('bot|') ? id.slice('bot|'.length) : id;
  return bare === MACRO_AGENT_BOT_ID;
}

/**
 * Whether an id is a bot principal: the canonical `bot|<uuid>` form used for
 * bot senders, participants, and mentions, or the Macro bot's bare UUID
 * (accepted for historical content only).
 */
export function isBotPrincipalId(id: string | undefined): boolean {
  return id?.startsWith('bot|') === true || isMacroAgentId(id);
}
