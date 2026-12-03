import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AppDataWaiting, AppSharingSelect } from './app-sharing';

afterEach(cleanup);

/** A mouse press as Kobalte reads it: pointer down, pointer up, click. */
function press(element: Element) {
  for (const type of ['pointerdown', 'pointerup', 'click']) {
    const event = new MouseEvent(type, { button: 0, bubbles: true });
    Object.defineProperty(event, 'pointerType', { value: 'mouse' });
    fireEvent(element, event);
  }
}

describe('the app sharing control', () => {
  it('offers only me, team can use and team can edit, and reports the pick', async () => {
    const onChange = vi.fn();
    render(() => (
      <AppSharingSelect
        value="team"
        saving={false}
        failed={false}
        manifest={{}}
        onChange={onChange}
      />
    ));

    const trigger = screen.getByRole('button', {
      name: /Who can use this app/,
    });
    expect(trigger.textContent).toContain('Team can use');
    press(trigger);
    const options = await screen.findAllByRole('option');
    expect(options.map((option) => option.textContent)).toEqual([
      'Only me',
      'Team can use',
      'Team can edit',
    ]);
    press(screen.getByRole('option', { name: 'Team can edit' }));

    expect(onChange).toHaveBeenCalledExactlyOnceWith('team_edit');
  });

  it('says where a private app is shared instead of only me, and still offers only me', async () => {
    render(() => (
      <AppSharingSelect
        value="private"
        saving={false}
        failed={false}
        manifest={{}}
        sharedChannels={1}
        onChange={() => undefined}
      />
    ));

    const trigger = screen.getByRole('button', {
      name: /Who can use this app/,
    });
    expect(trigger.textContent).toContain('Shared in 1 conversation');
    expect(trigger.textContent).not.toContain('Only me');
    press(trigger);
    const options = await screen.findAllByRole('option');
    expect(options[0]?.textContent).toBe('Only me');
  });

  it('notes conversation shares beside a team share', () => {
    render(() => (
      <AppSharingSelect
        value="team"
        saving={false}
        failed={false}
        manifest={{}}
        sharedChannels={2}
        onChange={() => undefined}
      />
    ));

    expect(
      screen.getByRole('button', { name: /Who can use this app/ }).textContent
    ).toContain('Team can use');
    expect(screen.getByTestId('app-shared-in-conversations').textContent).toBe(
      'Also shared in 2 conversations'
    );
  });

  it('keeps only me when the app is shared nowhere else', () => {
    render(() => (
      <AppSharingSelect
        value="private"
        saving={false}
        failed={false}
        manifest={{}}
        sharedChannels={0}
        onChange={() => undefined}
      />
    ));

    expect(
      screen.getByRole('button', { name: /Who can use this app/ }).textContent
    ).toContain('Only me');
    expect(screen.queryByTestId('app-shared-in-conversations')).toBeNull();
  });

  it('says so when the change was refused', () => {
    render(() => (
      <AppSharingSelect
        value="private"
        saving={false}
        failed={true}
        manifest={{}}
        onChange={() => undefined}
      />
    ));

    expect(screen.getByRole('alert').textContent).toBe(
      'Sharing could not be changed. Try again.'
    );
  });

  const manifest = {
    reads: [
      { databaseId: 'A', tableIds: ['t1'], name: 'Loans' },
      { databaseId: 'b', tableIds: ['t2'], name: 'Requests' },
    ],
    writes: [{ databaseId: 'B', tableIds: ['t2'], name: 'Requests' }],
    tasks: true,
  };

  it('says which databases sharing with the team also shares, and how', () => {
    render(() => (
      <AppSharingSelect
        value="team"
        saving={false}
        failed={false}
        manifest={manifest}
        onChange={() => undefined}
      />
    ));

    expect(screen.getByTestId('app-shares-data').textContent).toBe(
      'Also shares: Loans (can view), Requests (can edit)'
    );
  });

  it('says what sharing would share before the app is shared', () => {
    render(() => (
      <AppSharingSelect
        value="private"
        saving={false}
        failed={false}
        manifest={manifest}
        onChange={() => undefined}
      />
    ));

    expect(screen.getByTestId('app-shares-data').textContent).toBe(
      'Sharing with your team also shares: Loans (can view), Requests (can edit)'
    );
  });

  it('says the data stays shared after the app is made private', () => {
    render(() => (
      <AppSharingSelect
        value="private"
        saving={false}
        failed={false}
        manifest={manifest}
        unshared={true}
        onChange={() => undefined}
      />
    ));

    expect(screen.getByTestId('app-shares-data').textContent).toBe(
      'Its data stays shared with your team. Unshare it from each database if you need to.'
    );
  });

  it('names each database it could not share and why', () => {
    render(() => (
      <AppSharingSelect
        value="team_edit"
        saving={false}
        failed={false}
        manifest={manifest}
        shared={[
          {
            databaseId: 'A',
            name: 'Loans',
            level: 'view',
            outcome: { kind: 'shared' },
          },
          {
            databaseId: 'B',
            name: 'Requests',
            level: 'edit',
            outcome: { kind: 'skipped', reason: 'not_owner' },
          },
        ]}
        onChange={() => undefined}
      />
    ));

    expect(screen.getByTestId('app-not-shared').textContent).toBe(
      'Not shared: Requests (only its owner can share it)'
    );
  });

  it('never says it shares a database that still waits for its owner', () => {
    render(() => (
      <AppSharingSelect
        value="team"
        saving={false}
        failed={false}
        manifest={manifest}
        shared={[
          {
            databaseId: 'b',
            name: 'Requests',
            level: 'edit',
            outcome: { kind: 'pending_owner', ownerName: 'Ana Ruiz' },
          },
        ]}
        onChange={() => undefined}
      />
    ));

    expect(screen.getByTestId('app-shares-data').textContent).toBe(
      'Also shares: Loans (can view)'
    );
  });

  it('wraps to its own full-width row on a narrow toolbar', () => {
    render(() => (
      <AppSharingSelect
        value="team"
        saving={false}
        failed={false}
        manifest={manifest}
        onChange={() => undefined}
      />
    ));

    // A flex item with min-width 0 and flex-basis 0 collapses to one letter
    // wide beside the toolbar buttons; a real minimum makes it wrap, and
    // flex-1 then fills the row.
    const classes = screen.getByTestId('app-sharing').classList;
    expect(classes.contains('min-w-[min(100%,16rem)]')).toBe(true);
    expect(classes.contains('flex-1')).toBe(true);
    expect(classes.contains('min-w-0')).toBe(false);
  });

  it('says nothing about data when the app declares none', () => {
    render(() => (
      <AppSharingSelect
        value="team"
        saving={false}
        failed={false}
        manifest={{ tasks: true }}
        onChange={() => undefined}
      />
    ));

    expect(screen.queryByTestId('app-shares-data')).toBeNull();
  });

  it('says which databases wait for their owner, for everyone', () => {
    render(() => (
      <AppDataWaiting
        shared={[
          {
            databaseId: 'A',
            name: 'Loans',
            level: 'edit',
            outcome: { kind: 'pending_owner', ownerName: 'Ana Ruiz' },
          },
          {
            databaseId: 'B',
            name: 'Requests',
            level: 'view',
            outcome: { kind: 'shared' },
          },
        ]}
      />
    ));

    expect(screen.getByRole('status').textContent).toBe(
      'Waiting for Ana Ruiz to share Loans'
    );
  });

  it('shows nothing when no database is waiting', () => {
    render(() => <AppDataWaiting shared={[]} />);

    expect(screen.queryByTestId('app-data-waiting')).toBeNull();
  });
});
