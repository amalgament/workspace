import { createQueryKeys } from '@lukemorales/query-key-factory';
import type { WorkspaceImportSource } from '@service-cognition/import';

export const importKeys = createQueryKeys('import', {
  /** Discovery runs plus visible ledger rows. */
  state: null,
  /** Report for one reviewed workspace source. */
  workspace: (source: WorkspaceImportSource) => [source],
  /** The Notion workspace import report. */
  notion: null,
  /** Where a one-click import of one source stands. */
  everything: (source: WorkspaceImportSource) => [source],
  /** Past one-click imports. */
  everythingRuns: null,
  /** One import through a mapping. */
  mapped: (id: string) => [id],
});
