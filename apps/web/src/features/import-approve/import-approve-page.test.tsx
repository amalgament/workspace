/**
 * @vitest-environment jsdom
 */

import type { JSX } from 'solid-js';
import { render } from 'solid-js/web';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const SHOWN = '019f1500-0000-7000-8000-000000000001';
const RESTAGED = '019f1500-0000-7000-8000-000000000002';

type Report = {
  status: 'ready';
  oneClick: boolean;
  planId: string;
  contacts: number;
  companies: number;
  deals: number;
  pipelines: number;
  pages: number;
  issues: number;
  projects: number;
  warnings: string[];
  crmChoices: { customFields: string[]; notesAndTasks: boolean };
};

const mocks = vi.hoisted(() => ({
  approve: vi.fn(),
  setReport: undefined as undefined | ((report: Report) => void),
}));

vi.mock('@core/auth', () => ({ useIsAuthenticated: () => () => true }));
vi.mock('@core/component/LoadingBlock', () => ({
  LoadingBlock: () => <div>Loading…</div>,
}));
vi.mock('@core/util/postLoginRedirect', () => ({
  setPostLoginRedirect: vi.fn(),
}));
vi.mock('@core/util/fireAndForget', () => ({
  fireAndForget: (promise: Promise<unknown>) => promise,
}));
vi.mock('@solidjs/router', () => ({ useNavigate: () => vi.fn() }));
vi.mock('@ui', () => ({
  Button: (props: {
    children: JSX.Element;
    onClick?: () => void;
    disabled?: boolean;
  }) => (
    <button onClick={props.onClick} disabled={props.disabled}>
      {props.children}
    </button>
  ),
}));
// The report query is a signal the test replaces, as a refetch would.
vi.mock('@queries/import', async () => {
  const { createSignal } = await import('solid-js');
  const [report, setReport] = createSignal<Report | undefined>();
  mocks.setReport = setReport;
  return {
    useWorkspaceImportReportQuery: () => ({
      get data() {
        return report();
      },
      get isSuccess() {
        return report() !== undefined;
      },
      isError: false,
    }),
    useApproveWorkspaceImportMutation: () => ({
      mutateAsync: mocks.approve,
      isPending: false,
      isError: false,
      isSuccess: false,
    }),
  };
});

import { ImportApprovePage } from './import-approve-page';

const plan = (planId: string, customFields: string[]): Report => ({
  status: 'ready',
  oneClick: false,
  planId,
  contacts: 12,
  companies: 3,
  deals: 4,
  pipelines: 1,
  pages: 0,
  issues: 0,
  projects: 0,
  warnings: [],
  crmChoices: { customFields, notesAndTasks: false },
});

let dispose: (() => void) | undefined;

function renderPage(): HTMLElement {
  const container = document.createElement('div');
  document.body.appendChild(container);
  dispose = render(() => <ImportApprovePage source="hubspot" />, container);
  return container;
}

function button(page: HTMLElement, label: string): HTMLButtonElement {
  const found = [...page.querySelectorAll('button')].find((each) =>
    each.textContent?.includes(label)
  );
  if (!found) throw new Error(`no ${label} button`);
  return found;
}

beforeEach(() => {
  mocks.approve.mockReset();
  mocks.approve.mockResolvedValue(undefined);
});

afterEach(() => {
  dispose?.();
  document.body.innerHTML = '';
});

describe('ImportApprovePage', () => {
  it('approves the plan it showed, with the choices it applies', () => {
    mocks.setReport?.(plan(SHOWN, ['loan_amount']));
    const page = renderPage();
    expect(page.textContent).toContain('Custom fields copied: loan_amount.');
    expect(page.textContent).toContain('Notes and tasks are not copied.');

    button(page, 'Approve and import').click();
    expect(mocks.approve).toHaveBeenCalledWith(SHOWN);
  });

  it('holds approval when the plan is re-staged until the person reviews it', () => {
    mocks.setReport?.(plan(SHOWN, []));
    const page = renderPage();
    expect(page.textContent).toContain('No custom fields are copied.');

    // A refetch brings a plan re-staged with other choices.
    mocks.setReport?.(plan(RESTAGED, ['loan_amount']));
    expect(page.textContent).toContain('The plan changed');
    const approve = button(page, 'Approve and import');
    expect(approve.disabled).toBe(true);
    approve.click();
    expect(mocks.approve).not.toHaveBeenCalled();

    button(page, "I've reviewed the new plan").click();
    expect(page.textContent).not.toContain('The plan changed');
    button(page, 'Approve and import').click();
    expect(mocks.approve).toHaveBeenCalledWith(RESTAGED);
  });
});
