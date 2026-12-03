import { fireEvent, render, screen } from '@solidjs/testing-library';
import { createSignal } from 'solid-js';
import { describe, expect, it } from 'vitest';
import type { EventTriggerDraft } from './core/routine-triggers';
import {
  RoutineDateColumnPicker,
  type RoutineTableColumns,
} from './routine-date-column';

const PUBLISH_AT = '01900000-0000-7000-8000-0000000000e1';
const RUNS = '01900000-0000-7000-8000-0000000000e2';
const STATUS = '01900000-0000-7000-8000-0000000000e3';
const DRAFT = '01900000-0000-7000-8000-0000000000e4';
const SCHEDULED = '01900000-0000-7000-8000-0000000000e5';

const COLUMNS: RoutineTableColumns = {
  dates: [
    { id: PUBLISH_AT, name: 'Publish at' },
    { id: RUNS, name: 'Campaign run' },
  ],
  selects: [
    {
      id: STATUS,
      name: 'Status',
      options: [
        { id: DRAFT, label: 'Draft' },
        { id: SCHEDULED, label: 'Scheduled' },
      ],
    },
  ],
};

type Scope = Pick<EventTriggerDraft, 'column' | 'when'>;

function renderPicker(initial: Scope, columns = COLUMNS) {
  const [scope, setScope] = createSignal(initial);
  render(() => (
    <RoutineDateColumnPicker
      columns={columns}
      scope={scope()}
      onChange={setScope}
    />
  ));
  return scope;
}

describe('the date trigger column picker', () => {
  it('picks the date column, then only rows whose status is Scheduled', () => {
    const scope = renderPicker({});

    fireEvent.click(screen.getByRole('radio', { name: 'Publish at' }));
    expect(scope()).toEqual({ column: PUBLISH_AT, when: undefined });

    fireEvent.click(screen.getByRole('radio', { name: 'Status is…' }));
    // Choosing the column picks its first option until another is chosen.
    expect(scope()).toEqual({
      column: PUBLISH_AT,
      when: { column: STATUS, option: DRAFT },
    });
    fireEvent.click(screen.getByRole('radio', { name: 'Scheduled' }));
    expect(scope()).toEqual({
      column: PUBLISH_AT,
      when: { column: STATUS, option: SCHEDULED },
    });

    fireEvent.click(screen.getByRole('radio', { name: 'Every row' }));
    expect(scope()).toEqual({ column: PUBLISH_AT, when: undefined });
    expect(screen.queryByRole('radio', { name: 'Scheduled' })).toBeNull();
  });

  it('says when the table has no date column', () => {
    renderPicker({}, { dates: [], selects: [] });

    expect(
      screen.getByText(
        'This table has no date column. Add one to the table first.'
      )
    ).toBeTruthy();
    expect(screen.queryByRole('radio')).toBeNull();
  });
});
