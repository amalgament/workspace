import '../polyfills/prism';
import { describe, expect, it } from 'bun:test';
import { markdownToLoroSnapshot } from '@macro-inc/lexical-core/markdown-loro-snapshot';
import { LoroDoc } from 'loro-crdt';
import app from '../index';

const request = (body: unknown, authenticated = true) =>
  app.request(
    '/snapshot/markdown/replace',
    {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        ...(authenticated ? { 'x-internal-auth-key': 'test-key' } : {}),
      },
      body: JSON.stringify(body),
    },
    { INTERNAL_AUTH_KEY: 'test-key' }
  );

describe('markdown replacement endpoint', () => {
  it('returns an update that replaces the whole body of the base document', async () => {
    const base = await markdownToLoroSnapshot(
      '# Old title\n\nOld paragraph that must go.'
    );
    if (!base) throw new Error('no base snapshot');

    const response = await request({
      base: Buffer.from(base).toString('base64'),
      markdown: '# New title\n\nA fresh body.',
    });
    expect(response.status).toBe(200);
    const update = new Uint8Array(await response.arrayBuffer());

    // The live document at the base version takes the update.
    const live = new LoroDoc();
    live.import(base);
    live.import(update);
    const content = JSON.stringify(live.toJSON());
    expect(content).toContain('New title');
    expect(content).toContain('A fresh body.');
    expect(content).not.toContain('Old title');
    expect(content).not.toContain('Old paragraph that must go.');
  });

  it('requires internal authentication', async () => {
    expect((await request({ base: '', markdown: 'x' }, false)).status).toBe(
      401
    );
  });
});
