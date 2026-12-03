import { fireAndForget } from '@core/util/fireAndForget';
import { buildSimpleEntityUrl } from '@core/util/url';
import { getWebOrigin } from '@core/util/webOrigin';
import type { WorkspaceImportSource } from '@service-cognition/import';
import { ActionDialogShell, Button } from '@ui';
import { createSignal, For, type JSX, Show } from 'solid-js';
import { match } from 'ts-pattern';
import { useConnectorImport } from '../context/connector-import-context';
import {
  type EverythingPhase,
  everythingProgress,
  isCrmSource,
} from '../core/everything';
import type { ImportProvider } from '../core/providers';

/** Failures listed in the dialog; the rest are counted. */
const FAILURES_SHOWN = 5;

function headline(phase: EverythingPhase, name: string): string {
  return match(phase)
    .with('starting', 'reading', () => `Reading your ${name} workspace…`)
    .with('importing', () => `Importing everything from ${name}…`)
    .with('done', () => `Imported everything from ${name}`)
    .with('failed', () => `The ${name} import stopped`)
    .with('stopped', () => `Stopped importing from ${name}`)
    .exhaustive();
}

/** Where the imported items open. */
function importedLink(
  source: WorkspaceImportSource,
  rootFolderId: string | null
): { href: string; label: string } | undefined {
  if (isCrmSource(source))
    return { href: `${getWebOrigin()}/app/companies`, label: 'Open the CRM' };
  if (source !== 'notion')
    return { href: `${getWebOrigin()}/app/projects`, label: 'Open projects' };
  if (!rootFolderId) return undefined;
  return {
    href: buildSimpleEntityUrl({ type: 'project', id: rootFolderId }),
    label: 'Open imported pages',
  };
}

/**
 * A one-click import as it runs: what the workspace holds per kind, how much
 * is in, what failed, and a link to the imported items once there are any.
 */
export function EverythingProgressView(props: {
  provider: ImportProvider;
  source: WorkspaceImportSource;
  onClose(): void;
}): JSX.Element {
  const context = useConnectorImport();
  const report = context.createEverythingReport(() => props.source);
  const progress = () => everythingProgress(report(), props.source);
  const running = () =>
    ['starting', 'reading', 'importing'].includes(progress().phase);
  const [stopping, setStopping] = createSignal(false);
  const link = () => importedLink(props.source, progress().rootFolderId);

  async function stop() {
    setStopping(true);
    try {
      await context.stopEverything(props.source);
    } finally {
      setStopping(false);
    }
  }

  return (
    <ActionDialogShell.Body class="space-y-4">
      <ActionDialogShell.Header>
        <ActionDialogShell.Title>
          {headline(progress().phase, props.provider.name)}
        </ActionDialogShell.Title>
        <ActionDialogShell.Description>
          Everything is copied as it is, with no AI. Importing again later adds
          only what is new.
        </ActionDialogShell.Description>
      </ActionDialogShell.Header>
      <dl
        class="grid grid-cols-2 gap-2 sm:grid-cols-4"
        aria-label="What the workspace holds"
      >
        <For each={progress().counts}>
          {(count) => (
            <div class="rounded-2xl bg-ink/3 px-3 py-2">
              <dt class="text-xs text-ink-muted">{count.label}</dt>
              <dd class="text-lg font-medium text-ink tabular-nums">
                {count.value}
              </dd>
            </div>
          )}
        </For>
      </dl>
      <Show when={progress().total > 0}>
        <div class="space-y-1.5">
          <div
            role="progressbar"
            aria-label="Import progress"
            aria-valuemin={0}
            aria-valuemax={progress().total}
            aria-valuenow={progress().imported}
            class="h-1.5 w-full overflow-hidden rounded-full bg-edge-muted"
          >
            <div
              class="h-full rounded-full bg-accent transition-[width]"
              style={{
                width: `${Math.round((progress().imported / progress().total) * 100)}%`,
              }}
            />
          </div>
          <p role="status" class="text-xs text-ink-muted">
            {progress().imported} of {progress().total} imported
          </p>
        </div>
      </Show>
      <Show when={progress().error}>
        {(error) => <p class="text-xs text-failure">{error()}</p>}
      </Show>
      <Show when={progress().failures.length > 0}>
        <div class="space-y-1">
          <p class="text-xs font-medium text-ink">Not imported</p>
          <ul class="space-y-1 text-xs text-ink-muted">
            <For each={progress().failures.slice(0, FAILURES_SHOWN)}>
              {(failure) => (
                <li class="min-w-0 truncate">
                  <span class="text-ink">{failure.title}</span>
                  <Show when={failure.reason}>: {failure.reason}</Show>
                </li>
              )}
            </For>
            <Show when={progress().failures.length > FAILURES_SHOWN}>
              <li>
                and {progress().failures.length - FAILURES_SHOWN} more. Import
                again to retry them.
              </li>
            </Show>
          </ul>
        </div>
      </Show>
      <div class="flex flex-wrap items-center justify-end gap-2">
        <Show when={progress().imported > 0 && link()}>
          {(target) => (
            <a
              class="mr-auto text-sm font-medium text-accent hover:underline"
              href={target().href}
            >
              {target().label}
            </a>
          )}
        </Show>
        <Show when={running()}>
          <Button
            variant="secondary"
            size="sm"
            disabled={stopping()}
            onClick={() => fireAndForget(stop(), 'connector-import.stop')}
          >
            Stop
          </Button>
        </Show>
        <Button variant="primary" size="sm" onClick={() => props.onClose()}>
          {running() ? 'Keep going in the background' : 'Done'}
        </Button>
      </div>
    </ActionDialogShell.Body>
  );
}
