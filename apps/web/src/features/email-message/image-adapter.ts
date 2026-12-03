import type { EmailMessage } from '@app/features/email-message/core/email-message';
import {
  normalizeContentId,
  staticFileIdsByContentId,
} from '@app/features/email-message/core/inline-images';
import { SERVER_HOSTS } from '@core/constant/servers';

/** Resolves cid: URLs in <img> tags to their static-file-service equivalents. */
export function resolveCidImages(
  root: ShadowRoot,
  attachments: EmailMessage['attachments']
): void {
  const contentIdToSfsId = staticFileIdsByContentId(attachments);

  const cidImages = root.querySelectorAll('img[src^="cid:"]');
  for (const img of cidImages) {
    if (!(img instanceof HTMLImageElement)) continue;
    if (img.dataset.cidResolved === 'true') continue;
    const src = img.getAttribute('src');
    if (!src?.startsWith('cid:')) continue;
    const sfsId = contentIdToSfsId.get(normalizeContentId(src.slice(4)));
    if (!sfsId) continue;
    img.src = `${SERVER_HOSTS['static-file']}/file/${sfsId}`;
    img.dataset.cidResolved = 'true';
  }
}
