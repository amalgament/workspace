import { describe, expect, it } from 'vitest';
import { goToBusiness } from './navigate';

function fakeWindow(topThrows: boolean) {
  const self = { location: { href: 'self' } } as unknown as Window;
  const top = {
    location: {
      set href(_value: string) {
        if (topThrows) throw new DOMException('blocked', 'SecurityError');
      },
    },
  };
  Object.assign(self, { top: topThrows ? top : self });
  return self;
}

describe('goToBusiness', () => {
  it('navigates the top window', () => {
    const win = fakeWindow(false);
    goToBusiness('https://account.example.com/api/launch/macro?org=x', win);
    expect(win.location.href).toBe(
      'https://account.example.com/api/launch/macro?org=x'
    );
  });

  it('falls back to its own window when the top refuses', () => {
    const win = fakeWindow(true);
    goToBusiness('https://account.example.com/launch', win);
    expect(win.location.href).toBe('https://account.example.com/launch');
  });
});
