import { describe, expect, it } from 'vitest';
import { createBridge } from './bridge';
import {
  type AppManifest,
  manifestSummary,
  readsData,
  undeclared,
} from './manifest';
import {
  type BridgeCall,
  downloadType,
  MAX_COPY_TEXT,
  MAX_DOCUMENT_TEXT,
  MAX_DOWNLOAD_BYTES,
  parseCall,
  RESULT,
  safeFileName,
  WRITE_METHODS,
} from './protocol';
import { createRateLimiter } from './rate-limit';

const FILE = '0f000000-0000-0000-0000-000000000001';
const OTHER_FILE = '0f000000-0000-0000-0000-000000000002';

function parsed(method: string, args: unknown): BridgeCall {
  const result = parseCall(method, args);
  if (result.isErr()) throw new Error(result.error);
  return result.value;
}

function refused(method: string, args: unknown): string {
  const result = parseCall(method, args);
  if (result.isOk()) throw new Error(`${method} was accepted`);
  return result.error;
}

describe('new bridge calls are checked before anything runs', () => {
  it('showFile takes one file id', () => {
    expect(parsed('showFile', { fileId: FILE.toUpperCase() })).toEqual({
      method: 'showFile',
      fileId: FILE,
    });
    expect(refused('showFile', { fileId: 'logo.png' })).toMatch(/fileId/);
  });

  it('download takes a named Blob or text of an allowed type and size', () => {
    const csv = new Blob(['a,b'], { type: 'text/csv' });
    expect(parsed('download', { name: 'report.csv', data: csv })).toMatchObject(
      {
        method: 'download',
        name: 'report.csv',
      }
    );
    const text = parsed('download', { name: 'notes.txt', data: 'hello' });
    expect(text.method === 'download' && text.data.type).toBe('text/plain');
    expect(refused('download', { name: 'x.csv', data: 1 })).toMatch(/data/);
    expect(refused('download', { name: '', data: csv })).toMatch(/name/);
    expect(refused('download', { name: 'x.csv', data: new Blob([]) })).toMatch(
      /no data/
    );
    const program = new Blob(['MZ'], { type: 'application/x-msdownload' });
    expect(refused('download', { name: 'x.exe', data: program })).toMatch(
      /not allowed/
    );
    const huge = { size: MAX_DOWNLOAD_BYTES + 1, type: 'text/csv' };
    Object.setPrototypeOf(huge, Blob.prototype);
    expect(refused('download', { name: 'big.csv', data: huge })).toMatch(
      /larger/
    );
  });

  it('a download name keeps no folders, controls or leading dots', () => {
    expect(safeFileName('../../etc/passwd')).toBe('etcpasswd');
    expect(safeFileName('a\u0000b\nc.csv')).toBe('abc.csv');
    expect(safeFileName('.hidden')).toBe('hidden');
    expect(safeFileName('   ')).toBeNull();
    expect(safeFileName('x'.repeat(500))?.length).toBe(200);
  });

  it('download types are a short list and images', () => {
    expect(downloadType('text/csv; charset=utf-8')).toBe(true);
    expect(downloadType('image/png')).toBe(true);
    expect(downloadType('application/pdf')).toBe(true);
    expect(downloadType('text/html')).toBe(false);
    expect(downloadType('application/javascript')).toBe(false);
  });

  it('print needs html; createDocument a title; copyText text; each capped', () => {
    expect(parsed('print', { html: '<p>x</p>' })).toEqual({
      method: 'print',
      title: '',
      html: '<p>x</p>',
      css: '',
    });
    expect(refused('print', { html: ' ' })).toMatch(/html/);
    expect(
      parsed('createDocument', { title: ' Notes ', markdown: '# x' })
    ).toEqual({
      method: 'createDocument',
      title: 'Notes',
      markdown: '# x',
    });
    expect(
      refused('createDocument', {
        title: 'x',
        markdown: 'x'.repeat(MAX_DOCUMENT_TEXT + 1),
      })
    ).toMatch(/markdown/);
    expect(parsed('copyText', { text: 'hi' })).toEqual({
      method: 'copyText',
      text: 'hi',
    });
    expect(
      refused('copyText', { text: 'x'.repeat(MAX_COPY_TEXT + 1) })
    ).toMatch(/longer/);
  });

  it('reads an over-cap limit as the cap instead of failing the call', () => {
    expect(parsed('listTasks', { limit: 100 })).toEqual({
      method: 'listTasks',
      limit: 50,
    });
    expect(parsed('listCompanies', { limit: 5000, query: ' ZQ ' })).toEqual({
      method: 'listCompanies',
      limit: 500,
      query: 'ZQ',
    });
    expect(parsed('listContacts', {})).toEqual({
      method: 'listContacts',
      limit: 20,
      query: null,
    });
    expect(refused('listCompanies', { limit: 'all' })).toMatch(/limit/);
  });

  it('takes an action by name with a plain input object', () => {
    expect(
      parsed('runAction', { name: 'addLoan', input: { amount: 3 } })
    ).toEqual({
      method: 'runAction',
      name: 'addLoan',
      input: { amount: 3 },
    });
    expect(refused('runAction', { name: '../x' })).toMatch(/action/);
    expect(refused('runAction', { name: 'addLoan', input: [1] })).toMatch(
      /object/
    );
  });

  it('every call that acts for the person is write-limited', () => {
    for (const method of [
      'download',
      'print',
      'createDocument',
      'copyText',
      'runAction',
    ] as const)
      expect(WRITE_METHODS.has(method)).toBe(true);
    expect(WRITE_METHODS.has('showFile')).toBe(false);
  });
});

describe('the manifest decides each new capability', () => {
  const calls: BridgeCall[] = [
    { method: 'showFile', fileId: FILE },
    { method: 'download', name: 'x.csv', data: new Blob(['x']) },
    { method: 'print', title: '', html: '<p>x</p>', css: '' },
    { method: 'createDocument', title: 'x', markdown: '' },
    { method: 'copyText', text: 'x' },
  ];

  it('refuses each one when undeclared', () => {
    for (const call of calls)
      expect(undeclared({}, call)).toMatch(/did not declare/);
  });

  it('allows each one when declared, and only the declared file', () => {
    const manifest: AppManifest = {
      files: [{ fileId: FILE.toUpperCase() }],
      downloads: true,
      print: true,
      createDocuments: true,
      clipboard: true,
    };
    for (const call of calls) expect(undeclared(manifest, call)).toBeNull();
    expect(
      undeclared(manifest, { method: 'showFile', fileId: OTHER_FILE })
    ).toMatch(/shows this file/);
  });

  it('lists the new capabilities on the consent card', () => {
    const summary = manifestSummary({
      files: [{ fileId: FILE, name: 'Logo' }],
      imageHosts: ['images.example.com'],
      createDocuments: true,
      downloads: true,
      print: true,
      clipboard: true,
    });
    expect(summary.reads).toContainEqual({ kind: 'files', count: 1 });
    expect(summary.reads).toContainEqual({
      kind: 'imageHosts',
      hosts: ['images.example.com'],
      reachesData: true,
    });
    expect(summary.writes).toContainEqual({ kind: 'createDocuments' });
    expect(summary.gives.map((line) => line.kind)).toEqual([
      'downloads',
      'print',
      'clipboard',
    ]);
  });

  it('warns that image hosts can receive data only when the app reads some', () => {
    expect(readsData({ imageHosts: ['images.example.com'] })).toBe(false);
    expect(readsData({ contacts: true })).toBe(true);
    const line = manifestSummary({ imageHosts: ['images.example.com'] })
      .reads[0];
    expect(line).toEqual({
      kind: 'imageHosts',
      hosts: ['images.example.com'],
      reachesData: false,
    });
  });

  it('refuses an undeclared new call through the bridge before its handler runs', async () => {
    let ran = false;
    const handler = async () => {
      ran = true;
      return null;
    };
    const bridge = createBridge({
      handlers: {
        runQuery: handler,
        readRows: handler,
        addRow: handler,
        updateRow: handler,
        listTasks: handler,
        createTask: handler,
        listContacts: handler,
        listCompanies: handler,
        runAction: handler,
        me: handler,
        toast: handler,
        showFile: handler,
        download: handler,
        print: handler,
        createDocument: handler,
        copyText: handler,
      },
      manifest: {},
      limiters: {
        calls: createRateLimiter({ capacity: 100, perSecond: 100 }),
        writes: createRateLimiter({ capacity: 100, perSecond: 100 }),
      },
    });
    const answer = await bridge.answer({
      id: 1,
      method: 'copyText',
      args: { text: 'x' },
    });
    expect(answer).toEqual({
      type: RESULT,
      id: 1,
      ok: false,
      error: 'This app did not declare that it copies text.',
    });
    expect(ran).toBe(false);
  });
});
