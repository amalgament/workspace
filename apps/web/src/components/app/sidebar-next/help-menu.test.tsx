import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import type { JSX, ParentProps } from 'solid-js';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { HelpMenu } from './help-menu';

const mocks = vi.hoisted(() => ({ openExternalUrl: vi.fn() }));

vi.mock('@app/features/video-tutorials/primitives/create-support-link', () => ({
  createSupportLink: () => ({ channelId: () => undefined, open: vi.fn() }),
}));
vi.mock('@core/util/url', () => ({ openExternalUrl: mocks.openExternalUrl }));
// The menu's own wiring, without the menu library's pointer handling.
vi.mock('@ui', () => {
  const Pass = (props: ParentProps) => <div>{props.children}</div>;
  const Dropdown = Object.assign(Pass, {
    Trigger: (props: ParentProps<{ 'aria-label'?: string }>) => (
      <button type="button" aria-label={props['aria-label']}>
        {props.children}
      </button>
    ),
    Content: Pass,
    Group: Pass,
    Separator: () => <hr />,
    Item: (props: ParentProps<{ onSelect?: () => void; class?: string }>) => (
      <button type="button" onClick={() => props.onSelect?.()}>
        {props.children as JSX.Element}
      </button>
    ),
  });
  return { Dropdown };
});

afterEach(() => {
  cleanup();
  mocks.openExternalUrl.mockReset();
});

describe('HelpMenu', () => {
  it('always offers this build’s source code', () => {
    render(() => <HelpMenu />);
    fireEvent.click(screen.getByRole('button', { name: 'Source code' }));
    expect(mocks.openExternalUrl).toHaveBeenCalledTimes(1);
    expect(mocks.openExternalUrl.mock.calls[0]?.[0]).toMatch(
      /^https:\/\/github\.com\/amalgament\/workspace(\/tree\/[0-9a-f]{7,40})?$/
    );
  });
});
