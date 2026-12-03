/**
 * Client for `GET /ai/skipped` on the document cognition service: the AI
 * work skipped this week because the viewer's organization had no credits.
 * Hand-written mirror of `ai_billing::inbound::skipped_work`; replace with the
 * generated schema on the next client regeneration.
 */
import { SERVER_HOSTS } from '@core/constant/servers';
import { fetchWithToken } from '@core/util/fetchWithToken';
import type { AiFeature } from './generated/schemas/aiFeature';

/** What AI skipped for the viewer's organization, and whether it can pay now. */
export type SkippedWork = {
  /** When true, `counts` is empty and nothing about skipped work is shown. */
  has_credits: boolean;
  /** First day counted, `YYYY-MM-DD`. */
  since: string;
  /** Skipped items per feature; features with none are left out. */
  counts: Partial<Record<AiFeature, number>>;
};

const dcsHost: string = SERVER_HOSTS['cognition-service'];

export const skippedWorkClient = {
  /** Skipped AI work over the last week. */
  async get() {
    return await fetchWithToken<SkippedWork>(`${dcsHost}/ai/skipped`, {
      method: 'GET',
    });
  },
};
