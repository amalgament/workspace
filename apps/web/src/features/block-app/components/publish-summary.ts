/** The plain sentence above Publish that says exactly what outsiders get. */
import { formatLocale, t } from '@app/lib/i18n';
import type { ConsentParts } from '../core/publication';

function andList(items: string[]): string {
  return new Intl.ListFormat(formatLocale(), {
    style: 'long',
    type: 'conjunction',
  }).format(items);
}

function tablesText(inserts: ConsentParts['inserts']): string {
  const name = (table: string) => table || t('apps.publishUnnamedTable');
  // A table with no column ticked yet is named alone, never "filling ."
  if (inserts.length === 1) {
    const [only] = inserts;
    return only.columns.length > 0
      ? t('apps.publishSummaryTable', {
          table: name(only.table),
          columns: andList(only.columns),
        })
      : name(only.table);
  }

  return andList(
    inserts.map((insert) =>
      insert.columns.length > 0
        ? t('apps.publishSummaryTableOfMany', {
            table: name(insert.table),
            columns: andList(insert.columns),
          })
        : name(insert.table)
    )
  );
}

/**
 * What outsiders can see and add, then what they can never do. Built only
 * from the owner's current choices.
 */
export function consentSummary(parts: ConsentParts): string {
  const person = t('apps.publishWhoAnyone');
  const hasQueries = parts.queries.length > 0;
  const hasInserts = parts.inserts.length > 0;
  let access: string;

  if (hasQueries && hasInserts) {
    access = t('apps.publishSummarySeeAndAdd', {
      who: person,
      queries: andList(parts.queries),
      tables: tablesText(parts.inserts),
    });
  } else if (hasQueries) {
    access = t('apps.publishSummarySee', {
      who: person,
      queries: andList(parts.queries),
    });
  } else if (hasInserts) {
    access = t('apps.publishSummaryAdd', {
      who: person,
      tables: tablesText(parts.inserts),
    });
  } else {
    access = t('apps.publishSummaryNothing', { who: person });
  }

  return `${access} ${t('apps.publishSummaryLimits')}`;
}
