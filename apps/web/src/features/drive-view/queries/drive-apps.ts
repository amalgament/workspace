import type { AppEntity, WorkerEntity } from '@entity';
import type { WorkerSummary } from '@service-agent-harness/workers';
import type { AppSummary } from '@service-storage/generated/schemas/appSummary';
import type { DriveSelection } from '../context/drive-source';

type Listed = {
  id: string;
  name: string;
  ownerId: string;
  createdAt: string;
  updatedAt: string;
};

/** The listed items a file tab shows: apps and forms have no folders. */
function inFileTab<Item extends Listed>(
  listed: readonly Item[],
  selection: DriveSelection,
  userId: string | undefined
): Item[] {
  const { location, scope } = selection;
  if (!userId || location.kind !== 'tab' || location.tab === 'recent')
    return [];
  if (scope === 'attachments') return [];
  const search = selection.search.trim().toLocaleLowerCase();
  return listed.filter((item) => {
    if (location.tab === 'shared' && item.ownerId === userId) return false;
    if (
      location.tab === 'owned' &&
      scope === 'default' &&
      item.ownerId !== userId
    )
      return false;
    return !search || item.name.toLocaleLowerCase().includes(search);
  });
}

/** Apps, like forms, have no folder or view history; list them in file tabs. */
export function selectDriveApps(
  listed: readonly AppSummary[],
  selection: DriveSelection,
  userId: string | undefined
): AppEntity[] {
  return inFileTab(listed, selection, userId).map((app) => ({
    type: 'app',
    id: app.id,
    name: app.name,
    ownerId: app.ownerId,
    createdAt: app.createdAt,
    updatedAt: app.updatedAt,
    access: app.access,
  }));
}

/** Apps that run on its own, listed beside apps and shown as apps. */
export function selectDriveWorkers(
  listed: readonly WorkerSummary[],
  selection: DriveSelection,
  userId: string | undefined
): WorkerEntity[] {
  return inFileTab(listed, selection, userId).map((worker) => ({
    type: 'worker',
    id: worker.id,
    name: worker.name,
    ownerId: worker.ownerId,
    createdAt: worker.createdAt,
    updatedAt: worker.updatedAt,
    access: worker.access,
  }));
}
