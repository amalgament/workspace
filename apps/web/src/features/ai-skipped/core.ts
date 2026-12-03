import type { SkippedWork } from '@queries/ai/skipped-work';
import type { AiFeature } from '@service-cognition/generated/schemas/aiFeature';

/** Places in the app where AI would have acted on its own. */
export type SkippedNoticeKind = 'calls' | 'inbox' | 'profile' | 'projections';

/** How long a dismissed notice stays hidden. */
export const SNOOZE_MS = 7 * 24 * 60 * 60 * 1000;

/** Tally entries, in the order the sentence lists them. */
export const TALLY_FEATURES = [
  'call_summary',
  'email_focus',
  'chat_rename',
  'ai_projection',
  'task_dedup',
  'dictation',
  'agent_mode_choice',
  'memory',
] as const satisfies readonly AiFeature[];

export type TallyFeature = (typeof TALLY_FEATURES)[number];

/** Whether AI is off for the viewer's organization: it answered, without credits. */
export function aiIsOff(work: SkippedWork | undefined): boolean {
  return work !== undefined && !work.has_credits;
}

/** The skipped items worth listing, in sentence order. Empty hides the tally. */
export function tallyEntries(
  work: SkippedWork | undefined
): { feature: TallyFeature; count: number }[] {
  if (!work || !aiIsOff(work)) return [];
  return TALLY_FEATURES.flatMap((feature) => {
    const count = work.counts[feature] ?? 0;
    return count > 0 ? [{ feature, count }] : [];
  });
}

function snoozeKey(userId: string, kind: SkippedNoticeKind) {
  return `ai-skipped-notice-snooze:${userId}:${kind}`;
}

/** Whether `kind` was dismissed by this person within the last week. */
export function isSnoozed(
  userId: string,
  kind: SkippedNoticeKind,
  now: number
): boolean {
  try {
    const until = Number(localStorage.getItem(snoozeKey(userId, kind)));
    return Number.isFinite(until) && until > now;
  } catch {
    return false;
  }
}

/** Hide `kind` for this person for [`SNOOZE_MS`]. */
export function snooze(userId: string, kind: SkippedNoticeKind, now: number) {
  try {
    localStorage.setItem(snoozeKey(userId, kind), String(now + SNOOZE_MS));
  } catch {
    // Without storage the notice simply comes back next time.
  }
}
