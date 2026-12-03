import { afterEach, describe, expect, it } from 'vitest';
import {
  enableOutsideActionNotices,
  reviewOutsideActionNote,
  routineOutsideActionNotice,
} from './outsideActions';

const flag = enableOutsideActionNotices as { enabled: boolean };
const initial = flag.enabled;
afterEach(() => {
  flag.enabled = initial;
});

describe('outside-action notices', () => {
  it('say nothing where outside actions are not metered', () => {
    flag.enabled = false;
    expect(routineOutsideActionNotice()).toBeUndefined();
    expect(reviewOutsideActionNote('email', 3)).toBeUndefined();
  });

  it('tell the routine owner what counts, the price, and the approval', () => {
    flag.enabled = true;
    const notice = routineOutsideActionNotice() ?? '';
    expect(notice).toContain('Reads count too.');
    expect(notice).toContain('Billing shows the current allowance and prices.');
    // Apps in the most expensive tier are never free (owner decision 2026-11-10).
    expect(notice).toContain('are never free and cost more');
    // No numbers that could go stale before a charge.
    expect(notice).not.toMatch(/\d/);
    expect(notice).toContain('until an owner approves the price under Billing');
  });

  it('count the outside actions a confirmation uses, only for sends and events', () => {
    flag.enabled = true;
    expect(reviewOutsideActionNote('email', 1)).toMatch(
      /^Sending this uses 1 outside action\./
    );
    expect(reviewOutsideActionNote('calendar', 3)).toMatch(
      /^Creating these uses 3 outside actions\./
    );
    expect(reviewOutsideActionNote('import', 3)).toBeUndefined();
    expect(reviewOutsideActionNote('build', 1)).toBeUndefined();
  });
});
