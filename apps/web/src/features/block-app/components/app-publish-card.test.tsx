import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { Dialog } from '@ui';
import { createSignal } from 'solid-js';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { PublishDraft, WritableTable } from '../core/publication';
import { AppPublishCard } from './app-publish-card';

afterEach(cleanup);

const REQUESTS: WritableTable = {
  databaseId: 'db-1',
  tableId: 'tbl-1',
  name: 'Requests',
  columns: [
    { id: 'col-name', name: 'Name' },
    { id: 'col-email', name: 'Email' },
  ],
};

function renderCard(
  onPublish = vi.fn(),
  refusal: { error?: string; onOpenDomains?: () => void } = {},
  js = '',
  changedBy: { version: number; name?: string }[] = [],
  extra: {
    blockers?: ('companies' | 'createTasks')[];
    publishAddress?: import('../core/publication').PublishAddress;
    actions?: {
      kind: string;
      databaseId?: string;
      tableId?: string;
      inputs?: { columnId?: string }[];
    }[];
  } = {}
) {
  let draft!: () => PublishDraft;
  render(() => {
    const [current, setDraft] = createSignal<PublishDraft>({
      queries: [],
      inserts: [],
    });
    draft = current;
    return (
      <Dialog open>
        <AppPublishCard
          name="Intake"
          version={3}
          published={false}
          queryNames={['Listings']}
          js={js}
          changedBy={changedBy}
          hasWrites
          blockers={extra.blockers}
          publishAddress={extra.publishAddress}
          actions={extra.actions}
          tables={[REQUESTS]}
          tablesPending={false}
          tablesFailed={false}
          draft={current()}
          busy={false}
          error={refusal.error}
          needsDomain={!!refusal.onOpenDomains}
          onOpenDomains={refusal.onOpenDomains}
          confirmingUnpublish={false}
          onDraftChange={setDraft}
          onPublish={onPublish}
          onAskUnpublish={vi.fn()}
          onCancelUnpublish={vi.fn()}
          onUnpublish={vi.fn()}
          onCopyLink={vi.fn(async () => true)}
          onClose={vi.fn()}
        />
      </Dialog>
    );
  });
  return { draft: () => draft(), onPublish };
}

describe('the publish card', () => {
  it('states exactly what outsiders get as the owner picks it', () => {
    const { draft, onPublish } = renderCard();
    const summary = () => screen.getByTestId('publish-summary').textContent;
    expect(summary()).toContain('Anyone with the link can open the app');
    // There is no audience to choose and no invite list.
    expect(screen.queryByRole('radiogroup')).toBeNull();
    expect(screen.queryByRole('textbox')).toBeNull();

    fireEvent.click(screen.getByRole('checkbox', { name: 'Listings' }));
    fireEvent.click(
      screen.getByRole('checkbox', { name: 'Add rows to Requests' })
    );
    const publish = screen.getByRole('button', { name: 'Publish' });
    expect(publish).toHaveProperty('disabled', true);

    fireEvent.click(screen.getByRole('checkbox', { name: 'Email' }));
    expect(summary()).toBe(
      'Anyone with the link can see Listings and add rows to Requests, filling Email. They can’t change or delete anything, open anything else in your workspace, or use AI.'
    );
    expect(draft().inserts).toEqual([
      { databaseId: 'db-1', tableId: 'tbl-1', columns: ['col-email'] },
    ]);
    expect(screen.getByText(/Version 3 goes live/)).toBeTruthy();

    fireEvent.click(publish);
    expect(onPublish).toHaveBeenCalledOnce();
  });

  it('links to Domains when the team has no live domain', () => {
    const onOpenDomains = vi.fn();
    renderCard(vi.fn(), {
      error: 'Connect a domain before publishing.',
      onOpenDomains,
    });
    expect(screen.getByRole('alert').textContent).toBe(
      'Connect a domain before publishing.'
    );
    fireEvent.click(screen.getByRole('button', { name: 'Set up a domain' }));
    expect(onOpenDomains).toHaveBeenCalledOnce();
  });

  it('tells the owner what visitors of a guestbook that reads rows will miss', () => {
    renderCard(
      vi.fn(),
      {},
      "await workspace.addRow(row); await workspace.readRows({ databaseId, sql }); workspace.runQuery('Listings');"
    );
    const gaps = () => screen.getByTestId('visitor-gaps').textContent;
    expect(gaps()).toContain('reads rows directly');
    expect(gaps()).toContain('Listings');

    fireEvent.click(screen.getByRole('checkbox', { name: 'Listings' }));
    expect(gaps()).not.toContain('Listings');
    expect(gaps()).toContain('reads rows directly');
  });

  it('names each call visitors can’t use and the handler it is in', () => {
    renderCard(
      vi.fn(),
      {},
      "form.addEventListener('submit', async () => { await workspace.copyText(text); });"
    );
    expect(screen.getByTestId('visitor-breaks').textContent).toContain(
      'copying text: workspace.copyText in the submit handler on form'
    );
  });

  it('says who else changed each version it puts live, and still publishes', () => {
    const onPublish = vi.fn();
    renderCard(onPublish, {}, '', [
      { version: 2, name: 'Ada Lovelace' },
      { version: 3 },
    ]);
    expect(screen.getByTestId('changed-by').textContent).toBe(
      'Version 2 was changed by Ada Lovelace.Version 3 was changed by a teammate.'
    );
    fireEvent.click(screen.getByRole('button', { name: 'Publish' }));
    expect(onPublish).toHaveBeenCalledOnce();
  });

  it('says up front, in plain words, why an app with people’s own records can’t be published', () => {
    const onPublish = vi.fn();
    renderCard(onPublish, {}, 'workspace.listCompanies()', [], {
      blockers: ['companies', 'createTasks'],
    });
    const blocked = screen.getByTestId('publish-blocked');
    expect(blocked.textContent).toContain(
      'it reads your CRM companies and creates tasks'
    );
    expect(blocked.textContent).not.toContain('[');
    expect(screen.queryByText(/won’t work for visitors/)).toBeNull();
    const publish = screen.getByRole('button', { name: 'Publish' });
    expect(publish).toHaveProperty('disabled', true);
  });

  it('ticks the columns the app’s add fills when a table is ticked', () => {
    const { draft } = renderCard(vi.fn(), {}, '', [], {
      actions: [
        {
          kind: 'addRow',
          databaseId: 'db-1',
          tableId: 'tbl-1',
          inputs: [{ columnId: 'col-email' }],
        },
      ],
    });
    fireEvent.click(
      screen.getByRole('checkbox', { name: 'Add rows to Requests' })
    );
    expect(draft().inserts).toEqual([
      { databaseId: 'db-1', tableId: 'tbl-1', columns: ['col-email'] },
    ]);
    expect(screen.getByTestId('publish-summary').textContent).toContain(
      'filling Email'
    );
  });

  it('says where the app goes live before it is published', () => {
    renderCard(vi.fn(), {}, '', [], {
      publishAddress: { kind: 'live', host: 'go.example.com' },
    });
    expect(screen.getByTestId('publish-address').textContent).toContain(
      'https://go.example.com/a/'
    );
  });

  it('says a domain is needed first when none is live', () => {
    renderCard(vi.fn(), { onOpenDomains: vi.fn() }, '', [], {
      publishAddress: { kind: 'none' },
    });
    expect(screen.getByTestId('publish-address').textContent).toContain(
      'Connect one in Settings'
    );
  });

  it('never tells a member to connect a domain when the team may have one', () => {
    renderCard(vi.fn(), { onOpenDomains: vi.fn() }, '', [], {
      publishAddress: { kind: 'team', checked: true },
    });
    const text = screen.getByTestId('publish-address').textContent ?? '';
    expect(text).toContain('your team’s web address');
    expect(text).not.toContain('Connect one');
    expect(text).not.toContain('couldn’t check');
  });

  it('says it could not check when the domains request failed otherwise', () => {
    renderCard(vi.fn(), {}, '', [], {
      publishAddress: { kind: 'team', checked: false },
    });
    expect(screen.getByTestId('publish-address').textContent).toContain(
      'couldn’t check'
    );
  });

  it('still offers Unpublish when the publication has no live domain', () => {
    const onUnpublish = vi.fn();
    render(() => {
      const [confirming, setConfirming] = createSignal(false);
      return (
        <Dialog open>
          <AppPublishCard
            name="Intake"
            version={3}
            published
            publishedUrl=""
            publishedVersion={3}
            queryNames={['Listings']}
            js=""
            changedBy={[]}
            hasWrites
            publishAddress={{ kind: 'none' }}
            tables={[REQUESTS]}
            tablesPending={false}
            tablesFailed={false}
            draft={{ queries: [], inserts: [] }}
            busy={false}
            onOpenDomains={vi.fn()}
            confirmingUnpublish={confirming()}
            onDraftChange={vi.fn()}
            onPublish={vi.fn()}
            onAskUnpublish={() => setConfirming(true)}
            onCancelUnpublish={() => setConfirming(false)}
            onUnpublish={onUnpublish}
            onCopyLink={vi.fn(async () => true)}
            onClose={vi.fn()}
          />
        </Dialog>
      );
    });

    expect(screen.getByTestId('publish-offline').textContent).toBe(
      'Offline: your team has no live domain right now, so visitors can’t reach it.'
    );
    // No empty link, and not the first-publish domain prompt.
    expect(screen.queryByRole('link')).toBeNull();
    expect(screen.queryByTestId('publish-address')).toBeNull();
    expect(screen.queryByText(/you have none connected yet/)).toBeNull();
    expect(screen.getByRole('button', { name: 'Update' })).toBeTruthy();

    fireEvent.click(screen.getByRole('button', { name: 'Unpublish' }));
    expect(
      screen.getByText(/The link stops working for everyone/)
    ).toBeTruthy();
    expect(onUnpublish).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Unpublish' }));
    expect(onUnpublish).toHaveBeenCalledOnce();
  });
});
