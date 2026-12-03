import { t } from '@app/lib/i18n';
import { Button } from '@ui/components/Button';
import { For, Show } from 'solid-js';
import { match } from 'ts-pattern';
import type { AppManifest } from '../core/manifest';
import { type ManifestLine, manifestSummary } from '../core/manifest';

function lineText(line: ManifestLine): string {
  return match(line)
    .with({ kind: 'database' }, ({ name }) =>
      t('apps.consentDatabase', { name: name || t('apps.consentUnnamed') })
    )
    .with({ kind: 'contacts' }, () => t('apps.consentContacts'))
    .with({ kind: 'companies' }, () => t('apps.consentCompanies'))
    .with({ kind: 'tasks' }, () => t('apps.consentTasks'))
    .with({ kind: 'documents' }, () => t('apps.consentDocuments'))
    .with({ kind: 'projects' }, () => t('apps.consentProjects'))
    .with({ kind: 'createTasks' }, () => t('apps.consentCreateTasks'))
    .with({ kind: 'createDocuments' }, () => t('apps.consentCreateDocuments'))
    .with({ kind: 'files' }, ({ count }) =>
      t('apps.consentFiles', { count })
    )
    .with({ kind: 'imageHosts' }, ({ hosts, reachesData }) =>
      reachesData
        ? t('apps.consentImageHostsData', { hosts: hosts.join(', ') })
        : t('apps.consentImageHosts', { hosts: hosts.join(', ') })
    )
    .with({ kind: 'downloads' }, () => t('apps.consentDownloads'))
    .with({ kind: 'print' }, () => t('apps.consentPrint'))
    .with({ kind: 'clipboard' }, () => t('apps.consentClipboard'))
    .exhaustive();
}

/**
 * Shown before an app runs for someone who did not write its current
 * version: exactly what it will read and change, as them, with Allow and
 * Cancel. Nothing of the app runs until they allow it.
 */
export function AppConsent(props: {
  name: string;
  manifest: AppManifest;
  declined: boolean;
  allowing: boolean;
  failed: boolean;
  onAllow: () => void;
  onCancel: () => void;
}) {
  const summary = () => manifestSummary(props.manifest);
  const nothing = () =>
    summary().reads.length === 0 &&
    summary().writes.length === 0 &&
    summary().gives.length === 0;
  return (
    <div class="flex h-full items-start justify-center overflow-auto p-6">
      <section
        class="flex w-full max-w-md flex-col gap-3 rounded-lg border border-edge-muted bg-surface p-4 text-sm"
        aria-label={t('apps.consentTitle', { name: props.name })}
      >
        <h2 class="font-medium text-ink">
          {t('apps.consentTitle', { name: props.name })}
        </h2>
        <p class="text-ink-muted">{t('apps.consentHint')}</p>
        <Show
          when={!nothing()}
          fallback={<p class="text-ink">{t('apps.consentNothing')}</p>}
        >
          <Show when={summary().reads.length > 0}>
            <div>
              <p class="font-medium text-ink">{t('apps.consentReads')}</p>
              <ul class="list-disc pl-5 text-ink" data-testid="consent-reads">
                <For each={summary().reads}>
                  {(line) => <li>{lineText(line)}</li>}
                </For>
              </ul>
            </div>
          </Show>
          <Show when={summary().writes.length > 0}>
            <div>
              <p class="font-medium text-ink">{t('apps.consentWrites')}</p>
              <ul class="list-disc pl-5 text-ink" data-testid="consent-writes">
                <For each={summary().writes}>
                  {(line) => <li>{lineText(line)}</li>}
                </For>
              </ul>
            </div>
          </Show>
          <Show when={summary().gives.length > 0}>
            <div>
              <p class="font-medium text-ink">{t('apps.consentGives')}</p>
              <ul class="list-disc pl-5 text-ink" data-testid="consent-gives">
                <For each={summary().gives}>
                  {(line) => <li>{lineText(line)}</li>}
                </For>
              </ul>
            </div>
          </Show>
        </Show>
        <Show when={props.declined}>
          <p class="text-ink-muted">{t('apps.consentDeclined')}</p>
        </Show>
        <Show when={props.failed}>
          <p role="alert" class="text-failure">
            {t('apps.consentFailed')}
          </p>
        </Show>
        <div class="flex justify-end gap-2">
          <Show when={!props.declined}>
            <Button variant="ghost" size="sm" onClick={() => props.onCancel()}>
              {t('apps.consentCancel')}
            </Button>
          </Show>
          <Button
            variant="primary"
            size="sm"
            disabled={props.allowing}
            onClick={() => props.onAllow()}
          >
            {t('apps.consentAllow')}
          </Button>
        </div>
      </section>
    </div>
  );
}
