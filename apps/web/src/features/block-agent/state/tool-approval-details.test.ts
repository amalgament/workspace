import { describe, expect, it } from 'vitest';
import { describeToolArguments } from './tool-approval-details';

const github = { slug: 'github' };
const macro = { slug: 'macro' };

describe('describeToolArguments', () => {
  it("shows a connected app call's plain arguments", () => {
    expect(
      describeToolArguments(
        github,
        'github_create_a_repository_for_the_authenticated_user',
        {
          name: 'site',
          private: true,
          description: 'Marketing site',
          acting_as: 'owner',
          topics: ['web', 'docs'],
          settings: { wiki: false },
        }
      )
    ).toEqual([
      'name: site',
      'private: yes',
      'description: Marketing site',
      'topics: web, docs',
    ]);
  });

  it('never shows a credential, by its name or by its shape', () => {
    expect(
      describeToolArguments(github, 'github_create_a_secret', {
        apiKey: 'plain',
        access_token: 'plain',
        password: 'plain',
        value: 'ghp_0123456789abcdefghij',
        header: 'Bearer abc',
        blob: 'a'.repeat(48),
        note: 'kept',
      })
    ).toEqual(['note: kept']);
  });

  it('says what a held program names instead of its arguments', () => {
    const source = `
      export async function main({macro, execution}) {
        const apps = await macro.connectedApps.list(execution);
        const github = apps.find((app) => app.key === 'github');
        const tools = await github.tools();
        const create = tools.find((tool) => tool.name === 'github_create_a_repository');
        await macro.email.listThreads({});
        return {data: await create.call({name: 'site', private: true})};
      }`;
    expect(
      describeToolArguments(macro, 'ExecuteCode', {
        source,
        timeout_ms: 30000,
        acting_as: 'owner',
      })
    ).toEqual([
      'uses: connected apps, email',
      'apps: github',
      'tools: github create a repository',
    ]);
  });

  it('shows nothing for arguments that are not an object', () => {
    expect(describeToolArguments(github, 'x', null)).toEqual([]);
    expect(describeToolArguments(github, 'x', ['a'])).toEqual([]);
  });

  it('shows at most eight lines', () => {
    const many = Object.fromEntries(
      Array.from({ length: 10 }, (_, index) => [`field${index}`, index])
    );
    expect(describeToolArguments(github, 'x', many)).toHaveLength(8);
  });

  it('shows exactly who an email reaches and what it says, never the quote', () => {
    expect(
      describeToolArguments(macro, 'SendConfirmedEmail', {
        acting_as: 'owner',
        userConfirmation: 'yes, send it',
        body: 'Thanks for choosing us. Would you leave a review?',
        subject: 'How did we do?',
        to: [
          { email: 'ada@example.com', name: 'Ada' },
          { email: 'bob@example.com' },
        ],
        cc: [],
      })
    ).toEqual([
      'to: ada@example.com, bob@example.com',
      'subject: How did we do?',
      'body: Thanks for choosing us. Would you leave a review?',
    ]);
  });

  it("names a connected app write's recipients and counts other lists", () => {
    expect(
      describeToolArguments({ slug: 'gohighlevel' }, 'GOHIGHLEVEL_SEND_SMS', {
        message: 'Your appointment is tomorrow',
        phone: '+15550001',
        tags: [{ id: 1 }, { id: 2 }],
      })
    ).toEqual([
      'phone: +15550001',
      'message: Your appointment is tomorrow',
      'tags: 2 items',
    ]);
  });
});
