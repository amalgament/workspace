import { describe, expect, it } from 'vitest';
import {
  draftProblem,
  draftQuery,
  draftWidget,
  EMPTY_DRAFT,
  TASK_STATUS_PROPERTY,
} from './widget-draft';

const TABLE = '7a000000-0000-0000-0000-00000000000a';
const STAGE = '9a000000-0000-0000-0000-0000000000a2';
const WON = '0a000000-0000-0000-0000-000000000002';

describe('widget drafts', () => {
  it('builds a task status breakdown limited to my recent tasks', () => {
    const draft = {
      ...EMPTY_DRAFT,
      title: ' My tasks by status ',
      kind: 'group_count' as const,
      propertyId: TASK_STATUS_PROPERTY,
      assignedToMe: true,
      updatedWithinDays: '7',
      display: 'bar' as const,
    };
    expect(draftProblem(draft)).toBeUndefined();
    expect(draftWidget(draft, 'w1')).toEqual({
      id: 'w1',
      title: 'My tasks by status',
      display: 'bar',
      query: {
        source: { kind: 'tasks' },
        filters: { properties: [], assignedToMe: true, updatedWithinDays: 7 },
        query: { kind: 'group_count', propertyId: TASK_STATUS_PROPERTY },
      },
    });
  });

  it('builds a sum over one table filtered to some options', () => {
    const draft = {
      ...EMPTY_DRAFT,
      title: 'Won value',
      source: 'database_rows' as const,
      tableId: TABLE,
      kind: 'sum' as const,
      propertyId: STAGE,
      filterPropertyId: STAGE,
      filterOptionIds: `${WON}, ${WON}`,
    };
    expect(draftProblem(draft)).toBeUndefined();
    expect(draftQuery(draft)).toEqual({
      source: { kind: 'database_rows', tableId: TABLE },
      filters: {
        properties: [
          {
            propertyId: STAGE,
            values: [
              { kind: 'option', value: WON },
              { kind: 'option', value: WON },
            ],
          },
        ],
        assignedToMe: false,
        updatedWithinDays: null,
      },
      query: { kind: 'sum', propertyId: STAGE },
    });
  });

  it('names what is missing before anything is sent', () => {
    expect(draftProblem(EMPTY_DRAFT)).toBe('title');
    const titled = { ...EMPTY_DRAFT, title: 'x' };
    expect(draftProblem({ ...titled, source: 'database_rows' })).toBe('table');
    expect(draftProblem({ ...titled, kind: 'sum' })).toBe('property');
    expect(draftProblem({ ...titled, kind: 'list', listLimit: 51 })).toBe(
      'limit'
    );
    expect(draftProblem({ ...titled, updatedWithinDays: '0' })).toBe('days');
    expect(
      draftProblem({ ...titled, source: 'projects', assignedToMe: true })
    ).toBe('assignee');
  });
});
