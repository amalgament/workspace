import type { MappedImportReport } from '@service-cognition/import';
import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  MappingPlanCard,
  type MappingPlanCardProps,
} from './mapping-plan-card';

afterEach(cleanup);

const REPORT: MappedImportReport = {
  id: '01a15623-f76d-7ea0-955d-a9ecb91a520e',
  toolkit: 'airtable_oauth',
  status: 'proposed',
  mapping: {
    resources: [
      {
        tool: 'AIRTABLE_LIST_CUSTOMERS',
        label: 'Customers',
        target: 'company',
        key: 'id',
        fields: [
          { source: 'fields.Name', target: 'name', type: 'text' },
          { source: 'fields.Website', target: 'domain', type: 'url' },
        ],
      },
    ],
  },
  estimate: [
    {
      tool: 'AIRTABLE_LIST_CUSTOMERS',
      sampled: 20,
      records: 20,
      atLeast: true,
      calls: 1,
      capped: false,
    },
  ],
  totalRecords: 20,
  atLeast: true,
  totalCalls: 1,
  progress: [],
};

function renderCard(overrides: Partial<MappingPlanCardProps> = {}) {
  const props: MappingPlanCardProps = {
    title: 'Import from Airtable',
    report: REPORT,
    status: 'pending',
    canAct: true,
    busy: false,
    alert: undefined,
    onReload: undefined,
    onApprove: vi.fn(),
    onDismiss: vi.fn(),
    ...overrides,
  };
  render(() => <MappingPlanCard {...props} />);
  return props;
}

describe('mapping plan card', () => {
  it('shows the mapping and its estimate, and the person approves it', () => {
    const props = renderCard();
    expect(screen.getByText('Customers')).toBeTruthy();
    expect(screen.getByText(/to CRM companies/)).toBeTruthy();
    expect(
      screen.getByText(/At least 20 records from airtable_oauth/)
    ).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Import' }));
    expect(props.onApprove).toHaveBeenCalledTimes(1);
  });

  it('offers no approval to someone who cannot act on it', () => {
    renderCard({ canAct: false });
    expect(screen.queryByRole('button', { name: 'Import' })).toBeNull();
  });

  it('shows progress instead of the estimate once copying', () => {
    renderCard({
      status: 'completed',
      report: {
        ...REPORT,
        status: 'copying',
        progress: [
          {
            tool: 'AIRTABLE_LIST_CUSTOMERS',
            pages: 1,
            read: 20,
            copied: 18,
            skipped: 1,
            failed: 1,
            calls: 1,
            done: false,
            capped: false,
            errors: [],
          },
        ],
      },
    });
    expect(
      screen.getByText('18 copied, 1 already here, 1 could not be copied')
    ).toBeTruthy();
    expect(screen.getByRole('status').textContent).toContain('Copying');
    expect(screen.queryByRole('button', { name: 'Import' })).toBeNull();
  });
});

describe('records left to check', () => {
  it('offers a warned retry once the import has stopped', () => {
    const props = renderCard({
      status: 'completed',
      onRetryUnconfirmed: vi.fn(),
      report: {
        ...REPORT,
        status: 'completed',
        progress: [
          {
            tool: 'AIRTABLE_LIST_CUSTOMERS',
            pages: 2,
            read: 20,
            copied: 18,
            skipped: 0,
            failed: 0,
            unconfirmed: 2,
            calls: 2,
            done: true,
            capped: false,
            errors: [],
          },
        ],
      },
    });
    expect(screen.getByText(/will be duplicated/)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Retry them' }));
    expect(props.onRetryUnconfirmed).toHaveBeenCalledTimes(1);
  });
});

describe('team CRM notice', () => {
  it('warns that teammates importing one account can duplicate deals', () => {
    renderCard();
    expect(
      screen.getByText(/Two teammates importing the same app account/)
    ).toBeTruthy();
  });
});
