import type { SocialAccount } from '@service-cognition/content';
import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import userEvent from '@testing-library/user-event';
import { afterEach, expect, it, vi } from 'vitest';
import { PostComposer } from '../components/post-composer';

afterEach(cleanup);

const ACCOUNTS: SocialAccount[] = [
  {
    platform: 'facebook',
    label: 'Facebook Page',
    app: 'facebook',
    connected: true,
    destination: 'the Facebook Page id (numeric)',
    textLimit: 63_206,
    media: 'optional',
    maxMedia: 10,
    linkInText: false,
  },
  {
    platform: 'twitter',
    label: 'X',
    app: 'twitter',
    connected: false,
    textLimit: 280,
    media: 'none',
    maxMedia: 0,
    linkInText: true,
  },
];

function composer(onSave = vi.fn()) {
  render(() => (
    <PostComposer
      post={undefined}
      accounts={ACCOUNTS}
      timeZone="America/Denver"
      pending={false}
      error={undefined}
      onSave={onSave}
      onCancelPost={vi.fn()}
      onRetry={vi.fn()}
      onClose={vi.fn()}
    />
  ));
  return onSave;
}

it('schedules a post to a chosen channel with its page and time', async () => {
  const onSave = composer();
  const user = userEvent.setup();

  await user.type(screen.getByLabelText('Text'), 'Open late Friday');
  await user.click(screen.getByRole('checkbox', { name: 'Facebook Page' }));
  await user.type(screen.getByLabelText('Where on Facebook Page'), '1234');
  // jsdom has no picker for datetime-local fields: set the value as one would.
  fireEvent.input(screen.getByLabelText('Time'), {
    target: { value: '2026-12-05T18:30' },
  });
  await user.click(screen.getByRole('button', { name: 'Schedule' }));

  expect(onSave).toHaveBeenCalledOnce();
  const saved = onSave.mock.calls[0]?.[0];
  expect(saved.schedule).toBe(true);
  expect(saved.content.text).toBe('Open late Friday');
  expect(saved.targets).toEqual([
    { platform: 'facebook', destination: '1234' },
  ]);
  expect(saved.scheduledAt).toBe(new Date('2026-12-05T18:30').toISOString());
});

it('keeps a channel that is not connected out of reach', () => {
  composer();

  expect(
    screen.getByRole('checkbox', { name: 'X' }).hasAttribute('disabled') ||
      screen
        .getByRole('checkbox', { name: 'X' })
        .getAttribute('aria-disabled') === 'true'
  ).toBe(true);
  expect(screen.getByText('Not connected')).toBeTruthy();
});

it('saves a draft without scheduling it', async () => {
  const onSave = composer();
  const user = userEvent.setup();

  await user.type(screen.getByLabelText('Text'), 'Idea');
  await user.click(screen.getByRole('button', { name: 'Save draft' }));

  expect(onSave.mock.calls[0]?.[0].schedule).toBe(false);
});

it('retries a post that may have gone out only after the person says they checked', async () => {
  const onRetry = vi.fn();
  const user = userEvent.setup();
  render(() => (
    <PostComposer
      post={{
        id: 'p1',
        text: 'Open late Friday',
        media: [],
        variants: {},
        deliveries: [
          {
            platform: 'facebook',
            destination: '1234',
            status: 'unknown',
            error: {
              category: 'outcome_unknown',
              message: 'Check the platform.',
            },
            attempts: 1,
          },
        ],
        scheduledAt: '2026-12-05T18:30:00Z',
        timeZone: 'America/Denver',
        status: 'failed',
        approval: 'approved',
        waitingForApproval: false,
        updatedAt: '2026-12-05T18:31:00Z',
      }}
      accounts={ACCOUNTS}
      timeZone="America/Denver"
      pending={false}
      error={undefined}
      onSave={vi.fn()}
      onCancelPost={vi.fn()}
      onRetry={onRetry}
      onClose={vi.fn()}
    />
  ));

  expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Schedule' })).toBeNull();
  expect(screen.getByText(/May have posted: Check the platform\./)).toBeTruthy();
  await user.click(
    screen.getByRole('button', { name: 'I checked the platform, retry' })
  );
  expect(onRetry).toHaveBeenCalledWith(true);
});
