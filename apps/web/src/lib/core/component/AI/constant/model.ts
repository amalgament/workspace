import OpenAiIcon from '@core/component/AI/assets/openai.svg';
import {
  amalgamentSurfaces,
  isFeatureEnabled,
} from '@core/constant/featureFlags';
import ClaudeIcon from '@icon/wide-claude.svg';
import { FreeTierModel } from '@service-cognition/generated/schemas/freeTierModel';

/**
 * Frontend-owned set of model ids. These are the `provider/model` ids the
 * backend router expects as plain strings (the provider segment is how routing
 * picks the provider) — the backend `AgentModel` enum is intentionally not
 * exposed to the frontend. Reference these constants instead of hardcoding
 * strings.
 *
 * Sonnet 5.5 and Opus 5.5 are the current Anthropic generation. Haiku 4.5
 * stays as the fast model; older Sonnet, Opus, and Fable ids are absent, so a
 * persisted chat on one falls back to the default. No Google model is
 * offered: Google's unpaid Gemini tier may train on what it is sent.
 */
export const Model = {
  sonnet55: 'anthropic/claude-sonnet-5-5',
  opus55: 'anthropic/claude-opus-5-5',
  haiku45: 'anthropic/claude-haiku-4-5',
  gpt6Astra: 'openai/gpt-6-astra',
  gpt61Sol: 'openai/gpt-6.1-sol',
  gpt56: 'openai/gpt-5.6',
  gpt56Mini: 'openai/gpt-5.6-mini',
} as const;

/**
 * A model served through the AI gateway (`vercel/<vendor>/<model>`). The
 * backend lists the ones chat may offer (`GET /chat/models`) while its
 * gateway route is on; the frontend never names one itself.
 */
export type GatewayModelId = `vercel/${string}`;

/** Whether `id` is a gateway model id. */
export function isGatewayModel(id: string): id is GatewayModelId {
  return /^vercel\/[^/]+\/.+/.test(id);
}

// `Model` is both a value (the const above) and a type: the union of the app's
// own api ids, plus any gateway id the backend offers.
export type Model = (typeof Model)[keyof typeof Model] | GatewayModelId;
/** Alias kept for existing call sites. */
export type TModel = Model;

type ExhaustiveMap = {
  [K in TModel]: any;
};

export const MODEL_PRETTYNAME: ExhaustiveMap = {
  'anthropic/claude-sonnet-5-5': 'Sonnet 5.5',
  'anthropic/claude-opus-5-5': 'Opus 5.5',
  'anthropic/claude-haiku-4-5': 'Haiku 4.5',
  'openai/gpt-6-astra': 'GPT-6 Astra',
  'openai/gpt-6.1-sol': 'GPT-6.1 Sol',
  'openai/gpt-5.6': 'GPT-5.6',
  'openai/gpt-5.6-mini': 'GPT-5.6 mini',
} as const;

export const MODEL_PROVIDER_ICON: ExhaustiveMap = {
  'anthropic/claude-sonnet-5-5': ClaudeIcon,
  'anthropic/claude-opus-5-5': ClaudeIcon,
  'anthropic/claude-haiku-4-5': ClaudeIcon,
  'openai/gpt-6-astra': OpenAiIcon,
  'openai/gpt-6.1-sol': OpenAiIcon,
  'openai/gpt-5.6': OpenAiIcon,
  'openai/gpt-5.6-mini': OpenAiIcon,
};

/**
 * Default model for paid users: Haiku, the standard model the rate card
 * prices at a flat 5 credits a message. Must match the backend's
 * `chat::domain::models::PAID_DEFAULT_MODEL`.
 */
export const DEFAULT_MODEL: TModel = Model.haiku45;

/**
 * Models a free user may select, generated from the backend's free tier
 * (`chat::domain::models::FREE_MODEL`). Every other model is paid-only: the
 * backend rejects it with a 403, and the selector shows it locked, where
 * selecting one opens the paywall.
 */
export const FREE_MODELS: readonly TModel[] = Object.values(FreeTierModel);

/**
 * Default model for free users, and the model for AI that runs for every plan
 * without a model choice (e.g. Home suggestions).
 */
export const FREE_DEFAULT_MODEL: TModel = FREE_MODELS[0];

/** Models a paid user may select. */
export const PAID_MODELS: readonly TModel[] = Object.values(Model);

/** Whether `id` is one of the app's own model ids. */
export function isAppModel(id: string): boolean {
  return (PAID_MODELS as readonly string[]).includes(id);
}

/**
 * Model for database AI: question answering, the database assistant, and chats
 * opened from a database. Available on both free and paid plans.
 */
export const DATABASE_MODEL: TModel = FREE_DEFAULT_MODEL;

/**
 * Whether a user may pick any model. A paid plan does; so does everyone where
 * AI is paid from prepaid credits (Amalgament surfaces), because that server
 * offers every model with a published rate to every user.
 */
export function hasEveryModel(hasPaidAccess: boolean): boolean {
  return hasPaidAccess || isFeatureEnabled(amalgamentSurfaces);
}

/** The default model for a user given their paid entitlement. */
export function defaultModelForPlan(hasPaidAccess: boolean): TModel {
  return hasEveryModel(hasPaidAccess) ? DEFAULT_MODEL : FREE_DEFAULT_MODEL;
}

/**
 * The model a new routine's Ask AI step runs on. Where AI is prepaid
 * through the gateway (Amalgament surfaces) it is Claude Haiku 5.5, which
 * the picker lists under its gateway id; elsewhere the plan's default.
 */
export const ROUTINE_GATEWAY_MODEL: GatewayModelId =
  'vercel/anthropic/claude-haiku-5.5';

/** The default model for a new routine's Ask AI step. */
export function routineDefaultModel(hasPaidAccess: boolean): TModel {
  return isFeatureEnabled(amalgamentSurfaces)
    ? ROUTINE_GATEWAY_MODEL
    : defaultModelForPlan(hasPaidAccess);
}

/** The selectable models for a user given their paid entitlement. */
export function modelsForPlan(hasPaidAccess: boolean): readonly TModel[] {
  return hasEveryModel(hasPaidAccess) ? PAID_MODELS : FREE_MODELS;
}

/** {@link DATABASE_MODEL} when the plan includes it, else the plan's default. */
export function databaseModelForPlan(hasPaidAccess: boolean): TModel {
  return modelsForPlan(hasPaidAccess).includes(DATABASE_MODEL)
    ? DATABASE_MODEL
    : defaultModelForPlan(hasPaidAccess);
}

/** Provider serving each model — mirrors the backend `provider` field. */
export const MODEL_PROVIDER: ExhaustiveMap = {
  'anthropic/claude-sonnet-5-5': 'anthropic',
  'anthropic/claude-opus-5-5': 'anthropic',
  'anthropic/claude-haiku-4-5': 'anthropic',
  'openai/gpt-6-astra': 'openai',
  'openai/gpt-6.1-sol': 'openai',
  'openai/gpt-5.6': 'openai',
  'openai/gpt-5.6-mini': 'openai',
} as const;

/** Options for {@link alternateProviderModel}. */
export type AlternateProviderModelOptions = {
  /**
   * The user's available models (in display order). The suggestion is drawn
   * only from these so we never propose a model the user can't use. When
   * omitted/empty, the full static model list is used.
   */
  candidates?: readonly TModel[];
  /**
   * Providers known to be failing this session. The suggestion avoids all of
   * them — so once Anthropic *and* OpenAI have failed we stop bouncing the user
   * between them and return `undefined` instead.
   */
  failedProviders?: Iterable<string>;
};

/**
 * Pick a model from a provider other than `current`'s — and other than any
 * provider already known to be failing this session — for recovering from a
 * provider outage. Returns `undefined` when no accessible model on a healthy
 * provider remains.
 */
export function alternateProviderModel(
  current: TModel,
  options?: AlternateProviderModelOptions
): TModel | undefined {
  // Exclude the current provider (always switch *away* from it) plus every
  // provider that has already failed this session.
  const excluded = new Set<string>(options?.failedProviders ?? []);
  excluded.add(MODEL_PROVIDER[current]);

  const candidates = options?.candidates;
  const pool = candidates && candidates.length > 0 ? candidates : PAID_MODELS;
  return pool.find((id) => !excluded.has(MODEL_PROVIDER[id]));
}
