import { errAsync, okAsync } from 'neverthrow';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { createBridge } from '../core/bridge';

const VISIBLE = '0b000000-0000-0000-0000-00000000000a';
const TABLE = '0b000000-0000-0000-0000-000000000002';
const COLUMN = '0b000000-0000-0000-0000-000000000003';
const ROW = '0b000000-0000-0000-0000-000000000004';

const mocks = vi.hoisted(() => ({
  runQuery: vi.fn(),
  readRows: vi.fn(),
  addRow: vi.fn(),
  updateRow: vi.fn(),
  authorizeBridge: vi.fn(),
  runAction: vi.fn(),
  me: vi.fn(),
  getSoupItems: vi.fn(),
  mapEntity: vi.fn(),
}));

vi.mock('@service-storage/client', () => ({
  storageServiceClient: {
    apps: {
      runQuery: mocks.runQuery,
      readRows: mocks.readRows,
      addRow: mocks.addRow,
      updateRow: mocks.updateRow,
      authorizeBridge: mocks.authorizeBridge,
      runAction: mocks.runAction,
      me: mocks.me,
    },
    getSoupItems: mocks.getSoupItems,
  },
}));
vi.mock('@core/component/Toast/Toast', () => ({
  toast: { success: vi.fn(), failure: vi.fn() },
}));
vi.mock('@core/util/create', () => ({ createTask: vi.fn() }));
vi.mock('@service-storage/crm-contacts', () => ({ fetchCrmContacts: vi.fn() }));
vi.mock('@queries/soup/transform-utils', () => ({
  mapApiSoupItemToEntity: mocks.mapEntity,
}));
vi.mock('@app/features/next-soup/filters/query-filters', () => ({
  QUERY_FILTERS_BASE: {},
}));
vi.mock('@entity', () => ({
  isTaskEntity: () => true,
  isCrmCompanyEntity: () => true,
}));

const { productionHandlers } = await import('./bridge-handlers');

const MANIFEST = {
  reads: [{ databaseId: VISIBLE, tableIds: [TABLE] }],
  writes: [{ databaseId: VISIBLE, tableIds: [TABLE] }],
};

const bridge = () =>
  createBridge({ handlers: productionHandlers('app-1'), manifest: MANIFEST });

describe('production bridge handlers', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('reads and writes rows through the app’s own routes, where the server holds them to its manifest', async () => {
    mocks.readRows.mockReturnValue(
      okAsync({ columns: ['Name'], rowIds: [ROW], rows: [{ Name: 'Ada' }] })
    );
    mocks.addRow.mockReturnValue(okAsync({ rowId: ROW }));
    mocks.updateRow.mockReturnValue(okAsync({ rowId: null }));
    const cells = { [COLUMN]: { type: 'text', value: 'Ada' } };

    const read = await bridge().answer({
      id: 1,
      method: 'readRows',
      args: { databaseId: VISIBLE, sql: 'SELECT * FROM "Clients"' },
    });
    const added = await bridge().answer({
      id: 2,
      method: 'addRow',
      args: { databaseId: VISIBLE, tableId: TABLE, cells },
    });
    const updated = await bridge().answer({
      id: 3,
      method: 'updateRow',
      args: { databaseId: VISIBLE, tableId: TABLE, rowId: ROW, cells },
    });

    expect(read).toMatchObject({
      ok: true,
      value: { rows: [{ Name: 'Ada' }] },
    });
    expect(added).toMatchObject({ ok: true, value: { rowId: ROW } });
    expect(updated).toMatchObject({ ok: true });
    expect(mocks.readRows).toHaveBeenCalledWith({
      id: 'app-1',
      request: { databaseId: VISIBLE, sql: 'SELECT * FROM "Clients"' },
    });
    const write = {
      databaseId: VISIBLE,
      tableId: TABLE,
      cells: [{ column: COLUMN, value: { type: 'text', value: 'Ada' } }],
    };
    expect(mocks.addRow).toHaveBeenCalledWith({ id: 'app-1', request: write });
    expect(mocks.updateRow).toHaveBeenCalledWith({
      id: 'app-1',
      request: { ...write, rowId: ROW },
    });
  });

  it('hands the app the reason a row was not saved', async () => {
    const reason =
      'The row was not saved: cells[0].value: a date is YYYY-MM-DD or a full timestamp such as 2026-11-06T09:30:00Z';
    mocks.addRow.mockReturnValueOnce(
      errAsync([{ code: 'HTTP_ERROR', message: reason, refusal: 'invalid' }])
    );
    const app = bridge();

    const refused = await app.answer({
      id: 1,
      method: 'addRow',
      args: {
        databaseId: VISIBLE,
        tableId: TABLE,
        cells: { [COLUMN]: { type: 'date', value: 'next Friday' } },
      },
    });

    expect(refused).toMatchObject({ ok: false, error: reason });
  });

  it('shows what the server refused as its message, and nothing else', async () => {
    mocks.runQuery
      .mockReturnValueOnce(
        errAsync([
          {
            code: 'FORBIDDEN',
            message: 'this app belongs to another team',
            refusal: 'other_team',
          },
        ])
      )
      .mockReturnValueOnce(
        errAsync([
          {
            code: 'SERVER_ERROR',
            message: 'pool timeout',
            refusal: 'internal',
          },
        ])
      );
    mocks.readRows.mockReturnValueOnce(
      errAsync([
        {
          code: 'FORBIDDEN',
          message: 'allow this app before it reads or changes anything',
          refusal: 'undeclared',
        },
      ])
    );
    const app = bridge();

    const refused = await app.answer({
      id: 1,
      method: 'runQuery',
      args: { name: 'clients' },
    });
    const failed = await app.answer({
      id: 2,
      method: 'runQuery',
      args: { name: 'clients' },
    });
    const unconsented = await app.answer({
      id: 3,
      method: 'readRows',
      args: { databaseId: VISIBLE, sql: 'SELECT 1' },
    });

    expect(mocks.runQuery).toHaveBeenCalledWith({
      id: 'app-1',
      name: 'clients',
    });
    expect(refused).toMatchObject({
      ok: false,
      error: 'this app belongs to another team',
    });
    expect(failed).toMatchObject({ ok: false });
    expect(JSON.stringify(failed)).not.toContain('pool timeout');
    expect(unconsented).toMatchObject({
      ok: false,
      error: 'allow this app before it reads or changes anything',
    });
  });

  it('asks the app server before a task read and stops on its refusal', async () => {
    mocks.authorizeBridge.mockReturnValue(
      errAsync([
        {
          code: 'FORBIDDEN',
          message: 'allow this app before it reads anything',
          refusal: 'undeclared',
        },
      ])
    );
    const app = createBridge({
      handlers: productionHandlers('app-1'),
      manifest: { tasks: true },
    });
    const result = await app.answer({
      id: 7,
      method: 'listTasks',
      args: { limit: 10 },
    });
    expect(result).toMatchObject({
      ok: false,
      error: 'allow this app before it reads anything',
    });
    expect(mocks.authorizeBridge).toHaveBeenCalledWith({
      id: 'app-1',
      capability: 'listTasks',
    });
    expect(mocks.getSoupItems).not.toHaveBeenCalled();
  });

  it('finds companies by name past the first page, and reads up to 500 for a large limit', async () => {
    mocks.authorizeBridge.mockReturnValue(okAsync({}));
    const company = (name: string, domain: string) => ({
      id: name,
      name,
      domains: [{ domain }],
    });
    mocks.getSoupItems.mockReturnValue(
      okAsync({
        items: [
          company('Acme', 'acme.com'),
          company('ZQ Import One', 'zq-one.test'),
          company('ZQ Sweep Co', 'sweep.test'),
        ],
      })
    );
    mocks.mapEntity.mockImplementation((item: unknown) => item);
    const app = createBridge({
      handlers: productionHandlers('app-1'),
      manifest: { companies: true },
    });

    const found = await app.answer({
      id: 1,
      method: 'listCompanies',
      args: { query: 'zq', limit: 10 },
    });
    const all = await app.answer({
      id: 2,
      method: 'listCompanies',
      args: { limit: 100 },
    });

    expect(found).toMatchObject({
      ok: true,
      value: [
        { name: 'ZQ Import One', domain: 'zq-one.test' },
        { name: 'ZQ Sweep Co', domain: 'sweep.test' },
      ],
    });
    // A search reads the team's companies, then keeps the matches.
    expect(mocks.getSoupItems.mock.calls[0]?.[0].body.limit).toBe(500);
    // Over the old cap of 50, an app still gets its companies.
    expect(all).toMatchObject({ ok: true });
    expect(mocks.getSoupItems.mock.calls[1]?.[0].body.limit).toBe(100);
  });

  it('runs a declared action through the app’s action route', async () => {
    mocks.runAction.mockReturnValue(okAsync({ action: 'addLoan', rowId: ROW }));
    const app = createBridge({
      handlers: productionHandlers('app-1'),
      manifest: {
        ...MANIFEST,
        actions: [
          {
            name: 'addLoan',
            kind: 'addRow',
            databaseId: VISIBLE,
            tableId: TABLE,
          },
        ],
      },
    });
    const ran = await app.answer({
      id: 1,
      method: 'runAction',
      args: { name: 'addLoan', input: { borrower: 'Ada', amount: 3 } },
    });
    const undeclared = await app.answer({
      id: 2,
      method: 'runAction',
      args: { name: 'dropAll', input: {} },
    });
    expect(ran).toMatchObject({
      ok: true,
      value: { action: 'addLoan', rowId: ROW },
    });
    expect(mocks.runAction).toHaveBeenCalledWith({
      id: 'app-1',
      name: 'addLoan',
      input: { borrower: 'Ada', amount: 3 },
    });
    expect(undeclared).toMatchObject({
      ok: false,
      error: 'This app did not declare an action named dropAll.',
    });
    expect(mocks.runAction).toHaveBeenCalledTimes(1);
  });

  it('runs a task action only when the app declares that it creates tasks', async () => {
    mocks.runAction.mockReturnValue(
      okAsync({ action: 'followUp', taskId: 'task-1' })
    );
    const followUp = { name: 'followUp', kind: 'createTask' as const };
    const allowed = createBridge({
      handlers: productionHandlers('app-1'),
      manifest: { createTasks: true, actions: [followUp] },
    });
    const refused = createBridge({
      handlers: productionHandlers('app-1'),
      manifest: { actions: [followUp] },
    });
    const call = {
      id: 1,
      method: 'runAction',
      args: { name: 'followUp', input: { title: 'Call Ada' } },
    };
    expect(await allowed.answer(call)).toMatchObject({
      ok: true,
      value: { taskId: 'task-1' },
    });
    expect(await refused.answer(call)).toMatchObject({
      ok: false,
      error: 'This app did not declare that it creates tasks.',
    });
  });

  it('says who is signed in, from the server, with nothing declared', async () => {
    mocks.me.mockReturnValue(
      okAsync({
        userId: 'macro|ada@example.com',
        email: 'ada@example.com',
        name: 'Ada',
      })
    );
    const app = createBridge({
      handlers: productionHandlers('app-1'),
      manifest: {},
    });
    expect(await app.answer({ id: 1, method: 'me', args: {} })).toMatchObject({
      ok: true,
      value: {
        userId: 'macro|ada@example.com',
        email: 'ada@example.com',
        name: 'Ada',
      },
    });
    expect(mocks.me).toHaveBeenCalledWith({ id: 'app-1' });
  });
});
