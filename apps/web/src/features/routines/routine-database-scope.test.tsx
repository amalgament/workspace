import { fireEvent, render, screen } from '@solidjs/testing-library';
import { createSignal } from 'solid-js';
import { describe, expect, it } from 'vitest';
import type { EventTriggerDraft } from './core/routine-triggers';
import {
  type RoutineDatabaseOption,
  RoutineDatabasePicker,
  routineDatabaseScopeLabel,
} from './routine-database-scope';

const LEADS = '01900000-0000-7000-8000-0000000000d1';
const INBOUND = '01900000-0000-7000-8000-0000000000d2';
const PARTNERS = '01900000-0000-7000-8000-0000000000d3';
const PLANS = '01900000-0000-7000-8000-0000000000d4';

const DATABASES: RoutineDatabaseOption[] = [
  {
    id: LEADS,
    name: 'Leads',
    tables: [
      { id: INBOUND, name: 'Inbound' },
      { id: PARTNERS, name: 'Partners' },
    ],
  },
  { id: PLANS, name: 'Content plans', tables: [] },
];

type Scope = Pick<EventTriggerDraft, 'ids' | 'tables'>;

function renderPicker(initial: Scope) {
  const [scope, setScope] = createSignal(initial);
  render(() => (
    <RoutineDatabasePicker
      databases={DATABASES}
      scope={scope()}
      onChange={setScope}
    />
  ));
  return scope;
}

describe('the table trigger picker', () => {
  it('picks a database, then one of its tables, then any table again', () => {
    const scope = renderPicker({ ids: [] });
    expect(screen.queryByRole('radiogroup', { name: 'Table' })).toBeNull();

    fireEvent.click(screen.getByRole('radio', { name: 'Leads' }));
    expect(scope()).toEqual({ ids: [LEADS], tables: undefined });
    expect(
      (screen.getByRole('radio', { name: 'Any table' }) as HTMLInputElement)
        .checked
    ).toBe(true);

    fireEvent.click(screen.getByRole('radio', { name: 'Partners' }));
    expect(scope()).toEqual({ ids: [LEADS], tables: [PARTNERS] });

    fireEvent.click(screen.getByRole('radio', { name: 'Any table' }));
    expect(scope()).toEqual({ ids: [LEADS], tables: undefined });
  });

  it('clears the table when another database is chosen', () => {
    const scope = renderPicker({ ids: [LEADS], tables: [INBOUND] });
    expect(
      (screen.getByRole('radio', { name: 'Inbound' }) as HTMLInputElement)
        .checked
    ).toBe(true);

    fireEvent.click(screen.getByRole('radio', { name: 'Content plans' }));

    expect(scope()).toEqual({ ids: [PLANS], tables: undefined });
    expect(screen.queryByRole('radio', { name: 'Inbound' })).toBeNull();
  });

  it('offers no Any table when the trigger needs one table', () => {
    const [scope, setScope] = createSignal<Scope>({ ids: [LEADS] });
    render(() => (
      <RoutineDatabasePicker
        databases={DATABASES}
        scope={scope()}
        requireTable
        onChange={setScope}
      />
    ));

    expect(screen.queryByRole('radio', { name: 'Any table' })).toBeNull();
    fireEvent.click(screen.getByRole('radio', { name: 'Inbound' }));
    expect(scope()).toEqual({ ids: [LEADS], tables: [INBOUND] });
  });

  it('narrows databases by what is typed', () => {
    renderPicker({ ids: [] });

    fireEvent.input(screen.getByRole('textbox', { name: 'Search databases' }), {
      target: { value: 'content' },
    });

    expect(screen.queryByRole('radio', { name: 'Leads' })).toBeNull();
    expect(screen.getByRole('radio', { name: 'Content plans' })).toBeTruthy();

    fireEvent.input(screen.getByRole('textbox', { name: 'Search databases' }), {
      target: { value: 'invoices' },
    });
    expect(screen.getByText('No database has that name.')).toBeTruthy();
  });

  it('words the chosen database and table', () => {
    expect(routineDatabaseScopeLabel(DATABASES, { ids: [] })).toBe(
      'Choose a database'
    );
    expect(routineDatabaseScopeLabel(DATABASES, { ids: [LEADS] })).toBe(
      'Leads · Any table'
    );
    expect(
      routineDatabaseScopeLabel(DATABASES, { ids: [LEADS], tables: [INBOUND] })
    ).toBe('Leads · Inbound');
  });
});
