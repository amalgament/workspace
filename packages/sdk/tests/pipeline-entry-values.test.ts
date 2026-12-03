import { afterEach, expect, test } from 'bun:test';
import { Macro } from '../src/macro';

const originalFetch = globalThis.fetch;
afterEach(() => {
  globalThis.fetch = originalFetch;
});

const pipeline = {
  id: 'loans',
  teamId: 'team',
  userId: 'macro|owner@example.com',
  name: 'Loans',
  recordType: 'contact',
  databaseId: 'database',
  tableId: 'table',
  primaryColumnId: 'contact',
  sharing: 'team',
  createdAt: '2026-10-01T00:00:00Z',
  trashedAt: null,
  grant: 'owner',
};

const summary = (name: string, type: string, multiple = false) => ({
  name,
  type,
  multiple,
  options: [],
  required: false,
  readOnly: false,
});

test('a routine reads a pipeline entry and inserts its date and email into a database row with no string tricks', async () => {
  const requests: { path: string; body: unknown }[] = [];
  globalThis.fetch = Object.assign(
    async (input: RequestInfo | URL) => {
      const request = input instanceof Request ? input : new Request(input);
      const url = new URL(request.url);
      const text = await request.text();
      requests.push({
        path: url.pathname,
        body: text ? JSON.parse(text) : undefined,
      });
      if (url.pathname === '/crm/pipelines/loans/entries/find')
        return Response.json({
          pipeline: {
            ...pipeline,
            fields: [
              summary('Stage', 'select'),
              summary('Funded Date', 'date'),
              summary('Contacts', 'contact', true),
              summary('Loan Officer', 'person'),
              summary('Tags', 'tags', true),
            ],
            version: 7,
          },
          entries: [
            {
              entryId: 'entry-1',
              record: {
                id: 'contact-1',
                name: 'Pat Example',
                detail: 'pat@example.com',
              },
              fields: {
                Stage: { type: 'labels', value: ['Funded'] },
                'Funded Date': { type: 'date', value: '2026-11-03T00:00:00Z' },
                Contacts: { type: 'references', value: ['contact-1'] },
                'Loan Officer': {
                  type: 'references',
                  value: ['macro|officer@example.com'],
                },
                Tags: { type: 'labels', value: ['Refi'] },
                Amount: { type: 'number', value: 250000 },
              },
            },
          ],
          matched: 1,
          complete: true,
          counts: [],
          totals: [],
        });
      if (url.pathname === '/crm/contacts/contact-1')
        return Response.json({
          id: 'contact-1',
          name: 'Pat Example',
          email: 'pat@example.com',
          emails: ['pat@example.com'],
        });
      if (url.pathname === '/user/get_names_with_email')
        return Response.json({
          names: [
            {
              id: 'macro|officer@example.com',
              first_name: 'Sam',
              last_name: 'Officer',
            },
          ],
        });
      if (url.pathname === '/databases/query')
        return Response.json({
          tableDatabases: { 'table-r': 'db-r' },
          changesApplied: 1,
          insertedRowIds: ['row-1'],
          newVersions: { 'table-r': 2 },
          readVersions: {},
          truncatedTables: [],
          statement: {
            kind: 'insert',
            tableId: 'table-r',
            tableName: 'Funded',
          },
        });
      return new Response('unexpected', { status: 500 });
    },
    { preconnect: originalFetch.preconnect },
  );
  const macro = new Macro({
    token: 'token',
    hosts: { storage: 'https://storage.test', auth: 'https://auth.test' },
  });

  // What a routine step writes.
  const { entries } = await macro.crm.pipelines.byId('loans').find();
  const [entry] = entries;
  const funded = entry.date('Funded Date');
  const email = await entry.email('Contacts');
  await macro.databases
    .byId('db-r')
    .query(
      `INSERT INTO Funded (Borrower, "Funded Date") VALUES ('${email}', '${funded}')`,
    );

  expect(funded).toBe('2026-11-03');
  expect(email).toBe('pat@example.com');
  expect(requests.at(-1)).toEqual({
    path: '/databases/query',
    body: {
      sql: `INSERT INTO Funded (Borrower, "Funded Date") VALUES ('pat@example.com', '2026-11-03')`,
      databaseId: 'db-r',
      baseVersions: {},
    },
  });

  expect(await entry.values()).toEqual({
    Stage: 'Funded',
    'Funded Date': '2026-11-03',
    Contacts: [
      { id: 'contact-1', name: 'Pat Example', email: 'pat@example.com' },
    ],
    'Loan Officer': [
      {
        id: 'macro|officer@example.com',
        name: 'Sam Officer',
        email: 'officer@example.com',
      },
    ],
    Tags: ['Refi'],
    Amount: 250000,
  });
  expect(entry.text('stage')).toBe('Funded');
  expect(entry.labels('Tags')).toEqual(['Refi']);
  expect(entry.number('Amount')).toBe(250000);
  expect(await entry.email('Loan Officer')).toBe('officer@example.com');
  // The tagged form stays reachable under its own name.
  expect(entry.rawFields['Funded Date']).toEqual({
    type: 'date',
    value: '2026-11-03T00:00:00Z',
  });
  expect(entry.fields).toBe(entry.rawFields);
});

test('a date with a time of day keeps it', async () => {
  globalThis.fetch = Object.assign(
    async () =>
      Response.json({
        pipeline: { ...pipeline, fields: [], version: 1 },
        entries: [
          {
            entryId: 'entry-2',
            fields: {
              'Closing At': { type: 'date', value: '2026-11-03T15:30:00Z' },
              Note: { type: 'text', value: 'pat@example.com' },
            },
          },
        ],
        matched: 1,
        complete: true,
        counts: [],
        totals: [],
      }),
    { preconnect: originalFetch.preconnect },
  );
  const macro = new Macro({
    token: 'token',
    hosts: { storage: 'https://storage.test' },
  });
  const [entry] = (await macro.crm.pipelines.byId('loans').find()).entries;
  expect(entry.date('Closing At')).toBe('2026-11-03T15:30:00Z');
  expect(entry.date('Note')).toBeUndefined();
  expect(await entry.email('Note')).toBe('pat@example.com');
  expect(entry.text('Missing')).toBeUndefined();
});

test('find asks for what is stuck and each entry carries its dates', async () => {
  const bodies: unknown[] = [];
  globalThis.fetch = Object.assign(
    async (input: RequestInfo | URL) => {
      const request = input instanceof Request ? input : new Request(input);
      bodies.push(JSON.parse(await request.text()));
      return Response.json({
        pipeline: { ...pipeline, fields: [], version: 1 },
        entries: [
          {
            entryId: 'entry-3',
            fields: { Stage: { type: 'labels', value: ['Underwriting'] } },
            createdAt: '2026-11-01T10:00:00Z',
            updatedAt: '2026-11-20T10:00:00Z',
            stageEnteredAt: '2026-11-05T10:00:00Z',
          },
        ],
        matched: 1,
        complete: true,
        counts: [],
        totals: [],
      });
    },
    { preconnect: originalFetch.preconnect },
  );
  const macro = new Macro({
    token: 'token',
    hosts: { storage: 'https://storage.test' },
  });
  const { entries } = await macro.crm.pipelines
    .byId('loans')
    .find({ inStageLongerThanDays: 14 });
  expect(bodies[0]).toMatchObject({ inStageLongerThanDays: 14 });
  expect(entries[0].stageEnteredAt).toBe('2026-11-05T10:00:00Z');
  expect(entries[0].createdAt).toBe('2026-11-01T10:00:00Z');
  expect(entries[0].updatedAt).toBe('2026-11-20T10:00:00Z');
});
