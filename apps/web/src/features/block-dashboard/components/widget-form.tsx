import { t } from '@app/lib/i18n';
import type { TranslationKey } from '@app/lib/i18n/dictionary';
import { Button } from '@ui/components/Button';
import { Checkbox } from '@ui/components/Checkbox';
import { Input } from '@ui/components/Input';
import { selectTriggerClasses } from '@ui/components/Select';
import { For, type JSX, Show } from 'solid-js';
import { match } from 'ts-pattern';
import {
  defaultDisplay,
  MAX_LIST_LIMIT,
  type QueryKind,
  type RecordKind,
  type WidgetDisplay,
} from '../core/widget';
import {
  type DraftProblem,
  draftProblem,
  TASK_STATUS_OPTIONS,
  TASK_STATUS_PROPERTY,
  type WidgetDraft,
} from '../core/widget-draft';

const SOURCES: { value: RecordKind; label: TranslationKey }[] = [
  { value: 'tasks', label: 'dashboards.sourceTasks' },
  { value: 'documents', label: 'dashboards.sourceDocuments' },
  { value: 'projects', label: 'dashboards.sourceProjects' },
  { value: 'database_rows', label: 'dashboards.sourceDatabaseRows' },
];

const KINDS: { value: QueryKind['kind']; label: TranslationKey }[] = [
  { value: 'count', label: 'dashboards.kindCount' },
  { value: 'group_count', label: 'dashboards.kindGroupCount' },
  { value: 'list', label: 'dashboards.kindList' },
  { value: 'sum', label: 'dashboards.kindSum' },
];

const DISPLAYS: { value: WidgetDisplay; label: TranslationKey }[] = [
  { value: 'number', label: 'dashboards.displayNumber' },
  { value: 'table', label: 'dashboards.displayTable' },
  { value: 'bar', label: 'dashboards.displayBar' },
  { value: 'list', label: 'dashboards.displayList' },
];

function problemMessage(problem: DraftProblem): TranslationKey {
  return match(problem)
    .with('title', () => 'dashboards.problemTitle' as const)
    .with('table', () => 'dashboards.problemTable' as const)
    .with('property', () => 'dashboards.problemProperty' as const)
    .with('limit', () => 'dashboards.problemLimit' as const)
    .with('days', () => 'dashboards.problemDays' as const)
    .with('assignee', () => 'dashboards.problemAssignee' as const)
    .exhaustive();
}

function Field(props: { label: string; children: JSX.Element }) {
  return (
    <label class="flex flex-col gap-1 text-xs text-ink-muted">
      {props.label}
      {props.children}
    </label>
  );
}

function Choice<Value extends string>(props: {
  label: string;
  value: Value;
  options: { value: Value; label: TranslationKey }[];
  onChange: (value: Value) => void;
}) {
  return (
    <Field label={props.label}>
      <select
        class={selectTriggerClasses('text-sm text-ink')}
        value={props.value}
        onChange={(event) => {
          const picked = props.options.find(
            (option) => option.value === event.currentTarget.value
          );
          if (picked) props.onChange(picked.value);
        }}
      >
        <For each={props.options}>
          {(option) => <option value={option.value}>{t(option.label)}</option>}
        </For>
      </select>
    </Field>
  );
}

/**
 * The "Add widget" form: pick which records, what to ask of them, and how
 * to show the answer. The answer itself always comes from the server.
 */
export function WidgetForm(props: {
  draft: WidgetDraft;
  onChange: (draft: WidgetDraft) => void;
  onSubmit: () => void;
  onCancel: () => void;
  saving: boolean;
}) {
  const set = (patch: Partial<WidgetDraft>) =>
    props.onChange({ ...props.draft, ...patch });
  const problem = () => draftProblem(props.draft);
  const tasks = () => props.draft.source === 'tasks';
  const needsProperty = () =>
    props.draft.kind === 'group_count' || props.draft.kind === 'sum';
  const statusFilter = () =>
    props.draft.filterPropertyId === TASK_STATUS_PROPERTY
      ? props.draft.filterOptionIds
      : '';
  return (
    <form
      class="flex flex-col gap-3 rounded-lg border border-edge-muted bg-panel p-4"
      aria-label={t('dashboards.addWidget')}
      onSubmit={(event) => {
        event.preventDefault();
        if (!problem()) props.onSubmit();
      }}
    >
      <Field label={t('dashboards.formTitle')}>
        <Input
          value={props.draft.title}
          onInput={(event) => set({ title: event.currentTarget.value })}
        />
      </Field>
      <div class="grid grid-cols-1 gap-3 sm:grid-cols-3">
        <Choice
          label={t('dashboards.formSource')}
          value={props.draft.source}
          options={SOURCES}
          onChange={(source) =>
            set({
              source,
              assignedToMe: source === 'tasks' && props.draft.assignedToMe,
            })
          }
        />
        <Choice
          label={t('dashboards.formKind')}
          value={props.draft.kind}
          options={KINDS}
          onChange={(kind) =>
            set({
              kind,
              display: defaultDisplay(kind),
              propertyId:
                kind === 'group_count' && tasks()
                  ? TASK_STATUS_PROPERTY
                  : props.draft.propertyId,
            })
          }
        />
        <Choice
          label={t('dashboards.formDisplay')}
          value={props.draft.display}
          options={DISPLAYS}
          onChange={(display) => set({ display })}
        />
      </div>
      <Show when={props.draft.source === 'database_rows'}>
        <Field label={t('dashboards.formTable')}>
          <Input
            value={props.draft.tableId}
            onInput={(event) => set({ tableId: event.currentTarget.value })}
          />
        </Field>
      </Show>
      <Show when={needsProperty()}>
        <Field label={t('dashboards.formProperty')}>
          <Input
            value={props.draft.propertyId}
            onInput={(event) => set({ propertyId: event.currentTarget.value })}
          />
        </Field>
      </Show>
      <Show when={props.draft.kind === 'list'}>
        <Field label={t('dashboards.formListLimit')}>
          <Input
            type="number"
            min="1"
            max={MAX_LIST_LIMIT}
            value={props.draft.listLimit}
            onInput={(event) =>
              set({ listLimit: Number(event.currentTarget.value) })
            }
          />
        </Field>
      </Show>
      <Show
        when={tasks()}
        fallback={
          <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <Field label={t('dashboards.formFilterProperty')}>
              <Input
                value={props.draft.filterPropertyId}
                onInput={(event) =>
                  set({ filterPropertyId: event.currentTarget.value })
                }
              />
            </Field>
            <Field label={t('dashboards.formFilterOptions')}>
              <Input
                value={props.draft.filterOptionIds}
                onInput={(event) =>
                  set({ filterOptionIds: event.currentTarget.value })
                }
              />
            </Field>
          </div>
        }
      >
        <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <Field label={t('dashboards.formStatusFilter')}>
            <select
              class={selectTriggerClasses('text-sm text-ink')}
              value={statusFilter()}
              onChange={(event) => {
                const id = event.currentTarget.value;
                set({
                  filterPropertyId: id ? TASK_STATUS_PROPERTY : '',
                  filterOptionIds: id,
                });
              }}
            >
              <option value="">{t('dashboards.formAnyStatus')}</option>
              <For each={TASK_STATUS_OPTIONS}>
                {(option) => (
                  <option value={option.id}>
                    {t(`dashboards.${option.key}`)}
                  </option>
                )}
              </For>
            </select>
          </Field>
          <Checkbox
            size="sm"
            class="self-end pb-1.5 text-sm text-ink"
            checked={props.draft.assignedToMe}
            onChange={(assignedToMe) => set({ assignedToMe })}
          >
            <Checkbox.Input />
            <Checkbox.Control />
            <Checkbox.Label>{t('dashboards.formAssignedToMe')}</Checkbox.Label>
          </Checkbox>
        </div>
      </Show>
      <Field label={t('dashboards.formUpdatedWithinDays')}>
        <Input
          inputMode="numeric"
          value={props.draft.updatedWithinDays}
          onInput={(event) =>
            set({ updatedWithinDays: event.currentTarget.value })
          }
        />
      </Field>
      <div class="flex items-center justify-end gap-2">
        <Show when={problem()}>
          {(current) => (
            <p class="mr-auto text-xs text-ink-muted" role="status">
              {t(problemMessage(current()))}
            </p>
          )}
        </Show>
        <Button
          type="button"
          variant="ghost"
          size="sm"
          onClick={props.onCancel}
        >
          {t('dashboards.formCancel')}
        </Button>
        <Button
          type="submit"
          variant="primary"
          size="sm"
          disabled={!!problem() || props.saving}
        >
          {t('dashboards.formAdd')}
        </Button>
      </div>
    </form>
  );
}
