import { describe, expect, it } from 'vitest';
import {
  GRANOLA_DESCRIPTIONS,
  granolaConnectionStatus,
  granolaKind,
  granolaSlug,
} from './granola';

describe('granolaConnectionStatus', () => {
  it('is available without a Granola connection', () => {
    expect(
      granolaConnectionStatus([{ app_slug: 'linear', enabled: true }])
    ).toBe('available');
  });

  it('is connected when a Granola connection is enabled', () => {
    expect(
      granolaConnectionStatus([{ app_slug: 'granola', enabled: true }])
    ).toBe('connected');
  });

  it('is disabled when the only Granola connection is off', () => {
    expect(
      granolaConnectionStatus([{ app_slug: 'granola', enabled: false }])
    ).toBe('disabled');
  });
});

describe('granolaKind', () => {
  it('imports when the catalog offers Granola’s API app', () => {
    expect(granolaKind([{ app_slug: 'granola' }])).toBe('import');
  });

  it('is AI use when it offers only Granola’s MCP server', () => {
    expect(
      granolaKind([{ app_slug: 'notion' }, { app_slug: 'granola_mcp' }])
    ).toBe('ai');
  });

  it('is nothing when the deployment offers no Granola', () => {
    expect(granolaKind([{ app_slug: 'notion' }])).toBeUndefined();
  });
});

describe('granola connections by kind', () => {
  it('reads the MCP connection for AI use, not the import one', () => {
    expect(granolaSlug('ai')).toBe('granola_mcp');
    expect(
      granolaConnectionStatus(
        [{ app_slug: 'granola_mcp', enabled: true }],
        granolaSlug('ai')
      )
    ).toBe('connected');
    expect(
      granolaConnectionStatus(
        [{ app_slug: 'granola_mcp', enabled: true }],
        granolaSlug('import')
      )
    ).toBe('available');
  });

  it('never promises import for the MCP Granola', () => {
    expect(GRANOLA_DESCRIPTIONS.ai).not.toMatch(/^Import/);
    expect(GRANOLA_DESCRIPTIONS.ai).toContain("aren't imported");
  });
});
