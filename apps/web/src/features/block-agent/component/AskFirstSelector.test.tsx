/** @vitest-environment jsdom */

import { isTouchDevice } from '@core/mobile/isTouchDevice';
import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { createSignal } from 'solid-js';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { AskFirstSelector } from './AskFirstSelector';

vi.mock('@core/mobile/isTouchDevice', () => ({
  isTouchDevice: vi.fn(() => false),
}));

const originalScrollTo = HTMLElement.prototype.scrollTo;
beforeEach(() => {
  HTMLElement.prototype.scrollTo = vi.fn();
  vi.spyOn(window, 'scrollTo').mockImplementation(() => {});
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    }
  );
});
afterEach(() => {
  cleanup();
  HTMLElement.prototype.scrollTo = originalScrollTo;
  vi.unstubAllGlobals();
});

async function choose(touch: boolean, from: string, name: RegExp) {
  const trigger = screen.getByRole('button', { name: from });
  if (touch) fireEvent.click(trigger);
  else fireEvent.keyDown(trigger, { key: 'ArrowDown' });
  const option = await screen.findByRole(touch ? 'button' : 'menuitem', {
    name,
  });
  if (touch) fireEvent.click(option);
  else {
    option.focus();
    fireEvent.keyDown(option, { key: 'Enter' });
  }
}

it.each([false, true])(
  'shows Ask first on and turns it off and on again (touch=%s)',
  async (touch) => {
    vi.mocked(isTouchDevice).mockReturnValue(touch);
    const [value, setValue] = createSignal<boolean | undefined>(true);
    const changes: boolean[] = [];
    render(() => (
      <AskFirstSelector
        value={value()}
        onChange={(next) => {
          changes.push(next);
          setValue(next);
        }}
      />
    ));
    await choose(touch, 'Ask first: Ask first', /Don't ask.*Deletes still ask/);
    expect(changes).toEqual([false]);
    expect(
      screen.getByRole('button', { name: "Ask first: Don't ask" })
    ).toBeTruthy();
    await choose(
      touch,
      "Ask first: Don't ask",
      /Ask first.*Approve each change/
    );
    expect(changes).toEqual([false, true]);
  }
);

it('shows the default, asking, and cannot change while the choice loads', () => {
  render(() => <AskFirstSelector value={undefined} onChange={() => {}} />);
  const trigger = screen.getByRole('button', { name: 'Ask first: Ask first' });
  expect(
    trigger.hasAttribute('disabled') ||
      trigger.getAttribute('aria-disabled') === 'true'
  ).toBe(true);
});
