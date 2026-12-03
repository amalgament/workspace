/**
 * App-facing entry for the `dashboard` block. It reads the block id once and
 * hands it, with how to open a record, to the dashboard view (FE-34).
 */
import { t } from '@app/lib/i18n';
import { SplitHeaderLeft } from '@components/app/split-layout/components/SplitHeader';
import { BlockItemSplitLabel } from '@components/app/split-layout/components/SplitLabel';
import { useSplitLayout } from '@components/app/split-layout/layout';
import { useBlockId } from '@core/block';
import { useDashboardQuery } from '@queries/storage/dashboards';
import type { RecordRef } from './core/widget';
import { recordTarget } from './core/widget';
import { DashboardView } from './views/dashboard-view';

export default function DashboardBlock() {
  const dashboardId = useBlockId();
  const { replaceOrInsertSplit } = useSplitLayout();
  const query = useDashboardQuery(() => dashboardId);
  const name = () =>
    (query.isSuccess ? query.data.name : undefined) ?? t('dashboards.untitled');
  const openRecord = (record: RecordRef) => {
    const target = recordTarget(record);
    if (target) replaceOrInsertSplit(target);
  };
  return (
    <>
      <SplitHeaderLeft>
        <BlockItemSplitLabel name={name} />
      </SplitHeaderLeft>
      <DashboardView dashboardId={dashboardId} onOpenRecord={openRecord} />
    </>
  );
}
