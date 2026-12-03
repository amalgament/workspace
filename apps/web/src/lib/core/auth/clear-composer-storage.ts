export const COMPOSER_STORAGE_CLEARED = 'macro:composer-storage-cleared';

/** Remove saved composer text and attachment references on explicit logout. */
export function clearComposerStorage(): void {
  // Retire mounted autosavers before removing data; auth teardown can await I/O.
  window.dispatchEvent(new Event(COMPOSER_STORAGE_CLEARED));
  // New-conversation drafts live in this tab's sessionStorage.
  for (const storage of [localStorage, sessionStorage]) {
    for (let index = storage.length - 1; index >= 0; index--) {
      const key = storage.key(index);
      if (
        key?.startsWith('input-value-') ||
        key?.startsWith('task-composer-submission:') ||
        key?.startsWith('task-composer-draft') ||
        key === 'routine-composer-draft' ||
        key?.startsWith('attachment-tracker-')
      ) {
        storage.removeItem(key);
      }
    }
  }
}
