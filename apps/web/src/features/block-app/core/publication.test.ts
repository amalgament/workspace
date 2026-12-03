import { describe, expect, it } from 'vitest';
import {
  changedVersions,
  consentParts,
  draftProblem,
  FRAME_HELPERS,
  PUBLISHED_CALLS,
  type PublishDraft,
  personName,
  publishAddress,
  publishBlockers,
  publishHost,
  publishRequest,
  toggleInsert,
  toggleInsertColumn,
  UNAVAILABLE_CALLS,
  visitorGaps,
  type WritableTable,
  writtenColumns,
} from './publication';
import { SDK_PRELUDE } from './srcdoc';

const REQUESTS: WritableTable = {
  databaseId: 'db-1',
  tableId: 'tbl-requests',
  name: 'Requests',
  columns: [
    { id: 'col-name', name: 'Name' },
    { id: 'col-email', name: 'Email' },
    { id: 'col-notes', name: 'Notes' },
  ],
};

describe('draftProblem', () => {
  const draft: PublishDraft = { queries: [], inserts: [] };

  it('needs a column for each table visitors may add rows to', () => {
    const inserts = toggleInsert([], REQUESTS);
    expect(draftProblem({ ...draft, inserts }, [REQUESTS])).toEqual({
      kind: 'no_columns',
      table: 'Requests',
    });
    const filled = toggleInsertColumn(inserts, REQUESTS, 'col-name');
    expect(draftProblem({ ...draft, inserts: filled }, [REQUESTS])).toBeNull();
  });
});

describe('publishRequest', () => {
  it('always publishes to anyone with the link, with no invites', () => {
    const draft: PublishDraft = { queries: ['listings'], inserts: [] };
    expect(publishRequest(draft)).toEqual({
      audience: 'public',
      queries: ['listings'],
      inserts: [],
      invites: [],
      home: false,
      indexed: false,
    });
  });

  it('lets search engines index the business site unless the owner says no', () => {
    const site: PublishDraft = { queries: [], inserts: [], home: true };
    expect(publishRequest(site)).toMatchObject({ home: true, indexed: true });
    expect(publishRequest({ ...site, indexed: false }).indexed).toBe(false);
    expect(
      publishRequest({ queries: [], inserts: [], indexed: true }).indexed
    ).toBe(true);
  });
});

describe('consentParts', () => {
  it('names the chosen queries, tables and columns in the card order', () => {
    let inserts = toggleInsert([], REQUESTS);
    inserts = toggleInsertColumn(inserts, REQUESTS, 'col-email');
    inserts = toggleInsertColumn(inserts, REQUESTS, 'col-name');
    const draft: PublishDraft = {
      queries: ['openings', 'listings'],
      inserts,
    };
    expect(
      consentParts(draft, ['listings', 'openings', 'staff'], [REQUESTS])
    ).toEqual({
      queries: ['listings', 'openings'],
      inserts: [{ table: 'Requests', columns: ['Name', 'Email'] }],
    });
  });

  it('leaves out a query or table the current version no longer has', () => {
    const draft: PublishDraft = {
      queries: ['gone'],
      inserts: [{ databaseId: 'db-2', tableId: 'tbl-x', columns: ['c'] }],
    };
    expect(consentParts(draft, ['listings'], [REQUESTS])).toEqual({
      queries: [],
      inserts: [],
    });
  });

  it('drops a table and its columns when adding rows is turned off', () => {
    const inserts = toggleInsertColumn(
      toggleInsert([], REQUESTS),
      REQUESTS,
      'col-name'
    );
    expect(toggleInsert(inserts, REQUESTS)).toEqual([]);
  });
});

describe('visitorGaps', () => {
  it('flags a list reloaded with readRows after an add', () => {
    const js =
      "async function load() { await workspace.readRows({ databaseId: DB, sql: 'SELECT Name FROM Entries' }); }\n" +
      'form.addEventListener("submit", async () => { await workspace.addRow(row); load(); });';
    expect(visitorGaps(js, [], [])).toMatchObject({
      calls: ['readRows'],
      queriesNotChosen: [],
      actionsNotAvailable: [],
      uses: [{ call: 'workspace.readRows', sites: ['function load'] }],
    });
  });

  it('counts only whole names', () => {
    const js =
      'const downloads = 0; function printLabel() {} workspace.print({ title, html, css });';
    expect(visitorGaps(js, [], []).calls).toEqual(['print']);
  });

  it('flags a saved query the code runs but the owner has not ticked', () => {
    const js =
      'workspace.runQuery(\'listings\'); workspace.runQuery("openings");';
    expect(
      visitorGaps(js, ['listings', 'openings', 'staff'], ['listings'])
    ).toMatchObject({
      calls: [],
      queriesNotChosen: ['openings'],
      actionsNotAvailable: [],
    });
  });

  it('flags an action the code runs only when visitors cannot run it', () => {
    const js = "await workspace.runAction('sendMessage', { name });";
    const send = {
      name: 'sendMessage',
      kind: 'addRow',
      databaseId: 'db-1',
      tableId: 'tbl-requests',
      inputs: [{ columnId: 'col-name' }],
      fixed: [{ columnId: 'col-notes', value: 'Website' }],
    };
    const granted = toggleInsertColumn(
      toggleInsertColumn(toggleInsert([], REQUESTS), REQUESTS, 'col-name'),
      REQUESTS,
      'col-notes'
    );
    expect(
      visitorGaps(js, [], [], [send], granted).actionsNotAvailable
    ).toEqual([]);
    expect(
      visitorGaps(js, [], [], [send], toggleInsert([], REQUESTS))
        .actionsNotAvailable
    ).toEqual([{ name: 'sendMessage', refusal: 'columnNotGranted' }]);
    const asViewer = {
      ...send,
      fixed: [{ columnId: 'col-notes', value: { viewer: 'name' } }],
    };
    expect(
      visitorGaps(js, [], [], [asViewer], granted).actionsNotAvailable
    ).toEqual([{ name: 'sendMessage', refusal: 'writesViewer' }]);
    expect(
      visitorGaps(js, [], [], [{ ...send, kind: 'updateRow' }], granted)
        .actionsNotAvailable
    ).toEqual([{ name: 'sendMessage', refusal: 'notAnAdd' }]);
  });
});

describe('the published runtime’s workspace', () => {
  it('decides every method the workspace frame offers', () => {
    // The keys of the frozen `workspace` object in the frame's prelude.
    const block = SDK_PRELUDE.slice(SDK_PRELUDE.indexOf('Object.freeze({'));
    const offered = [...block.matchAll(/^ {4}([A-Za-z]+): /gm)].map(
      (match) => match[1]
    );
    const decided = [
      ...PUBLISHED_CALLS,
      ...FRAME_HELPERS,
      ...UNAVAILABLE_CALLS,
    ];
    expect(offered.length).toBeGreaterThan(10);
    expect([...offered].sort()).toEqual([...decided].sort());
  });
});

describe('changedVersions', () => {
  const versions = [
    { version: 4, createdBy: 'macro|ada@example.com' },
    { version: 3, createdBy: 'macro|owner@example.com' },
    { version: 2, createdBy: 'macro|bo@example.com' },
    { version: 1, createdBy: 'macro|ada@example.com' },
  ];

  it('lists every version someone else saved when nothing is published yet', () => {
    expect(
      changedVersions(versions, 'macro|owner@example.com', undefined, 4)
    ).toEqual([
      { version: 1, authorId: 'macro|ada@example.com' },
      { version: 2, authorId: 'macro|bo@example.com' },
      { version: 4, authorId: 'macro|ada@example.com' },
    ]);
  });

  it('lists only the versions since the live one', () => {
    expect(changedVersions(versions, 'macro|owner@example.com', 2, 4)).toEqual([
      { version: 4, authorId: 'macro|ada@example.com' },
    ]);
    expect(changedVersions(versions, 'macro|owner@example.com', 4, 4)).toEqual(
      []
    );
  });
});

describe('personName', () => {
  it('is first and last name, never an email', () => {
    expect(personName({ first_name: 'Ada', last_name: 'Lovelace' })).toBe(
      'Ada Lovelace'
    );
    expect(personName({ first_name: 'Bo', last_name: 'N/A' })).toBe('Bo');
    expect(personName({ first_name: '', last_name: null })).toBeUndefined();
    expect(personName(undefined)).toBeUndefined();
  });
});

describe('the columns the app’s own add fills', () => {
  it('pre-ticks the columns its addRow action and its script write', () => {
    const fromAction = writtenColumns(REQUESTS, '', [
      {
        kind: 'addRow',
        databaseId: 'db-1',
        tableId: 'tbl-requests',
        inputs: [{ columnId: 'col-name' }],
        fixed: [{ columnId: 'col-notes' }],
      },
      { kind: 'createTask', inputs: [{ columnId: 'col-email' }] },
    ]);
    expect(fromAction).toEqual(['col-name', 'col-notes']);
    const fromScript = writtenColumns(
      REQUESTS,
      "workspace.addRow({cells: {'COL-EMAIL': {type: 'text', value}}})"
    );
    expect(fromScript).toEqual(['col-email']);
    expect(toggleInsert([], REQUESTS, fromAction)).toEqual([
      {
        databaseId: 'db-1',
        tableId: 'tbl-requests',
        columns: ['col-name', 'col-notes'],
      },
    ]);
  });
});

describe('publishBlockers', () => {
  it('names the people’s own records and withheld rights that block publishing', () => {
    expect(
      publishBlockers({ companies: true, createTasks: true, files: [{}] })
    ).toEqual(['companies', 'createTasks', 'files']);
    expect(publishBlockers({})).toEqual([]);
  });
});

describe('publishHost', () => {
  it('is the live primary domain, else the first live one, else none', () => {
    const pending = {
      hostname: 'new.example.com',
      state: 'pending',
      primary: true,
    };
    const first = {
      hostname: 'apps.example.com',
      state: 'active',
      primary: false,
    };
    const primary = {
      hostname: 'go.example.com',
      state: 'active',
      primary: true,
    };
    expect(publishHost([first, primary])).toBe('go.example.com');
    expect(publishHost([pending, first])).toBe('apps.example.com');
    expect(publishHost([pending])).toBeNull();
  });
});

describe('publishAddress', () => {
  const live = { hostname: 'go.example.com', state: 'active', primary: true };
  it('says connect a domain first only when the list loads empty', () => {
    expect(
      publishAddress({ hasTeam: true, status: 'success', domains: [] })
    ).toEqual({ kind: 'none' });
    expect(
      publishAddress({ hasTeam: false, status: 'pending', domains: undefined })
    ).toEqual({ kind: 'none' });
  });

  it('names the team address for a member who may not read the list', () => {
    expect(
      publishAddress({
        hasTeam: true,
        status: 'error',
        domains: undefined,
        errorCodes: ['forbidden'],
      })
    ).toEqual({ kind: 'team', checked: true });
  });

  it('names the team address, unchecked, for any other failure', () => {
    expect(
      publishAddress({
        hasTeam: true,
        status: 'error',
        domains: undefined,
        errorCodes: ['SERVER_ERROR'],
      })
    ).toEqual({ kind: 'team', checked: false });
  });

  it('names the live domain, and waits only while loading', () => {
    expect(
      publishAddress({ hasTeam: true, status: 'success', domains: [live] })
    ).toEqual({ kind: 'live', host: 'go.example.com' });
    expect(
      publishAddress({ hasTeam: true, status: 'pending', domains: undefined })
    ).toEqual({ kind: 'loading' });
  });
});
