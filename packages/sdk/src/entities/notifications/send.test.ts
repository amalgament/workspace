import { describe, expect, test } from 'bun:test';
import type { MacroClient } from '../../utils/client';
import { User } from '../users/user';
import { NotificationNamespace } from './namespace';

const OWNER = 'macro|owner@example.com';

type Sent = { body: { text: string; link?: string; recipient?: string } };

/** A notification service that, like the real one, takes notes for the caller only. */
function service(sent: Sent[]) {
  const client = {
    notification: {
      sendOwnerNote: async (options: Sent) => {
        const { recipient, link } = options.body;
        if (recipient !== undefined && recipient.toLowerCase() !== OWNER) {
          return {
            error: { message: 'a note goes only to you' },
            response: new Response(null, { status: 403 }),
          };
        }
        if (link !== undefined && !link.startsWith('/')) {
          return {
            error: { message: 'a note’s link must stay inside the workspace' },
            response: new Response(null, { status: 400 }),
          };
        }
        sent.push(options);
        return { data: {}, response: new Response(null, { status: 200 }) };
      },
    },
  } as unknown as MacroClient;
  return { client, notifications: new NotificationNamespace(client) };
}

describe('notifications.send', () => {
  test('the owner gets the note and its link', async () => {
    const sent: Sent[] = [];
    const { notifications } = service(sent);

    await notifications.send({
      text: 'Three loans funded today.',
      link: '/app/crm/pipelines/1',
    });

    expect(sent).toEqual([
      {
        body: {
          text: 'Three loans funded today.',
          link: '/app/crm/pipelines/1',
          recipient: undefined,
        },
      },
    ]);
  });

  test('a note to anyone else is refused', async () => {
    const sent: Sent[] = [];
    const { client, notifications } = service(sent);
    const teammate = User.byId(client, 'macro|teammate@example.com');

    await expect(
      notifications.send({ text: 'Hi', to: teammate }),
    ).rejects.toThrow();
    expect(sent).toEqual([]);
  });

  test('an outside link is refused', async () => {
    const sent: Sent[] = [];
    const { notifications } = service(sent);

    await expect(
      notifications.send({ text: 'Hi', link: 'https://evil.example.net' }),
    ).rejects.toThrow();
    expect(sent).toEqual([]);
  });
});
