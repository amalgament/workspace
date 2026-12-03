import type { Context } from 'hono';

/**
 * The switch for the routes that call a model provider: `POST /edit`, the
 * `edit` action of `POST /canvas`, and `POST /spreadsheet/instructions`. Every other route is mechanical: it
 * runs no model and needs no provider key.
 *
 * Only the exact value `on` turns the model routes on. Unset, empty or
 * anything else is off, so a host that never set the flag cannot spend a
 * provider key. With the flag off the worker reads no provider key (see
 * `getEnv`) and starts without any.
 *
 * Mechanical routes need no credit hold because they run no model. The model
 * routes have no prepaid reservation of their own, so a host that bills AI
 * against prepaid credit keeps this off.
 */
export function llmRoutesEnabled(env: {
  AI_EDITING_LLM_ROUTES?: string | undefined;
}): boolean {
  return env.AI_EDITING_LLM_ROUTES === 'on';
}

/** The fixed answer of a model route while the switch is off. */
export const LLM_ROUTES_OFF = {
  error:
    'AI editing with a model is turned off on this server. No edit was attempted. Direct edits (ReplaceDocumentContent, ApplyCanvasEdits) do not need it.',
  code: 'llm_routes_off',
} as const;

/** HTTP status of {@link LLM_ROUTES_OFF}. */
export const LLM_ROUTES_OFF_STATUS = 403;

/** Answer {@link LLM_ROUTES_OFF}. Callers return this before doing any work. */
export function refuseLlmRoute(c: Context): Response {
  return c.json(LLM_ROUTES_OFF, LLM_ROUTES_OFF_STATUS);
}
