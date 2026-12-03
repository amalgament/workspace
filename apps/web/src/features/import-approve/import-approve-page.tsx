import { useIsAuthenticated } from '@core/auth';
import { LoadingBlock } from '@core/component/LoadingBlock';
import { fireAndForget } from '@core/util/fireAndForget';
import { setPostLoginRedirect } from '@core/util/postLoginRedirect';
import {
  useApproveWorkspaceImportMutation,
  useWorkspaceImportReportQuery,
} from '@queries/import';
import type { WorkspaceImportSource } from '@service-cognition/import';
import { useNavigate } from '@solidjs/router';
import { Button } from '@ui';
import {
  createEffect,
  createMemo,
  createSignal,
  For,
  Match,
  on,
  Show,
  Switch,
} from 'solid-js';

/** The sources whose imports are planned first, then approved here. */
const REVIEWED = {
  notion: 'Notion',
  linear: 'Linear',
  jira: 'Jira',
  hubspot: 'HubSpot',
  pipedrive: 'Pipedrive',
  attio: 'Attio',
  salesforce: 'Salesforce',
  close: 'Close',
  gohighlevel: 'GoHighLevel',
} as const satisfies Partial<Record<WorkspaceImportSource, string>>;

type ReviewedSource = keyof typeof REVIEWED;

function isReviewed(source: string): source is ReviewedSource {
  return Object.hasOwn(REVIEWED, source);
}

/**
 * Where a person approves an import an agent planned: signed in as
 * themselves, they see what the plan copies and approve it. An agent can
 * only send them here; it can never approve.
 */
export function ImportApprovePage(props: { source: string }) {
  const navigate = useNavigate();
  const isAuthenticated = useIsAuthenticated();
  createEffect(
    on(isAuthenticated, (authenticated) => {
      if (authenticated !== false) return;
      setPostLoginRedirect(window.location.href);
      navigate('/login', { replace: true });
    })
  );
  return (
    <Switch fallback={<LoadingBlock />}>
      <Match when={isAuthenticated() !== true}>
        <LoadingBlock />
      </Match>
      <Match when={!isReviewed(props.source)}>
        <Notice
          title="Nothing to approve"
          body="This link does not name an import. Ask the agent for a new link."
        />
      </Match>
      <Match when={isReviewed(props.source) && props.source}>
        {(source) => <ApprovePlan source={source() as ReviewedSource} />}
      </Match>
    </Switch>
  );
}

function ApprovePlan(props: { source: ReviewedSource }) {
  const report = useWorkspaceImportReportQuery(() => props.source);
  const approve = useApproveWorkspaceImportMutation(() => props.source);
  const name = () => REVIEWED[props.source];
  const ready = () =>
    report.data?.status === 'ready' && report.data.oneClick !== true;
  // The plan on screen now, read only once the query has data so this
  // never suspends the page.
  const currentPlan = () =>
    report.isSuccess && report.data.status === 'ready'
      ? (report.data.planId ?? undefined)
      : undefined;
  // The first plan the person was shown stays the one they approve; a plan
  // re-staged while the page is open is flagged, never swapped in silently.
  const firstPlan = createMemo<string | undefined>(
    (first) => first ?? currentPlan()
  );
  const [accepted, setAccepted] = createSignal<string>();
  const shownPlan = () => accepted() ?? firstPlan();
  const changed = () =>
    shownPlan() !== undefined &&
    currentPlan() !== undefined &&
    currentPlan() !== shownPlan();
  const choices = () => report.data?.crmChoices ?? undefined;
  const counts = () => {
    const data = report.data;
    if (!data) return '';
    const parts =
      data.contacts || data.companies || data.deals || data.pipelines
        ? [
            `${data.contacts} contacts`,
            `${data.companies} companies`,
            `${data.deals} deals`,
            `${data.pipelines} pipelines`,
          ]
        : [
            `${data.pages} pages`,
            `${data.issues} issues`,
            `${data.projects} projects`,
          ];
    return parts.join(', ');
  };
  // A long plan (many custom fields, warnings) is taller than the window;
  // the page scrolls so the Approve button is always reachable.
  return (
    <div class="size-full overflow-y-auto">
      <div class="flex min-h-full items-center justify-center p-8">
        <div class="flex w-full max-w-md flex-col gap-4">
          <h1 class="text-lg font-medium text-ink">
            Approve the {name()} import
          </h1>
          <Switch fallback={<LoadingBlock />}>
            <Match when={approve.isSuccess}>
              <p class="text-sm text-ink">
                Approved. The import is running; you can close this tab.
              </p>
            </Match>
            <Match when={report.isError}>
              <p class="text-sm text-ink-muted">
                The plan could not be read. Try again in a moment.
              </p>
            </Match>
            <Match when={report.data && !ready()}>
              <p class="text-sm text-ink-muted">
                No {name()} plan is waiting for approval. Ask the agent to plan
                the import first.
              </p>
            </Match>
            <Match when={ready()}>
              <p class="text-sm text-ink-muted">
                The plan copies {counts()}. Nothing has been written yet; it is
                written once you approve.
              </p>
              <Show when={choices()}>
                {(chosen) => (
                  <ul class="list-disc pl-5 text-sm text-ink-muted">
                    <li>
                      <Show
                        when={chosen().customFields.length > 0}
                        fallback="No custom fields are copied."
                      >
                        Custom fields copied: {chosen().customFields.join(', ')}
                        .
                      </Show>
                    </li>
                    <li>
                      {chosen().notesAndTasks
                        ? 'Notes and tasks are copied.'
                        : 'Notes and tasks are not copied.'}
                    </li>
                  </ul>
                )}
              </Show>
              <Show when={(report.data?.warnings?.length ?? 0) > 0}>
                <ul class="list-disc pl-5 text-xs text-ink-muted">
                  <For each={report.data?.warnings ?? []}>
                    {(warning) => <li>{warning}</li>}
                  </For>
                </ul>
              </Show>
              <Show when={changed()}>
                <p class="text-sm text-ink">
                  The plan changed since you opened this page. The counts and
                  choices above are the new plan; review them before approving.
                </p>
                <Button
                  variant="secondary"
                  onClick={() => setAccepted(currentPlan())}
                >
                  I've reviewed the new plan
                </Button>
              </Show>
              <Show when={approve.isError}>
                <p class="text-sm text-ink-muted">
                  It could not be approved. The plan may have changed; reload
                  this page to review it again.
                </p>
              </Show>
              <Button
                disabled={approve.isPending || changed() || !shownPlan()}
                onClick={() => {
                  const plan = shownPlan();
                  if (!plan) return;
                  fireAndForget(approve.mutateAsync(plan), 'import-approve');
                }}
              >
                {approve.isPending ? 'Approving…' : 'Approve and import'}
              </Button>
            </Match>
          </Switch>
        </div>
      </div>
    </div>
  );
}

function Notice(props: { title: string; body: string }) {
  return (
    <div class="size-full flex items-center justify-center p-8">
      <div class="flex max-w-sm flex-col items-center gap-3 text-center">
        <h1 class="text-lg font-medium text-ink">{props.title}</h1>
        <p class="text-sm text-ink-muted">{props.body}</p>
      </div>
    </div>
  );
}
