import { t } from '@app/lib/i18n';
import type { WorkerManifest } from '@service-agent-harness/workers';
import { Button } from '@ui/components/Button';
import { For, Show } from 'solid-js';
import {
  type AccessLine,
  accessLines,
  type ConnectionAction,
  connectionActions,
} from '../core/runs';
import { WorkerCode } from './worker-code';

function lineText(line: AccessLine): string {
  const name = line.name || t('workers.consentUnnamed');
  if (line.read && line.write) return t('workers.consentReadAdd', { name });
  if (line.write) return t('workers.consentAdd', { name });
  return t('workers.consentRead', { name });
}

/** One action in plain words: a known sentence, or the app and the action. */
function actionText(action: ConnectionAction): string {
  if (action.known) return t(action.known);
  return t('workers.actionFallback', {
    app: action.appName,
    action: action.label,
  });
}

/**
 * The connected apps a version calls and the actions it may run, with the
 * ones not known only to read marked. Nothing when it calls none.
 */
export function ConnectionList(props: { manifest: WorkerManifest }) {
  const actions = () => connectionActions(props.manifest);
  return (
    <Show when={actions().length > 0}>
      <div class="flex flex-col gap-2" data-testid="worker-connections">
        <h3 class="font-medium text-ink">
          {t('workers.consentConnectionsTitle')}
        </h3>
        <ul class="list-disc pl-5 text-ink" data-testid="consent-actions">
          <For each={actions()}>
            {(action) => (
              <li data-action={action.action}>
                {actionText(action)}
                <Show when={action.mayChange}>
                  {' '}
                  <span class="text-ink-muted" data-testid="may-change">
                    ({t('workers.consentMayChange')})
                  </span>
                </Show>
              </li>
            )}
          </For>
        </ul>
        <p class="text-ink-muted">{t('workers.consentConnectionsHint')}</p>
      </div>
    </Show>
  );
}

/**
 * The changes a version makes through the team's custom connections, each
 * in the words the connection was confirmed with. Nothing when it makes
 * none.
 */
export function CustomChangeList(props: { manifest: WorkerManifest }) {
  const changes = () => props.manifest.customOperations ?? [];
  return (
    <Show when={changes().length > 0}>
      <div class="flex flex-col gap-2" data-testid="worker-custom-changes">
        <h3 class="font-medium text-ink">
          {t('workers.consentCustomChangesTitle')}
        </h3>
        <ul
          class="list-disc pl-5 text-ink"
          data-testid="consent-custom-changes"
        >
          <For each={changes()}>
            {(change) => <li>{change.description}</li>}
          </For>
        </ul>
      </div>
    </Show>
  );
}

/**
 * What a version changes in the team's CRM: contacts, and each pipeline by
 * name with the only fields it may set. Nothing when it changes none.
 */
export function CrmChangeList(props: { manifest: WorkerManifest }) {
  const pipelines = () => props.manifest.pipelines ?? [];
  return (
    <Show when={props.manifest.crmContacts || pipelines().length > 0}>
      <div class="flex flex-col gap-2" data-testid="worker-crm-changes">
        <h3 class="font-medium text-ink">{t('workers.consentCrmTitle')}</h3>
        <ul class="list-disc pl-5 text-ink" data-testid="consent-crm-changes">
          <Show when={props.manifest.crmContacts}>
            <li data-testid="consent-crm-contacts">
              {t('workers.consentCrmContacts')}
            </li>
          </Show>
          <For each={pipelines()}>
            {(pipeline) => (
              <li data-pipeline={pipeline.pipelineId}>
                {t(
                  pipeline.create
                    ? 'workers.consentCrmPipelineAdd'
                    : 'workers.consentCrmPipeline',
                  {
                    name: pipeline.name || t('workers.consentCrmUnnamed'),
                    fields: pipeline.fields.join(', '),
                  }
                )}
              </li>
            )}
          </For>
        </ul>
      </div>
    </Show>
  );
}

/**
 * Shown for a version the viewer has not allowed: what it reaches, as them,
 * and its code behind Show code, since an edit that keeps the same access
 * still changes what runs. Allowing it lets it run as them, from Run and on
 * its own. Nothing here is ever done for them by the AI.
 */
export function WorkerConsent(props: {
  name: string;
  source: string;
  manifest: WorkerManifest;
  declined: boolean;
  allowing: boolean;
  failed: boolean;
  onAllow: () => void;
  onNotNow: () => void;
}) {
  const lines = () => accessLines(props.manifest);
  const changesCrm = () =>
    props.manifest.crmContacts === true ||
    (props.manifest.pipelines ?? []).length > 0;
  return (
    <section
      class="flex w-full flex-col gap-3 rounded-lg border border-edge-muted bg-surface p-4 text-sm"
      aria-label={t('workers.consentTitle')}
      data-testid="worker-consent"
    >
      <h2 class="font-medium text-ink">{t('workers.consentTitle')}</h2>
      <Show
        when={lines().length > 0}
        fallback={
          <Show when={!changesCrm()}>
            <p class="text-ink">{t('workers.consentNothing')}</p>
          </Show>
        }
      >
        <ul class="list-disc pl-5 text-ink" data-testid="consent-lines">
          <For each={lines()}>{(line) => <li>{lineText(line)}</li>}</For>
        </ul>
      </Show>
      <ConnectionList manifest={props.manifest} />
      <CustomChangeList manifest={props.manifest} />
      <CrmChangeList manifest={props.manifest} />
      <p class="text-ink-muted">{t('workers.consentHint')}</p>
      <WorkerCode source={props.source} label={props.name} />
      <Show when={props.declined}>
        <p class="text-ink-muted">{t('workers.consentDeclined')}</p>
      </Show>
      <Show when={props.failed}>
        <p role="alert" class="text-failure">
          {t('workers.consentFailed')}
        </p>
      </Show>
      <div class="flex justify-end gap-2">
        <Show when={!props.declined}>
          <Button variant="ghost" size="sm" onClick={() => props.onNotNow()}>
            {t('workers.consentNotNow')}
          </Button>
        </Show>
        <Button
          variant="primary"
          size="sm"
          disabled={props.allowing}
          onClick={() => props.onAllow()}
        >
          {t('workers.consentAllow')}
        </Button>
      </div>
    </section>
  );
}
