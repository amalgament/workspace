import CheckCircleIcon from '@icon/system/regular/check-circle.svg';
import SparkleIcon from '@icon/system/regular/sparkle.svg';
import { Button } from '@ui';
import { Show } from 'solid-js';
import { Dynamic } from 'solid-js/web';
import type { ImportProvider } from '../core/providers';

export type ProviderRowState =
  /** Connections are still loading; no action is offered yet. */
  'unknown' | 'disconnected' | 'connecting' | 'connected';

/**
 * One app in the import dialog: connect it, then import. Apps a workspace
 * can be copied from whole offer that in one click, with the agent-led
 * review as the second choice.
 */
export function ProviderRow(props: {
  provider: ImportProvider;
  state: ProviderRowState;
  /** Another action is running; hold this row's buttons. */
  disabled?: boolean;
  onConnect(): void;
  onImport(): void;
  /** The app has no importer of its own: importing proposes a mapping. */
  withMapping?: boolean;
  /** Copy the whole workspace with no AI; absent for other apps. */
  onImportEverything?: () => void;
}) {
  return (
    <li class="flex flex-wrap items-center gap-x-3 gap-y-2 py-2.5">
      <span class="flex size-9 shrink-0 items-center justify-center rounded-full bg-dialog">
        <Dynamic
          component={props.provider.icon}
          class="size-5 text-ink"
          aria-hidden="true"
        />
      </span>
      <span class="min-w-0 flex-1">
        <span class="flex items-center gap-1.5 text-sm font-medium text-ink">
          {props.provider.name}
          <Show when={props.state === 'connected'}>
            <CheckCircleIcon
              aria-hidden={false}
              class="size-3.5 text-success"
              aria-label="Connected"
            />
          </Show>
        </span>
        <span class="block truncate text-xs text-ink-muted">
          {props.provider.detail}
        </span>
      </span>
      <Show
        when={props.state === 'connected'}
        fallback={
          <Button
            variant="secondary"
            size="sm"
            disabled={
              props.disabled ||
              props.state === 'unknown' ||
              props.state === 'connecting'
            }
            aria-label={`Connect ${props.provider.name}`}
            onClick={() => props.onConnect()}
          >
            {props.state === 'connecting' ? 'Connecting…' : 'Connect'}
          </Button>
        }
      >
        <Show
          when={props.onImportEverything}
          fallback={
            <Button
              variant="primary"
              size="sm"
              disabled={props.disabled}
              aria-label={
                props.withMapping
                  ? `Import from ${props.provider.name} with a mapping`
                  : `Import from ${props.provider.name}`
              }
              onClick={() => props.onImport()}
            >
              <SparkleIcon
                class="size-3 touch:size-6 shrink-0 pointer-events-none"
                aria-hidden="true"
              />
              {props.withMapping ? 'Import with a mapping' : 'Import'}
            </Button>
          }
        >
          {(importEverything) => (
            <span class="ml-auto flex shrink-0 items-center gap-2">
              <Button
                variant="secondary"
                size="sm"
                disabled={props.disabled}
                aria-label={`Review a ${props.provider.name} import with the agent`}
                onClick={() => props.onImport()}
              >
                <SparkleIcon
                  class="size-3 touch:size-6 shrink-0 pointer-events-none"
                  aria-hidden="true"
                />
                Review first
              </Button>
              <Button
                variant="primary"
                size="sm"
                disabled={props.disabled}
                aria-label={`Import everything from ${props.provider.name}`}
                onClick={() => importEverything()()}
              >
                Import everything
              </Button>
            </span>
          )}
        </Show>
      </Show>
    </li>
  );
}
