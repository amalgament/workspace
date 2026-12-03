/**
 * @vitest-environment jsdom
 */

import { err, ok } from 'neverthrow';
import type { JSX } from 'solid-js';
import { render } from 'solid-js/web';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const CONNECTION = '019f148f-2a38-7f56-8944-ee118e48d27d';

const mocks = vi.hoisted(() => ({
  authenticated: true as boolean | undefined,
  get: vi.fn(),
  replace: vi.fn(),
  test: vi.fn(),
  remove: vi.fn(),
  confirm: vi.fn(),
  navigate: vi.fn(),
}));

vi.mock('@core/auth', () => ({
  useIsAuthenticated: () => () => mocks.authenticated,
}));
vi.mock('@core/component/LoadingBlock', () => ({
  LoadingBlock: () => <div>Loading…</div>,
}));
vi.mock('@core/util/postLoginRedirect', () => ({
  setPostLoginRedirect: vi.fn(),
}));
vi.mock('@service-agent-harness/custom-connections', () => ({
  customConnectionsClient: {
    get: mocks.get,
    replaceSecrets: mocks.replace,
    test: mocks.test,
    delete: mocks.remove,
    confirmAccess: mocks.confirm,
  },
}));
vi.mock('@solidjs/router', () => ({ useNavigate: () => mocks.navigate }));
vi.mock('@ui', () => ({
  Button: (props: {
    children: JSX.Element;
    onClick?: () => void;
    disabled?: boolean;
    type?: 'submit' | 'button';
  }) => (
    <button
      type={props.type ?? 'button'}
      onClick={props.onClick}
      disabled={props.disabled}
    >
      {props.children}
    </button>
  ),
}));

import { ConnectCustomPage } from './connect-custom-page';

let dispose: (() => void) | undefined;

function renderPage(): HTMLElement {
  const container = document.createElement('div');
  document.body.appendChild(container);
  dispose = render(
    () => <ConnectCustomPage connectionId={CONNECTION} />,
    container
  );
  return container;
}

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

const lender = {
  id: CONNECTION,
  name: 'Lender API',
  hosts: ['api.example.com'],
  authKind: 'oauth_password' as const,
  headerName: null,
  tokenUrl: 'https://api.example.com/oauth/token',
  scope: null,
  readPaths: [
    {
      path: '/v2/brokers/{brokerId}/conditions',
      description: "Look up a loan's conditions",
    },
  ],
  operations: [
    {
      method: 'POST' as const,
      path: '/v2/conditions/{id}/clear',
      description: 'Mark a loan condition cleared',
      reachesPeople: false,
    },
    {
      method: 'POST' as const,
      path: '/v2/borrowers/{id}/texts',
      description: 'Text the borrower',
      reachesPeople: true,
    },
  ],
  accessConfirmed: false,
  hasSecret: false,
  testable: true,
  fieldGuides: [
    {
      field: 'clientSecret' as const,
      label: 'Integration Secret',
      instructions:
        'In the app, open Settings, then Integrations, and copy the code labeled Integration Secret.',
      helpUrl: 'https://api.example.com/help',
    },
  ],
  createdAt: '2026-11-14T00:00:00Z',
  updatedAt: '2026-11-14T00:00:00Z',
};

function type(page: HTMLElement, name: string, value: string) {
  const input = page.querySelector<HTMLInputElement>(`input[name="${name}"]`);
  if (!input) throw new Error(`no ${name} field`);
  input.value = value;
  input.dispatchEvent(new InputEvent('input', { bubbles: true }));
}

function submit(page: HTMLElement) {
  page
    .querySelector('form')
    ?.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
}

beforeEach(() => {
  mocks.authenticated = true;
  mocks.get.mockReset();
  mocks.replace.mockReset();
  mocks.test.mockReset();
  mocks.remove.mockReset();
  mocks.confirm.mockReset();
  mocks.navigate.mockReset();
});

afterEach(() => {
  dispose?.();
  document.body.innerHTML = '';
});

describe('ConnectCustomPage', () => {
  it('sends a signed-out person to sign in and reads nothing', async () => {
    mocks.authenticated = false;
    renderPage();
    await flush();
    expect(mocks.navigate).toHaveBeenCalledWith('/login', { replace: true });
    expect(mocks.get).not.toHaveBeenCalled();
  });

  it('shows what the connection reaches and the fields its login needs', async () => {
    mocks.get.mockResolvedValue(ok(lender));
    const page = renderPage();
    await flush();
    expect(page.textContent).toContain('Lender API');
    expect(page.textContent).toContain('api.example.com');
    // The AI's words for the field, where to find it, and its help page.
    expect(page.textContent).toContain('Integration Secret');
    expect(page.textContent).toContain('open Settings, then Integrations');
    expect(
      page.querySelector<HTMLAnchorElement>(
        'a[href="https://api.example.com/help"]'
      )?.rel
    ).toContain('noopener');
    const names = [
      ...page.querySelectorAll<HTMLInputElement>(
        'input:not([type="checkbox"])'
      ),
    ].map((input) => [input.name, input.type]);
    expect(names).toEqual([
      ['username', 'text'],
      ['password', 'password'],
      ['clientId', 'text'],
      ['clientSecret', 'password'],
    ]);
  });

  it('sends the login once, clears it, and only says it is saved', async () => {
    mocks.get.mockResolvedValue(ok(lender));
    mocks.replace.mockResolvedValue(ok({ ...lender, hasSecret: true }));
    mocks.test.mockResolvedValue(ok({ outcome: 'connected' }));
    const page = renderPage();
    await flush();
    type(page, 'username', 'broker');
    type(page, 'password', 'pw-SECRET');
    type(page, 'clientId', 'cid');
    submit(page);
    await flush();

    expect(mocks.replace).toHaveBeenCalledWith({
      id: CONNECTION,
      secrets: { username: 'broker', password: 'pw-SECRET', clientId: 'cid' },
      signInHost: 'api.example.com',
    });
    expect(page.textContent).toContain('Saved');
    // Saving tests it right away, and says only whether it worked.
    expect(mocks.test).toHaveBeenCalledWith({ id: CONNECTION });
    expect(page.textContent).toContain('Connected to Lender API');
    expect(page.innerHTML).not.toContain('pw-SECRET');
    expect(page.querySelector('input:not([type="checkbox"])')).toBeNull();

    // Replacing starts from empty fields: nothing typed before comes back.
    const replace = [...page.querySelectorAll('button')].find(
      (button) => button.textContent?.trim() === 'Replace'
    );
    replace?.click();
    await flush();
    const password = page.querySelector<HTMLInputElement>(
      'input[name="password"]'
    );
    expect(password?.value).toBe('');
  });

  it('sends nothing until every required field is filled', async () => {
    mocks.get.mockResolvedValue(ok(lender));
    const page = renderPage();
    await flush();
    type(page, 'username', 'broker');
    submit(page);
    await flush();
    expect(mocks.replace).not.toHaveBeenCalled();
  });

  it('tells a member who cannot manage the team, and another team, apart', async () => {
    mocks.get.mockResolvedValue(err([{ code: 'FORBIDDEN', message: '' }]));
    const forbidden = renderPage();
    await flush();
    expect(forbidden.textContent).toContain('Only a team owner or admin');
    dispose?.();

    mocks.get.mockResolvedValue(err([{ code: 'NOT_FOUND', message: '' }]));
    const missing = renderPage();
    await flush();
    expect(missing.textContent).toContain("This link can't be used");
  });
});

describe('ConnectCustomPage copy', () => {
  // Our own words never ask a person to know these terms.
  const BANNED = [
    /api key/i,
    /token/i,
    /endpoint/i,
    /webhook/i,
    /header/i,
    /base url/i,
    /\bpath\b/i,
    /\bmethod\b/i,
    /\bGET\b/,
    /\bPOST\b/,
  ];

  it('uses no technical terms in its strings or their keys', async () => {
    const { default: strings } = await import(
      '@app/lib/i18n/locales/en/custom-connections'
    );
    for (const [key, value] of Object.entries(strings)) {
      for (const word of BANNED) {
        expect(key, key).not.toMatch(word);
        expect(value, key).not.toMatch(word);
      }
    }
  });

  it('renders no technical terms for any kind of sign-in or test result', async () => {
    const kinds = [
      'bearer',
      'header',
      'basic',
      'oauth_password',
      'oauth_client_credentials',
      'signing_secret',
    ] as const;
    for (const authKind of kinds) {
      for (const outcome of [
        'connected',
        'refused',
        'unexpected',
        'unreachable',
        'not_ready',
        'login_echoed',
      ]) {
        mocks.get.mockResolvedValue(
          ok({ ...lender, authKind, headerName: 'X-Api-Key', fieldGuides: [] })
        );
        const page = renderPage();
        await flush();
        const editing = page.textContent ?? '';
        dispose?.();
        document.body.innerHTML = '';

        mocks.get.mockResolvedValue(
          ok({ ...lender, authKind, hasSecret: true })
        );
        mocks.test.mockResolvedValue(ok({ outcome }));
        const saved = renderPage();
        await flush();
        [...saved.querySelectorAll('button')]
          .find((button) => button.textContent?.includes('Test the connection'))
          ?.click();
        await flush();
        const afterTest = saved.textContent ?? '';
        dispose?.();
        document.body.innerHTML = '';

        for (const word of BANNED) {
          expect(editing, `${authKind}`).not.toMatch(word);
          expect(afterTest, `${authKind} ${outcome}`).not.toMatch(word);
        }
      }
    }
  });

  it('shows a refused test plainly, never what the app answered', async () => {
    mocks.get.mockResolvedValue(ok({ ...lender, hasSecret: true }));
    mocks.test.mockResolvedValue(ok({ outcome: 'refused' }));
    const page = renderPage();
    await flush();
    [...page.querySelectorAll('button')]
      .find((button) => button.textContent?.includes('Test the connection'))
      ?.click();
    await flush();
    expect(page.textContent).toContain(
      'Lender API did not accept that. Check what you pasted and try again.'
    );
  });
});

describe('a refused save and an echoed test', () => {
  it("shows the server's reason in the page's words when a login is refused", async () => {
    mocks.get.mockResolvedValue(
      ok({ ...lender, authKind: 'bearer', fieldGuides: [] })
    );
    mocks.replace.mockResolvedValue(
      err([{ code: 'HTTP_ERROR', message: 'token is at least 8 bytes' }])
    );
    const page = renderPage();
    await flush();
    type(page, 'token', '1234567');
    submit(page);
    await flush();
    const shown = page.querySelector(
      '[data-testid="save-failed"]'
    )?.textContent;
    expect(shown).toBe(
      'That could not be saved: Secret code is at least 8 characters.'
    );
    expect(page.innerHTML).not.toContain('1234567');
  });

  it('names a field by the label the app gave it', async () => {
    mocks.get.mockResolvedValue(ok(lender));
    mocks.replace.mockResolvedValue(
      err([
        {
          code: 'HTTP_ERROR',
          message: 'clientSecret is at least 8 bytes',
        },
      ])
    );
    const page = renderPage();
    await flush();
    type(page, 'username', 'broker');
    type(page, 'password', 'pw-SECRET');
    type(page, 'clientId', 'cid');
    type(page, 'clientSecret', 'short');
    submit(page);
    await flush();
    expect(page.querySelector('[data-testid="save-failed"]')?.textContent).toBe(
      'That could not be saved: Integration Secret is at least 8 characters.'
    );
  });

  it('keeps the general message when the server gave no reason', async () => {
    mocks.get.mockResolvedValue(
      ok({ ...lender, authKind: 'bearer', fieldGuides: [] })
    );
    for (const failure of [
      { code: 'SERVER_ERROR', message: 'Internal server error' },
      { code: 'HTTP_ERROR', message: 'HTTP error! status: 502' },
      { code: 'NETWORK_ERROR', message: 'Failed to fetch' },
    ]) {
      mocks.replace.mockResolvedValue(err([failure]));
      const page = renderPage();
      await flush();
      type(page, 'token', 'code-12345678');
      submit(page);
      await flush();
      expect(
        page.querySelector('[data-testid="save-failed"]')?.textContent,
        failure.code
      ).toBe(
        'That could not be saved. Check that every box is filled in and try again.'
      );
      dispose?.();
      document.body.innerHTML = '';
    }
  });

  it('says the answer held the sign-in, never that the app was unreachable', async () => {
    mocks.get.mockResolvedValue(ok({ ...lender, hasSecret: true }));
    mocks.test.mockResolvedValue(ok({ outcome: 'login_echoed' }));
    const page = renderPage();
    await flush();
    [...page.querySelectorAll('button')]
      .find((button) => button.textContent?.includes('Test the connection'))
      ?.click();
    await flush();
    expect(page.textContent).toContain(
      "Lender API answered with your sign-in in it, so we didn't show the answer."
    );
    expect(page.textContent).not.toContain("couldn't be reached");
  });
});

describe('removing a connection', () => {
  const BANNED = [
    /api key/i,
    /token/i,
    /endpoint/i,
    /webhook/i,
    /header/i,
    /base url/i,
    /\bpath\b/i,
    /\bmethod\b/i,
    /\bGET\b/,
    /\bPOST\b/,
  ];

  it('says plainly that removing here does not cancel it inside the app', async () => {
    mocks.get.mockResolvedValue(ok({ ...lender, hasSecret: true }));
    mocks.remove.mockResolvedValue(ok({}));
    const page = renderPage();
    await flush();
    const button = (text: string) =>
      [...page.querySelectorAll('button')].find(
        (each) => each.textContent?.trim() === text
      );
    button('Remove this connection')?.click();
    await flush();
    const confirming = page.textContent ?? '';
    expect(confirming).toContain('does not cancel the code inside Lender API');
    expect(mocks.remove).not.toHaveBeenCalled();
    button('Remove')?.click();
    await flush();
    expect(mocks.remove).toHaveBeenCalledWith({ id: CONNECTION });
    expect(page.textContent).toContain('Removed.');
    for (const word of BANNED) {
      expect(confirming).not.toMatch(word);
      expect(page.textContent ?? '').not.toMatch(word);
    }
  });
});

describe('confirming what a connection may do', () => {
  const BANNED = [
    /api key/i,
    /token/i,
    /endpoint/i,
    /webhook/i,
    /header/i,
    /base url/i,
    /\bpath\b/i,
    /\bmethod\b/i,
    /\bGET\b/,
    /\bPOST\b/,
    /\{id\}|\/v2\//,
  ];

  it('shows each suggestion in plain words, and contacting people stays off', async () => {
    mocks.get.mockResolvedValue(ok(lender));
    const page = renderPage();
    await flush();
    const access = page.querySelector('[data-testid="connection-access"]');
    const text = access?.textContent ?? '';
    expect(text).toContain("Look up a loan's conditions");
    expect(text).toContain('Mark a loan condition cleared');
    expect(text).toContain('Contacts people');
    const boxes = [
      ...(access?.querySelectorAll<HTMLInputElement>(
        'input[type="checkbox"]'
      ) ?? []),
    ];
    expect(boxes.map((box) => box.checked)).toEqual([true, true, false]);
    expect(boxes[2]?.disabled).toBe(true);
    for (const word of BANNED) expect(text).not.toMatch(word);
  });

  it('sends only what the person kept, never a change that contacts people', async () => {
    mocks.get.mockResolvedValue(ok(lender));
    mocks.confirm.mockResolvedValue(
      ok({
        ...lender,
        operations: [],
        accessConfirmed: true,
      })
    );
    const page = renderPage();
    await flush();
    const access = page.querySelector('[data-testid="connection-access"]');
    const boxes = [
      ...(access?.querySelectorAll<HTMLInputElement>(
        'input[type="checkbox"]'
      ) ?? []),
    ];
    // Untick the change.
    boxes[1]?.click();
    await flush();
    [...page.querySelectorAll('button')]
      .find((button) => button.textContent?.trim() === 'Confirm')
      ?.click();
    await flush();
    expect(mocks.confirm).toHaveBeenCalledWith({
      id: CONNECTION,
      access: {
        readPaths: lender.readPaths,
        operations: [],
        tokenHost: null,
      },
    });
    expect(page.textContent).toContain('Confirmed.');
    expect(mocks.replace).not.toHaveBeenCalled();
  });

  it('tells a member who made it that an owner or admin confirms it', async () => {
    mocks.get.mockResolvedValue(ok(lender));
    mocks.confirm.mockResolvedValue(err([{ code: 'FORBIDDEN', message: '' }]));
    const page = renderPage();
    await flush();
    [...page.querySelectorAll('button')]
      .find((button) => button.textContent?.trim() === 'Confirm')
      ?.click();
    await flush();
    expect(page.textContent).toContain(
      'Only a team owner or admin can confirm what it may do.'
    );
    expect(page.textContent).not.toContain('Try again');
  });

  it('asks to try again when confirming fails for another reason', async () => {
    mocks.get.mockResolvedValue(ok(lender));
    mocks.confirm.mockResolvedValue(err([{ code: 'INTERNAL', message: '' }]));
    const page = renderPage();
    await flush();
    [...page.querySelectorAll('button')]
      .find((button) => button.textContent?.trim() === 'Confirm')
      ?.click();
    await flush();
    expect(page.textContent).toContain(
      'That could not be confirmed. Try again.'
    );
  });

  it('lists a confirmed connection plainly, with nothing to tick', async () => {
    mocks.get.mockResolvedValue(
      ok({
        ...lender,
        operations: [lender.operations[0]],
        accessConfirmed: true,
      })
    );
    const page = renderPage();
    await flush();
    const access = page.querySelector('[data-testid="connection-access"]');
    expect(access?.querySelectorAll('input[type="checkbox"]').length).toBe(0);
    expect(access?.textContent).toContain('Mark a loan condition cleared');
    expect(access?.textContent).not.toContain('Text the borrower');
  });
});

/** A split sign-in: data at api.example.com, the sign-in at sso.example.com. */
const splitSignIn = {
  ...lender,
  name: 'Split sign-in',
  hosts: ['api.example.com'],
  tokenUrl: 'https://sso.example.com/adfs/oauth2/token',
  tokenHost: 'sso.example.com',
};

const BANNED_COPY = [/token/i, /endpoint/i, /\burl\b/i, /header/i];

describe('where the sign-in goes', () => {
  it('names the one full host the sign-in is sent to', async () => {
    mocks.get.mockResolvedValue(ok(lender));
    const page = renderPage();
    await flush();
    expect(
      page.querySelector('[data-testid="connection-host"]')?.textContent
    ).toBe('What you enter here is sent only to api.example.com.');
  });

  it('names both full hosts when the sign-in goes to its own host', async () => {
    mocks.get.mockResolvedValue(ok(splitSignIn));
    const page = renderPage();
    await flush();
    const line = page.querySelector('[data-testid="connection-host"]');
    expect(line?.textContent).toBe(
      'What you enter here is sent to sso.example.com to sign in, then to api.example.com for your data.'
    );
    for (const word of BANNED_COPY) {
      expect(line?.textContent).not.toMatch(word);
    }
  });

  it('sends the login with the sign-in host it showed', async () => {
    mocks.get.mockResolvedValue(ok({ ...splitSignIn, hasSecret: false }));
    mocks.replace.mockResolvedValue(ok({ ...splitSignIn, hasSecret: true }));
    mocks.test.mockResolvedValue(ok({ outcome: 'connected' }));
    const page = renderPage();
    await flush();
    type(page, 'username', 'broker');
    type(page, 'password', 'pw-SECRET');
    type(page, 'clientId', 'cid');
    submit(page);
    await flush();
    expect(mocks.replace).toHaveBeenCalledWith({
      id: CONNECTION,
      secrets: { username: 'broker', password: 'pw-SECRET', clientId: 'cid' },
      signInHost: 'sso.example.com',
    });
  });

  it('confirms the sign-in host it showed along with what was kept', async () => {
    mocks.get.mockResolvedValue(ok(splitSignIn));
    mocks.confirm.mockResolvedValue(
      ok({ ...splitSignIn, accessConfirmed: true })
    );
    const page = renderPage();
    await flush();
    [...page.querySelectorAll('button')]
      .find((button) => button.textContent?.trim() === 'Confirm')
      ?.click();
    await flush();
    expect(mocks.confirm).toHaveBeenCalledWith({
      id: CONNECTION,
      access: {
        readPaths: splitSignIn.readPaths,
        operations: [splitSignIn.operations[0]],
        tokenHost: 'sso.example.com',
      },
    });
  });

  it('asks again once the sign-in host changed, naming the new one', async () => {
    // The server un-confirms a connection whose sign-in host moved.
    mocks.get.mockResolvedValue(
      ok({
        ...splitSignIn,
        tokenHost: 'login.example.com',
        tokenUrl: 'https://login.example.com/adfs/oauth2/token',
        accessConfirmed: false,
      })
    );
    const page = renderPage();
    await flush();
    expect(
      page.querySelector('[data-testid="connection-host"]')?.textContent
    ).toBe(
      'What you enter here is sent to login.example.com to sign in, then to api.example.com for your data.'
    );
    const access = page.querySelector('[data-testid="connection-access"]');
    expect(
      access?.querySelectorAll('input[type="checkbox"]').length
    ).toBeGreaterThan(0);
    expect(
      [...page.querySelectorAll('button')].some(
        (button) => button.textContent?.trim() === 'Confirm'
      )
    ).toBe(true);
  });
});
