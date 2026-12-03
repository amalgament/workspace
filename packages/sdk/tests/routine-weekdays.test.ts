import { afterEach, expect, test } from 'bun:test';
import type { ScheduledActionResponse } from '../generated/scheduled-action/types.gen';
import { Macro } from '../src/macro';
import { MacroError } from '../src/utils';

const originalFetch = globalThis.fetch;
afterEach(() => {
  globalThis.fetch = originalFetch;
});

const saved: ScheduledActionResponse = {
  id: 'routine-1',
  name: 'Brief',
  kind: 'Agent',
  enabled: true,
  run_visibility: 'unlisted',
  configuration_revision: 1,
  owner: 'macro|owner@example.test',
  created_at: '2026-10-19T00:00:00Z',
  updated_at: '2026-10-19T00:00:00Z',
  trigger: {
    type: 'multiple',
    triggers: [
      { type: 'cron', schedule: '0 0 9 * * 2-6', timezone: 'America/Denver' },
      { type: 'once', at: '2027-01-01T00:00:00Z' },
    ],
  },
  task: { prompt: '', user_prompt: 'Sum up' },
};

function macro(sent: Request[]) {
  globalThis.fetch = Object.assign(
    async (input: RequestInfo | URL) => {
      const request = input instanceof Request ? input : new Request(input);
      sent.push(request);
      return Response.json(saved, { status: 201 });
    },
    { preconnect: originalFetch.preconnect },
  );
  return new Macro({
    token: 'token',
    hosts: { 'scheduled-action': 'https://routines.test' },
  });
}

test('a weekday number is refused before anything is sent, naming the days', async () => {
  const sent: Request[] = [];
  const client = macro(sent);
  const create = client.routines.create({
    name: 'Friday report',
    trigger: {
      type: 'cron',
      schedule: '0 0 8 * * 5',
      timezone: 'America/Denver',
    },
    steps: [
      {
        type: 'agent',
        instructions: 'Report',
        model: 'anthropic/claude-sonnet-5-5',
      },
    ],
  });
  await expect(create).rejects.toBeInstanceOf(MacroError);
  await expect(create).rejects.toThrow(
    'The weekday field `5` of `0 0 8 * * 5` uses numbers. Write weekdays by name: SUN, MON, TUE, WED, THU, FRI, SAT',
  );
  await expect(create).rejects.toThrow(
    '`0 0 8 * * FRI` runs every Friday at 8:00.',
  );
  expect(sent).toHaveLength(0);
});

test('names, ranges and steps are sent as written', async () => {
  const sent: Request[] = [];
  const client = macro(sent);
  await client.routines.create({
    name: 'Friday report',
    trigger: {
      type: 'multiple',
      triggers: [
        { type: 'cron', schedule: '0 0 8 * * FRI', timezone: 'America/Denver' },
        { type: 'cron', schedule: '0 0 9 * * MON-FRI/2', timezone: 'UTC' },
        { type: 'cron', schedule: '0 0 9 1 * *', timezone: 'UTC' },
      ],
    },
    steps: [
      {
        type: 'agent',
        instructions: 'Report',
        model: 'anthropic/claude-sonnet-5-5',
      },
    ],
  });
  const body = (await sent[0]?.json()) as {
    trigger: { triggers: { schedule: string }[] };
  };
  expect(body.trigger.triggers.map((trigger) => trigger.schedule)).toEqual([
    '0 0 8 * * FRI',
    '0 0 9 * * MON-FRI/2',
    '0 0 9 1 * *',
  ]);
});

test('a saved numeric schedule reads back as the names it runs on', async () => {
  const sent: Request[] = [];
  const client = macro(sent);
  const routine = client.routines.byId('routine-1');
  expect(await routine.trigger()).toEqual({
    type: 'multiple',
    triggers: [
      {
        type: 'cron',
        schedule: '0 0 9 * * MON-FRI',
        timezone: 'America/Denver',
      },
      { type: 'once', at: '2027-01-01T00:00:00Z' },
    ],
  });
});
