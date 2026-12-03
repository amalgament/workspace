/**
 * @vitest-environment jsdom
 */

import { err, ok } from 'neverthrow';
import type { JSX } from 'solid-js';
import { render } from 'solid-js/web';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const INTENT = '019f148f-2a38-7f56-8944-ee118e48d27c';

const mocks = vi.hoisted(() => ({
  authenticated: true as boolean | undefined,
  read: vi.fn(),
  confirm: vi.fn(),
  connect: vi.fn(),
  navigate: vi.fn(),
}));

vi.mock('@core/auth', () => ({
  useIsAuthenticated: () => () => mocks.authenticated,
}));
vi.mock('@core/component/LoadingBlock', () => ({
  LoadingBlock: () => <div>Loading…</div>,
}));
vi.mock('@core/pipedream/ConnectorIcon', () => ({
  PipedreamConnectorIcon: () => null,
}));
vi.mock('@core/util/postLoginRedirect', () => ({
  setPostLoginRedirect: vi.fn(),
}));
vi.mock('@queries/pipedream-connectors', () => ({
  connectPipedreamApp: mocks.connect,
}));
vi.mock('@service-cognition/client', () => ({
  cognitionApiServiceClient: {
    readConnectionIntent: mocks.read,
    confirmConnectionIntent: mocks.confirm,
  },
}));
vi.mock('@solidjs/router', () => ({ useNavigate: () => mocks.navigate }));
vi.mock('@ui', () => ({
  Button: (props: {
    children: JSX.Element;
    onClick?: () => void;
    disabled?: boolean;
  }) => (
    <button onClick={props.onClick} disabled={props.disabled}>
      {props.children}
    </button>
  ),
}));

import { ConnectIntentPage } from './connect-intent-page';

let dispose: (() => void) | undefined;

function renderPage(): HTMLElement {
  const container = document.createElement('div');
  document.body.appendChild(container);
  dispose = render(() => <ConnectIntentPage intentId={INTENT} />, container);
  return container;
}

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

const open = {
  id: INTENT,
  appSlug: 'hubspot',
  purpose: 'keep' as const,
  open: true,
  expiresAt: '2099-01-01T00:00:00Z',
};

beforeEach(() => {
  mocks.authenticated = true;
  mocks.read.mockReset();
  mocks.confirm.mockReset();
  mocks.connect.mockReset();
  mocks.navigate.mockReset();
});

afterEach(() => {
  dispose?.();
  document.body.innerHTML = '';
});

describe('ConnectIntentPage', () => {
  it('sends a signed-out person to sign in and reads nothing', async () => {
    mocks.authenticated = false;
    renderPage();
    await flush();
    expect(mocks.navigate).toHaveBeenCalledWith('/login', { replace: true });
    expect(mocks.read).not.toHaveBeenCalled();
  });

  it('connects nothing from a link that is not theirs or has expired', async () => {
    mocks.read.mockResolvedValue(err([{ code: 'NOT_FOUND', message: '' }]));
    const page = renderPage();
    await flush();
    expect(page.textContent).toContain("This link can't be used");
    expect(page.querySelector('button')).toBeNull();

    dispose?.();
    mocks.read.mockResolvedValue(ok({ ...open, open: false }));
    const used = renderPage();
    await flush();
    expect(used.textContent).toContain("This link can't be used");
  });

  it('confirms the purpose the person chose before the app is asked', async () => {
    mocks.read.mockResolvedValue(ok(open));
    mocks.confirm.mockResolvedValue(
      ok({ ...open, purpose: 'one_time_import' })
    );
    mocks.connect.mockResolvedValue('connected');
    const page = renderPage();
    await flush();

    // The agent asked for keep; the person picks one-time import.
    const oneTime = page.querySelector<HTMLInputElement>(
      'input[value="one_time_import"]'
    );
    oneTime?.click();
    page.querySelector('button')?.click();
    await flush();
    await flush();

    expect(mocks.confirm).toHaveBeenCalledWith(INTENT, 'one_time_import');
    expect(mocks.connect).toHaveBeenCalledWith({
      appSlug: 'hubspot',
      intent: INTENT,
    });
    expect(mocks.confirm.mock.invocationCallOrder[0]).toBeLessThan(
      mocks.connect.mock.invocationCallOrder[0]
    );
    expect(page.textContent).toContain('Connected');
  });

  it('starts nothing when the purpose cannot be confirmed', async () => {
    mocks.read.mockResolvedValue(ok(open));
    mocks.confirm.mockResolvedValue(err([{ code: 'NOT_FOUND', message: '' }]));
    const page = renderPage();
    await flush();
    page.querySelector('button')?.click();
    await flush();
    expect(mocks.connect).not.toHaveBeenCalled();
    expect(page.textContent).toContain('nothing was connected');
  });
});
