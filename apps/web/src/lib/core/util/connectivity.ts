import { type Accessor, createSignal, onCleanup } from 'solid-js';

/**
 * Best-effort "definitely offline" check via `navigator.onLine`. It may lag
 * reality; a false negative just means the guarded action attempts and
 * surfaces its own failure.
 */
export function deviceLooksOffline(): boolean {
  return typeof navigator !== 'undefined' && navigator.onLine === false;
}

/** `navigator.onLine` as a signal, following the browser's connectivity events. */
export function createBrowserOfflineSignal(): Accessor<boolean> {
  const [offline, setOffline] = createSignal(
    typeof navigator !== 'undefined' && !navigator.onLine
  );
  if (typeof window !== 'undefined') {
    const update = () => setOffline(!navigator.onLine);
    window.addEventListener('online', update);
    window.addEventListener('offline', update);
    onCleanup(() => {
      window.removeEventListener('online', update);
      window.removeEventListener('offline', update);
    });
  }
  return offline;
}
