import { useFeatureFlag } from '@app/lib/analytics/posthog';
import {
  amalgamentSurfaces,
  enableComposerAutoMode,
  isFeatureEnabled,
} from '@core/constant/featureFlags';
import { createSignal } from 'solid-js';
import type { ComposerMode } from '../core/mode';

/**
 * Whether the new-conversation composer picks the agent kind per prompt
 * (Auto), or always starts chat agents (Chat) or coding agents (Code).
 * Every composer opens in Auto; a Chat or Code choice lasts only while it is
 * mounted. Auto reads as Chat for anyone without {@link enableComposerAutoMode}.
 */
export function createWorkspaceMode() {
  const autoFlag = useFeatureFlag(enableComposerAutoMode);
  // Amalgament hides coding agents, so there is no Code to switch to, and
  // Auto, which could pick Code, is off too.
  const codeAvailable = !isFeatureEnabled(amalgamentSurfaces);
  const autoAvailable = () => codeAvailable && autoFlag().enabled;
  const [stored, setMode] = createSignal<ComposerMode>('auto');
  const mode = (): ComposerMode => {
    if (!codeAvailable) return 'chat';
    const value = stored();
    return value === 'auto' && !autoAvailable() ? 'chat' : value;
  };
  return { mode, setMode, autoAvailable, codeAvailable };
}
