import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { WorkerConsent } from './worker-consent';

afterEach(cleanup);

const SOURCE = 'export async function main({ input, worker }) { return 1; }';

function renderCard(
  overrides: {
    declined?: boolean;
    failed?: boolean;
    connections?: { app: string; actions: string[] }[];
    customOperations?: {
      connection: string;
      method: string;
      path: string;
      description: string;
    }[];
    crmContacts?: boolean;
    pipelines?: {
      pipelineId: string;
      fields: string[];
      create?: boolean;
      name: string;
    }[];
  } = {}
) {
  const onAllow = vi.fn();
  const onNotNow = vi.fn();
  render(() => (
    <WorkerConsent
      name="Lead follow-up"
      source={SOURCE}
      manifest={{
        reads: [
          { databaseId: 'd1', tableIds: ['t1'], name: 'Loans' },
          { databaseId: 'd2', tableIds: ['t2'], name: 'Leads' },
        ],
        writes: [{ databaseId: 'd1', tableIds: ['t1'], name: 'Loans' }],
        connections: overrides.connections,
        customOperations: overrides.customOperations,
        crmContacts: overrides.crmContacts,
        pipelines: overrides.pipelines,
      }}
      declined={overrides.declined ?? false}
      allowing={false}
      failed={overrides.failed ?? false}
      onAllow={onAllow}
      onNotNow={onNotNow}
    />
  ));
  return { onAllow, onNotNow };
}

describe('the consent card', () => {
  it('lists the changes made through custom connections in plain words', () => {
    renderCard({
      customOperations: [
        {
          connection: 'c1',
          method: 'POST',
          path: '/loans/{id}/conditions/{conditionId}/clear',
          description: 'Mark a loan condition cleared',
        },
      ],
    });
    const items = screen
      .getByTestId('consent-custom-changes')
      .querySelectorAll('li');
    expect([...items].map((item) => item.textContent)).toEqual([
      'Mark a loan condition cleared',
    ]);
    const card = screen.getByTestId('worker-consent').textContent ?? '';
    expect(card).not.toMatch(/\bPOST\b|\/loans|conditionId/);
  });

  it('names contacts and each pipeline with the fields it may set', () => {
    renderCard({
      crmContacts: true,
      pipelines: [
        { pipelineId: 'p1', fields: ['Stage', 'Loan Number'], name: 'Loans' },
        { pipelineId: 'p2', fields: ['Stage'], create: true, name: 'Leads' },
      ],
    });
    const items = screen
      .getByTestId('consent-crm-changes')
      .querySelectorAll('li');
    expect([...items].map((item) => item.textContent)).toEqual([
      'Add contacts, match them to the ones you have, and mark people do not contact. It never messages anyone.',
      'Change these fields in the pipeline Loans: Stage, Loan Number',
      'Add entries to the pipeline Leads and change these fields: Stage',
    ]);
  });

  it('shows no CRM section when it changes none', () => {
    renderCard();
    expect(screen.queryByTestId('worker-crm-changes')).toBeNull();
  });

  it('shows no custom changes section when there are none', () => {
    renderCard();
    expect(screen.queryByTestId('worker-custom-changes')).toBeNull();
  });

  it('lists what it reaches, one line per database', () => {
    renderCard();
    expect(screen.getByText('This needs access to:')).toBeTruthy();
    const items = screen.getByTestId('consent-lines').querySelectorAll('li');
    expect([...items].map((item) => item.textContent)).toEqual([
      'Read and add rows in Loans',
      'Read rows in Leads',
    ]);
    expect(
      screen.getByText("It can only use what's listed here, with your access.")
    ).toBeTruthy();
  });

  it('shows the code only when asked, since it is what runs', () => {
    renderCard();
    expect(screen.queryByTestId('worker-code')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Show code' }));
    expect(screen.getByTestId('worker-code').textContent).toBe(SOURCE);
    expect(
      screen.getByText(
        "You don't need to read this. Ask AI to change anything."
      )
    ).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Hide code' }));
    expect(screen.queryByTestId('worker-code')).toBeNull();
  });

  it('allows only on Allow', () => {
    const { onAllow, onNotNow } = renderCard();
    fireEvent.click(screen.getByRole('button', { name: 'Not now' }));
    expect(onNotNow).toHaveBeenCalledOnce();
    expect(onAllow).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Allow' }));
    expect(onAllow).toHaveBeenCalledOnce();
  });

  it('says when saving the choice failed', () => {
    renderCard({ failed: true });
    expect(screen.getByRole('alert').textContent).toBe(
      'Your choice could not be saved. Try again.'
    );
  });
});

describe('the consent card with connected apps', () => {
  it('says what it can do in plain words, marking what sends or changes something', () => {
    renderCard({
      connections: [
        {
          app: 'gmail',
          actions: [
            'GMAIL_FETCH_EMAILS',
            'GMAIL_SEND_EMAIL',
            'GMAIL_ADD_LABEL_TO_EMAIL',
          ],
        },
      ],
    });
    expect(
      screen.getByText('It can also do this in your other apps:')
    ).toBeTruthy();
    const actions = screen
      .getByTestId('consent-actions')
      .querySelectorAll('li');
    expect([...actions].map((item) => item.textContent)).toEqual([
      'Read your Gmail messages',
      'Send an email from your Gmail (sends or changes something)',
      'Gmail: add label to email (sends or changes something)',
    ]);
    const text = document.body.textContent ?? '';
    expect(text).not.toContain('GMAIL_');
    expect(text.toLowerCase()).not.toContain('macro');
    for (const jargon of ['webhook', 'api key', 'endpoint', 'slug']) {
      expect(text.toLowerCase()).not.toContain(jargon);
    }
  });

  it('says nothing about other apps when there are none', () => {
    renderCard();
    expect(screen.queryByTestId('worker-connections')).toBeNull();
  });
});
