import en from '@app/lib/i18n/locales/en';
import { describe, expect, it } from 'vitest';
import {
  accessLines,
  actionLabel,
  appName,
  connectionActions,
  KNOWN_ACTIONS,
  needsFix,
  onlyReads,
  parseInput,
  runResult,
  shownValue,
  splitDuration,
} from './runs';

describe('runResult', () => {
  it('maps every status to one of four results', () => {
    expect(runResult('succeeded')).toBe('finished');
    expect(runResult('failed')).toBe('failed');
    expect(runResult('timed_out')).toBe('failed');
    expect(runResult('cancelled')).toBe('stopped');
    expect(runResult('refused')).toBe('stopped');
    expect(runResult('skipped')).toBe('stopped');
    expect(runResult('running')).toBe('running');
    expect(runResult('busy')).toBe('waiting');
  });

  it('offers a fix only for runs that did not finish', () => {
    expect(needsFix({ status: 'failed' })).toBe(true);
    expect(needsFix({ status: 'refused' })).toBe(true);
    expect(needsFix({ status: 'succeeded' })).toBe(false);
    expect(needsFix({ status: 'running' })).toBe(false);
    expect(needsFix({ status: 'busy' })).toBe(false);
  });
});

describe('splitDuration', () => {
  it('uses the largest sensible unit', () => {
    expect(splitDuration(812)).toEqual({ unit: 'ms', ms: 812 });
    expect(splitDuration(4_260)).toEqual({ unit: 'seconds', seconds: 4.3 });
    expect(splitDuration(125_400)).toEqual({
      unit: 'minutes',
      minutes: 2,
      seconds: 5,
    });
    expect(splitDuration(-5)).toEqual({ unit: 'ms', ms: 0 });
  });
});

describe('accessLines', () => {
  it('joins reads and writes per database, keeping its name', () => {
    const lines = accessLines({
      reads: [
        { databaseId: 'a', tableIds: ['t1'], name: 'Loans' },
        { databaseId: 'b', tableIds: ['t2'], name: 'Leads' },
      ],
      writes: [{ databaseId: 'a', tableIds: ['t1'], name: '' }],
    });
    expect(lines).toEqual([
      { databaseId: 'a', name: 'Loans', read: true, write: true },
      { databaseId: 'b', name: 'Leads', read: true, write: false },
    ]);
  });

  it('is empty for a worker that reaches nothing', () => {
    expect(accessLines({ reads: [], writes: [] })).toEqual([]);
  });
});

describe('parseInput', () => {
  it('runs with nothing when the box is empty', () => {
    expect(parseInput('  ')).toEqual({ ok: true, value: null });
  });

  it('passes JSON through', () => {
    expect(parseInput('{"limit": 3}')).toEqual({
      ok: true,
      value: { limit: 3 },
    });
  });

  it('refuses text that is not JSON', () => {
    expect(parseInput('limit 3')).toEqual({ ok: false });
  });
});

describe('shownValue', () => {
  it('shows nothing for no value and pretty JSON otherwise', () => {
    expect(shownValue(null)).toBeUndefined();
    expect(shownValue('done')).toBe('done');
    expect(shownValue({ added: 3 })).toBe('{\n  "added": 3\n}');
  });
});

describe('connectionActions', () => {
  it('uses a plain sentence for a known action and the app plus words for others', () => {
    expect(
      connectionActions({
        reads: [],
        writes: [],
        connections: [
          {
            app: 'gmail',
            actions: ['GMAIL_FETCH_EMAILS', 'GMAIL_ADD_LABEL_TO_EMAIL'],
          },
          { app: 'google_sheets', actions: ['GOOGLESHEETS_VALUES_UPDATE'] },
        ],
      })
    ).toEqual([
      {
        app: 'gmail',
        action: 'GMAIL_FETCH_EMAILS',
        appName: 'Gmail',
        known: 'workers.actionGmailRead',
        label: 'fetch emails',
        mayChange: false,
      },
      {
        app: 'gmail',
        action: 'GMAIL_ADD_LABEL_TO_EMAIL',
        appName: 'Gmail',
        known: undefined,
        label: 'add label to email',
        mayChange: true,
      },
      {
        app: 'google_sheets',
        action: 'GOOGLESHEETS_VALUES_UPDATE',
        appName: 'Google Sheets',
        known: 'workers.actionSheetsChange',
        label: 'values update',
        mayChange: true,
      },
    ]);
  });

  it('is empty for a manifest from before connected apps', () => {
    expect(connectionActions({ reads: [], writes: [] })).toEqual([]);
  });
});

describe('onlyReads', () => {
  it('marks only a plain read as read-only', () => {
    expect(onlyReads('GMAIL_FETCH_EMAILS')).toBe(true);
    expect(onlyReads('SLACK_LIST_CHANNELS')).toBe(true);
  });

  it('marks anything that could change or reach someone, even beside a read word', () => {
    for (const action of [
      'HUBSPOT_GET_OR_CREATE_CONTACT',
      'GMAIL_FORWARD_MESSAGE',
      'HIGHLEVEL_ENROLL_CONTACT_IN_WORKFLOW',
      'TWILIO_SEND_SMS',
      'NOTION_ARCHIVE_PAGE',
      'SOMEAPP_DO_THING',
    ]) {
      expect(onlyReads(action), action).toBe(false);
    }
  });

  it('names apps and actions without the slug noise', () => {
    expect(appName('google_sheets')).toBe('Google Sheets');
    expect(actionLabel('slack', 'SLACK_SEND_MESSAGE')).toBe('Send message');
  });
});

describe('KNOWN_ACTIONS', () => {
  it('has an English sentence for every action it names', () => {
    // Plural messages are objects; the actions name plain strings.
    const workers: Record<string, unknown> = en.workers;
    for (const [action, { key }] of Object.entries(KNOWN_ACTIONS)) {
      const name = key.replace(/^workers\./, '');
      expect(workers[name], action).toMatch(/^[A-Z]/);
    }
  });

  it('never calls an action read-only when its name creates, changes, deletes or sends', () => {
    const verbs = [
      'CREATE',
      'UPDATE',
      'PATCH',
      'DELETE',
      'REMOVE',
      'SEND',
      'REPLY',
      'ADD',
      'APPEND',
      'UPSERT',
      'UPLOAD',
      'PERMISSION',
      'SHARE',
      'OPEN',
    ];
    for (const [action, { changes }] of Object.entries(KNOWN_ACTIONS)) {
      if (changes) continue;
      const words = action.split('_');
      expect(
        words.some((word) => verbs.some((verb) => word.startsWith(verb))),
        action
      ).toBe(false);
    }
  });
});
