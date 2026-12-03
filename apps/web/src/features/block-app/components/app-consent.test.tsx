import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AppConsent } from './app-consent';

afterEach(cleanup);

describe('the app consent card', () => {
  it('lists exactly what the app reads and changes, and allows only on Allow', () => {
    const onAllow = vi.fn();
    const onCancel = vi.fn();
    render(() => (
      <AppConsent
        name="Intake board"
        manifest={{
          reads: [
            { databaseId: 'd1', tableIds: ['t1'], name: 'Client intake' },
          ],
          writes: [
            { databaseId: 'd1', tableIds: ['t1'], name: 'Client intake' },
          ],
          contacts: true,
        }}
        declined={false}
        allowing={false}
        failed={false}
        onAllow={onAllow}
        onCancel={onCancel}
      />
    ));

    expect(screen.getByTestId('consent-reads').textContent).toBe(
      'Client intake (database)Your contacts'
    );
    expect(screen.getByTestId('consent-writes').textContent).toBe(
      'Client intake (database)'
    );
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(onCancel).toHaveBeenCalledOnce();
    expect(onAllow).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Allow' }));
    expect(onAllow).toHaveBeenCalledOnce();
  });

  it('says so when the app reaches nothing', () => {
    render(() => (
      <AppConsent
        name="Clock"
        manifest={{}}
        declined={false}
        allowing={false}
        failed={false}
        onAllow={() => undefined}
        onCancel={() => undefined}
      />
    ));

    expect(
      screen.getByText('It reads and changes nothing in your workspace.')
    ).toBeTruthy();
  });
});
