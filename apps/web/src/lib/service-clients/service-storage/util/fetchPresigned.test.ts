import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { fetchPresigned } from './fetchPresigned';

const fetchMock = vi.fn();

const bytes = new Uint8Array([80, 75, 3, 4]);

describe('fetchPresigned', () => {
  beforeEach(() => {
    fetchMock.mockReset();
    vi.stubGlobal('fetch', fetchMock);
  });
  afterEach(() => vi.unstubAllGlobals());

  it('reads the body as an ArrayBuffer', async () => {
    fetchMock.mockResolvedValue(new Response(bytes));
    const result = await fetchPresigned('https://bucket/file', 'arrayBuffer');
    expect(new Uint8Array(result._unsafeUnwrap())).toEqual(bytes);
  });

  // jsdom's Blob may lack arrayBuffer(); size is common to every Blob.
  it('reads the body as a Blob', async () => {
    fetchMock.mockResolvedValue(new Response(bytes));
    const result = await fetchPresigned('https://bucket/file', 'blob');
    expect(result._unsafeUnwrap().size).toBe(bytes.length);
  });

  it('reads text and JSON bodies', async () => {
    fetchMock.mockResolvedValueOnce(new Response('hello'));
    expect(
      (await fetchPresigned('https://bucket/file', 'text'))._unsafeUnwrap()
    ).toBe('hello');
    fetchMock.mockResolvedValueOnce(new Response('{"a":1}'));
    expect(
      (await fetchPresigned('https://bucket/file', 'json'))._unsafeUnwrap()
    ).toEqual({ a: 1 });
  });

  it('maps HTTP failures', async () => {
    fetchMock.mockResolvedValue(new Response('', { status: 404 }));
    expect(
      (
        await fetchPresigned('https://bucket/file', 'arrayBuffer')
      )._unsafeUnwrapErr()[0]?.code
    ).toBe('NOT_FOUND');
  });
});
