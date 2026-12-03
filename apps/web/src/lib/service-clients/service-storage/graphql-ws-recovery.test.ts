import { createClient } from 'graphql-ws';
import { err, ok } from 'neverthrow';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

// A browser WebSocket stand-in that speaks graphql-transport-ws as the server.
const server = {
  connects: [] as string[],
  received: [] as string[],
  // Connections the network dropped without a close frame: still open on the
  // client, never answered.
  silent: new Set<number>(),
  // Subscriptions answer once and stay open instead of completing.
  live: false,
};

class FakeWebSocket {
  static readonly CONNECTING = 0;
  static readonly OPEN = 1;
  static readonly CLOSING = 2;
  static readonly CLOSED = 3;
  readonly id: number;
  readyState = FakeWebSocket.CONNECTING;
  protocol = 'graphql-transport-ws';
  onopen: ((event: Event) => void) | null = null;
  onmessage: ((event: MessageEvent) => void) | null = null;
  onclose: ((event: CloseEvent) => void) | null = null;
  onerror: ((event: Event) => void) | null = null;

  constructor(url: string) {
    server.connects.push(url);
    this.id = server.connects.length;
    queueMicrotask(() => {
      this.readyState = FakeWebSocket.OPEN;
      this.onopen?.(new Event('open'));
    });
  }

  send(data: string) {
    const frame = JSON.parse(data);
    server.received.push(frame.type);
    if (server.silent.has(this.id)) return;
    const reply = (value: object) =>
      queueMicrotask(() =>
        this.onmessage?.(
          new MessageEvent('message', { data: JSON.stringify(value) })
        )
      );
    if (frame.type === 'connection_init') reply({ type: 'connection_ack' });
    if (frame.type === 'ping') reply({ type: 'pong' });
    if (frame.type === 'subscribe') {
      reply({
        id: frame.id,
        type: 'next',
        payload: { data: { ping: this.id } },
      });
      if (!server.live) reply({ id: frame.id, type: 'complete' });
    }
  }

  close(code = 1000, reason = '') {
    if (this.readyState === FakeWebSocket.CLOSED) return;
    this.readyState = FakeWebSocket.CLOSED;
    queueMicrotask(() =>
      this.onclose?.(new CloseEvent('close', { code, reason, wasClean: true }))
    );
  }
}

import {
  createGraphqlSoupWebSocketLiveness,
  createGraphqlSoupWebSocketUrlResolver,
  GRAPHQL_SOUP_WEBSOCKET_PONG_TIMEOUT_MS,
  SOUP_GRAPHQL_WEBSOCKET_RETRY_ATTEMPTS,
  shouldRetryGraphqlSoupWebSocket,
} from './graphql-soup-websocket';

function subscribeOnce(client: ReturnType<typeof createClient>) {
  return new Promise<unknown[]>((resolve, reject) => {
    const values: unknown[] = [];
    client.subscribe(
      { query: 'subscription { ping }' },
      {
        next: (value) => values.push(value),
        error: reject,
        complete: () => resolve(values),
      }
    );
    // An unhandled url rejection used to leave the subscription pending.
    setTimeout(() => reject(new Error('subscription stayed pending')), 1_000);
  });
}

function cookieClient(refreshCookieAuth: () => Promise<unknown>) {
  return createClient({
    url: createGraphqlSoupWebSocketUrlResolver({
      dssHost: 'https://dss.test',
      bearerTokenAuth: false,
      getApiToken: vi.fn(),
      refreshCookieAuth: refreshCookieAuth as never,
    }),
    webSocketImpl: FakeWebSocket,
    retryAttempts: SOUP_GRAPHQL_WEBSOCKET_RETRY_ATTEMPTS,
    retryWait: async () => {},
    shouldRetry: shouldRetryGraphqlSoupWebSocket,
  });
}

beforeEach(() => {
  server.connects.length = 0;
  server.received.length = 0;
  server.silent.clear();
  server.live = false;
  vi.spyOn(console, 'log').mockImplementation(() => {});
});

afterEach(() => {
  vi.useRealTimers();
});

describe('GraphQL websocket auth recovery', () => {
  it('retries a cookie refresh that failed during an outage', async () => {
    const refresh = vi
      .fn()
      .mockResolvedValueOnce(err([{ code: 'NETWORK_ERROR' }]))
      .mockResolvedValue(ok(undefined));
    const client = cookieClient(refresh);

    await expect(subscribeOnce(client)).resolves.toEqual([
      { data: { ping: 1 } },
    ]);
    expect(refresh).toHaveBeenCalledTimes(2);
    await client.dispose();
  });

  it('ends subscriptions when the session is rejected', async () => {
    const client = cookieClient(
      vi.fn().mockResolvedValue(err([{ code: 'UNAUTHORIZED' }]))
    );

    await expect(subscribeOnce(client)).rejects.toThrow(
      'GraphQL websocket session was rejected'
    );
    expect(server.connects).toHaveLength(0);
    await client.dispose();
  });
});

describe('GraphQL websocket transport', () => {
  it('negotiates graphql-transport-ws and runs a subscription', async () => {
    const client = cookieClient(vi.fn().mockResolvedValue(ok(undefined)));

    await expect(subscribeOnce(client)).resolves.toEqual([
      { data: { ping: 1 } },
    ]);
    expect(server.connects[0]).toBe('wss://dss.test/items/soup/graphql/ws');
    expect(server.received).toEqual(['connection_init', 'subscribe']);
    await client.dispose();
  });

  it('reconnects after the idle socket closes', async () => {
    const client = cookieClient(vi.fn().mockResolvedValue(ok(undefined)));

    await subscribeOnce(client);
    // The lazy client closed its idle socket; the next subscription must
    // open a new one rather than reuse the closed socket.
    await expect(subscribeOnce(client)).resolves.toEqual([
      { data: { ping: 2 } },
    ]);
    expect(server.connects).toHaveLength(2);
    await client.dispose();
  });
});

describe('GraphQL websocket liveness on resume', () => {
  // Wired as createGraphqlSoupWebSocketClient wires it.
  function livenessClient() {
    const connected: boolean[] = [];
    const liveness = createGraphqlSoupWebSocketLiveness(() =>
      client.terminate()
    );
    const client = createClient({
      url: 'wss://dss.test/items/soup/graphql/ws',
      webSocketImpl: FakeWebSocket,
      retryAttempts: SOUP_GRAPHQL_WEBSOCKET_RETRY_ATTEMPTS,
      retryWait: async () => {},
      shouldRetry: shouldRetryGraphqlSoupWebSocket,
      on: {
        closed: () => liveness.closed(),
        pong: liveness.pong,
        connected: (socket, _payload, wasRetry) => {
          liveness.connected(socket);
          connected.push(wasRetry);
        },
      },
    });
    return { client, connected };
  }

  function follow(client: ReturnType<typeof createClient>) {
    const values: unknown[] = [];
    const errors: unknown[] = [];
    const unsubscribe = client.subscribe(
      { query: 'subscription { ping }' },
      {
        next: (value) => values.push(value),
        error: (error) => errors.push(error),
        complete: () => undefined,
      }
    );
    return { values, errors, unsubscribe };
  }

  function returnToForeground() {
    document.dispatchEvent(new Event('visibilitychange'));
  }

  it('reconnects a socket that stopped answering while the app slept', async () => {
    vi.useFakeTimers();
    server.live = true;
    const { client, connected } = livenessClient();
    const subscription = follow(client);
    await vi.waitFor(() =>
      expect(subscription.values).toEqual([{ data: { ping: 1 } }])
    );

    server.silent.add(1);
    returnToForeground();
    expect(server.received.at(-1)).toBe('ping');
    await vi.advanceTimersByTimeAsync(GRAPHQL_SOUP_WEBSOCKET_PONG_TIMEOUT_MS);

    await vi.waitFor(() =>
      expect(subscription.values).toEqual([
        { data: { ping: 1 } },
        { data: { ping: 2 } },
      ])
    );
    expect(connected).toEqual([false, true]);
    expect(subscription.errors).toEqual([]);
    subscription.unsubscribe();
    await client.dispose();
  });

  it('keeps a socket that answers', async () => {
    vi.useFakeTimers();
    server.live = true;
    const { client, connected } = livenessClient();
    const subscription = follow(client);
    await vi.waitFor(() =>
      expect(subscription.values).toEqual([{ data: { ping: 1 } }])
    );

    returnToForeground();
    await vi.advanceTimersByTimeAsync(GRAPHQL_SOUP_WEBSOCKET_PONG_TIMEOUT_MS);

    expect(server.connects).toHaveLength(1);
    expect(connected).toEqual([false]);
    subscription.unsubscribe();
    await client.dispose();
  });
});
