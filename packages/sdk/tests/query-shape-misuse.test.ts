import { afterEach, describe, expect, test } from 'bun:test';
import { inspect } from 'node:util';
import type { DatabaseDetail } from '../generated/storage/types.gen';
import { Macro } from '../src/macro';
import { MacroError } from '../src/utils';

const originalFetch = globalThis.fetch;
const databaseId = '0198a4cc-e138-7670-a308-a6b766602710';
const tableId = '0198a4cc-e138-7670-a308-a6b766602711';
const host = 'https://storage.example.test';

const definition = (id: string, name: string) => ({
  definition: {
    id,
    display_name: name,
    data_type: 'NUMBER',
    created_at: '2026-10-01T00:00:00Z',
    updated_at: '2026-10-01T00:00:00Z',
    is_metadata: false,
    is_multi_select: false,
    is_system: false,
    owner: { scope: 'user', user_id: 'owner' },
    specific_entity_type: null,
  },
  property_options: [],
});

const column = (id: string, displayName: string | null, defined: string) => ({
  column: {
    id,
    config: null,
    display_name: displayName,
    infer_type: false,
    position: 'a0',
    property_definition_id: `${id}-definition`,
  },
  definition: definition(`${id}-definition`, defined),
  shared_outside_database: false,
  sql_name: `"${displayName ?? defined}"`,
  writable: true,
});

const detail = {
  database: {
    id: databaseId,
    name: 'Orders',
    owner_id: 'owner',
    created_at: '2026-10-01T00:00:00Z',
    trashed_at: null,
    project_id: null,
  },
  grant: 'owner',
  tables: [
    {
      table: {
        id: tableId,
        database_id: databaseId,
        name: 'Table 1',
        position: 'a0',
        version: 3,
      },
      sql_name: '"Orders"."Table 1"',
      views: [],
      columns: [column('c1', 'Qty', 'Number'), column('c2', null, 'Item')],
    },
  ],
} as unknown as DatabaseDetail;

const counted = {
  tableDatabases: { [tableId]: databaseId },
  result: {
    columns: [{ name: 'cnt', kind: 'number' }],
    rows: [[{ type: 'number', value: 3 }]],
    rowIds: [],
  },
  changesApplied: 0,
  insertedRowIds: [],
  newVersions: {},
  readVersions: { [tableId]: 3 },
  truncatedTables: [],
  statement: { kind: 'select' },
};

afterEach(() => {
  globalThis.fetch = originalFetch;
});

/**
 * A database whose schema is `detail` and whose every query answers
 * `answer` (by default, a count of 3 rows).
 */
function database(answer: unknown = counted) {
  const sql: string[] = [];
  globalThis.fetch = (async (input: RequestInfo | URL) => {
    const request = input instanceof Request ? input : new Request(input);
    const path = new URL(request.url).pathname;
    if (path.endsWith('/query')) {
      sql.push(((await request.json()) as { sql: string }).sql);
      return Response.json(answer);
    }
    return Response.json(detail);
  }) as typeof fetch;
  const macro = new Macro({ token: 'user-token', hosts: { storage: host } });
  return { db: macro.databases.byId(databaseId), sql };
}

function thrown(run: () => unknown): Error {
  try {
    run();
  } catch (error) {
    if (error instanceof Error) return error;
  }
  throw new Error('expected a throw');
}

describe('reading a field a query result does not have', () => {
  test('rows and columns on the wrapper read the result set', async () => {
    const { db } = database();
    const query = await db.query('SELECT COUNT(*) AS cnt FROM "Table 1"');
    const loose = query as unknown as {
      rows: unknown[];
      columns: { name: string }[];
    };
    expect(loose.rows).toBe(query.result?.rows as unknown[]);
    expect(loose.rows.length).toBe(1);
    expect(loose.columns.map((column) => column.name)).toEqual(['cnt']);
    expect('rows' in query).toBe(false);
    expect(Object.keys(JSON.parse(JSON.stringify(query)))).not.toContain(
      'rows',
    );
  });

  test('rows on a statement that returned none still fails', async () => {
    const { db } = database({
      ...counted,
      result: undefined,
      changesApplied: 2,
      statement: { kind: 'update', tableId, tableName: 'Table 1' },
    });
    const query = await db.query('UPDATE "Table 1" SET "Qty" = 1');
    const error = thrown(
      () => (query as unknown as { rows: unknown[] }).rows.length,
    );
    expect(error).toBeInstanceOf(MacroError);
    expect(error.message).toStartWith(
      'DatabaseQueryResult has no field `rows` (the program read .rows on it). ' +
        'Its fields: result, changesApplied, insertedRows, newVersions, readVersions, truncatedTables, statement.',
    );
    expect(error.message).toContain(
      '`const rows = (await db.query(sql)).result?.rows ?? []`',
    );
    expect(error.message).toContain('`ReadCodeDocs(["DatabaseQueryResult"])`');
  });

  test('a row reads a column by its alias as the plain value', async () => {
    const { db } = database();
    const { result } = await db.query('SELECT COUNT(*) AS cnt FROM "Table 1"');
    const row = result?.rows[0] as unknown as { cnt?: number; CNT?: number };
    expect(row.cnt).toBe(3);
    expect(row.CNT).toBe(3);
    expect((row.cnt || 0) + 1).toBe(4);
    expect('cnt' in (row as object)).toBe(false);
    expect(result?.rows[0]?.[0]?.value).toBe(3);
  });

  test('an alias no column, or several columns, answer to still fails', async () => {
    const { db } = database();
    const { result } = await db.query('SELECT COUNT(*) AS cnt FROM "Table 1"');
    const row = result?.rows[0] as unknown as { count: number };
    expect(thrown(() => row.count).message).toBe(
      'A query result row is an array of cells in column order, not an object ' +
        'keyed by column name (the program read .count on it). No result column ' +
        'is named "count". This result\'s columns: cnt. Find a column\'s index ' +
        "with `result.columns.findIndex((column) => column.name === 'name')` and " +
        'read `row[index]?.value`.',
    );

    const twice = database({
      ...counted,
      result: {
        columns: [
          { name: 'n', kind: 'number' },
          { name: 'n', kind: 'number' },
        ],
        rows: [
          [
            { type: 'number', value: 1 },
            { type: 'number', value: 2 },
          ],
        ],
        rowIds: [],
      },
    });
    const both = await twice.db.query('SELECT 1 AS n, 2 AS n');
    const first = both.result?.rows[0] as unknown as { n: number };
    expect(thrown(() => first.n).message).toContain(
      'not an object keyed by column name (the program read .n on it)',
    );
    expect(both.result?.rows[0]?.[1]?.value).toBe(2);
  });

  test('an empty cell read by alias is null', async () => {
    const { db } = database({
      ...counted,
      result: {
        columns: [{ name: 'total', kind: 'number' }],
        rows: [[null]],
        rowIds: [],
      },
    });
    const { result } = await db.query(
      'SELECT SUM("Qty") AS total FROM "Table 1"',
    );
    expect((result?.rows[0] as unknown as { total: number | null }).total).toBe(
      null,
    );
  });

  test('a cell added to a total fails instead of concatenating', async () => {
    const { db } = database();
    const { result } = await db.query('SELECT COUNT(*) AS cnt FROM "Table 1"');
    let total = 0;
    const error = thrown(() => {
      total += result?.rows[0]?.[0] as unknown as number;
    });
    expect(error.message).toStartWith(
      'A query result cell is an object `{ type, value }`, not its value',
    );
    expect(total).toBe(0);
    expect(
      thrown(() => (result?.rows[0]?.[0] as unknown as { cnt: number }).cnt)
        .message,
    ).toContain('A cell is `{ type, value }`: read `.value`.');
  });

  test('real reads, JSON, spreading, in and inspection still work', async () => {
    const { db } = database();
    const query = await db.query('SELECT COUNT(*) AS cnt FROM "Table 1"');
    const { result } = query;
    expect(result?.rows[0]?.[0]?.value).toBe(3);
    expect(result?.rows.map((row) => row[0]?.value)).toEqual([3]);
    expect(result?.rows).toEqual([[{ type: 'number', value: 3 }]]);
    expect(result?.columns.map((column) => column.name)).toEqual(['cnt']);
    expect(result?.sourceTable).toBeUndefined();
    expect(query.changesApplied).toBe(0);
    expect('result' in query).toBe(true);
    expect(Array.isArray(result?.rows[0])).toBe(true);
    expect({ ...query }.truncatedTables).toEqual([]);
    expect(Object.keys(query)).toContain('statement');
    const json = JSON.parse(JSON.stringify(query));
    expect(json.result.rows).toEqual([[{ type: 'number', value: 3 }]]);
    expect(JSON.stringify(result?.rows[0]?.[0])).toBe(
      '{"type":"number","value":3}',
    );
    const awaited = await Promise.resolve(query);
    expect(awaited.changesApplied).toBe(0);
    expect(inspect(query)).toContain('changesApplied');
    expect(Bun.inspect(result?.rows)).toContain('number');
    const cells = [...(result?.rows[0] ?? [])];
    expect(cells[0]?.type).toBe('number');
    expect(result?.rows[5]).toBeUndefined();
  });
});

describe('the program a model wrote to count every table', () => {
  test('gets the real count reading result.rows and row.cnt', async () => {
    const { db, sql } = database();
    const schema = await db.schema();
    let totalRows = 0;
    for (const tableSchema of schema.tables) {
      const result = (await db.query(
        `SELECT COUNT(*) as cnt FROM "${tableSchema.name}"`,
      )) as unknown as { rows?: { cnt?: number }[] };
      if (result.rows && result.rows.length > 0) {
        totalRows += result.rows[0]?.cnt || 0;
      }
    }
    expect(sql).toEqual(['SELECT COUNT(*) as cnt FROM "Table 1"']);
    expect(totalRows).toBe(3);
  });
});

describe('reading a schema', () => {
  test('the program that counted every table now works', async () => {
    const { db, sql } = database();
    const schema = await db.schema();
    let totalRows = 0;
    for (const table of schema.tables) {
      const query = await db.query(
        `SELECT COUNT(*) as cnt FROM "${table.name}"`,
      );
      const cell = query.result?.rows[0]?.[0];
      totalRows += cell?.type === 'number' ? cell.value : 0;
    }
    expect(sql).toEqual(['SELECT COUNT(*) as cnt FROM "Table 1"']);
    expect(totalRows).toBe(3);
  });

  test('columns have a name, falling back to the definition', async () => {
    const { db } = database();
    const [table] = (await db.schema()).tables;
    expect(table?.columns.some((col) => col.name.toLowerCase() === 'qty')).toBe(
      true,
    );
    expect(table?.columns.map((col) => col.name)).toEqual(['Qty', 'Item']);
    const tables = await db.tables();
    const handle = tables[0];
    if (!handle) throw new Error('no table');
    expect(await handle.name()).toBe(table?.name ?? '');
    const columns = await handle.columns();
    expect(await Promise.all(columns.map((col) => col.name()))).toEqual([
      'Qty',
      'Item',
    ]);
  });

  test('an unknown field on a table or column fails, naming the right one', async () => {
    const { db } = database();
    const [table] = (await db.schema()).tables;
    const missing = thrown(() => (table as unknown as { title: string }).title);
    expect(missing.message).toStartWith(
      'DatabaseSchemaTable has no field `title` (the program read .title on it). ' +
        'Its fields: name, table, sql_name, columns, views. Its name is `.name`.',
    );
    const [qty] = table?.columns ?? [];
    expect(
      thrown(() => (qty as unknown as { type: string }).type).message,
    ).toContain('DatabaseSchemaColumn has no field `type`');
    expect(
      thrown(() => (qty as unknown as { type: string }).type).message,
    ).toContain('Its type is `.definition.definition.data_type`.');
    expect(
      thrown(() => (table as unknown as { id: string }).id).message,
    ).toContain('Its id is `.table.id`.');
  });

  test('a schema still serializes and spreads', async () => {
    const { db } = database();
    const schema = await db.schema();
    const json = JSON.parse(JSON.stringify(schema));
    expect(json.tables[0].name).toBe('Table 1');
    expect(json.tables[0].columns[0].name).toBe('Qty');
    expect({ ...schema.tables[0] }.sql_name).toBe('"Orders"."Table 1"');
    expect('name' in (schema.tables[0] ?? {})).toBe(true);
    expect(JSON.parse(JSON.stringify(db)).detail.tables[0].name).toBe(
      'Table 1',
    );
  });
});
