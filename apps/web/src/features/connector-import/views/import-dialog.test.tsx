import type { EverythingReport } from '@service-cognition/import';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@solidjs/testing-library';
import { createSignal } from 'solid-js';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ConnectorImportProvider } from '../context/connector-import-context';
import { IMPORT_CATEGORIES } from '../core/catalog';
import type { ImportCategory } from '../core/providers';
import { fakeConnectorImport } from '../tests/fake-context';
import { ConnectorImportDialog } from './import-dialog';

vi.mock('@core/mobile/isMobile', () => ({ isMobile: () => false }));
vi.mock('@core/mobile/virtualKeyboard', () => ({
  virtualKeyboardVisible: () => false,
}));
vi.mock('@core/component/Toast/Toast', () => ({
  toast: { failure: vi.fn() },
}));

let motionStyles: HTMLStyleElement;
beforeEach(() => {
  motionStyles = document.createElement('style');
  motionStyles.textContent =
    '* { transition-duration: 0s; animation-name: none; }';
  document.head.append(motionStyles);
  vi.stubGlobal('scrollTo', vi.fn());
});
afterEach(() => {
  cleanup();
  motionStyles.remove();
  vi.unstubAllGlobals();
});

const EMPTY_REPORT: EverythingReport = {
  pages: 0,
  dataSources: 0,
  copy: 0,
  tasks: 0,
  skip: 0,
  hand: 0,
  documents: 0,
  databases: 0,
  databaseRows: 0,
  taskRows: 0,
  imported: 0,
  waiting: 0,
  writing: 0,
};

function setup(
  category: ImportCategory,
  options?: Parameters<typeof fakeConnectorImport>[0] & {
    alternative?: () => void;
  }
) {
  const fake = fakeConnectorImport(options);
  const [open, setOpen] = createSignal(true);
  render(() => (
    <ConnectorImportProvider context={fake.context}>
      <ConnectorImportDialog
        config={IMPORT_CATEGORIES[category]}
        open={open()}
        onOpenChange={setOpen}
        alternatives={
          options?.alternative && [
            {
              icon: () => <svg />,
              label: 'Upload a CSV',
              description: 'From a spreadsheet.',
              onSelect: options.alternative,
            },
          ]
        }
      />
    </ConnectorImportProvider>
  ));
  return { ...fake, open };
}

describe('import with a mapping', () => {
  it('offers a mapping for a connected app without its own importer', async () => {
    const { context } = setup('files', { connected: ['google_drive'] });
    fireEvent.click(
      screen.getByRole('button', {
        name: 'Import from Google Drive with a mapping',
      })
    );
    await waitFor(() => expect(context.startAgentImport).toHaveBeenCalled());
    const handoff = context.startAgentImport.mock.calls[0][0];
    expect(handoff.instructions).toContain(
      'ImportWithMapping with action propose and app google_drive'
    );
  });

  it('lists other connected apps and keeps dedicated importers off it', async () => {
    const { context } = setup('files', {
      connected: ['notion', 'hubspot', 'google_sheets'],
    });
    const others = screen.getByRole('list', { name: 'Other connected apps' });
    expect(others.textContent).toContain('Google Sheets');
    expect(others.textContent).not.toContain('HubSpot');
    expect(
      screen.queryByRole('button', {
        name: 'Import from Notion with a mapping',
      })
    ).toBeNull();
    fireEvent.click(
      screen.getByRole('button', {
        name: 'Import from Google Sheets with a mapping',
      })
    );
    await waitFor(() => expect(context.startAgentImport).toHaveBeenCalled());
    expect(context.startAgentImport.mock.calls[0][0].instructions).toContain(
      'app google_sheets'
    );
  });
});

describe('connector import dialog', () => {
  it('lists every provider in the category with its connection state', () => {
    setup('files', { connected: ['dropbox'] });
    for (const provider of IMPORT_CATEGORIES.files.providers) {
      expect(screen.getByText(provider.name)).toBeTruthy();
    }
    expect(
      screen.getByRole('button', {
        name: 'Import from Dropbox with a mapping',
      })
    ).toBeTruthy();
    expect(
      screen.getByRole('button', { name: 'Connect Google Drive' })
    ).toBeTruthy();
    expect(screen.getByText(/Encrypted in transit and at rest/)).toBeTruthy();
  });

  it('connects an agent provider, then hands its import to a chat', async () => {
    const { context, open } = setup('tasks');
    fireEvent.click(screen.getByRole('button', { name: 'Connect Jira' }));
    expect(context.connect).toHaveBeenCalledWith(
      { appSlug: 'jira', name: 'Jira', mcpUrl: undefined },
      expect.anything(),
      'one_time_import'
    );
    const importButton = await screen.findByRole('button', {
      name: 'Review a Jira import with the agent',
    });
    fireEvent.click(importButton);
    await waitFor(() => expect(open()).toBe(false));
    expect(context.startAgentImport).toHaveBeenCalledWith(
      expect.objectContaining({
        input: 'Import my Jira workspace into Amalgament.',
      })
    );
  });

  it('keeps an unfinished connection disconnected', async () => {
    const fake = setup('crm');
    fake.setConnectOutcome('closed');
    fireEvent.click(screen.getByRole('button', { name: 'Connect HubSpot' }));
    await waitFor(() =>
      expect(
        screen.getByRole('button', { name: 'Connect HubSpot' })
      ).toHaveProperty('disabled', false)
    );
    expect(screen.queryByRole('button', { name: 'Import from HubSpot' })).toBe(
      null
    );
  });

  it("hands Notion to the agent's workspace importer", async () => {
    const { context, open } = setup('files', { connected: ['notion'] });
    fireEvent.click(
      screen.getByRole('button', {
        name: 'Review a Notion import with the agent',
      })
    );
    await waitFor(() => expect(open()).toBe(false));
    expect(context.startAgentImport).toHaveBeenCalledWith(
      expect.objectContaining({
        input: 'Import my Notion workspace into Amalgament.',
        instructions: expect.stringContaining('ImportFromNotion'),
      })
    );
  });

  it('connects GitHub as a connected app, since the importer reads its API', async () => {
    const fake = setup('tasks');
    fake.setConnectOutcome('started');
    fireEvent.click(screen.getByRole('button', { name: 'Connect GitHub' }));
    expect(fake.context.connect).toHaveBeenCalledWith(
      { appSlug: 'github', name: 'GitHub', mcpUrl: undefined },
      expect.anything(),
      'one_time_import'
    );
    // Authorization finishes in another tab; the row waits for the result.
    await waitFor(() =>
      expect(
        screen.getByRole('button', { name: 'Connect GitHub' })
      ).toHaveProperty('disabled', false)
    );
    fake.setConnected(new Set(['github']));
    expect(
      await screen.findByRole('button', {
        name: 'Import everything from GitHub',
      })
    ).toBeTruthy();
  });

  it('connects to import once by default, and keeps the app when the person says so', async () => {
    const fake = setup('tasks');
    fake.setConnectOutcome('started');
    fireEvent.click(screen.getByRole('button', { name: 'Connect GitHub' }));
    expect(fake.context.connect).toHaveBeenLastCalledWith(
      expect.objectContaining({ appSlug: 'github' }),
      expect.anything(),
      'one_time_import'
    );
    fake.context.connect.mockClear();
    await waitFor(() =>
      expect(
        screen.getByRole('button', { name: 'Connect Asana' })
      ).toHaveProperty('disabled', false)
    );

    fireEvent.click(
      screen.getByRole('checkbox', {
        name: /Disconnect each app I connect here/,
      })
    );
    fireEvent.click(screen.getByRole('button', { name: 'Connect Asana' }));
    expect(fake.context.connect).toHaveBeenLastCalledWith(
      expect.objectContaining({ appSlug: 'asana' }),
      expect.anything(),
      'keep'
    );
  });

  it('imports everything from each task tool in one click', async () => {
    const fake = setup('tasks', {
      connected: ['asana', 'trello', 'clickup', 'todoist', 'monday'],
    });
    for (const [name, source] of [
      ['Asana', 'asana'],
      ['Trello', 'trello'],
      ['ClickUp', 'clickup'],
      ['Todoist', 'todoist'],
      ['monday.com', 'monday'],
    ] as const) {
      expect(
        screen.getByRole('button', { name: `Import everything from ${name}` })
      ).toBeTruthy();
      if (source === 'asana') {
        fireEvent.click(
          screen.getByRole('button', { name: 'Import everything from Asana' })
        );
      }
    }
    await waitFor(() =>
      expect(fake.context.importEverything).toHaveBeenCalledWith('asana')
    );
    expect(fake.context.startAgentImport).not.toHaveBeenCalled();
  });

  it('imports everything from Notion in one click and shows its progress', async () => {
    const fake = setup('files', { connected: ['notion'] });
    fireEvent.click(
      screen.getByRole('button', { name: 'Import everything from Notion' })
    );
    await waitFor(() =>
      expect(fake.context.importEverything).toHaveBeenCalledWith('notion')
    );
    expect(fake.context.startAgentImport).not.toHaveBeenCalled();
    expect(
      await screen.findByText('Reading your Notion workspace…')
    ).toBeTruthy();
    fake.setEverything({
      ...EMPTY_REPORT,
      oneClick: true,
      status: 'completed',
      pages: 12,
      dataSources: 2,
      databaseRows: 40,
      imported: 13,
      waiting: 1,
      rootFolderId: '0190f6a0-0000-7000-8000-000000000001',
      failures: [
        { importId: 'f1', title: 'Old wiki', kind: 'page', reason: 'Refused' },
      ],
    });
    expect(
      await screen.findByText('Imported everything from Notion')
    ).toBeTruthy();
    const counts = screen.getByLabelText('What the workspace holds');
    expect(counts.textContent).toContain('Pages12');
    expect(counts.textContent).toContain('Rows40');
    expect(counts.textContent).toContain('Failed1');
    expect(screen.getByText('13 of 14 imported')).toBeTruthy();
    expect(screen.getByText('Old wiki')).toBeTruthy();
    expect(
      screen
        .getByRole('link', { name: 'Open imported pages' })
        .getAttribute('href')
    ).toContain('/app/project/0190f6a0-0000-7000-8000-000000000001');
    fireEvent.click(screen.getByRole('button', { name: 'Done' }));
    await waitFor(() => expect(fake.open()).toBe(false));
  });

  it('stops a one-click import that is still running', async () => {
    const fake = setup('tasks', { connected: ['linear'] });
    fireEvent.click(
      screen.getByRole('button', { name: 'Import everything from Linear' })
    );
    fake.setEverything({
      ...EMPTY_REPORT,
      oneClick: true,
      status: 'importing',
      issues: 30,
      projects: 3,
      imported: 4,
      writing: 26,
    });
    expect(
      await screen.findByText('Importing everything from Linear…')
    ).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    await waitFor(() =>
      expect(fake.context.stopEverything).toHaveBeenCalledWith('linear')
    );
  });

  it('keeps the app list when a one-click import cannot start', async () => {
    const fake = setup('tasks', { connected: ['jira'] });
    fake.setEverythingError({ kind: 'failed' });
    fireEvent.click(
      screen.getByRole('button', { name: 'Import everything from Jira' })
    );
    await waitFor(() =>
      expect(fake.context.importEverything).toHaveBeenCalledWith('jira')
    );
    expect(
      screen.getByRole('button', { name: 'Import everything from Jira' })
    ).toBeTruthy();
  });

  it('imports a whole CRM into the CRM in one click', async () => {
    const fake = setup('crm', { connected: ['hubspot', 'pipedrive', 'attio'] });
    expect(
      screen.getByRole('button', { name: 'Import everything from Pipedrive' })
    ).toBeTruthy();
    fireEvent.click(
      screen.getByRole('button', { name: 'Import everything from HubSpot' })
    );
    await waitFor(() =>
      expect(fake.context.importEverything).toHaveBeenCalledWith('hubspot')
    );
    fake.setEverything({
      ...EMPTY_REPORT,
      oneClick: true,
      status: 'completed',
      companies: 4,
      contacts: 9,
      deals: 3,
      imported: 16,
    });
    expect(
      await screen.findByText('Imported everything from HubSpot')
    ).toBeTruthy();
    const counts = screen.getByLabelText('What the workspace holds');
    expect(counts.textContent).toContain('Companies4');
    expect(counts.textContent).toContain('Contacts9');
    expect(counts.textContent).toContain('Deals3');
    expect(
      screen.getByRole('link', { name: 'Open the CRM' }).getAttribute('href')
    ).toContain('/app/companies');
  });

  it('connects GoHighLevel with a pasted token, then imports it in one click', async () => {
    const { context } = setup('crm');
    fireEvent.click(
      screen.getByRole('button', { name: 'Connect GoHighLevel' })
    );
    expect(context.connect).not.toHaveBeenCalled();

    fireEvent.input(await screen.findByLabelText('Private integration token'), {
      target: { value: 'pit-abc' },
    });
    fireEvent.input(screen.getByLabelText('Location ID'), {
      target: { value: 'loc1' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Connect' }));

    expect(
      await screen.findByRole('button', {
        name: 'Import everything from GoHighLevel',
      })
    ).toBeTruthy();
    expect(context.connectWithToken).toHaveBeenCalledWith(
      { appSlug: 'highlevel_mcp', name: 'GoHighLevel' },
      { token: 'pit-abc', account: 'loc1' },
      'one_time_import'
    );
    fireEvent.click(
      screen.getByRole('button', { name: 'Import everything from GoHighLevel' })
    );
    expect(context.importEverything).toHaveBeenCalledWith('gohighlevel');
  });

  it('offers no one-click import for apps without a workspace importer', () => {
    setup('files', { connected: ['dropbox'] });
    expect(
      screen.queryByRole('button', { name: 'Import everything from Dropbox' })
    ).toBe(null);
  });

  it('offers the host alternative and closes before running it', async () => {
    const alternative = vi.fn();
    const { open } = setup('crm', { alternative });
    fireEvent.click(screen.getByRole('button', { name: /Upload a CSV/ }));
    expect(alternative).toHaveBeenCalled();
    await waitFor(() => expect(open()).toBe(false));
  });
});
