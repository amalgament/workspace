import type { SkippedWork } from '@queries/ai/skipped-work';
import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { createSignal } from 'solid-js';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const [work, setWork] = createSignal<SkippedWork | undefined>();

vi.mock('@queries/ai/skipped-work', () => ({
  useSkippedAiWorkQuery: () => ({
    get isSuccess() {
      return work() !== undefined;
    },
    get data() {
      return work();
    },
  }),
}));
vi.mock('@core/context/user', () => ({ useUserId: () => () => 'macro|me' }));
vi.mock('@queries/team/account-billing', () => ({
  useAccountBillingUrl: () => () =>
    'https://account.example.com/orgs/org-a?tab=billing',
}));

const { AiSkippedNotice } = await import('./AiSkippedNotice');
const { AiSkippedTally } = await import('./AiSkippedTally');
const { SNOOZE_MS, isSnoozed, tallyEntries } = await import('./core');

const NO_CREDITS: SkippedWork = {
  has_credits: false,
  since: '2026-10-31',
  counts: { call_summary: 12, email_focus: 340, chat_rename: 5 },
};

beforeEach(() => {
  localStorage.clear();
  setWork(undefined);
});
afterEach(cleanup);

describe('tally entries', () => {
  it('lists skipped work in sentence order and nothing when credits exist', () => {
    expect(tallyEntries(NO_CREDITS)).toEqual([
      { feature: 'call_summary', count: 12 },
      { feature: 'email_focus', count: 340 },
      { feature: 'chat_rename', count: 5 },
    ]);
    expect(tallyEntries({ ...NO_CREDITS, has_credits: true })).toEqual([]);
    expect(tallyEntries({ ...NO_CREDITS, counts: { memory: 0 } })).toEqual([]);
    expect(tallyEntries(undefined)).toEqual([]);
  });
});

describe('AiSkippedTally', () => {
  it('says what AI could have done this week and offers credits', () => {
    setWork(NO_CREDITS);
    const open = vi.spyOn(window, 'open').mockReturnValue(null);
    render(() => <AiSkippedTally />);
    expect(
      screen.getByText(
        'This week AI could have summarized 12 calls, sorted 340 emails, and named 5 chats. Add credits to turn it on.'
      )
    ).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Add credits' }));
    expect(open).toHaveBeenCalledWith(
      'https://account.example.com/orgs/org-a?tab=billing',
      '_blank',
      'noopener'
    );
  });

  it('is hidden when nothing was skipped or the organization has credits', () => {
    setWork({ ...NO_CREDITS, counts: {} });
    const { unmount } = render(() => <AiSkippedTally />);
    expect(screen.queryByRole('button')).toBeNull();
    unmount();
    setWork({ ...NO_CREDITS, has_credits: true, counts: {} });
    render(() => <AiSkippedTally />);
    expect(screen.queryByRole('button')).toBeNull();
  });
});

describe('AiSkippedNotice', () => {
  it('shows the notice without credits and the fallback with them', () => {
    setWork(NO_CREDITS);
    const { unmount } = render(() => (
      <AiSkippedNotice kind="calls" fallback={<span>Generating</span>} />
    ));
    expect(
      screen.getByText(
        'AI summary is off. Add credits to get summaries of your calls.'
      )
    ).toBeTruthy();
    expect(screen.queryByText('Generating')).toBeNull();
    unmount();

    setWork({ ...NO_CREDITS, has_credits: true, counts: {} });
    render(() => (
      <AiSkippedNotice kind="calls" fallback={<span>Generating</span>} />
    ));
    expect(screen.queryByRole('status')).toBeNull();
    expect(screen.getByText('Generating')).toBeTruthy();
  });

  it('hides for a week for this person once dismissed', () => {
    setWork(NO_CREDITS);
    const { unmount } = render(() => <AiSkippedNotice kind="inbox" />);
    fireEvent.click(screen.getByRole('button', { name: 'Hide for a week' }));
    expect(screen.queryByRole('status')).toBeNull();
    unmount();

    render(() => <AiSkippedNotice kind="inbox" />);
    expect(screen.queryByRole('status')).toBeNull();
    const now = Date.now();
    expect(isSnoozed('macro|me', 'inbox', now)).toBe(true);
    expect(isSnoozed('macro|me', 'inbox', now + SNOOZE_MS + 1)).toBe(false);
    expect(isSnoozed('macro|someone-else', 'inbox', now)).toBe(false);
    expect(isSnoozed('macro|me', 'calls', now)).toBe(false);
  });
});
