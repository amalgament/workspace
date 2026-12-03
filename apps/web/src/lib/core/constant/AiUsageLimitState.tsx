import { isAiPaymentDenyCode } from '@app/lib/service-clients/ai-usage-limit';
import type { AiPaymentDenyCode } from '@service-auth/ai-billing-types';
import { createSignal } from 'solid-js';

/**
 * Global open state for the AI usage-limit dialog, mirroring `PaywallState`:
 * AI surfaces raise it when the backend answers 402 with a code that paying
 * lifts, and the app layout mounts the dialog once.
 */
const [usageLimitOpen, setUsageLimitOpen] = createSignal(false);
const [usageLimitCode, setUsageLimitCode] =
  createSignal<AiPaymentDenyCode | null>(null);

export const useAiUsageLimitState = () => {
  /** Opens only for a refusal that paying lifts; any other code is ignored. */
  const showUsageLimit = (code: string) => {
    if (!isAiPaymentDenyCode(code)) return;
    setUsageLimitCode(code);
    setUsageLimitOpen(true);
  };
  const hideUsageLimit = () => {
    setUsageLimitOpen(false);
    setUsageLimitCode(null);
  };
  return { usageLimitOpen, usageLimitCode, showUsageLimit, hideUsageLimit };
};
