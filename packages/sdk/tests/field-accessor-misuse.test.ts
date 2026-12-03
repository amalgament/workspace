import { afterEach, describe, expect, test } from 'bun:test';
import { inspect } from 'node:util';
import type { DatabaseDetail } from '../generated/storage/types.gen';
import { DatabaseTable } from '../src/entities/databases/table';
import { Macro } from '../src/macro';
import { MacroError } from '../src/utils';

const originalFetch = globalThis.fetch;
const databaseId = '0198a4cc-e138-7670-a308-a6b766602700';
const tableId = '0198a4cc-e138-7670-a308-a6b766602701';
const host = 'https://storage.example.test';

const support: DatabaseDetail = {
  database: {
    id: databaseId,
    name: 'ZQ-M Support',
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
        name: 'Tickets',
        position: 'a0',
        version: 7,
      },
      sql_name: 'tickets',
      views: [],
      columns: [],
    },
  ],
};

const FIX = 'Call it and await the result: `await database.name()`.';

afterEach(() => {
  globalThis.fetch = originalFetch;
});

/** A list of one database whose detail read answers `support`. */
async function listed() {
  globalThis.fetch = (async (input) => {
    const request = input instanceof Request ? input : new Request(input);
    const path = new URL(request.url).pathname;
    if (path === '/databases') {
      return Response.json([{ database: support.database, grant: 'owner' }]);
    }
    return Response.json(support);
  }) as typeof fetch;
  const macro = new Macro({ token: 'user-token', hosts: { storage: host } });
  return macro.databases.list();
}

function thrown(run: () => unknown): Error {
  try {
    run();
  } catch (error) {
    if (error instanceof Error) return error;
  }
  throw new Error('expected a throw');
}

describe('a field accessor used as a value', () => {
  test('startsWith on db.name fails naming the fix', async () => {
    const databases = await listed();
    const error = thrown(() =>
      databases.filter((db) =>
        (db.name as unknown as string).startsWith('ZQ-M'),
      ),
    );
    expect(error).toBeInstanceOf(MacroError);
    expect(error.message).toStartWith(
      'Database.name is an async method, not a value (the program read .startsWith on it).',
    );
    expect(error.message).toContain(FIX);
    expect(error.message).toContain('await item.name()');
  });

  test('the typeof and length fallback fails instead of matching nothing', async () => {
    const databases = await listed();
    const error = thrown(() =>
      databases.filter((db) => {
        const raw = db.name as unknown as string | string[];
        // biome-ignore lint/complexity/useOptionalChain: the model's exact fallback.
        const name =
          typeof raw === 'string'
            ? raw
            : raw && raw.length
              ? String(raw[0])
              : '';
        return name.startsWith('ZQ-M');
      }),
    );
    expect(error.message).toContain('(the program read .length on it)');
    expect(error.message).toContain(FIX);
    const indexed = thrown(
      () => (databases[0]?.name as unknown as string[])[0],
    );
    expect(indexed.message).toContain('(the program read [0] on it)');
  });

  test('awaiting db.name without calling it rejects', async () => {
    const [db] = await listed();
    const awaited = (async () => await (db?.name as unknown as string))();
    await expect(awaited).rejects.toThrow(
      'Database.name is an async method, not a value (the program awaited it without calling it).',
    );
  });

  test('a template string and == coercion fail', async () => {
    const [db] = await listed();
    const coerced = thrown(() => `name: ${db?.name}`);
    expect(coerced.message).toContain(
      '(the program used it as a string or number)',
    );
    // biome-ignore lint/suspicious/noDoubleEquals: the coercing comparison is the misuse.
    const compared = thrown(() => (db?.name as unknown) == 'ZQ-M Support');
    expect(compared.message).toContain(FIX);
  });

  test('a minified class name falls back to the entity type', async () => {
    const [db] = await listed();
    if (!db) throw new Error('no database');
    const original = Object.getOwnPropertyDescriptor(db.constructor, 'name');
    Object.defineProperty(db.constructor, 'name', { value: 'ie' });
    try {
      expect(
        thrown(() => (db.name as unknown as string).startsWith('Z')).message,
      ).toStartWith('Database.name is an async method');
    } finally {
      if (original) Object.defineProperty(db.constructor, 'name', original);
    }
    expect(db.constructor.name).toBe('Database');
  });

  test('hand-written name methods on tables and users are guarded too', async () => {
    const [db] = await listed();
    if (!db) throw new Error('no database');
    const table = DatabaseTable.byId(db, tableId);
    const error = thrown(() =>
      (table.name as unknown as string).includes('Tick'),
    );
    expect(error.message).toStartWith(
      'DatabaseTable.name is an async method, not a value (the program read .includes on it).',
    );
    expect(error.message).toContain('`await databaseTable.name()`');
    expect(await table.name()).toBe('Tickets');
    expect(table.name).toBe(table.name);

    const user = new Macro({ token: 't' }).users.byId('user-1');
    expect(thrown(() => `${user.name}`).message).toStartWith(
      'User.name is an async method',
    );
  });
});

describe('a field accessor used as a method', () => {
  test('calls, binds and checks as before', async () => {
    const databases = await listed();
    const [db] = databases;
    if (!db) throw new Error('no database');
    expect(typeof db.name).toBe('function');
    expect(await db.name()).toBe('ZQ-M Support');
    expect(await db.name.call(db)).toBe('ZQ-M Support');
    expect(await db.name.apply(db, [])).toBe('ZQ-M Support');
    expect(await db.name.bind(db)()).toBe('ZQ-M Support');
    const bound = db.name.bind(db);
    expect(
      thrown(() => (bound as unknown as string).startsWith('Z')).message,
    ).toStartWith(
      'Database.name is an async method, not a value (the program read .startsWith on it).',
    );
    const named = await Promise.all(
      databases.map(async (item) => ({ item, name: await item.name() })),
    );
    expect(
      named.filter((row) => row.name.startsWith('ZQ-M')).map((row) => row.item),
    ).toEqual([db]);
  });

  test('serializes as before', async () => {
    const [db] = await listed();
    if (!db) throw new Error('no database');
    const unloaded = JSON.parse(JSON.stringify(db));
    expect(unloaded.id).toBe(databaseId);
    expect(unloaded.detail).toBeUndefined();
    await db.name();
    expect(JSON.parse(JSON.stringify(db)).detail.database.name).toBe(
      'ZQ-M Support',
    );
    expect(JSON.stringify({ databases: [db] })).toContain(databaseId);
  });

  test('inspects a handle and its accessor without tripping the guard', async () => {
    const [db] = await listed();
    if (!db) throw new Error('no database');
    expect(inspect(db)).toContain('Database');
    expect(inspect(db.name)).toContain('Function');
    expect(Bun.inspect(db)).toContain('Database');
    expect(typeof Bun.inspect(db.name)).toBe('string');
    expect(typeof Bun.inspect(DatabaseTable.byId(db, tableId))).toBe('string');
  });
});
