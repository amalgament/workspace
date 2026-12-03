import { toast } from '@core/component/Toast/Toast';

/**
 * Downloads a Blob through a hidden anchor. `saved` is false when the save
 * fails; failures are already reported with a toast, so callers only need the
 * outcome to decide what happens next.
 */
export async function downloadFile(
  blob: Blob,
  name: string
): Promise<{ saved: boolean }> {
  try {
    downloadWithAnchor(blob, name);
    return { saved: true };
  } catch (error) {
    console.error('Unable to save file', error);
    toast.failure('Unable to save file');
    return { saved: false };
  }
}

function downloadWithAnchor(blob: Blob, name: string) {
  const url = URL.createObjectURL(blob);
  let anchor: HTMLAnchorElement | null = null;
  try {
    anchor = document.createElement('a');
    anchor.href = url;
    anchor.download = name;
    anchor.ariaLabel = 'hidden-download-link';
    anchor.style.display = 'none';

    document.body.appendChild(anchor);
    anchor.click();
  } finally {
    // Clean up even if an error occurs
    if (anchor != null) {
      document.body.removeChild(anchor);
    }
    URL.revokeObjectURL(url);
  }
}
