/**
 * What the host does for an app outside its frame, once the person agreed:
 * save a file, print a snapshot, copy text. The frame gets no sandbox token
 * or feature for any of these; the host acts, with its own page.
 */
import { BridgeRefusal } from '../core/bridge';
import { type PrintSnapshot, printDocument } from '../core/print';

/** How long a saved file's object URL lives after the click. */
const REVOKE_AFTER_MS = 60_000;
/** How long the print frame stays after the dialog opened. */
const PRINT_FRAME_MS = 60_000;

/** Offer a file the app made to the person's browser to save. */
export function saveBlob(name: string, data: Blob): void {
  const url = URL.createObjectURL(data);
  const anchor = document.createElement('a');
  anchor.href = url;
  anchor.download = name;
  anchor.rel = 'noopener';
  anchor.style.display = 'none';
  document.body.append(anchor);
  anchor.click();
  anchor.remove();
  window.setTimeout(() => URL.revokeObjectURL(url), REVOKE_AFTER_MS);
}

/**
 * Print a snapshot. The frame may print (`allow-modals`) and shares the
 * host's origin so the host can call `print()` on it, but runs no script
 * (no `allow-scripts`), and its document was stripped of everything that
 * could run or load anyway.
 */
export function printSnapshot(
  snapshot: PrintSnapshot,
  imageHosts: readonly string[]
): Promise<void> {
  return new Promise((resolve, reject) => {
    const frame = document.createElement('iframe');
    frame.setAttribute('sandbox', 'allow-same-origin allow-modals');
    frame.setAttribute('referrerpolicy', 'no-referrer');
    frame.setAttribute('aria-hidden', 'true');
    frame.style.cssText =
      'position:fixed;width:0;height:0;border:0;visibility:hidden;';
    frame.addEventListener(
      'load',
      () => {
        try {
          frame.contentWindow?.focus();
          frame.contentWindow?.print();
          resolve();
        } catch {
          reject(new BridgeRefusal('Printing is not available here.'));
        } finally {
          window.setTimeout(() => frame.remove(), PRINT_FRAME_MS);
        }
      },
      { once: true }
    );
    frame.srcdoc = printDocument(snapshot, imageHosts);
    document.body.append(frame);
  });
}

/**
 * Copy text from the host page. Browsers allow it shortly after a click,
 * and a click in the app frame counts for the page around it.
 */
export async function copyText(text: string): Promise<void> {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    throw new BridgeRefusal('Copying needs a click in the app. Try again from a button.');
  }
}
