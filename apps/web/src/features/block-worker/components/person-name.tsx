import { getDisplayName } from '@core/user/displayName';
import { tryMacroId } from '@core/user/macroId';

/** A person's name from their user id, from the shared name cache. */
export function personName(userId: string): string {
  return getDisplayName(tryMacroId(userId)) || userId;
}
