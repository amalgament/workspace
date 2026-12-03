import { describe, expect, it } from 'vitest';
import {
  deleteAction,
  deleteNameLines,
  deleteNotice,
  deleteSubject,
} from './delete-approval';

const DASHBOARD = '01a1f6d3-0000-7000-8000-000000000001';
const DOC = '01a1f6d3-0000-7000-8000-000000000002';

describe('deleteSubject', () => {
  it('reads a dashboard delete as one permanent dashboard', () => {
    const subject = deleteSubject('DeleteDashboard', {
      dashboardId: DASHBOARD,
      acting_as: 'owner',
    });
    expect(subject).toMatchObject({
      kind: 'dashboard',
      itemType: 'dashboard',
      ids: [DASHBOARD],
      count: 1,
      permanence: 'permanent',
      idKeys: ['dashboardId'],
    });
  });

  it('reads MoveToTrash by its entity type, restorable', () => {
    expect(
      deleteSubject('MoveToTrash', { entityType: 'project', entityId: DOC })
    ).toMatchObject({
      kind: 'folder',
      itemType: 'project',
      ids: [DOC],
      count: 1,
      permanence: 'trash',
    });
  });

  it('counts a list of ids, snake or camel case', () => {
    expect(
      deleteSubject('DeleteComment', { comment_ids: ['a', 'b', 'c'] })?.count
    ).toBe(3);
  });

  it('is not a delete card for other tools', () => {
    expect(deleteSubject('CreateDocument', {})).toBeUndefined();
    expect(deleteSubject('RemoveFromPipeline', {})).toBeUndefined();
  });
});

describe('the card wording', () => {
  it('names one dashboard, singular, and says it is permanent', () => {
    const subject = deleteSubject('DeleteDashboard', {
      dashboardId: DASHBOARD,
    });
    if (!subject) throw new Error('a delete');
    expect(deleteAction(subject, ['Q3 pipeline'])).toBe(
      'delete the dashboard “Q3 pipeline”'
    );
    expect(deleteNotice(subject)).toBe(
      'This is permanent and cannot be undone.'
    );
    expect(deleteNameLines(subject, ['Q3 pipeline'])).toEqual([]);
  });

  it('falls back to untitled when the name is missing or blank', () => {
    const subject = deleteSubject('DeleteDashboard', {
      dashboardId: DASHBOARD,
    });
    if (!subject) throw new Error('a delete');
    expect(deleteAction(subject, [undefined])).toBe(
      'delete an untitled dashboard'
    );
    expect(deleteAction(subject, ['  '])).toBe('delete an untitled dashboard');
  });

  it('says a trashed document can be restored', () => {
    const subject = deleteSubject('MoveToTrash', {
      entityType: 'document',
      entityId: DOC,
    });
    if (!subject) throw new Error('a delete');
    expect(deleteAction(subject, ['Launch plan'])).toBe(
      'move the document “Launch plan” to the trash'
    );
    expect(deleteNotice(subject)).toBe('It can be restored from the trash.');
  });

  it('counts several items in the plural and lists their names', () => {
    const subject = deleteSubject('DeleteDashboard', {
      dashboardIds: [DASHBOARD, DOC],
    });
    if (!subject) throw new Error('a delete');
    expect(deleteAction(subject, ['A', undefined])).toBe('delete 2 dashboards');
    expect(deleteNameLines(subject, ['A', undefined])).toEqual([
      'A',
      'Untitled dashboard',
    ]);
  });

  it('says "this" for a kind the app cannot name', () => {
    const subject = deleteSubject('DeleteTag', {
      id: 'opt',
      property_definition_id: 'p',
    });
    if (!subject) throw new Error('a delete');
    expect(deleteAction(subject, [])).toBe('delete this tag');
  });
});
