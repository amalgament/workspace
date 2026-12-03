import { t } from '@app/lib/i18n';
import { globalSplitManager } from '@app/signal/splitLayout';
import { globalRemoveFromSplitHistory } from '@components/app/split-layout/layoutUtils';
import { LoadingSpinner } from '@core/component/LoadingSpinner';
import { toast } from '@core/component/Toast/Toast';
import {
  enableAppPublishing,
  isFeatureEnabled,
} from '@core/constant/featureFlags';
import { fireAndForget } from '@core/util/fireAndForget';
import { ThrownResultError } from '@core/util/result';
import {
  consentToApp,
  restoreAppVersion,
  setAppSharing,
  trashApp,
  useAppQuery,
  useAppVersionsQuery,
} from '@queries/storage/apps';
import type { AppSharing } from '@service-storage/generated/schemas/appSharing';
import { Button } from '@ui/components/Button';
import { ConfirmDialog } from '@ui/components/ConfirmDialog';
import {
  createEffect,
  createMemo,
  createSignal,
  Match,
  on,
  Show,
  Switch,
} from 'solid-js';
import { AppConsent } from '../components/app-consent';
import { AppCrashed } from '../components/app-crashed';
import {
  AppDataWaiting,
  AppSharingSelect,
  waitingTexts,
} from '../components/app-sharing';
import { HostPromptBar } from '../components/host-prompt';
import { restoreFailure, VersionHistory } from '../components/version-history';
import { type BridgeHandlers, createBridge } from '../core/bridge';
import type { HostPrompts } from '../core/host-prompts';
import { type AppManifest, NOTHING } from '../core/manifest';
import { AppFrame } from './app-frame';
import { AppPublish } from './app-publish';

/**
 * An app: its current version running in a sandboxed frame, with a bar for
 * the version history and asking AI for a change. If the app's code fails,
 * the frame gives way to a plain error with ways back. For a viewer who did
 * not write the current version, a card listing what it reads and changes
 * comes first; nothing of the app runs until they allow it.
 */
export function AppView(props: {
  appId: string;
  handlers: BridgeHandlers;
  /** Where saves and prints the app asks for wait for the person. */
  prompts?: HostPrompts;
  onAskAi: (app: { id: string; name: string }) => void;
}) {
  const query = useAppQuery(() => props.appId);
  const app = () => (query.isSuccess ? query.data : undefined);
  const [historyOpen, setHistoryOpen] = createSignal(false);
  const [crash, setCrash] = createSignal<string>();
  const [run, setRun] = createSignal(0);
  const [restoring, setRestoring] = createSignal<number>();
  const [restoreFailed, setRestoreFailed] = createSignal<string>();
  const versions = useAppVersionsQuery(() => props.appId, historyOpen);
  const canEdit = () => {
    const access = app()?.access;
    return access === 'edit' || access === 'owner';
  };
  // Only the owner of a team's app chooses who else can use or edit it.
  const canShare = () => app()?.access === 'owner' && !!app()?.teamId;
  // Only the owner opens the app to visitors outside the workspace.
  const canPublish = () =>
    isFeatureEnabled(enableAppPublishing) && app()?.access === 'owner';
  // Only the owner moves the app to the trash, as with any item.
  const canTrash = () => app()?.access === 'owner';
  const [trashOpen, setTrashOpen] = createSignal(false);
  const [trashing, setTrashing] = createSignal(false);
  const [sharing, setSharing] = createSignal(false);
  const [sharingFailed, setSharingFailed] = createSignal(false);
  const [unshared, setUnshared] = createSignal(false);
  const otherTeam = () =>
    query.error instanceof ThrownResultError &&
    query.error.errors.some(
      (error) => 'refusal' in error && error.refusal === 'other_team'
    );
  const [declined, setDeclined] = createSignal(false);
  const [allowing, setAllowing] = createSignal(false);
  const [consentFailed, setConsentFailed] = createSignal(false);
  // A new version or a fresh run gets a new bridge, with fresh limits, held
  // to that version's manifest.
  const version = () => app()?.version;
  const bridge = createMemo(
    on([version, run], () => {
      const manifest = app()?.manifest ?? NOTHING;
      return createBridge({ handlers: props.handlers, manifest });
    })
  );
  // A new version, such as an AI fix, gets a fresh run and a fresh choice.
  createEffect(
    on(
      version,
      () => {
        setCrash(undefined);
        setDeclined(false);
      },
      { defer: true }
    )
  );
  async function allow(target: number) {
    setAllowing(true);
    setConsentFailed(false);
    const allowed = await consentToApp(props.appId, target);
    setAllowing(false);
    if (allowed.isErr()) setConsentFailed(true);
    else setDeclined(false);
  }
  async function share(target: AppSharing) {
    setSharing(true);
    setSharingFailed(false);
    const shared = await setAppSharing(props.appId, target);
    setSharing(false);
    if (shared.isErr()) {
      setSharingFailed(true);
      return;
    }
    setUnshared(target === 'private');
  }
  async function trash() {
    setTrashing(true);
    const trashed = await trashApp(props.appId);
    setTrashing(false);
    if (trashed.isErr()) {
      toast.failure(t('apps.trashFailed'));
      return;
    }
    setTrashOpen(false);
    // Every split showing the app leaves it, as after any delete.
    const manager = globalSplitManager();
    if (manager) {
      globalRemoveFromSplitHistory(
        manager,
        (entry) => entry.type === 'app' && entry.id === props.appId
      );
    }
  }
  const askAi = () => {
    const current = app();
    if (current) props.onAskAi({ id: current.id, name: current.name });
  };
  const reload = () => {
    setCrash(undefined);
    setRun((count) => count + 1);
  };

  async function restore(target: number) {
    setRestoring(target);
    setRestoreFailed(undefined);
    const restored = await restoreAppVersion(props.appId, target);
    setRestoring(undefined);
    if (restored.isErr()) {
      setRestoreFailed(restoreFailure(restored.error));
      return;
    }
    setCrash(undefined);
  }

  return (
    <div class="flex h-full min-h-0 flex-col bg-canvas-base touch:pt-(--mobile-content-inset-top) touch:pb-(--mobile-content-inset-bottom)">
      <Switch>
        <Match when={query.isPending}>
          <div
            class="flex h-full items-center justify-center"
            aria-label={t('apps.loading')}
          >
            <LoadingSpinner />
          </div>
        </Match>
        <Match when={query.isError && !app()}>
          <div class="flex flex-col items-center gap-3 p-8 text-sm text-ink-muted">
            <p role="alert">
              {otherTeam() ? t('apps.otherTeam') : t('apps.loadFailed')}
            </p>
            <Button
              variant="secondary"
              size="sm"
              onClick={() => fireAndForget(query.refetch(), 'app-reload')}
            >
              {t('apps.retry')}
            </Button>
          </div>
        </Match>
        <Match when={app()}>
          {(current) => (
            <>
              <div class="flex flex-wrap items-center justify-end gap-2 border-b border-edge-muted px-3 py-1.5">
                <Show when={!canEdit()}>
                  <p class="mr-auto min-w-0 truncate text-xs text-ink-muted">
                    {t('apps.readOnly')}
                  </p>
                </Show>
                <Show when={canShare()}>
                  <AppSharingSelect
                    value={current().sharing}
                    saving={sharing()}
                    failed={sharingFailed()}
                    manifest={
                      (current().manifest as AppManifest | undefined) ?? NOTHING
                    }
                    shared={current().sharedData}
                    sharedChannels={current().sharedChannels}
                    unshared={unshared()}
                    onChange={(target) =>
                      fireAndForget(share(target), 'app-sharing')
                    }
                  />
                </Show>
                <Show when={canPublish()}>
                  <AppPublish app={current()} />
                </Show>
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => setHistoryOpen((open) => !open)}
                >
                  {t('apps.history')}
                </Button>
                <Show when={canTrash()}>
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={() => setTrashOpen(true)}
                  >
                    {t('apps.moveToTrash')}
                  </Button>
                  <ConfirmDialog
                    open={trashOpen()}
                    onOpenChange={setTrashOpen}
                    title={t('apps.trashTitle')}
                    body={t('apps.trashBody')}
                    confirmLabel={t('apps.moveToTrash')}
                    tone="danger"
                    pending={trashing()}
                    onConfirm={() => fireAndForget(trash(), 'app-trash')}
                  />
                </Show>
                <Show when={canEdit()}>
                  <Button variant="secondary" size="sm" onClick={askAi}>
                    {t('apps.askAi')}
                  </Button>
                </Show>
              </div>
              <Show when={waitingTexts(current().sharedData).length > 0}>
                <div class="border-b border-edge-muted px-3 py-1.5">
                  <AppDataWaiting shared={current().sharedData} />
                </div>
              </Show>
              <div class="flex min-h-0 flex-1">
                <div class="min-w-0 flex-1">
                  <Show
                    when={current().consented}
                    fallback={
                      <AppConsent
                        name={current().name}
                        manifest={current().manifest ?? NOTHING}
                        declined={declined()}
                        allowing={allowing()}
                        failed={consentFailed()}
                        onAllow={() =>
                          fireAndForget(allow(current().version), 'app-consent')
                        }
                        onCancel={() => setDeclined(true)}
                      />
                    }
                  >
                    <Show
                      when={crash()}
                      fallback={
                        <Show keyed when={`${current().version}:${run()}`}>
                          <div class="flex h-full flex-col">
                            <Show when={props.prompts}>
                              {(prompts) => (
                                <HostPromptBar
                                  app={current().name}
                                  prompts={prompts()}
                                />
                              )}
                            </Show>
                            <div class="min-h-0 flex-1">
                              <AppFrame
                                title={current().name}
                                source={{
                                  html: current().source.html ?? '',
                                  css: current().source.css ?? '',
                                  js: current().source.js ?? '',
                                }}
                                imageHosts={
                                  (
                                    current().manifest as
                                      | AppManifest
                                      | undefined
                                  )?.imageHosts ?? []
                                }
                                bridge={bridge()}
                                onError={setCrash}
                              />
                            </div>
                          </div>
                        </Show>
                      }
                    >
                      {(message) => (
                        <AppCrashed
                          message={message()}
                          onReload={reload}
                          onOpenHistory={() => setHistoryOpen(true)}
                          onAskAi={canEdit() ? askAi : undefined}
                        />
                      )}
                    </Show>
                  </Show>
                </div>
                <Show when={historyOpen()}>
                  <VersionHistory
                    versions={versions.data ?? []}
                    canRestore={canEdit()}
                    restoring={restoring()}
                    failed={
                      restoreFailed() ??
                      (versions.isError ? t('apps.historyFailed') : undefined)
                    }
                    onRestore={(version) =>
                      fireAndForget(restore(version), 'app-restore')
                    }
                    onClose={() => setHistoryOpen(false)}
                  />
                </Show>
              </div>
            </>
          )}
        </Match>
      </Switch>
    </div>
  );
}
