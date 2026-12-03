import { t } from '@app/lib/i18n';
import { LoadingSpinner } from '@core/component/LoadingSpinner';
import { fireAndForget } from '@core/util/fireAndForget';
import { ThrownResultError } from '@core/util/result';
import {
  updateDashboard,
  useDashboardQuery,
} from '@queries/storage/dashboards';
import { Button } from '@ui/components/Button';
import { createSignal, For, Match, Show, Switch } from 'solid-js';
import { v7 as uuidv7 } from 'uuid';
import { WidgetCard } from '../components/widget-card';
import { WidgetForm } from '../components/widget-form';
import { MAX_WIDGETS, type RecordRef, type Widget } from '../core/widget';
import {
  draftWidget,
  EMPTY_DRAFT,
  TASK_STATUS_OPTIONS,
  type WidgetDraft,
} from '../core/widget-draft';

/**
 * A dashboard: a grid of widget cards whose answers the server computed as
 * this viewer, plus "Add widget" for people who may edit it.
 */
export function DashboardView(props: {
  dashboardId: string;
  onOpenRecord: (record: RecordRef) => void;
}) {
  const query = useDashboardQuery(() => props.dashboardId);
  const [draft, setDraft] = createSignal<WidgetDraft | undefined>();
  const [saving, setSaving] = createSignal(false);
  const [saveFailed, setSaveFailed] = createSignal(false);
  const dashboard = () => (query.isSuccess ? query.data : undefined);
  const otherTeam = () =>
    query.error instanceof ThrownResultError &&
    query.error.errors.some(
      (error) => 'refusal' in error && error.refusal === 'other_team'
    );
  const canEdit = () => {
    const access = dashboard()?.access;
    return access === 'edit' || access === 'owner';
  };
  const names = () =>
    new Map<string, string>(
      TASK_STATUS_OPTIONS.map((option) => [
        option.id,
        t(`dashboards.${option.key}`),
      ])
    );
  const widgets = (): Widget[] =>
    dashboard()?.widgets.map((rendered) => rendered.widget) ?? [];

  async function saveWidgets(next: Widget[]) {
    setSaving(true);
    setSaveFailed(false);
    const saved = await updateDashboard(props.dashboardId, { widgets: next });
    setSaving(false);
    if (saved.isErr()) {
      setSaveFailed(true);
      return false;
    }
    return true;
  }

  async function addWidget(current: WidgetDraft) {
    const added = await saveWidgets([
      ...widgets(),
      draftWidget(current, uuidv7()),
    ]);
    if (added) setDraft(undefined);
  }

  return (
    <div class="h-full min-h-0 overflow-y-auto bg-canvas-base touch:pt-(--mobile-content-inset-top) touch:pb-(--mobile-content-inset-bottom)">
      <Switch>
        <Match when={query.isPending}>
          <div
            class="flex h-full items-center justify-center"
            aria-label={t('dashboards.loading')}
          >
            <LoadingSpinner />
          </div>
        </Match>
        <Match when={query.isError && !dashboard()}>
          <div class="flex flex-col items-center gap-3 p-8 text-sm text-ink-muted">
            <p role="alert">
              {otherTeam()
                ? t('dashboards.otherTeam')
                : t('dashboards.loadFailed')}
            </p>
            <Button
              variant="secondary"
              size="sm"
              onClick={() => fireAndForget(query.refetch(), 'dashboard-reload')}
            >
              {t('dashboards.retry')}
            </Button>
          </div>
        </Match>
        <Match when={dashboard()}>
          {(current) => (
            <div class="mx-auto flex max-w-6xl flex-col gap-4 p-4 sm:p-6">
              <Show when={!canEdit()}>
                <p class="text-xs text-ink-muted">{t('dashboards.readOnly')}</p>
              </Show>
              <Show when={current().widgets.length === 0 && !draft()}>
                <p class="text-sm text-ink-muted">{t('dashboards.empty')}</p>
              </Show>
              <div class="grid grid-cols-1 gap-4 md:grid-cols-2 xl:grid-cols-3">
                <For each={current().widgets}>
                  {(rendered) => (
                    <WidgetCard
                      widget={rendered.widget}
                      outcome={rendered.outcome}
                      names={names()}
                      now={new Date()}
                      onOpenRecord={props.onOpenRecord}
                      onRemove={
                        canEdit()
                          ? () =>
                              fireAndForget(
                                saveWidgets(
                                  widgets().filter(
                                    (widget) => widget.id !== rendered.widget.id
                                  )
                                ),
                                'dashboard-remove-widget'
                              )
                          : undefined
                      }
                    />
                  )}
                </For>
              </div>
              <Show when={saveFailed()}>
                <p class="text-sm text-failure" role="alert">
                  {t('dashboards.saveFailed')}
                </p>
              </Show>
              <Show when={canEdit()}>
                <Show
                  when={draft()}
                  fallback={
                    <Show when={current().widgets.length < MAX_WIDGETS}>
                      <div>
                        <Button
                          variant="secondary"
                          size="sm"
                          onClick={() => setDraft({ ...EMPTY_DRAFT })}
                        >
                          {t('dashboards.addWidget')}
                        </Button>
                      </div>
                    </Show>
                  }
                >
                  {(open) => (
                    <WidgetForm
                      draft={open()}
                      onChange={setDraft}
                      saving={saving()}
                      onCancel={() => setDraft(undefined)}
                      onSubmit={() =>
                        fireAndForget(addWidget(open()), 'dashboard-add-widget')
                      }
                    />
                  )}
                </Show>
              </Show>
            </div>
          )}
        </Match>
      </Switch>
    </div>
  );
}
