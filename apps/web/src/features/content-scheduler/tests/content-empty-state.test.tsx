import { cleanup, render, screen } from '@solidjs/testing-library';
import userEvent from '@testing-library/user-event';
import { afterEach, expect, it, vi } from 'vitest';
import { ContentEmptyState } from '../components/content-empty-state';

afterEach(cleanup);

it('invites the first post', async () => {
  const onNewPost = vi.fn();
  render(() => <ContentEmptyState onNewPost={onNewPost} />);

  expect(screen.getByText('Plan your posts.')).toBeTruthy();
  await userEvent
    .setup()
    .click(screen.getByRole('button', { name: 'New post' }));

  expect(onNewPost).toHaveBeenCalledOnce();
});
