import { describe, expect, test } from 'vitest';
import { workspaceLink } from './workspace-link';

const ORIGIN = 'https://console.example.com';

describe('workspaceLink', () => {
  test('a path in the app opens on the app origin', () => {
    expect(workspaceLink('/app/approvals/1', ORIGIN)).toBe(
      'https://console.example.com/app/approvals/1'
    );
  });

  test('a link on the app origin is kept', () => {
    expect(workspaceLink('https://console.example.com/app/md/1', ORIGIN)).toBe(
      'https://console.example.com/app/md/1'
    );
  });

  test('nothing outside the workspace opens', () => {
    for (const link of [
      'https://evil.example.net/app',
      '//evil.example.net/app',
      'javascript:alert(1)',
      'https://console.example.com.evil.net/app',
      undefined,
      null,
      '',
    ]) {
      expect(workspaceLink(link, ORIGIN)).toBeUndefined();
    }
  });
});
