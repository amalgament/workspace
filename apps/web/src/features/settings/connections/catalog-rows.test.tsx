/** @vitest-environment jsdom */
import type { PipedreamCatalogEntryResponse } from '@service-cognition/client';
import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import type { JSX } from 'solid-js';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { CatalogRows } from './catalog-rows';

const mocks = vi.hoisted(() => ({
  connect: vi.fn(async () => {}),
  connectWithToken: vi.fn(
    async (_args: unknown) => undefined as string | undefined
  ),
  success: vi.fn(),
}));
vi.mock('@core/component/Toast/Toast', () => ({
  toast: { success: mocks.success, failure: vi.fn() },
}));
vi.mock('@core/pipedream/catalog', () => ({
  createPipedreamCatalogConnect: () => ({
    connect: mocks.connect,
    busy: () => false,
  }),
}));
vi.mock('@core/pipedream/ConnectorIcon', () => ({
  PipedreamConnectorIcon: () => null,
}));
vi.mock('@app/lib/primitives/infinite-scroll-sentinel', () => ({
  useInfiniteScrollSentinel: () => {},
}));
vi.mock('@queries/pipedream-connectors', () => ({
  connectPipedreamAppWithToken: mocks.connectWithToken,
  useDisconnectedAfterImportQuery: () => ({ isSuccess: false }),
}));
vi.mock('./import-action', () => ({
  ImportAction: () => null,
  connectorDescription: (_slug: string, name: string) => `${name} tools`,
}));
// Stands in for the dialog, which needs layout the test DOM lacks.
vi.mock('@app/features/token-connect/token-connect-dialog', () => ({
  TokenConnectDialog: (props: {
    instructions: { name: string; tokenLabel: string };
    onConnect(input: { token: string }): Promise<string | undefined>;
  }): JSX.Element => (
    <div role="dialog" aria-label={`Connect ${props.instructions.name}`}>
      {props.instructions.tokenLabel}
      <button onClick={() => props.onConnect({ token: 'secret' })}>
        Submit token
      </button>
    </div>
  ),
}));

const catalog = {
  query: {
    isError: false,
    isFetching: false,
    isFetchNextPageError: false,
    hasNextPage: false,
    fetchNextPage: vi.fn(),
    refetch: vi.fn(),
  },
  entries: () => [],
} as unknown as Parameters<typeof CatalogRows>[0]['catalog'];

function entry(
  slug: string,
  name: string,
  connectsWithToken: boolean
): PipedreamCatalogEntryResponse {
  return {
    app_slug: slug,
    display_name: name,
    categories: [],
    connects_with_token: connectsWithToken,
  };
}

beforeEach(() => vi.clearAllMocks());
afterEach(cleanup);

it('signs in to an app that connects through a hosted flow', () => {
  render(() => (
    <CatalogRows
      catalog={catalog}
      entries={() => [entry('notion', 'Notion', false)]}
    />
  ));
  fireEvent.click(screen.getByRole('button', { name: 'Connect Notion' }));
  expect(mocks.connect).toHaveBeenCalledOnce();
  expect(screen.queryByRole('dialog')).toBeNull();
});

it('opens the token form for an app that connects with a token', async () => {
  render(() => (
    <CatalogRows
      catalog={catalog}
      entries={() => [entry('vercel', 'Vercel', true)]}
    />
  ));
  fireEvent.click(screen.getByRole('button', { name: 'Connect Vercel' }));
  expect(mocks.connect).not.toHaveBeenCalled();
  const dialog = screen.getByRole('dialog', { name: 'Connect Vercel' });
  expect(dialog.textContent).toContain('Token');

  fireEvent.click(screen.getByRole('button', { name: 'Submit token' }));
  await vi.waitFor(() =>
    expect(mocks.success).toHaveBeenCalledWith('Vercel connected')
  );
  expect(mocks.connectWithToken).toHaveBeenCalledWith({
    appSlug: 'vercel',
    serverName: 'Vercel',
    token: 'secret',
    providerAccount: undefined,
  });
});

it('uses the GoHighLevel instructions for its catalog row', () => {
  render(() => (
    <CatalogRows
      catalog={catalog}
      entries={() => [entry('highlevel_mcp', 'HighLevel', true)]}
    />
  ));
  fireEvent.click(screen.getByRole('button', { name: 'Connect HighLevel' }));
  const dialog = screen.getByRole('dialog', { name: 'Connect GoHighLevel' });
  expect(dialog.textContent).toContain('Private integration token');
});
