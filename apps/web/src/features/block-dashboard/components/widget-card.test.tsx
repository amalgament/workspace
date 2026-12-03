import { fireEvent, render, screen } from '@solidjs/testing-library';
import { describe, expect, it, vi } from 'vitest';
import type {
  QueryResult,
  RecordRef,
  Widget,
  WidgetDisplay,
} from '../core/widget';
import { WidgetCard } from './widget-card';

const DONE = '00000001-0000-0000-0002-000000000004';
const SHIP: RecordRef = { entityType: 'document', id: 'd1', title: 'Ship it' };
const PLAN: RecordRef = { entityType: 'document', id: 'd2', title: 'Plan it' };
const NOW = new Date(2026, 10, 5, 16, 0);
const AS_OF = new Date(2026, 10, 5, 15, 4).toISOString();

function widget(display: WidgetDisplay): Widget {
  return {
    id: 'w1',
    title: 'Open tasks',
    display,
    query: { source: { kind: 'tasks' }, query: { kind: 'count' } },
  };
}

function result(value: QueryResult['value']): QueryResult {
  return {
    value,
    asOf: AS_OF,
    records: [SHIP, PLAN],
    totalRecords: 2,
    complete: true,
  };
}

function renderCard(
  display: WidgetDisplay,
  value: QueryResult['value'],
  onOpenRecord = vi.fn()
) {
  render(() => (
    <WidgetCard
      widget={widget(display)}
      outcome={{ status: 'ready', result: result(value) }}
      names={new Map([[DONE, 'Completed']])}
      now={NOW}
      onOpenRecord={onOpenRecord}
    />
  ));
  return onOpenRecord;
}

describe('WidgetCard', () => {
  it('shows a count as a big number with when it was read and its records', () => {
    renderCard('number', { kind: 'number', value: 1234 });

    expect(screen.getByText('1,234')).toBeTruthy();
    expect(screen.getByText('as of 3:04 PM')).toBeTruthy();
    expect(screen.getByText('2 records')).toBeTruthy();
  });

  it('opens the records behind the number and each record from the list', () => {
    const onOpenRecord = renderCard('number', { kind: 'number', value: 2 });

    expect(screen.queryByText('Ship it')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'View records' }));
    fireEvent.click(screen.getByRole('button', { name: 'Ship it' }));

    expect(onOpenRecord).toHaveBeenCalledWith(SHIP);
    expect(screen.getByRole('button', { name: 'Hide records' })).toBeTruthy();
  });

  it('draws one labelled bar per group, naming the empty group', () => {
    renderCard('bar', {
      kind: 'groups',
      groups: [
        { key: DONE, count: 3, records: [SHIP] },
        { key: null, count: 1, records: [PLAN] },
      ],
    });

    const chart = screen.getByRole('img', { name: 'Open tasks' });
    expect(chart.querySelectorAll('[data-bin]')).toHaveLength(2);
    expect(screen.getByText('Completed')).toBeTruthy();
    expect(screen.getByText('None')).toBeTruthy();
  });

  it('shows groups as a table when asked', () => {
    renderCard('table', {
      kind: 'groups',
      groups: [{ key: DONE, count: 3, records: [SHIP] }],
    });

    const cells = screen.getAllByRole('cell').map((cell) => cell.textContent);
    expect(cells).toEqual(['Completed', '3']);
  });

  it('lists rows as links to their records', () => {
    const onOpenRecord = renderCard('list', {
      kind: 'rows',
      rows: [
        { record: PLAN, createdAt: AS_OF, updatedAt: AS_OF },
        { record: SHIP, createdAt: AS_OF, updatedAt: AS_OF },
      ],
    });

    fireEvent.click(screen.getByRole('button', { name: 'Plan it' }));
    expect(onOpenRecord).toHaveBeenCalledWith(PLAN);
  });

  it('shows a failed widget without numbers', () => {
    render(() => (
      <WidgetCard
        widget={widget('number')}
        outcome={{ status: 'failed', message: 'invalid query: bad table' }}
        names={new Map()}
        now={NOW}
        onOpenRecord={vi.fn()}
      />
    ));

    expect(screen.getByRole('alert').textContent).toBe(
      'invalid query: bad table'
    );
    expect(screen.queryByText('View records')).toBeNull();
  });
});
