/** Why the app reloads; callers name it so a reload's cause stays explicit. */
export type ReloadReason =
  | 'cache_replaced_automatic'
  | 'update_accepted'
  | 'failed_load_recovery'
  | 'user_recovery'
  | 'logout';

/** Reloads the page. */
export function reloadApp(_reason: ReloadReason): void {
  window.location.reload();
}
