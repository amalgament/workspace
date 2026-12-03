/**
 * The tables an app's manifest writes to, with their columns' names, for
 * the owner's Publish card. Reuses each database's cached detail query.
 */
import { databaseDetailQueryOptions } from '@queries/storage/databases';
import type { DatabaseDetail } from '@service-storage/generated/schemas/databaseDetail';
import { useQueries } from '@tanstack/solid-query';
import type { Accessor } from 'solid-js';
import type { AppManifest } from '../core/manifest';
import type { WritableTable } from '../core/publication';

function writableTables(
  detail: DatabaseDetail,
  tableIds: string[]
): WritableTable[] {
  const wanted = tableIds.map((id) => id.toLowerCase());
  return detail.tables
    .filter((table) => wanted.includes(table.table.id.toLowerCase()))
    .map((table) => ({
      databaseId: detail.database.id,
      tableId: table.table.id,
      name: table.table.name,
      columns: table.columns
        .filter((column) => column.writable)
        .map((column) => ({
          id: column.column.id,
          name:
            column.column.display_name ??
            column.definition.definition.display_name,
        })),
    }));
}

/**
 * The manifest's written tables as far as they have loaded, whether any
 * database is still loading, and whether any failed to load.
 */
export function useWritableTables(manifest: Accessor<AppManifest>) {
  const writes = () => manifest().writes ?? [];
  const details = useQueries(() => ({
    queries: writes().map((entry) =>
      databaseDetailQueryOptions(entry.databaseId)
    ),
  }));

  const tables = (): WritableTable[] =>
    writes().flatMap((entry, index) => {
      const detail = details[index];
      if (!detail?.isSuccess) return [];
      return writableTables(detail.data, entry.tableIds);
    });
  const pending = () => details.some((detail) => detail.isPending);
  const failed = () => details.some((detail) => detail.isError);

  return { tables, pending, failed };
}
