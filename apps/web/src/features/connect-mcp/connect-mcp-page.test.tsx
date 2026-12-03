/**
 * @vitest-environment jsdom
 */

import { err, ok } from 'neverthrow';
import type { JSX } from 'solid-js';
import { render } from 'solid-js/web';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  authenticated: true as boolean | undefined,
  list: vi.fn(),
  update: vi.fn(),
  start: vi.fn(),
  navigate: vi.fn(),
  assign: vi.fn(),
  popup: { close: vi.fn() },
}));

vi.mock('@core/auth', () => ({
  useIsAuthenticated: () => () => mocks.authenticated,
}));
vi.mock('@core/component/LoadingBlock', () => ({
  LoadingBlock: () => <div>Loading…</div>,
}));
vi.mock('@core/pipedream/oauth-popup', () => ({
  reserveOauthPopup: () => mocks.popup,
  assignOauthUrl: mocks.assign,
}));
vi.mock('@core/util/postLoginRedirect', () => ({
  setPostLoginRedirect: vi.fn(),
}));
vi.mock('@service-cognition/client', () => ({
  cognitionApiServiceClient: {
    listMcpServers: mocks.list,
    updateMcpServer: mocks.update,
    startMcpAuth: mocks.start,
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

import { ConnectMcpPage } from './connect-mcp-page';

const ZAPIER = {
  url: 'https://mcp.zapier.com/api/v1/connect',
  server_name: 'Zapier',
  enabled: false,
  authenticated: false,
};

let dispose: (() => void) | undefined;

function renderPage(name = 'Zapier'): HTMLElement {
  const container = document.createElement('div');
  document.body.appendChild(container);
  dispose = render(() => <ConnectMcpPage serverName={name} />, container);
  return container;
}

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

beforeEach(() => {
  mocks.authenticated = true;
  for (const mock of [
    mocks.list,
    mocks.update,
    mocks.start,
    mocks.navigate,
    mocks.assign,
    mocks.popup.close,
  ]) {
    mock.mockReset();
  }
});

afterEach(() => {
  dispose?.();
  document.body.innerHTML = '';
});

describe('ConnectMcpPage', () => {
  it('sends a signed-out person to sign in and reads nothing', async () => {
    mocks.authenticated = false;
    renderPage();
    await flush();
    expect(mocks.navigate).toHaveBeenCalledWith('/login', { replace: true });
    expect(mocks.list).not.toHaveBeenCalled();
  });

  it('shows the exact address and turns nothing on before the click', async () => {
    mocks.list.mockResolvedValue(
      ok([ZAPIER, { ...ZAPIER, server_name: 'Other', url: 'https://x.test' }])
    );
    const page = renderPage();
    await flush();
    expect(page.textContent).toContain(ZAPIER.url);
    expect(page.textContent).not.toContain('https://x.test');
    expect(page.querySelectorAll('button')).toHaveLength(1);
    expect(mocks.update).not.toHaveBeenCalled();
    expect(mocks.start).not.toHaveBeenCalled();
  });

  it('turns the server on, then opens its own sign-in', async () => {
    mocks.list.mockResolvedValue(ok([ZAPIER]));
    mocks.update.mockResolvedValue(ok({ ...ZAPIER, enabled: true }));
    mocks.start.mockResolvedValue(
      ok({ authorization_url: 'https://mcp.zapier.com/oauth/authorize?x=1' })
    );
    const page = renderPage();
    await flush();
    page.querySelector('button')?.click();
    await flush();
    await flush();
    expect(mocks.update).toHaveBeenCalledWith({
      url: ZAPIER.url,
      enabled: true,
    });
    expect(mocks.start).toHaveBeenCalledWith({
      server_url: ZAPIER.url,
      server_name: 'Zapier',
    });
    expect(mocks.update.mock.invocationCallOrder[0]).toBeLessThan(
      mocks.start.mock.invocationCallOrder[0]
    );
    expect(mocks.assign).toHaveBeenCalledWith(
      mocks.popup,
      'https://mcp.zapier.com/oauth/authorize?x=1'
    );
    expect(page.textContent).toContain('Finish signing in');
  });

  it('starts no sign-in when the server cannot be turned on', async () => {
    mocks.list.mockResolvedValue(ok([ZAPIER]));
    mocks.update.mockResolvedValue(err([{ code: 'NOT_FOUND', message: '' }]));
    const page = renderPage();
    await flush();
    page.querySelector('button')?.click();
    await flush();
    expect(mocks.start).not.toHaveBeenCalled();
    expect(mocks.popup.close).toHaveBeenCalled();
    expect(page.textContent).toContain('nothing was turned on');
  });

  it('says so when the named server is not the person’s', async () => {
    mocks.list.mockResolvedValue(ok([]));
    const page = renderPage('Zapier');
    await flush();
    expect(page.textContent).toContain("This server isn't in your connections");
    expect(page.querySelector('button')).toBeNull();
  });
});
