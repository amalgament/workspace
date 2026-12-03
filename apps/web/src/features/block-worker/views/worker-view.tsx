import { t } from '@app/lib/i18n';
import { LoadingSpinner } from '@core/component/LoadingSpinner';
import { toast } from '@core/component/Toast/Toast';
import { fireAndForget } from '@core/util/fireAndForget';
import { ThrownResultError } from '@core/util/result';
import {
  allowWorkerVersion,
  disableWorkerWebhook,
  enableWorkerWebhook,
  invalidateWorker,
  restoreWorkerVersion,
  rotateWorkerWebhook,
  runWorker,
  setWorkerSendLimit,
  useWorkerControlsQuery,
  useWorkerQuery,
  useWorkerRunsQuery,
  useWorkerSendLimitQuery,
  useWorkerVersionsQuery,
  useWorkerWebhookQuery,
} from '@queries/workers/workers';
import type {
  CreatedWorkerWebhook,
  WorkerRun,
  WorkersError,
} from '@service-agent-harness/workers';
import { webhookUrl, workersUnavailable } from '@service-agent-harness/workers';
import { Button } from '@ui/components/Button';
import { confirmDialog } from '@ui/components/ConfirmDialog';
import { TabSelector } from '@ui/components/TabSelector';
import { ResultAsync } from 'neverthrow';
import { createEffect, createSignal, Match, on, Show, Switch } from 'solid-js';
import { RunDetail, RunHistory } from '../components/run-history';
import { RunPanel } from '../components/run-panel';
import { WorkerCode } from '../components/worker-code';
import { ConnectionList, WorkerConsent } from '../components/worker-consent';
import { WorkerSendLimit } from '../components/worker-send-limit';
import { WorkerVersions } from '../components/worker-versions';
import { WorkerWebhook } from '../components/worker-webhook';

const isStale = (errors: WorkersError[]) =>
  errors.some((error) => error.refusal === 'stale');

/**
 * An app that runs on its own: Run (with optional input), its run history,
 * its versions with restore, and its code behind Show code. A version the
 * viewer has not allowed shows the consent card first; Run waits for it.
 * When an admin turned running on its own off for the team, a banner says
 * so and Run stays off.
 *
 * `embedded` is the same view inside its project's page: Run, the last
 * result, the run history and the consent card, without the header, the
 * versions and the Ask AI actions, which the project page has its own of.
 * An app that belongs to a project never offers restore here, since its
 * versions are restored in the project.
 */
export function WorkerView(props: {
  workerId: string;
  /** A version to show with its code, from a run's link. */
  focusedVersion?: number;
  /** Shown inside the project page, which owns versions and Ask AI. */
  embedded?: boolean;
  onAskAi?: (worker: { id: string; name: string }) => void;
  onAskAiFix?: (worker: { id: string; name: string }, run: WorkerRun) => void;
}) {
  const query = useWorkerQuery(() => props.workerId);
  const worker = () => (query.isSuccess ? query.data : undefined);
  const controls = useWorkerControlsQuery(() => true);
  const paused = () => controls.data?.paused === true;
  const [tab, setTab] = createSignal<'runs' | 'versions'>(
    props.focusedVersion === undefined || props.embedded ? 'runs' : 'versions'
  );
  const runs = useWorkerRunsQuery(
    () => props.workerId,
    () => tab() === 'runs'
  );
  const versions = useWorkerVersionsQuery(
    () => props.workerId,
    () => tab() === 'versions'
  );
  const [selected, setSelected] = createSignal<string>();
  const [running, setRunning] = createSignal(false);
  const [last, setLast] = createSignal<WorkerRun>();
  const [runFailed, setRunFailed] = createSignal(false);
  const [declined, setDeclined] = createSignal(false);
  const [expanded, setExpanded] = createSignal(false);
  const [allowing, setAllowing] = createSignal(false);
  const [consentFailed, setConsentFailed] = createSignal(false);
  const [restoring, setRestoring] = createSignal<number>();
  const [restoreFailed, setRestoreFailed] = createSignal(false);
  const [stale, setStale] = createSignal(false);
  const webhook = useWorkerWebhookQuery(() => props.workerId);
  // Only the owner sets how much it sends, and only an app that sends.
  const ownsSender = () => {
    const current = worker();
    return (
      current?.access === 'owner' &&
      (current.manifest.connections?.length ?? 0) > 0
    );
  };
  const sendLimit = useWorkerSendLimitQuery(() => props.workerId, ownsSender);
  const [sendLimitBusy, setSendLimitBusy] = createSignal(false);
  const [sendLimitFailed, setSendLimitFailed] = createSignal(false);
  const [sendLimitSaved, setSendLimitSaved] = createSignal(false);
  const saveSendLimit = async (limit: number) => {
    setSendLimitBusy(true);
    setSendLimitFailed(false);
    setSendLimitSaved(false);
    const saved = await setWorkerSendLimit(props.workerId, limit);
    setSendLimitBusy(false);
    if (saved.isErr()) setSendLimitFailed(true);
    else setSendLimitSaved(true);
  };
  // The address is shown once, right after it was made, and kept nowhere.
  const [shownUrl, setShownUrl] = createSignal<string>();
  const [webhookBusy, setWebhookBusy] = createSignal(false);
  const [webhookFailed, setWebhookFailed] = createSignal(false);

  const canEdit = () => {
    const access = worker()?.access;
    return access === 'edit' || access === 'owner';
  };
  const inProject = () => Boolean(worker()?.projectId);
  const unavailable = () =>
    query.error instanceof ThrownResultError &&
    workersUnavailable(query.error.errors);
  const otherTeam = () =>
    query.error instanceof ThrownResultError &&
    query.error.errors.some(
      (error) => 'refusal' in error && error.refusal === 'other_team'
    );
  // Someone who may not run this version yet sees the whole card, and Run
  // waits for it. Someone who may (they wrote it, or allowed it) sees a
  // small prompt to approve it to run on its own, which opens the card.
  const mustAllow = () => {
    const current = worker();
    return Boolean(current) && !current?.consented && !declined();
  };
  const mayApprove = () => {
    const current = worker();
    return (
      Boolean(current?.consented) && !current?.approvedUnattended && !declined()
    );
  };
  const needsConsent = () => mustAllow() || (mayApprove() && expanded());
  const canRun = () => Boolean(worker()?.consented) && !paused();
  const selectedRun = () =>
    selected() ? runs.data?.find((run) => run.id === selected()) : undefined;

  // A new version, such as an AI fix, gets a fresh choice and a fresh line.
  createEffect(
    on(
      () => worker()?.version,
      () => {
        setDeclined(false);
        setExpanded(false);
        setLast(undefined);
        setStale(false);
      },
      { defer: true }
    )
  );

  async function allow(version: number) {
    setAllowing(true);
    setConsentFailed(false);
    const allowed = await allowWorkerVersion(props.workerId, version);
    setAllowing(false);
    if (allowed.isErr()) {
      if (isStale(allowed.error)) setStale(true);
      else setConsentFailed(true);
    }
  }

  async function run(input: unknown) {
    setRunning(true);
    setRunFailed(false);
    const result = await runWorker(props.workerId, input);
    setRunning(false);
    if (result.isErr()) {
      setLast(undefined);
      setRunFailed(true);
      return;
    }
    setLast(result.value);
    setTab('runs');
  }

  async function restore(version: number) {
    const confirmed = await confirmDialog({
      title: t('workers.restore'),
      body: t('workers.restoreConfirm'),
      confirmLabel: t('workers.restore'),
      cancelLabel: t('workers.restoreCancel'),
    });
    if (!confirmed) return;
    setRestoring(version);
    setRestoreFailed(false);
    const restored = await restoreWorkerVersion(props.workerId, version);
    setRestoring(undefined);
    if (restored.isErr()) {
      if (isStale(restored.error)) setStale(true);
      else setRestoreFailed(true);
      return;
    }
    toast.success(t('workers.restored'));
  }

  async function changeWebhook(
    action: () => ResultAsync<CreatedWorkerWebhook | undefined, WorkersError[]>
  ) {
    setWebhookBusy(true);
    setWebhookFailed(false);
    const result = await action();
    setWebhookBusy(false);
    if (result.isErr()) {
      setWebhookFailed(true);
      return;
    }
    setShownUrl(result.value ? webhookUrl(result.value) : undefined);
  }

  const confirmWebhook = (title: string, body: string) =>
    confirmDialog({
      title,
      body,
      confirmLabel: title,
      cancelLabel: t('workers.webhookCancel'),
    });

  async function rotateWebhook() {
    const confirmed = await confirmWebhook(
      t('workers.webhookRotate'),
      t('workers.webhookRotateConfirm')
    );
    if (!confirmed) return;
    await changeWebhook(() => rotateWorkerWebhook(props.workerId));
  }

  async function disableWebhook() {
    const confirmed = await confirmWebhook(
      t('workers.webhookDisable'),
      t('workers.webhookDisableConfirm')
    );
    if (!confirmed) return;
    await changeWebhook(() =>
      disableWorkerWebhook(props.workerId).map(() => undefined)
    );
  }

  async function copyWebhook(url: string) {
    const copied = await ResultAsync.fromPromise(
      navigator.clipboard.writeText(url),
      () => 'copy failed'
    );
    if (copied.isErr()) toast.failure(t('workers.webhookCopyFailed'));
    else toast.success(t('workers.webhookCopied'));
  }

  const reload = () => {
    setStale(false);
    invalidateWorker(props.workerId);
  };
  const askAi = () => {
    const current = worker();
    if (current) props.onAskAi?.({ id: current.id, name: current.name });
  };
  const runList = (current: () => { id: string; name: string }) => (
    <>
      <RunHistory
        runs={runs.data ?? []}
        failed={runs.isError}
        selected={selected()}
        onSelect={(id) => setSelected((open) => (open === id ? undefined : id))}
      />
      <Show when={selectedRun()}>
        {(run) => (
          <RunDetail
            run={run()}
            initiallyShowCode={false}
            canAskAi={canEdit() && Boolean(props.onAskAiFix)}
            onAskAi={(failed) =>
              props.onAskAiFix?.(
                { id: current().id, name: current().name },
                failed
              )
            }
            onClose={() => setSelected(undefined)}
          />
        )}
      </Show>
    </>
  );

  return (
    <div
      class={
        props.embedded
          ? 'flex min-w-0 flex-col'
          : 'flex h-full min-h-0 flex-col bg-canvas-base touch:pt-(--mobile-content-inset-top) touch:pb-(--mobile-content-inset-bottom)'
      }
    >
      <Switch>
        <Match when={query.isPending}>
          <div
            class="flex h-full items-center justify-center"
            aria-label={t('workers.loading')}
          >
            <LoadingSpinner />
          </div>
        </Match>
        <Match when={query.isError && !worker()}>
          <div class="flex flex-col items-center gap-3 p-8 text-sm text-ink-muted">
            <p role="alert">
              {unavailable()
                ? t('workers.unavailable')
                : otherTeam()
                  ? t('workers.otherTeam')
                  : t('workers.loadFailed')}
            </p>
            <Button
              variant="secondary"
              size="sm"
              onClick={() => fireAndForget(query.refetch(), 'worker-reload')}
            >
              {t('workers.retry')}
            </Button>
          </div>
        </Match>
        <Match when={worker()}>
          {(current) => (
            <>
              <Show when={!props.embedded}>
                <div class="flex items-center justify-end gap-2 border-b border-edge-muted px-3 py-1.5">
                  <p class="mr-auto text-xs text-ink-muted">
                    {canEdit() ? t('workers.kind') : t('workers.readOnly')}
                  </p>
                  <Show when={canEdit() && props.onAskAi}>
                    <Button variant="secondary" size="sm" onClick={askAi}>
                      {t('workers.askAi')}
                    </Button>
                  </Show>
                </div>
              </Show>
              <div
                class={
                  props.embedded
                    ? 'flex min-w-0 flex-col gap-4'
                    : 'flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto p-4'
                }
              >
                <Show when={paused()}>
                  <p
                    role="status"
                    class="rounded-md border border-edge-muted bg-surface px-3 py-2 text-sm text-ink"
                  >
                    {t('workers.paused')}
                  </p>
                </Show>
                <Show when={stale()}>
                  <div
                    role="alert"
                    class="flex items-center justify-between gap-2 rounded-md border border-edge-muted bg-surface px-3 py-2 text-sm text-ink"
                  >
                    <span>{t('workers.stale')}</span>
                    <Button variant="secondary" size="sm" onClick={reload}>
                      {t('workers.reload')}
                    </Button>
                  </div>
                </Show>
                <Show when={needsConsent()}>
                  <WorkerConsent
                    name={current().name}
                    source={current().source}
                    manifest={current().manifest}
                    declined={false}
                    allowing={allowing()}
                    failed={consentFailed()}
                    onAllow={() =>
                      fireAndForget(allow(current().version), 'worker-consent')
                    }
                    onNotNow={() => setDeclined(true)}
                  />
                </Show>
                <Show when={mayApprove() && !expanded()}>
                  <div
                    class="flex flex-wrap items-center justify-between gap-2 rounded-md border border-edge-muted bg-surface px-3 py-2 text-sm text-ink"
                    data-testid="approve-prompt"
                  >
                    <span class="text-ink-muted">
                      {t('workers.allowOnItsOwnHint')}
                    </span>
                    <div class="flex gap-2">
                      <Button
                        variant="ghost"
                        size="sm"
                        onClick={() => setDeclined(true)}
                      >
                        {t('workers.allowOnItsOwnDismiss')}
                      </Button>
                      <Button
                        variant="secondary"
                        size="sm"
                        onClick={() => setExpanded(true)}
                      >
                        {t('workers.allowOnItsOwn')}
                      </Button>
                    </div>
                  </div>
                </Show>
                {/* Whoever runs it, its author included, sees the outside
                    apps it can act in before running or approving it. */}
                <Show
                  when={
                    !needsConsent() &&
                    (current().manifest.connections?.length ?? 0) > 0
                  }
                >
                  <section class="rounded-lg border border-edge-muted bg-surface p-4 text-sm">
                    <ConnectionList manifest={current().manifest} />
                  </section>
                </Show>
                <RunPanel
                  canRun={canRun()}
                  running={running()}
                  last={last()}
                  failed={runFailed()}
                  onRun={(input) => fireAndForget(run(input), 'worker-run')}
                />
                <Show when={webhook.isSuccess ? webhook.data : null}>
                  {(status) => (
                    <WorkerWebhook
                      name={current().name}
                      webhook={status().webhook}
                      recent={status().recent}
                      shownUrl={shownUrl()}
                      busy={webhookBusy()}
                      failed={webhookFailed()}
                      onEnable={() =>
                        fireAndForget(
                          changeWebhook(() =>
                            enableWorkerWebhook(props.workerId)
                          ),
                          'worker-webhook-on'
                        )
                      }
                      onRotate={() =>
                        fireAndForget(rotateWebhook(), 'worker-webhook-rotate')
                      }
                      onDisable={() =>
                        fireAndForget(disableWebhook(), 'worker-webhook-off')
                      }
                      onCopy={(url) =>
                        fireAndForget(copyWebhook(url), 'worker-webhook-copy')
                      }
                      onDone={() => setShownUrl(undefined)}
                    />
                  )}
                </Show>
                <Show
                  when={
                    ownsSender() && sendLimit.isSuccess ? sendLimit.data : null
                  }
                >
                  {(limit) => (
                    <WorkerSendLimit
                      sendLimit={limit()}
                      busy={sendLimitBusy()}
                      failed={sendLimitFailed()}
                      saved={sendLimitSaved()}
                      onSave={(value) =>
                        fireAndForget(saveSendLimit(value), 'worker-send-limit')
                      }
                    />
                  )}
                </Show>
                <Show when={!needsConsent()}>
                  <WorkerCode
                    source={current().source}
                    label={current().name}
                  />
                </Show>
                <Show
                  when={!props.embedded}
                  fallback={
                    <section
                      class="flex min-w-0 flex-col gap-2"
                      aria-labelledby="worker-runs-heading"
                    >
                      <h3
                        id="worker-runs-heading"
                        class="text-sm font-medium text-ink"
                      >
                        {t('workers.tabRuns')}
                      </h3>
                      {runList(current)}
                    </section>
                  }
                >
                  <TabSelector.Root
                    value={tab()}
                    onChange={(value) => setTab(value as 'runs' | 'versions')}
                    class="flex min-w-0 flex-col gap-2"
                  >
                    <TabSelector>
                      <TabSelector.List aria-label={current().name}>
                        <TabSelector.Tab value="runs">
                          {t('workers.tabRuns')}
                        </TabSelector.Tab>
                        <TabSelector.Tab value="versions">
                          {t('workers.tabVersions')}
                        </TabSelector.Tab>
                      </TabSelector.List>
                    </TabSelector>
                    <TabSelector.Panel value="runs" class="min-w-0">
                      {runList(current)}
                    </TabSelector.Panel>
                    <TabSelector.Panel value="versions" class="min-w-0">
                      <Show when={inProject()}>
                        <p
                          class="px-3 py-2 text-xs text-ink-muted"
                          data-testid="versions-in-project"
                        >
                          {t('workers.versionsInProject')}
                        </p>
                      </Show>
                      <WorkerVersions
                        workerId={props.workerId}
                        focused={props.focusedVersion}
                        versions={versions.data ?? []}
                        canRestore={canEdit() && !inProject()}
                        restoring={restoring()}
                        failed={restoreFailed() || versions.isError}
                        onRestore={(version) =>
                          fireAndForget(restore(version), 'worker-restore')
                        }
                      />
                    </TabSelector.Panel>
                  </TabSelector.Root>
                </Show>
              </div>
            </>
          )}
        </Match>
      </Switch>
    </div>
  );
}
