import workers from '@app/lib/i18n/locales/en/workers';
import type {
  WorkerWebhook as Webhook,
  WebhookDeliveryRecord,
} from '@service-agent-harness/workers';
import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { WorkerWebhook } from './worker-webhook';

afterEach(cleanup);

const LIVE: Webhook = {
  id: 'h1',
  workerId: 'w1',
  displayId: 'k7pq2mxa',
  createdBy: 'macro|ada@example.com',
  createdAt: '2026-11-14T00:00:00Z',
  rotatedAt: null,
  lastDeliveryAt: '2026-11-14T10:00:00Z',
  lastDeliveryOutcome: 'not_approved',
};

function renderCard(
  webhook: Webhook | null,
  shownUrl?: string,
  recent: WebhookDeliveryRecord[] = []
) {
  const handlers = {
    onEnable: vi.fn(),
    onRotate: vi.fn(),
    onDisable: vi.fn(),
    onCopy: vi.fn(),
    onDone: vi.fn(),
  };
  render(() => (
    <WorkerWebhook
      name="Lead intake"
      webhook={webhook}
      recent={recent}
      shownUrl={shownUrl}
      busy={false}
      failed={false}
      {...handlers}
    />
  ));
  return handlers;
}

describe('the web address card', () => {
  it('offers to turn it on when it is off', () => {
    const { onEnable } = renderCard(null);
    expect(screen.getByText('Off')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Get an address' }));
    expect(onEnable).toHaveBeenCalledOnce();
  });

  it('shows only the prefix, and why the last request did not run', () => {
    renderCard(LIVE);
    expect(screen.getByText('Address k7pq2mxa')).toBeTruthy();
    expect(screen.getByTestId('webhook-last-call').textContent).toContain(
      'not run: this version is not allowed to run on its own'
    );
    expect(screen.queryByTestId('webhook-url')).toBeNull();
  });

  it('copies the address shown once, and rotates or turns off on request', () => {
    const url = 'https://example.test/workers/hooks/mwkh_secret';
    const handlers = renderCard(LIVE, url);
    expect(screen.getByTestId('webhook-url').textContent).toBe(url);
    fireEvent.click(screen.getByRole('button', { name: 'Copy address' }));
    expect(handlers.onCopy).toHaveBeenCalledWith(url);
    fireEvent.click(screen.getByRole('button', { name: 'Get a new address' }));
    expect(handlers.onRotate).toHaveBeenCalledOnce();
    fireEvent.click(screen.getByRole('button', { name: 'Stop receiving' }));
    expect(handlers.onDisable).toHaveBeenCalledOnce();
  });

  it('is titled after the app it serves', () => {
    renderCard(null);
    expect(
      screen.getByText('Address for Lead intake to send updates to')
    ).toBeTruthy();
  });

  it('never shows a technical word to the person', () => {
    const banned =
      /webhook|token|\burl\b|endpoint|hmac|api key|header|base url|idempoten|payload|hash|sha-?256|duplicate/i;
    const shown = Object.values(workers).flatMap((value) =>
      typeof value === 'string' ? [value] : Object.values(value)
    );
    expect(shown.filter((text) => banned.test(String(text)))).toEqual([]);
  });

  it('lists recent updates in plain words', () => {
    renderCard(LIVE, undefined, [
      {
        receivedAt: '2026-11-14T10:02:00Z',
        sizeBytes: 1,
        outcome: 'duplicate',
      },
      {
        receivedAt: '2026-11-14T10:01:00Z',
        sizeBytes: 120,
        outcome: 'accepted',
      },
      {
        receivedAt: '2026-11-14T10:00:00Z',
        sizeBytes: 40,
        outcome: 'not_approved',
      },
    ]);
    expect(screen.getByText('Recent updates received')).toBeTruthy();
    const rows = [
      ...screen.getByTestId('webhook-recent').querySelectorAll('li'),
    ].map((row) => row.textContent ?? '');
    expect(rows[0]).toContain('1 byte');
    expect(rows[0]).toContain('Skipped, already received');
    expect(rows[1]).toContain('120 bytes');
    expect(rows[1]).toContain('Received');
    expect(rows[2]).toContain('Not run: needs approval');
  });
});
