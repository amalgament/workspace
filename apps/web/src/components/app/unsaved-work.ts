// Static: the entry already loads this module, and a dynamic import of it
// names its own chunk, which a deploy can remove from under an open tab.
import {
  hasAutomaticReloadHolds,
  isEditingText,
} from '@core/util/reloadForNewerBuild';

const UNSAVED_CHECK_TIMEOUT_MS = 3000;

/**
 * Work a page load would lose: anything holding automatic reloads (a call,
 * an upload, an import), text being typed, or email drafts saved only here.
 * An unreadable draft store counts as unsaved, but only in a document that
 * signed in: one that never did (a reload after the session ended) could not
 * have written a draft, and a prompt over its blank page has nothing to save.
 */
export async function hasUnsavedWork(): Promise<boolean> {
  if (hasAutomaticReloadHolds() || isEditingText()) return true;
  const { documentSignedIn, flushLocalDrafts, listLocalDrafts } = await import(
    '@queries/email/local-drafts'
  );
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    const readDrafts = async () => {
      await flushLocalDrafts();
      return listLocalDrafts();
    };
    const drafts = await Promise.race([
      readDrafts(),
      new Promise<never>((_, reject) => {
        timer = setTimeout(
          () => reject(new Error('Draft storage timed out')),
          UNSAVED_CHECK_TIMEOUT_MS
        );
      }),
    ]);
    return drafts.some((draft) => draft.status !== 'synced');
  } catch {
    return documentSignedIn();
  } finally {
    clearTimeout(timer);
  }
}
