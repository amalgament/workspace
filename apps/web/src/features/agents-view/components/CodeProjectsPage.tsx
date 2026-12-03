import { WorkerView } from '@app/features/block-worker/views/worker-view';
import { formatLocale, t } from '@app/lib/i18n';
import { toast } from '@core/component/Toast/Toast';
import { fireAndForget } from '@core/util/fireAndForget';
import { queryClient } from '@queries/client';
import {
  useCodeProjectDraftsQuery,
  useCodeProjectFileQuery,
  useCodeProjectFilesQuery,
  useCodeProjectHistoryQuery,
  useCodeProjectRunStateQuery,
  useCodeProjectsQuery,
} from '@queries/code-projects/code-projects';
import { invalidateWorker } from '@queries/workers/workers';
import {
  type CodeProject,
  codeProjectsClient,
} from '@service-agent-harness/code-projects';
import { Button } from '@ui/components/Button';
import { confirmDialog } from '@ui/components/ConfirmDialog';
import { createSignal, For, Match, Show, Switch } from 'solid-js';

type ProjectTab = 'run' | 'files' | 'versions' | 'drafts';

/** A project that runs on its own opens on Run; the others have no Run. */
const tabsFor = (kind: CodeProject['kind']): readonly ProjectTab[] =>
  kind === 'worker'
    ? ['run', 'files', 'versions', 'drafts']
    : ['files', 'versions', 'drafts'];

type FileEntry = { path: string; directory: boolean };

function fileEntries(value: unknown): FileEntry[] {
  const items = Array.isArray(value)
    ? value
    : value &&
        typeof value === 'object' &&
        'entries' in value &&
        Array.isArray(value.entries)
      ? value.entries
      : value &&
          typeof value === 'object' &&
          'tree' in value &&
          Array.isArray(value.tree)
        ? value.tree
        : [];
  return items.flatMap((item: unknown) => {
    if (
      !item ||
      typeof item !== 'object' ||
      !('path' in item) ||
      typeof item.path !== 'string'
    )
      return [];
    const directory =
      'type' in item && (item.type === 'tree' || item.type === 'directory');
    return [{ path: item.path, directory }];
  });
}

const kindLabel = (kind: CodeProject['kind']) => {
  switch (kind) {
    case 'worker':
      return t('codeProjects.workerKind');
    case 'internal_app':
      return t('codeProjects.internalAppKind');
    case 'external_app':
      return t('codeProjects.externalAppKind');
    case 'site':
      return t('codeProjects.siteKind');
  }
};

/**
 * A read-only project browser with a deliberate, human-initiated restore. A
 * project that runs on its own also has Run: its input, last result, run
 * history and consent card, or the reason its newest version can't run yet.
 */
export function CodeProjectsPage(props: {
  onAskAi: (project: CodeProject) => void;
}) {
  const projects = useCodeProjectsQuery();
  const [projectId, setProjectId] = createSignal<string>();
  const [tab, setTab] = createSignal<ProjectTab>('files');
  const [reference, setReference] = createSignal<string>();
  const [folder, setFolder] = createSignal<string>();
  const [file, setFile] = createSignal<string>();
  const [busy, setBusy] = createSignal(false);
  const files = useCodeProjectFilesQuery(projectId, reference, folder);
  const content = useCodeProjectFileQuery(projectId, file, reference);
  const history = useCodeProjectHistoryQuery(projectId);
  const drafts = useCodeProjectDraftsQuery(projectId);
  const projectData = () => (projects.isSuccess ? projects.data : undefined);
  const fileData = () => (files.isSuccess ? files.data : undefined);
  const contentData = () => (content.isSuccess ? content.data : undefined);
  const historyData = () => (history.isSuccess ? history.data : undefined);
  const draftData = () => (drafts.isSuccess ? drafts.data : undefined);
  const selected = () =>
    projectData()?.find((project) => project.id === projectId());
  const runState = useCodeProjectRunStateQuery(
    projectId,
    () => selected()?.kind === 'worker'
  );
  const runStateData = () => (runState.isSuccess ? runState.data : undefined);

  /** The app this project runs as shows its new version after a change. */
  function refreshRunningApp() {
    const workerId = runStateData()?.worker_id;
    if (workerId) invalidateWorker(workerId);
  }

  function selectProject(project: CodeProject) {
    setProjectId(project.id);
    setReference(undefined);
    setFolder(undefined);
    setFile(undefined);
    setTab(tabsFor(project.kind)[0]);
  }

  async function restore(sha: string) {
    const project = selected();
    if (!project?.head_sha) {
      toast.alert(t('codeProjects.noCurrentVersion'));
      return;
    }
    const confirmed = await confirmDialog({
      title: t('codeProjects.restore'),
      body: t('codeProjects.restoreConfirm'),
      confirmLabel: t('codeProjects.restore'),
      cancelLabel: t('common.cancel'),
    });
    if (!confirmed) return;
    setBusy(true);
    const result = await codeProjectsClient.restore(
      project.id,
      sha,
      project.head_sha,
      t('codeProjects.restoreMessage')
    );
    setBusy(false);
    if (result.isErr()) {
      toast.alert(t('codeProjects.restoreFailed'));
      return;
    }
    await queryClient.invalidateQueries({ queryKey: ['code-projects'] });
    refreshRunningApp();
    setReference(undefined);
    setFolder(undefined);
    setFile(undefined);
    toast.success(t('codeProjects.restored'));
  }

  async function createDraft() {
    const project = selected();
    if (!project) return;
    setBusy(true);
    const result = await codeProjectsClient.createDraft(project.id);
    setBusy(false);
    if (result.isErr()) {
      toast.alert(t('codeProjects.draftFailed'));
      return;
    }
    await queryClient.invalidateQueries({
      queryKey: ['code-projects', project.id, 'drafts'],
    });
    setReference(result.value.branch);
    setFolder(undefined);
    setFile(undefined);
    setTab('files');
  }

  async function finishDraft(
    draft: { branch: string; base_sha: string; head_sha?: string | null },
    action: 'merge' | 'drop'
  ) {
    const project = selected();
    if (!project) return;
    const branch = draft.branch;
    // The version this list showed. If the draft changed since, the server
    // refuses and the list reloads with what is there now.
    const shown = draft.head_sha ?? draft.base_sha;
    const confirmed = await confirmDialog({
      title: t(
        action === 'merge'
          ? 'codeProjects.mergeDraft'
          : 'codeProjects.dropDraft'
      ),
      body: t(
        action === 'merge'
          ? 'codeProjects.mergeDraftConfirm'
          : 'codeProjects.dropDraftConfirm'
      ),
      confirmLabel: t(
        action === 'merge'
          ? 'codeProjects.mergeDraft'
          : 'codeProjects.dropDraft'
      ),
      cancelLabel: t('common.cancel'),
    });
    if (!confirmed) return;
    setBusy(true);
    const result =
      action === 'merge'
        ? await codeProjectsClient.mergeDraft(project.id, branch, shown)
        : await codeProjectsClient.dropDraft(project.id, branch);
    setBusy(false);
    if (result.isErr()) {
      // Reload the drafts, so a draft that changed shows as it is now.
      await queryClient.invalidateQueries({
        queryKey: ['code-projects', project.id],
      });
      toast.alert(
        t(
          action === 'merge'
            ? 'codeProjects.mergeDraftFailed'
            : 'codeProjects.dropDraftFailed'
        )
      );
      return;
    }
    await queryClient.invalidateQueries({ queryKey: ['code-projects'] });
    if (action === 'merge') refreshRunningApp();
    if (reference() === branch) {
      setReference(undefined);
      setFolder(undefined);
      setFile(undefined);
    }
    toast.success(
      t(
        action === 'merge'
          ? 'codeProjects.mergedDraft'
          : 'codeProjects.droppedDraft'
      )
    );
  }

  return (
    <section class="flex h-full min-h-0 flex-col text-ink">
      <div class="flex items-center justify-between gap-3 border-b border-edge-muted px-5 py-3">
        <Show
          when={selected()}
          fallback={
            <h2 class="text-lg font-semibold">{t('codeProjects.title')}</h2>
          }
        >
          {(project) => (
            <div class="min-w-0">
              <Button
                variant="ghost"
                size="sm"
                onClick={() => setProjectId(undefined)}
              >
                {t('codeProjects.backToProjects')}
              </Button>
              <h2 class="truncate text-lg font-semibold">{project().name}</h2>
            </div>
          )}
        </Show>
        <Show when={selected()}>
          {(project) => (
            <Button
              variant="secondary"
              size="sm"
              onClick={() => props.onAskAi(project())}
            >
              {t('codeProjects.askAi')}
            </Button>
          )}
        </Show>
      </div>
      <div class="min-h-0 flex-1 overflow-y-auto p-5">
        <Show
          when={selected()}
          fallback={
            <Switch>
              <Match when={projects.isPending}>
                <p role="status">{t('codeProjects.loading')}</p>
              </Match>
              <Match when={projects.isError}>
                <p role="alert">{t('codeProjects.loadFailed')}</p>
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() =>
                    fireAndForget(projects.refetch(), 'code-projects-retry')
                  }
                >
                  {t('codeProjects.retry')}
                </Button>
              </Match>
              <Match when={projectData()?.length === 0}>
                <p class="text-sm text-ink-muted">{t('codeProjects.empty')}</p>
              </Match>
              <Match when={projectData()}>
                <ul class="divide-y divide-edge-muted">
                  <For each={projectData()}>
                    {(project) => (
                      <li>
                        <button
                          type="button"
                          class="flex w-full items-center justify-between gap-3 py-3 text-left hover:text-ink-muted"
                          onClick={() => selectProject(project)}
                        >
                          <span class="truncate font-medium">
                            {project.name}
                          </span>
                          <span class="shrink-0 text-xs text-ink-muted">
                            {kindLabel(project.kind)}
                          </span>
                        </button>
                      </li>
                    )}
                  </For>
                </ul>
              </Match>
            </Switch>
          }
        >
          {(project) => (
            <>
              <div class="mb-4 flex flex-wrap items-center gap-2 border-b border-edge-muted pb-3">
                <For each={tabsFor(project().kind)}>
                  {(item) => (
                    <Button
                      variant={tab() === item ? 'secondary' : 'ghost'}
                      size="sm"
                      onClick={() => setTab(item)}
                    >
                      {t(`codeProjects.${item}`)}
                    </Button>
                  )}
                </For>
                <Show when={reference()}>
                  <span class="ml-auto text-xs text-ink-muted">
                    {t(
                      reference()?.startsWith('draft/')
                        ? 'codeProjects.drafts'
                        : 'codeProjects.versions'
                    )}
                  </span>
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={() => {
                      setReference(undefined);
                      setFolder(undefined);
                      setFile(undefined);
                    }}
                  >
                    {t('codeProjects.current')}
                  </Button>
                </Show>
              </div>
              <Switch>
                <Match when={tab() === 'run'}>
                  <div
                    class="flex min-w-0 flex-col gap-4"
                    data-testid="run-tab"
                  >
                    <Switch>
                      <Match when={runState.isPending}>
                        <p role="status">{t('codeProjects.loading')}</p>
                      </Match>
                      <Match when={runState.isError}>
                        <p role="alert">{t('codeProjects.runStateFailed')}</p>
                        <div>
                          <Button
                            variant="secondary"
                            size="sm"
                            onClick={() =>
                              fireAndForget(
                                runState.refetch(),
                                'code-project-run-state-retry'
                              )
                            }
                          >
                            {t('codeProjects.retry')}
                          </Button>
                        </div>
                      </Match>
                      <Match when={runStateData()}>
                        {(state) => (
                          <>
                            <Show when={state().cant_run_reason}>
                              {(reason) => (
                                <div
                                  role="status"
                                  class="rounded-md border border-edge-muted bg-surface px-3 py-2 text-sm text-ink"
                                  data-testid="cant-run"
                                >
                                  <p>
                                    {t('codeProjects.cantRun', {
                                      reason: reason(),
                                    })}
                                  </p>
                                  <Show when={state().worker_id}>
                                    <p class="mt-1 text-ink-muted">
                                      {t('codeProjects.runsLastWorking')}
                                    </p>
                                  </Show>
                                </div>
                              )}
                            </Show>
                            <Show
                              when={state().worker_id}
                              fallback={
                                <Show when={!state().cant_run_reason}>
                                  <p class="text-sm text-ink-muted">
                                    {t('codeProjects.notReady')}
                                  </p>
                                </Show>
                              }
                            >
                              {(workerId) => (
                                <WorkerView workerId={workerId()} embedded />
                              )}
                            </Show>
                          </>
                        )}
                      </Match>
                    </Switch>
                  </div>
                </Match>
                <Match when={tab() === 'files'}>
                  <Show when={folder() && !file()}>
                    <Button
                      variant="ghost"
                      size="sm"
                      onClick={() =>
                        setFolder(
                          folder()?.split('/').slice(0, -1).join('/') ||
                            undefined
                        )
                      }
                    >
                      {t('codeProjects.backToFiles')}
                    </Button>
                  </Show>
                  <Show
                    when={file()}
                    fallback={
                      <Switch>
                        <Match when={files.isPending}>
                          <p role="status">{t('codeProjects.loading')}</p>
                        </Match>
                        <Match when={files.isError}>
                          <p role="alert">{t('codeProjects.listFailed')}</p>
                        </Match>
                        <Match
                          when={
                            fileData() && fileEntries(fileData()).length === 0
                          }
                        >
                          <p class="text-sm text-ink-muted">
                            {t('codeProjects.noFiles')}
                          </p>
                        </Match>
                        <Match when={fileData()}>
                          <ul class="divide-y divide-edge-muted">
                            <For each={fileEntries(fileData())}>
                              {(entry) => (
                                <li>
                                  <button
                                    type="button"
                                    class="w-full py-2 text-left text-sm"
                                    onClick={() =>
                                      entry.directory
                                        ? setFolder(entry.path)
                                        : setFile(entry.path)
                                    }
                                  >
                                    {entry.path}
                                  </button>
                                </li>
                              )}
                            </For>
                          </ul>
                        </Match>
                      </Switch>
                    }
                  >
                    {(path) => (
                      <>
                        <Button
                          variant="ghost"
                          size="sm"
                          onClick={() => setFile(undefined)}
                        >
                          {t('codeProjects.backToFiles')}
                        </Button>
                        <h3 class="my-3 break-all text-sm font-medium">
                          {path()}
                        </h3>
                        <Switch>
                          <Match when={content.isPending}>
                            <p role="status">{t('codeProjects.loading')}</p>
                          </Match>
                          <Match when={content.isError}>
                            <p role="alert">{t('codeProjects.fileFailed')}</p>
                          </Match>
                          <Match
                            when={contentData()?.[0]?.encoding === 'base64'}
                          >
                            <p>{t('codeProjects.binaryFile')}</p>
                          </Match>
                          <Match when={contentData()}>
                            <pre class="overflow-x-auto rounded-md border border-edge-muted bg-surface p-4 text-xs whitespace-pre">
                              {contentData()?.[0]?.content ?? ''}
                            </pre>
                          </Match>
                        </Switch>
                      </>
                    )}
                  </Show>
                </Match>
                <Match when={tab() === 'versions'}>
                  <Switch>
                    <Match when={history.isPending}>
                      <p role="status">{t('codeProjects.loading')}</p>
                    </Match>
                    <Match when={history.isError}>
                      <p role="alert">{t('codeProjects.listFailed')}</p>
                    </Match>
                    <Match when={historyData()?.length === 0}>
                      <p class="text-sm text-ink-muted">
                        {t('codeProjects.noVersions')}
                      </p>
                    </Match>
                    <Match when={historyData()}>
                      <ul class="divide-y divide-edge-muted">
                        <For each={historyData()}>
                          {(version) => (
                            <li class="flex flex-wrap items-center gap-3 py-3">
                              <div class="min-w-0 flex-1">
                                <p class="truncate text-sm font-medium">
                                  {version.message}
                                </p>
                                <p class="text-xs text-ink-muted">
                                  {new Date(version.created_at).toLocaleString(
                                    formatLocale()
                                  )}
                                </p>
                              </div>
                              <Button
                                variant="ghost"
                                size="sm"
                                onClick={() => {
                                  setReference(version.sha);
                                  setFolder(undefined);
                                  setFile(undefined);
                                  setTab('files');
                                }}
                              >
                                {t('codeProjects.files')}
                              </Button>
                              {/* This list is the current version's own
                                  history, so a version made in a draft and
                                  then used is restorable too. */}
                              <Show when={version.sha !== project().head_sha}>
                                <Button
                                  variant="secondary"
                                  size="sm"
                                  disabled={busy()}
                                  onClick={() =>
                                    fireAndForget(
                                      restore(version.sha),
                                      'code-project-restore'
                                    )
                                  }
                                >
                                  {t('codeProjects.restore')}
                                </Button>
                              </Show>
                            </li>
                          )}
                        </For>
                      </ul>
                    </Match>
                  </Switch>
                </Match>
                <Match when={tab() === 'drafts'}>
                  <div class="mb-3">
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled={busy()}
                      onClick={() =>
                        fireAndForget(createDraft(), 'code-project-draft')
                      }
                    >
                      {t('codeProjects.newDraft')}
                    </Button>
                  </div>
                  <Switch>
                    <Match when={drafts.isPending}>
                      <p role="status">{t('codeProjects.loading')}</p>
                    </Match>
                    <Match when={drafts.isError}>
                      <p role="alert">{t('codeProjects.listFailed')}</p>
                    </Match>
                    <Match when={draftData()?.length === 0}>
                      <p class="text-sm text-ink-muted">
                        {t('codeProjects.noDrafts')}
                      </p>
                    </Match>
                    <Match when={draftData()}>
                      <ul class="divide-y divide-edge-muted">
                        <For each={draftData()}>
                          {(draft) => (
                            <li class="flex flex-wrap items-center gap-2">
                              <button
                                type="button"
                                class="min-w-0 flex-1 py-3 text-left text-sm"
                                onClick={() => {
                                  setReference(draft.branch);
                                  setFolder(undefined);
                                  setFile(undefined);
                                  setTab('files');
                                }}
                              >
                                {t('codeProjects.draftName', {
                                  id: draft.branch.replace('draft/', ''),
                                })}
                              </button>
                              <Button
                                variant="secondary"
                                size="sm"
                                disabled={busy()}
                                onClick={() =>
                                  fireAndForget(
                                    finishDraft(draft, 'merge'),
                                    'code-project-merge-draft'
                                  )
                                }
                              >
                                {t('codeProjects.mergeDraft')}
                              </Button>
                              <Button
                                variant="ghost"
                                size="sm"
                                disabled={busy()}
                                onClick={() =>
                                  fireAndForget(
                                    finishDraft(draft, 'drop'),
                                    'code-project-drop-draft'
                                  )
                                }
                              >
                                {t('codeProjects.dropDraft')}
                              </Button>
                            </li>
                          )}
                        </For>
                      </ul>
                    </Match>
                  </Switch>
                </Match>
              </Switch>
            </>
          )}
        </Show>
      </div>
    </section>
  );
}
