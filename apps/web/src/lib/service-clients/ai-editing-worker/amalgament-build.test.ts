import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, expect, test, vi } from 'vitest';

// The ai-editing worker spends provider keys with no prepaid-credit
// reservation, so the Amalgament build must never offer inline AI editing.

vi.mock('@app/lib/analytics', () => ({
  // PostHog saying "on" must not win over the build's explicit off.
  analytics: { posthog: { isFeatureEnabled: () => true } },
}));

const buildScript = readFileSync(
  resolve(__dirname, '../../../../../../infra/amalgament/build-web.sh'),
  'utf8'
);

/** Flag names passed to each `on` / `off` call, joining continued lines. */
function flagsPassedTo(fn: 'on' | 'off'): string[] {
  const joined = buildScript.replace(/\\\n/g, ' ');
  return joined
    .split('\n')
    .filter((line) => line.trimStart().startsWith(`${fn} `))
    .flatMap((line) => line.trim().split(/\s+/).slice(1));
}

afterEach(() => {
  vi.unstubAllEnvs();
  vi.resetModules();
});

test('build-web.sh turns inline AI editing off and never on', () => {
  expect(flagsPassedTo('off')).toContain('INLINE_AI_EDITING');
  expect(flagsPassedTo('on')).not.toContain('INLINE_AI_EDITING');
});

test('VITE_INLINE_AI_EDITING=false disables the flag whatever PostHog says', async () => {
  vi.stubEnv('VITE_INLINE_AI_EDITING', 'false');
  vi.resetModules();
  const { enableInlineAiEditing, isFeatureEnabled } = await import(
    '@core/constant/featureFlags'
  );

  expect(enableInlineAiEditing.override).toBe(false);
  expect(isFeatureEnabled(enableInlineAiEditing)).toBe(false);
});
