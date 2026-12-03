import { t } from '@app/lib/i18n';
import type {
  ProspectingCrmSent,
  ProspectingRunReport,
} from '@queries/prospecting/prospecting';
import { stoppedMessageKey } from '../core/lists';

export type Notice = { summary: string; detail?: string };

/** "Added 140 rows (12 already in the list)" and why it stopped, if it did. */
export function runNotice(report: ProspectingRunReport): Notice {
  const summary =
    report.duplicates > 0
      ? t('prospecting.added', {
          count: report.added,
          duplicates: report.duplicates,
        })
      : t('prospecting.addedNoDuplicates', { count: report.added });
  return {
    summary,
    detail: report.stopped ? t(stoppedMessageKey(report.stopped)) : undefined,
  };
}

/** What a CRM send did, including who was left out for do-not-contact. */
export function crmNotice(sent: ProspectingCrmSent): Notice {
  const parts: string[] = [];
  if (sent.pipelineId) {
    parts.push(
      t('prospecting.crmAddedToPipeline', { count: sent.addedToPipeline })
    );
  }
  if (sent.skipped > 0) {
    parts.push(t('prospecting.crmSkipped', { count: sent.skipped }));
  }
  if (sent.doNotContact > 0) {
    parts.push(t('prospecting.crmDoNotContact', { count: sent.doNotContact }));
  }
  return {
    summary: t('prospecting.crmSent', {
      created: sent.created,
      existing: sent.existing,
    }),
    detail: parts.length > 0 ? parts.join(', ') : undefined,
  };
}
