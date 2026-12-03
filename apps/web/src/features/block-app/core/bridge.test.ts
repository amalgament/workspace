import { describe, expect, it, vi } from 'vitest';
import {
  type BridgeHandlers,
  BridgeRefusal,
  createBridge,
  TOO_MANY,
  UNAVAILABLE,
} from './bridge';
import type { AppManifest } from './manifest';
import { RESULT } from './protocol';
import { createRateLimiter } from './rate-limit';

const DATABASE = '0b000000-0000-0000-0000-000000000001';
const TABLE = '0b000000-0000-0000-0000-000000000002';
const COLUMN = '0b000000-0000-0000-0000-000000000003';

function handlers(overrides: Partial<BridgeHandlers> = {}): BridgeHandlers {
  const unexpected = async () => {
    throw new Error('not expected in this test');
  };
  return {
    runQuery: unexpected,
    readRows: unexpected,
    addRow: unexpected,
    updateRow: unexpected,
    listTasks: unexpected,
    createTask: unexpected,
    listContacts: unexpected,
    listCompanies: unexpected,
    runAction: unexpected,
    me: unexpected,
    toast: unexpected,
    showFile: unexpected,
    download: unexpected,
    print: unexpected,
    createDocument: unexpected,
    copyText: unexpected,
    ...overrides,
  };
}

/** Declares everything these tests call. */
const EVERYTHING: AppManifest = {
  reads: [{ databaseId: DATABASE, tableIds: [TABLE] }],
  writes: [{ databaseId: DATABASE, tableIds: [TABLE] }],
  tasks: true,
  createTasks: true,
  contacts: true,
  companies: true,
};

function roomy() {
  return {
    calls: createRateLimiter({ capacity: 100, perSecond: 0 }),
    writes: createRateLimiter({ capacity: 100, perSecond: 0 }),
  };
}

describe('the app bridge', () => {
  it('hands a checked call to its handler and answers with its value', async () => {
    const addRow = vi.fn(async () => ({ rowId: 'r1' }));
    const bridge = createBridge({
      handlers: handlers({ addRow }),
      manifest: EVERYTHING,
      limiters: roomy(),
    });

    const response = await bridge.answer({
      id: 7,
      method: 'addRow',
      args: {
        databaseId: DATABASE,
        tableId: TABLE,
        cells: { [COLUMN]: { type: 'text', value: 'Ada' } },
      },
    });

    expect(response).toEqual({
      type: RESULT,
      id: 7,
      ok: true,
      value: { rowId: 'r1' },
    });
    expect(addRow).toHaveBeenCalledWith({
      method: 'addRow',
      databaseId: DATABASE,
      tableId: TABLE,
      cells: [{ column: COLUMN, value: { type: 'text', value: 'Ada' } }],
    });
  });

  it('refuses malformed calls before any handler runs', async () => {
    const readRows = vi.fn(async () => ({}));
    const bridge = createBridge({
      handlers: handlers({ readRows }),
      manifest: EVERYTHING,
      limiters: roomy(),
    });
    const refusals = await Promise.all([
      bridge.answer({ id: 1, method: 'readRows', args: { sql: 'SELECT 1' } }),
      bridge.answer({
        id: 2,
        method: 'readRows',
        args: { databaseId: 'not-an-id', sql: 'SELECT 1' },
      }),
      bridge.answer({ id: 3, method: 'fetch', args: { url: 'https://x' } }),
      bridge.answer({ id: 4, method: '__proto__', args: {} }),
      bridge.answer({
        id: 5,
        method: 'addRow',
        args: {
          databaseId: DATABASE,
          tableId: TABLE,
          cells: { [COLUMN]: { type: 'script', value: 'x' } },
        },
      }),
      bridge.answer({ id: 6, method: 'runQuery', args: { name: '../tasks' } }),
      bridge.answer({ id: 7, method: 'listTasks', args: { limit: 'all' } }),
    ]);

    expect(refusals.map((response) => response.ok)).toEqual([
      false,
      false,
      false,
      false,
      false,
      false,
      false,
    ]);
    expect(readRows).not.toHaveBeenCalled();
  });

  it('limits calls, and writes more tightly than reads', async () => {
    let now = 0;
    const clock = () => now;
    const listTasks = vi.fn(async () => []);
    const createTask = vi.fn(async () => ({ id: 't' }));
    const bridge = createBridge({
      handlers: handlers({ listTasks, createTask }),
      manifest: EVERYTHING,
      limiters: {
        calls: createRateLimiter({ capacity: 3, perSecond: 1, now: clock }),
        writes: createRateLimiter({ capacity: 1, perSecond: 1, now: clock }),
      },
    });
    const read = (id: number) =>
      bridge.answer({ id, method: 'listTasks', args: {} });
    const write = (id: number) =>
      bridge.answer({ id, method: 'createTask', args: { title: 'Call Ada' } });

    expect((await write(1)).ok).toBe(true);
    expect(await write(2)).toMatchObject({ ok: false, error: TOO_MANY });
    expect((await read(3)).ok).toBe(true);
    expect(await read(4)).toMatchObject({ ok: false, error: TOO_MANY });
    now = 2000;
    expect((await read(5)).ok).toBe(true);
    expect(createTask).toHaveBeenCalledTimes(1);
  });

  it('passes a refusal through and hides any other failure', async () => {
    const bridge = createBridge({
      handlers: handlers({
        readRows: async () => {
          throw new BridgeRefusal('This database is not available to you.');
        },
        listTasks: async () => {
          throw new Error('token abc123 expired at https://internal');
        },
      }),
      manifest: EVERYTHING,
      limiters: roomy(),
    });

    const refused = await bridge.answer({
      id: 1,
      method: 'readRows',
      args: { databaseId: DATABASE, sql: 'SELECT * FROM "Clients"' },
    });
    const failed = await bridge.answer({
      id: 2,
      method: 'listTasks',
      args: {},
    });

    expect(refused).toMatchObject({
      ok: false,
      error: 'This database is not available to you.',
    });
    expect(failed).toMatchObject({ ok: false, error: UNAVAILABLE });
  });

  it('refuses every call the manifest does not declare, before its handler', async () => {
    const run = vi.fn(async () => []);
    const bridge = createBridge({
      handlers: handlers({
        readRows: run,
        addRow: run,
        updateRow: run,
        listTasks: run,
        createTask: run,
        listContacts: run,
        listCompanies: run,
        toast: async () => null,
      }),
      manifest: {
        reads: [{ databaseId: DATABASE, tableIds: [TABLE] }],
      },
      limiters: roomy(),
    });
    const OTHER = '0b000000-0000-0000-0000-0000000000ff';
    const cells = { [COLUMN]: { type: 'text', value: 'x' } };
    const refusals = await Promise.all([
      bridge.answer({
        id: 1,
        method: 'readRows',
        args: { databaseId: OTHER, sql: 'SELECT * FROM "Salaries"' },
      }),
      // Declared as read, not written.
      bridge.answer({
        id: 2,
        method: 'addRow',
        args: { databaseId: DATABASE, tableId: TABLE, cells },
      }),
      bridge.answer({
        id: 3,
        method: 'updateRow',
        args: { databaseId: DATABASE, tableId: TABLE, rowId: OTHER, cells },
      }),
      bridge.answer({ id: 4, method: 'listTasks', args: {} }),
      bridge.answer({ id: 5, method: 'createTask', args: { title: 'x' } }),
      bridge.answer({ id: 6, method: 'listContacts', args: {} }),
      bridge.answer({ id: 7, method: 'listCompanies', args: {} }),
    ]);
    const toast = await bridge.answer({
      id: 8,
      method: 'toast',
      args: { message: 'hi' },
    });

    for (const refusal of refusals)
      expect(refusal).toMatchObject({
        ok: false,
        error: expect.stringMatching(/^This app did not declare/),
      });
    expect(run).not.toHaveBeenCalled();
    expect(toast.ok).toBe(true);
  });
});
