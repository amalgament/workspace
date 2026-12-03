import { defineFlag, isFeatureEnabled } from './featureFlags';

/**
 * Outside actions (owner decision 2026-11-10): a call an automation, routine
 * or agent makes to an app outside the workspace. Shown only where the
 * deployment meters them (the Amalgament build turns this on together with
 * the harness's AMALGAMENT_OUTSIDE_ACTIONS).
 */
export const enableOutsideActionNotices = defineFlag({
  env: 'ENABLE_OUTSIDE_ACTION_NOTICES',
});

// No numbers here: the free allowance and the price are settings that will
// change (50 and 2 credits at launch, then 100 and 1), and a number shown
// before a charge must never be stale. Billing shows the current ones, read
// from the platform.
const price =
  'Most apps have some free each day; after that each one costs credits. A few apps, such as Salesforce and QuickBooks, are never free and cost more. Billing shows the current allowance and prices.';

/** The routine editor's notice, or nothing where outside actions are not
 * metered. */
export function routineOutsideActionNotice(): string | undefined {
  if (!isFeatureEnabled(enableOutsideActionNotices)) return undefined;
  return `When this routine reaches an app outside your workspace (sends an email, posts in Slack, reads from or writes to another tool), each call is one outside action. Reads count too. ${price} Routines make no outside actions until an owner approves the price under Billing.`;
}

/** What confirming `count` email or calendar drafts uses, or nothing for
 * other reviews and where outside actions are not metered. */
export function reviewOutsideActionNote(
  kind: string,
  count: number
): string | undefined {
  if (!isFeatureEnabled(enableOutsideActionNotices)) return undefined;
  if (kind !== 'email' && kind !== 'calendar') return undefined;
  const actions = `${count} outside action${count === 1 ? '' : 's'}`;
  return `${kind === 'email' ? 'Sending' : 'Creating'} ${count === 1 ? 'this' : 'these'} uses ${actions}. ${price}`;
}
