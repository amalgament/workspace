import { SERVER_HOSTS } from '@core/constant/servers';
import { describe, expect, it } from 'vitest';
import type { EmailAttachment } from './core/email-message';
import { resolveCidImages } from './image-adapter';

function imageRoot(src: string) {
  const host = document.createElement('div');
  const root = host.attachShadow({ mode: 'open' });
  const img = document.createElement('img');
  img.src = src;
  root.append(img);
  return { root, img };
}

describe('production image adaptation', () => {
  it('resolves matching CID attachments and leaves unknown IDs unchanged', () => {
    const { root, img } = imageRoot('cid:part');
    const unknown = document.createElement('img');
    unknown.src = 'cid:unknown';
    root.append(unknown);
    resolveCidImages(root, [
      { content_id: '<part>', sfs_id: 'file-id' } as EmailAttachment,
    ]);
    expect(img.src).toBe(`${SERVER_HOSTS['static-file']}/file/file-id`);
    expect(unknown.getAttribute('src')).toBe('cid:unknown');
  });
});
