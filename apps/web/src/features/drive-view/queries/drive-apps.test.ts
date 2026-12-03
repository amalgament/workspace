import type { WorkerSummary } from '@service-agent-harness/workers';
import { describe, expect, it } from 'vitest';
import type { DriveSelection } from '../context/drive-source';
import { selectDriveApps, selectDriveWorkers } from './drive-apps';
import { driveEntityMatchesLocation } from './drive-results';

const owned: DriveSelection = {
  location: { kind: 'tab', tab: 'owned' },
  scope: 'default',
  sort: 'updated_at',
  search: '',
  facets: {},
};

const listed: WorkerSummary[] = [
  {
    id: 'mine',
    name: 'Lead follow-up',
    ownerId: 'me',
    access: 'owner',
    createdAt: '2026-11-01T00:00:00Z',
    updatedAt: '2026-11-02T00:00:00Z',
  },
  {
    id: 'theirs',
    name: 'Loan totals',
    ownerId: 'them',
    access: 'view',
    createdAt: '2026-11-01T00:00:00Z',
    updatedAt: '2026-11-02T00:00:00Z',
  },
];

describe('selectDriveWorkers', () => {
  it('lists the viewer’s own as worker entities in Owned', () => {
    expect(selectDriveWorkers(listed, owned, 'me')).toEqual([
      {
        type: 'worker',
        id: 'mine',
        name: 'Lead follow-up',
        ownerId: 'me',
        access: 'owner',
        createdAt: '2026-11-01T00:00:00Z',
        updatedAt: '2026-11-02T00:00:00Z',
      },
    ]);
  });

  it('lists others’ in Shared and matches the search', () => {
    const shared: DriveSelection = {
      ...owned,
      location: { kind: 'tab', tab: 'shared' },
    };
    expect(
      selectDriveWorkers(listed, shared, 'me').map((entity) => entity.id)
    ).toEqual(['theirs']);
    expect(
      selectDriveWorkers(listed, { ...shared, search: 'nothing' }, 'me')
    ).toEqual([]);
  });

  it('lists nothing in Recent or without a viewer', () => {
    const recent: DriveSelection = {
      ...owned,
      location: { kind: 'tab', tab: 'recent' },
    };
    expect(selectDriveWorkers(listed, recent, 'me')).toEqual([]);
    expect(selectDriveWorkers(listed, owned, undefined)).toEqual([]);
  });
});

describe('apps in the Drive list', () => {
  // Drive filters every merged row by location once more; apps and apps that
  // run on their own must pass it in the tabs that selected them.
  it('keeps selected apps through the location filter', () => {
    const shared: DriveSelection = {
      ...owned,
      location: { kind: 'tab', tab: 'shared' },
    };
    const rows = (selection: DriveSelection) =>
      [
        ...selectDriveApps(listed, selection, 'me'),
        ...selectDriveWorkers(listed, selection, 'me'),
      ]
        .filter((entity) => driveEntityMatchesLocation(entity, selection, 'me'))
        .map((entity) => `${entity.type}:${entity.id}`);
    expect(rows(owned)).toEqual(['app:mine', 'worker:mine']);
    expect(rows(shared)).toEqual(['app:theirs', 'worker:theirs']);
  });

  it('keeps them out of Recent and attachments', () => {
    const app = selectDriveApps(listed, owned, 'me')[0]!;
    expect(
      driveEntityMatchesLocation(
        app,
        { ...owned, location: { kind: 'tab', tab: 'recent' } },
        'me'
      )
    ).toBe(false);
    expect(
      driveEntityMatchesLocation(app, { ...owned, scope: 'attachments' }, 'me')
    ).toBe(false);
  });
});
