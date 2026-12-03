import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import {
  describeStandingApproval,
  describeToolCall,
  LISTED_TOOL_NAMES,
  possessive,
  UNLISTED_TOOLS,
} from './tool-approval-wording';

/** The tools the Rust export leaves out of the generated list, by name. */
function webGenericCardTools(): string[] {
  const source = readFileSync(
    resolve(process.cwd(), '../../crates/ai_tools/src/lib.rs'),
    'utf8'
  );
  const start = source.indexOf('pub const WEB_GENERIC_CARD_TOOLS');
  const list = source.slice(start, source.indexOf('];', start));
  return [...list.matchAll(/^\s*"([A-Za-z]+)",$/gm)].map((match) => match[1]);
}

const macro = { slug: 'macro', name: 'Amalgament' };

describe('tools outside the generated list', () => {
  it('words only tools the export leaves out, and none the generated list has', () => {
    const excluded = webGenericCardTools();
    // The Rust test beside the list proves each of its names is a real tool.
    expect(excluded.length).toBeGreaterThan(0);
    for (const name of Object.keys(UNLISTED_TOOLS)) {
      expect(excluded, name).toContain(name);
      expect(LISTED_TOOL_NAMES, name).not.toContain(name);
    }
  });

  it('says what a held membership change does, not only its name', () => {
    expect(describeToolCall(macro, 'InviteTeamMember', 'your')).toBe(
      'send an invitation to join your team'
    );
    expect(describeToolCall(macro, 'RemoveMember', "Alice's")).toBe(
      "remove someone from Alice's team"
    );
    // A code project tool has no wording of its own: its name is shown.
    expect(describeToolCall(macro, 'WriteFiles', 'your')).toBe(
      'use your Amalgament workspace (write files)'
    );
  });
});

describe('describeToolCall', () => {
  it("says what one of Amalgament's tools does with the owner's data", () => {
    expect(describeToolCall(macro, 'GetThread', 'your')).toBe(
      'read your email'
    );
    expect(describeToolCall(macro, 'CreateCalendarEvent', "Alice's")).toBe(
      "add an event to Alice's calendar"
    );
  });

  it('falls back to the tool name in words', () => {
    expect(describeToolCall(macro, 'NewerThanThisBuild', 'your')).toBe(
      'use your Amalgament workspace (newer than this build)'
    );
    expect(
      describeToolCall(
        { slug: 'linear', name: 'Linear' },
        'linear-create-issue',
        'your'
      )
    ).toBe('use your Linear account (linear create issue)');
  });
});

describe('describeStandingApproval', () => {
  it("covers one of Amalgament's tools, or a whole connected app", () => {
    expect(describeStandingApproval(macro, 'GetThread', 'your')).toBe(
      'read your email'
    );
    expect(
      describeStandingApproval(
        { slug: 'linear', name: 'Linear' },
        'linear-create-issue',
        'your'
      )
    ).toBe('use your Linear account');
  });
});

describe('possessive', () => {
  it('adds an apostrophe s, or just an apostrophe after an s', () => {
    expect(possessive('Alice Seed')).toBe("Alice Seed's");
    expect(possessive('James')).toBe("James'");
  });
});

describe('app action tools', () => {
  it('says a held app action uses the person’s apps the way their buttons do', () => {
    expect(describeToolCall(macro, 'RunAppAction', 'your')).toBe(
      'use your apps, as their buttons do'
    );
    expect(describeToolCall(macro, 'ListAppActions', "Alice's")).toBe(
      "read what Alice's apps can do"
    );
  });
});
