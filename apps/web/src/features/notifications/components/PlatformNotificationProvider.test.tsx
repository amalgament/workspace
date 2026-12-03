/**
 * @vitest-environment jsdom
 */
import { render, screen } from '@solidjs/testing-library';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  PlatformNotificationProvider,
  usePlatformNotificationState,
} from './PlatformNotificationProvider';

function Reader() {
  const state = usePlatformNotificationState();
  return (
    <span data-testid="state">
      {state === 'not-supported' ? 'not-supported' : 'supported'}
    </span>
  );
}

describe('usePlatformNotificationState', () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('reads unsupported quietly under the provider when the browser has no notifications', () => {
    // jsdom has no Notification API.
    const error = vi.spyOn(console, 'error').mockImplementation(() => {});
    render(() => (
      <PlatformNotificationProvider>
        <Reader />
      </PlatformNotificationProvider>
    ));
    expect(screen.getByTestId('state').textContent).toBe('not-supported');
    expect(error).not.toHaveBeenCalled();
  });

  it('gives readers the notification state when the browser supports it', () => {
    render(() => (
      <PlatformNotificationProvider
        overrideDefault={(_setDisabled, _shouldSend) => ({
          requestPermission: async () => 'granted',
          getCurrentPermission: async () => 'granted',
          showNotification: async () => 'not-granted',
          unregisterNotifications: async () => {},
        })}
      >
        <Reader />
      </PlatformNotificationProvider>
    ));
    expect(screen.getByTestId('state').textContent).toBe('supported');
  });
});
