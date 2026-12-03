/**
 * The host side of the bridge: every call an app makes is checked, held to
 * the app's manifest, rate limited and only then handed to the handler for
 * its method. Handlers run
 * as the viewing person through the workspace's own APIs; this module never
 * reaches data itself.
 */
import { type AppManifest, undeclared } from './manifest';
import {
  type BridgeCall,
  type BridgeMethod,
  type BridgeResponse,
  parseCall,
  type RawCall,
  RESULT,
  WRITE_METHODS,
} from './protocol';
import { createRateLimiter, type RateLimiter } from './rate-limit';

/** A refusal whose message is safe to hand to the app. */
export class BridgeRefusal extends Error {}

export type BridgeHandlers = {
  [Method in BridgeMethod]: (
    call: Extract<BridgeCall, { method: Method }>
  ) => Promise<unknown>;
};

export const UNAVAILABLE = 'This request could not be completed. Try again.';
export const TOO_MANY = 'Too many requests. Wait a moment and try again.';

export type Bridge = { answer: (call: RawCall) => Promise<BridgeResponse> };

/** Limits for one running app: bursts of reads, fewer writes. */
export function defaultLimiters(): { calls: RateLimiter; writes: RateLimiter } {
  return {
    calls: createRateLimiter({ capacity: 40, perSecond: 10 }),
    writes: createRateLimiter({ capacity: 10, perSecond: 1 }),
  };
}

function run(handlers: BridgeHandlers, call: BridgeCall): Promise<unknown> {
  // Each method's handler gets its own call shape; the union narrows here.
  switch (call.method) {
    case 'runQuery':
      return handlers.runQuery(call);
    case 'readRows':
      return handlers.readRows(call);
    case 'addRow':
      return handlers.addRow(call);
    case 'updateRow':
      return handlers.updateRow(call);
    case 'listTasks':
      return handlers.listTasks(call);
    case 'createTask':
      return handlers.createTask(call);
    case 'listContacts':
      return handlers.listContacts(call);
    case 'listCompanies':
      return handlers.listCompanies(call);
    case 'runAction':
      return handlers.runAction(call);
    case 'me':
      return handlers.me(call);
    case 'toast':
      return handlers.toast(call);
    case 'showFile':
      return handlers.showFile(call);
    case 'download':
      return handlers.download(call);
    case 'print':
      return handlers.print(call);
    case 'createDocument':
      return handlers.createDocument(call);
    case 'copyText':
      return handlers.copyText(call);
  }
}

export function createBridge(options: {
  handlers: BridgeHandlers;
  /** What the running version declares; every other call is refused. */
  manifest: AppManifest;
  limiters?: { calls: RateLimiter; writes: RateLimiter };
}): Bridge {
  const limiters = options.limiters ?? defaultLimiters();
  return {
    async answer(raw) {
      const refuse = (error: string): BridgeResponse => ({
        type: RESULT,
        id: raw.id,
        ok: false,
        error,
      });
      const parsed = parseCall(raw.method, raw.args);
      if (parsed.isErr()) return refuse(parsed.error);
      const call = parsed.value;
      const refusal = undeclared(options.manifest, call);
      if (refusal !== null) return refuse(refusal);
      if (!limiters.calls.take()) return refuse(TOO_MANY);
      if (WRITE_METHODS.has(call.method) && !limiters.writes.take())
        return refuse(TOO_MANY);
      try {
        const value = await run(options.handlers, call);
        return { type: RESULT, id: raw.id, ok: true, value: value ?? null };
      } catch (thrown) {
        return refuse(
          thrown instanceof BridgeRefusal ? thrown.message : UNAVAILABLE
        );
      }
    },
  };
}
