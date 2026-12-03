import { createMobileSearchEntry } from '@app/features/command/mobile/create-mobile-search-entry';
import { SearchState } from '@app/features/command/mobile/mobileSearchState';
import {
  createMemoryHistory,
  createMemoryPaneStore,
  createSplitRouter,
  type Entry,
  SplitRouter,
  type SplitRoutes,
} from '@app/lib/split-router';
import { paneRoute } from '@app/routes/app-route';
import {
  appRoute,
  driveSplitRoute,
  driveTabRoute,
  homeSplitRoute,
  notFoundRoute,
  reviewsSplitRoute,
  searchRoute,
  settingsRoute,
} from '@app/routes/routes';
import type { BlockOrchestrator } from '@core/orchestrator';
import { cleanup, render } from '@solidjs/testing-library';
import { createComponent, createRoot } from 'solid-js';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { SplitPanelContext, type SplitPanelContextType } from '../context';
import {
  createSplitLayout,
  type SplitContent,
  type SplitHandle,
} from '../layoutManager';
import { createAppPanePolicy } from '../split-router/app-pane-policy';
import {
  resolveContentLocation,
  splitContentFromLocation,
} from '../split-router/legacy-route';

vi.mock('../componentRegistry', () => ({
  resolveComponent: vi.fn((id: string, params: Record<string, string>) => ({
    type: 'mock-component',
    id,
    params,
  })),
}));

vi.mock('@core/constant/allBlocks', () => ({
  isBlockAlias: vi.fn(() => false),
  resolveBlockAlias: vi.fn((type: string) => type),
}));

vi.mock('@service-storage/websocket', () => ({
  storageWS: { reconnectIfDisconnected: vi.fn() },
  createWebSocketJob: vi.fn(),
}));
vi.mock('@service-connection/websocket', () => ({
  ws: { addEventListener: vi.fn(), send: vi.fn() },
  state: () => 'closed',
  createConnectionBlockWebsocketEffect: vi.fn(),
  createConnectionWebsocketEffect: vi.fn(),
}));

const settings: SplitContent = { type: 'component', id: 'settings' };
const documents: SplitContent = { type: 'component', id: 'documents' };

const routes: SplitRoutes = {
  definitions: [
    {
      ...appRoute,
      children: [
        homeSplitRoute,
        settingsRoute,
        { ...driveSplitRoute, children: [driveTabRoute] },
        reviewsSplitRoute,
        searchRoute,
        notFoundRoute,
      ],
    },
  ],
  defaultRoute: () => paneRoute({ id: 'view-home', params: {} }),
};

function createMockOrchestrator(): BlockOrchestrator {
  return {
    isBlockMounted: vi.fn(() => false),
    createBlockInstance: vi.fn((_type, id) => ({
      node: { type: 'mock-node', id },
      detach: vi.fn(),
      dispose: vi.fn(),
    })),
  } as unknown as BlockOrchestrator;
}

let dispose: (() => void) | undefined;

function mountSearchEntry(
  router: ReturnType<typeof createSplitRouter>,
  handle: SplitHandle
) {
  return render(() =>
    createComponent(SplitRouter.Root, {
      router,
      get children() {
        return createComponent(SplitPanelContext.Provider, {
          value: { handle } as SplitPanelContextType,
          get children() {
            createMobileSearchEntry();
            return null;
          },
        });
      },
    })
  );
}

function setup(url: string) {
  const history = createMemoryHistory(url);

  return createRoot((disposeRoot) => {
    dispose = disposeRoot;
    let manager: ReturnType<typeof createSplitLayout> | undefined;
    const router = createSplitRouter({
      routes,
      history,
      paneStore: createMemoryPaneStore<Entry>(),
      policy: createAppPanePolicy({
        manager: () => manager,
        toContent: splitContentFromLocation,
        defaultLocation: () => ({
          route: paneRoute({ id: 'view-home', params: {} }),
        }),
      }),
    });
    manager = createSplitLayout(createMockOrchestrator(), {
      router,
      toLocation: (content) => resolveContentLocation(router.routes, content),
      toContent: splitContentFromLocation,
    });
    const shown = () =>
      manager!.splits().map((split) => split.content.id as string);

    return { router, manager, shown };
  });
}

afterEach(() => {
  cleanup();
  SearchState.close();
  dispose?.();
  dispose = undefined;
});

describe('pane entries', () => {
  it('keeps reachable snapshots and drops a discarded forward branch', async () => {
    const { manager, router } = setup('/search');
    const pane = router.panes()[0]!;
    const handle = manager.activeSplit()!;
    const stopSearch = handle.registerEntryStateCaptor('rows', () => [
      'search',
    ]);
    await router.navigatePane(pane, '/settings');
    stopSearch();
    const stopSettings = handle.registerEntryStateCaptor('rows', () => [
      'settings',
    ]);
    handle.goBack();
    stopSettings();
    expect(handle.currentEntryState()?.rows).toEqual(['search']);
    handle.goForward();
    expect(handle.currentEntryState()?.rows).toEqual(['settings']);
    handle.goBack();
    await router.navigatePane(pane, '/drive');
    expect(handle.canGoForward()).toBe(false);
    handle.goBack();
    expect(handle.currentEntryState()?.rows).toEqual(['search']);
  });

  it('reuses a Search visit only when its route session is unchanged', () => {
    const { manager, router } = setup('/search');
    const content: SplitContent = { type: 'component', id: 'search' };
    manager.replaceAllSplits(content, {
      routeState: { sessionId: 'first-search' },
    });
    const pane = router.panes()[0]!;
    const first = router.entry(pane)!;
    expect(first.state).toEqual({ sessionId: 'first-search' });

    manager.replaceAllSplits(content, {
      routeState: { sessionId: 'first-search' },
    });
    expect(router.entry(pane)?.id).toBe(first.id);

    manager.replaceAllSplits(content, {
      routeState: { sessionId: 'second-search' },
    });
    expect(router.entry(pane)?.id).not.toBe(first.id);
    expect(router.entry(pane)?.state).toEqual({ sessionId: 'second-search' });
  });

  it('preserves the search session in real pane history', () => {
    const { manager, shown, router } = setup('/search');
    const handle = manager.activeSplit()!;
    const mountSearch = () => mountSearchEntry(router, handle);
    SearchState.open();
    const view = mountSearch();
    SearchState.setQuery('teo update');
    SearchState.setCategory('email');
    SearchState.searchFullText();
    manager.openWithSplit(settings);
    expect(shown()).toEqual(['settings']);
    view.unmount();
    expect(SearchState.isOpen()).toBe(false);
    // A newer dock search must not become this entry's saved state.
    SearchState.open();
    SearchState.setQuery('other search');
    SearchState.close();
    handle.goBack();
    mountSearch();
    expect(shown()).toEqual(['search']);
    expect(SearchState.isOpen()).toBe(true);
    expect(SearchState.query()).toBe('teo update');
    expect(SearchState.category()).toBe('email');
    expect(SearchState.mode()).toBe('full-text');
  });

  it('applies the Recent destination when reusing an existing Files pane', () => {
    const { manager, shown } = setup('/drive');
    const recent: SplitContent = {
      ...documents,
      entryMetadata: {
        route: paneRoute(
          { id: 'drive', params: {} },
          { id: 'drive-tab', params: { tab: 'recent' } }
        ),
      },
    };
    const expectRecent = () => {
      expect(manager.activeSplit()?.content().entryMetadata).toMatchObject({
        route: {
          matches: [
            { id: 'app' },
            { id: 'drive' },
            { id: 'drive-tab', params: { tab: 'recent' } },
          ],
        },
      });
      expect(shown()).toEqual(['documents']);
    };

    manager.replaceAllSplits(recent);
    expectRecent();
    manager.replaceAllSplits(documents);
    manager.openWithSplit(recent, { mergeHistory: true, search: {} });
    expectRecent();
  });

  it('applies the All scope when reusing an existing Reviews pane', () => {
    const { manager, shown } = setup('/reviews');
    const all: SplitContent = {
      type: 'component',
      id: 'reviews',
      entryMetadata: { search: { reviews: { tab: ['all'] } } },
    };
    const expectAll = () => {
      expect(manager.activeSplit()?.content().entryMetadata).toMatchObject({
        search: { reviews: { tab: ['all'] } },
      });
      expect(shown()).toEqual(['reviews']);
    };

    manager.replaceAllSplits(all);
    expectAll();
    manager.replaceAllSplits({ type: 'component', id: 'reviews' });
    manager.openWithSplit(all, { mergeHistory: true, search: {} });
    expectAll();
  });
});
