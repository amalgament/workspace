import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@solidjs/testing-library';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  catalogTokenInstructions,
  genericTokenInstructions,
  TOKEN_INSTRUCTIONS,
  tokenInstructionsFor,
} from './instructions';
import { TokenConnectDialog } from './token-connect-dialog';

vi.mock('@core/mobile/isMobile', () => ({ isMobile: () => false }));
vi.mock('@core/mobile/virtualKeyboard', () => ({
  virtualKeyboardVisible: () => false,
}));

let motionStyles: HTMLStyleElement;
beforeEach(() => {
  motionStyles = document.createElement('style');
  motionStyles.textContent =
    '* { transition-duration: 0s; animation-name: none; }';
  document.head.append(motionStyles);
  vi.stubGlobal('scrollTo', vi.fn());
});
afterEach(() => {
  cleanup();
  motionStyles.remove();
  vi.unstubAllGlobals();
});

const GHL = TOKEN_INSTRUCTIONS.highlevel_mcp;

function setup(onConnect = vi.fn(async () => undefined as string | undefined)) {
  const onOpenChange = vi.fn();
  render(() => (
    <TokenConnectDialog
      instructions={GHL}
      open
      onOpenChange={onOpenChange}
      onConnect={onConnect}
    />
  ));
  const token = () => screen.getByLabelText('Private integration token');
  const location = () => screen.getByLabelText('Location ID');
  const connect = () =>
    screen.getByRole('button', { name: 'Connect' }) as HTMLButtonElement;
  return { onConnect, onOpenChange, token, location, connect };
}

describe('TokenConnectDialog', () => {
  it('shows every step and each scope with why it is needed', () => {
    setup();
    for (const step of GHL.steps) expect(screen.getByText(step)).toBeTruthy();
    for (const permission of GHL.permissions) {
      expect(screen.getByText(permission.name)).toBeTruthy();
      expect(screen.getByText(permission.why)).toBeTruthy();
    }
  });

  it('connects only once a token and a valid location are entered', async () => {
    const { onConnect, onOpenChange, token, location, connect } = setup();
    expect(connect().disabled).toBe(true);

    fireEvent.input(token(), { target: { value: '  pit-abc  ' } });
    expect(connect().disabled).toBe(true);
    fireEvent.input(location(), { target: { value: 'loc/../1' } });
    expect(connect().disabled).toBe(true);
    fireEvent.input(location(), { target: { value: 've9EPM428h8vShlRW1KT' } });
    expect(connect().disabled).toBe(false);

    fireEvent.click(connect());
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
    expect(onConnect).toHaveBeenCalledWith({
      token: 'pit-abc',
      account: 've9EPM428h8vShlRW1KT',
    });
  });

  it('keeps the dialog open and says why when the token is refused', async () => {
    const { onOpenChange, token, location, connect } = setup(
      vi.fn(async () => 'The app did not accept that token.')
    );
    fireEvent.input(token(), { target: { value: 'pit-wrong' } });
    fireEvent.input(location(), { target: { value: 'loc1' } });
    fireEvent.click(connect());

    expect((await screen.findByRole('alert')).textContent).toBe(
      'The app did not accept that token.'
    );
    expect(onOpenChange).not.toHaveBeenCalled();
  });
});

describe('token instructions', () => {
  it('are written plainly, without em dashes', () => {
    for (const entry of Object.values(TOKEN_INSTRUCTIONS)) {
      const copy = [
        entry.name,
        entry.tokenLabel,
        ...entry.steps,
        ...entry.permissions.flatMap((p) => [p.name, p.why]),
        entry.account?.label ?? '',
        entry.account?.help ?? '',
      ].join('\n');
      expect(copy).not.toMatch(/—/);
    }
  });

  it('apply only to tools that connect with a token', () => {
    expect(tokenInstructionsFor('highlevel_mcp')?.name).toBe('GoHighLevel');
    expect(tokenInstructionsFor('hubspot')).toBeUndefined();
  });
});

describe('generic token instructions', () => {
  it('ask for just a token, with no scopes or guide link', async () => {
    const onConnect = vi.fn(async () => undefined as string | undefined);
    render(() => (
      <TokenConnectDialog
        instructions={catalogTokenInstructions('example_app', 'Example App')}
        open
        onOpenChange={vi.fn()}
        onConnect={onConnect}
      />
    ));
    expect(screen.queryByText('Scopes to tick, and why')).toBeNull();
    expect(screen.queryByRole('link')).toBeNull();
    expect(screen.queryByLabelText('Location ID')).toBeNull();

    fireEvent.input(screen.getByLabelText('Token'), {
      target: { value: 'example-token' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Connect' }));
    await waitFor(() =>
      expect(onConnect).toHaveBeenCalledWith({
        token: 'example-token',
        account: undefined,
      })
    );
  });

  it('defer to a tool entry when there is one', () => {
    expect(catalogTokenInstructions('highlevel_mcp', 'HighLevel').name).toBe(
      'GoHighLevel'
    );
    expect(genericTokenInstructions('Vercel').steps.join('\n')).not.toMatch(
      /—/
    );
  });
});
