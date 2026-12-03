import { envsafe, str } from 'envsafe';
import type { CanvasBrowserConfig } from './canvas/render';
import { llmRoutesEnabled } from './llm-routes';
import type { D1Database } from './traces-db';

export type Bindings = CanvasBrowserConfig & {
  /** Tags exported spans with deployment.environment (matches DD_ENV). */
  ENVIRONMENT: string | undefined;
  /** OTLP/HTTP traces endpoint; unset disables trace export. */
  OTEL_EXPORTER_OTLP_ENDPOINT: string | undefined;
  /** Datadog API key attached to trace exports when the endpoint is a
   * Datadog intake; secret, set via `wrangler secret put DD_API_KEY`. */
  DD_API_KEY: string | undefined;
  ANTHROPIC_API_KEY: string | undefined;
  CEREBRAS_API_KEY: string | undefined;
  OPENAI_API_KEY: string | undefined;
  /** Optional: only needed when a request names the `google` provider. */
  GOOGLE_GENERATIVE_AI_API_KEY: string | undefined;
  SYNC_WS_BASE: string;
  /** D1 database storing edit-session traces. Absent in envs without the binding. */
  TRACES_DB: D1Database | undefined;
  /** Shared admin key gating the trace-read endpoint; validated via getEnv. */
  TRACE_ADMIN_KEY: string | undefined;
  /** Org internal service-to-service key; accepted on the trace endpoints via
   * the `x-internal-auth-key` header (used by the delete-document worker). */
  INTERNAL_API_KEY: string | undefined;
  /** `on` serves the model routes (`/edit`, canvas `edit`); anything else
   * refuses them and the worker reads no provider key. See `llm-routes.ts`. */
  AI_EDITING_LLM_ROUTES: string | undefined;
};

export type Env = ReturnType<typeof validateEnv>;

function validateEnv(rawEnv: Bindings) {
  const { SYNC_WS_BASE, TRACE_ADMIN_KEY, INTERNAL_API_KEY } = rawEnv;
  const llmRoutes = llmRoutesEnabled(rawEnv);
  // With the model routes off no provider key is read at all: the validated
  // env carries empty keys even if the process has some, so nothing
  // downstream can build a provider client, and the mechanical routes start
  // with no key present.
  const {
    ANTHROPIC_API_KEY,
    CEREBRAS_API_KEY,
    OPENAI_API_KEY,
    GOOGLE_GENERATIVE_AI_API_KEY,
  } = llmRoutes ? rawEnv : NO_PROVIDER_KEYS;
  const requiredWhenOn = llmRoutes
    ? str({ allowEmpty: false })
    : str({ default: '', allowEmpty: true });
  const validated = envsafe(
    {
      ANTHROPIC_API_KEY: requiredWhenOn,
      // Empty when unset; a chain naming `cerebras` skips it and uses the
      // next model, and a chain of only `cerebras` fails at request time.
      CEREBRAS_API_KEY: str({ default: '', allowEmpty: true }),
      OPENAI_API_KEY: requiredWhenOn,
      // Empty when unset; resolving a `google` model then fails loudly at
      // request time instead of blocking every other request at boot.
      GOOGLE_GENERATIVE_AI_API_KEY: str({ default: '', allowEmpty: true }),
      SYNC_WS_BASE: str({ allowEmpty: false }),
      // Empty when unset; the trace-read endpoint stays closed until it's set.
      TRACE_ADMIN_KEY: str({ default: '', allowEmpty: true }),
      // Empty when unset; internal-key trace access stays closed until it's set.
      INTERNAL_API_KEY: str({ default: '', allowEmpty: true }),
    },
    {
      env: {
        ANTHROPIC_API_KEY,
        CEREBRAS_API_KEY,
        OPENAI_API_KEY,
        GOOGLE_GENERATIVE_AI_API_KEY,
        SYNC_WS_BASE,
        TRACE_ADMIN_KEY,
        INTERNAL_API_KEY,
      },
    }
  );
  return { ...validated, llmRoutes };
}

const NO_PROVIDER_KEYS = {
  ANTHROPIC_API_KEY: '',
  CEREBRAS_API_KEY: '',
  OPENAI_API_KEY: '',
  GOOGLE_GENERATIVE_AI_API_KEY: '',
};

// Keyed by the bindings object: one per isolate in production, one per case
// in tests that boot the routes under different settings.
const cachedEnv = new WeakMap<Bindings, Env>();
export function getEnv(rawEnv: Bindings): Env {
  let env = cachedEnv.get(rawEnv);
  if (env === undefined) {
    env = validateEnv(rawEnv);
    cachedEnv.set(rawEnv, env);
  }
  return env;
}
