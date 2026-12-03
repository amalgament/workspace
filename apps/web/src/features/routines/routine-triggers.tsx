import { useFeatureFlag } from '@app/lib/analytics/posthog';
import {
  enableDatabases,
  enableEventRoutines,
  enableRoutineConditions,
} from '@core/constant/featureFlags';
import { Show, Suspense } from 'solid-js';
import { RoutineEventCondition } from './components/routine-event-condition';
import { RoutineGithubConnect } from './components/routine-github-connect';
import { RoutineGithubSettings } from './components/routine-github-settings';
import { RoutinePayloadTests } from './components/routine-payload-tests';
import { RoutineTriggers as TriggerList } from './components/routine-triggers';
import {
  type EventTriggerDraft,
  eventScopeKind,
  isDateTrigger,
  type RoutineTriggerDraft,
  taskTriggerProperty,
  withPropertyValues,
} from './core/routine-triggers';
import { createGithubConnection } from './queries/github-link';
import { createGithubRepositoryOptions } from './queries/github-repositories';
import {
  RoutineDatabaseScope,
  RoutineDatabaseScopeLabel,
} from './routine-database-scope';
import { RoutineDateColumn } from './routine-date-column';
import {
  RoutineEventPropertyValues,
  RoutineEventValueLabel,
} from './routine-event-property';
import {
  RoutineEventScope,
  RoutineEventScopeLabel,
} from './routine-event-scope';
import {
  RoutinePipelineScope,
  RoutinePipelineScopeLabel,
} from './routine-pipeline-scope';

/**
 * The Macro entity kind a trigger narrows to through the entity picker;
 * GitHub has none, and table triggers pick a database and table instead.
 */
function entityKind(trigger: EventTriggerDraft) {
  const kind = eventScopeKind(trigger);
  return kind === 'GITHUB' || kind === 'DATABASE' || kind === 'PIPELINE'
    ? undefined
    : kind;
}

function isPipelineTrigger(trigger: EventTriggerDraft) {
  return eventScopeKind(trigger) === 'PIPELINE';
}

function isTableTrigger(trigger: EventTriggerDraft) {
  return eventScopeKind(trigger) === 'DATABASE';
}

function RepositoryScopeLabel(props: { trigger: EventTriggerDraft }) {
  const label = () => {
    const repositories = props.trigger.github?.repositories ?? [];
    if (!repositories.length) return 'All repositories';
    if (repositories.length > 1) return `${repositories.length} repositories`;
    return repositories[0];
  };
  return <span title={label()}>{label()}</span>;
}

export function RoutineTriggers(props: {
  triggers: RoutineTriggerDraft[];
  onChange: (triggers: RoutineTriggerDraft[]) => void;
  layout?: 'rows' | 'add' | 'inline';
}) {
  const conditions = useFeatureFlag(enableRoutineConditions);
  const eventRoutines = useFeatureFlag(enableEventRoutines);
  const databases = useFeatureFlag(enableDatabases);
  const github = createGithubConnection();
  const repositories = createGithubRepositoryOptions(
    () =>
      github().linked === true &&
      props.triggers.some(
        (trigger) =>
          trigger.kind === 'event' && trigger.events.includes('github')
      )
  );
  const connect = (message: string) => (
    <RoutineGithubConnect
      message={message}
      connecting={github().connecting}
      onConnect={() => github().connect()}
    />
  );
  // A GitHub trigger saved without a linked account never runs; say so
  // where the routine is reviewed, not only inside the trigger's panel.
  const needsGithub = () =>
    github().linked === false &&
    props.triggers.some(
      (trigger) => trigger.kind === 'event' && trigger.events.includes('github')
    );
  return (
    <>
      <Show when={needsGithub()}>
        {connect(
          'Connect your GitHub account so this routine can run on GitHub events.'
        )}
      </Show>
      <TriggerList
        triggers={props.triggers}
        onChange={props.onChange}
        layout={props.layout === 'add' ? 'add' : 'rows'}
        offerEvents={eventRoutines().enabled}
        renderEventGroup={(group, options) => (
          <Show when={group !== 'Databases' || databases().enabled}>
            <Show
              when={group !== 'GitHub' || github().linked !== false}
              fallback={connect(
                'Connect your GitHub account to run this routine on GitHub events.'
              )}
            >
              {options()}
            </Show>
          </Show>
        )}
        renderEventCondition={
          conditions().enabled
            ? (trigger, onChange) => (
                <RoutineEventCondition
                  trigger={trigger()}
                  onChange={onChange}
                />
              )
            : undefined
        }
        renderEventSettings={(trigger, onChange) => (
          <>
            <Show
              when={
                isDateTrigger(trigger()) &&
                trigger().ids?.[0] &&
                trigger().tables?.[0]
                  ? {
                      databaseId: trigger().ids?.[0] ?? '',
                      tableId: trigger().tables?.[0] ?? '',
                    }
                  : undefined
              }
            >
              {(table) => (
                <RoutineDateColumn
                  databaseId={table().databaseId}
                  tableId={table().tableId}
                  scope={{ column: trigger().column, when: trigger().when }}
                  onChange={(scope) => onChange(scope)}
                />
              )}
            </Show>
            <Show when={taskTriggerProperty(trigger())}>
              {(property) => (
                <RoutineEventPropertyValues
                  property={property()}
                  values={trigger().property?.values ?? []}
                  onChange={(values) =>
                    onChange({
                      property: withPropertyValues(
                        trigger(),
                        property().definitionId,
                        values
                      ).property,
                    })
                  }
                />
              )}
            </Show>
            <Show when={trigger().github}>
              {(selector) => (
                <Show
                  when={github().linked !== false}
                  fallback={connect(
                    'GitHub isn’t connected, so this trigger can’t run. Connect it to turn the routine on.'
                  )}
                >
                  <RoutineGithubSettings
                    selector={selector()}
                    repositories={repositories()}
                    onChange={(github) => onChange({ github })}
                  />
                  <RoutinePayloadTests
                    tests={trigger().match ?? []}
                    onChange={(match) => onChange({ match })}
                  />
                </Show>
              )}
            </Show>
          </>
        )}
        renderEventLabel={(trigger) => (
          <Show
            when={entityKind(trigger())}
            fallback={
              <Show
                when={isTableTrigger(trigger())}
                fallback={
                  <Show
                    when={isPipelineTrigger(trigger())}
                    fallback={<RepositoryScopeLabel trigger={trigger()} />}
                  >
                    <Suspense fallback={<span>Selected pipeline</span>}>
                      <RoutinePipelineScopeLabel ids={trigger().ids} />
                    </Suspense>
                  </Show>
                }
              >
                <Suspense fallback={<span>Selected table</span>}>
                  <RoutineDatabaseScopeLabel
                    ids={trigger().ids}
                    tables={trigger().tables}
                  />
                </Suspense>
              </Show>
            }
          >
            {(kind) => (
              <Suspense fallback={<span>Selected items</span>}>
                <Show when={taskTriggerProperty(trigger())}>
                  {(property) => (
                    <RoutineEventValueLabel
                      property={property()}
                      values={trigger().property?.values ?? []}
                    />
                  )}
                </Show>
                <RoutineEventScopeLabel
                  kind={kind()}
                  ids={trigger().ids}
                  events={trigger().events}
                />
              </Suspense>
            )}
          </Show>
        )}
        renderEventScope={(trigger, onChange) => (
          <Show
            when={entityKind(trigger())}
            fallback={
              <Show
                when={isTableTrigger(trigger())}
                fallback={
                  <Show when={isPipelineTrigger(trigger())}>
                    <RoutinePipelineScope
                      scope={{ ids: trigger().ids }}
                      onChange={(scope) => onChange(scope)}
                    />
                  </Show>
                }
              >
                <RoutineDatabaseScope
                  scope={{ ids: trigger().ids, tables: trigger().tables }}
                  requireTable={isDateTrigger(trigger())}
                  onChange={(scope) =>
                    // A date column belongs to its table.
                    onChange(
                      isDateTrigger(trigger()) &&
                        scope.tables?.[0] !== trigger().tables?.[0]
                        ? { ...scope, column: undefined, when: undefined }
                        : scope
                    )
                  }
                />
              </Show>
            }
          >
            {(kind) => (
              <RoutineEventScope
                kind={kind()}
                ids={trigger().ids}
                onChange={(ids) => onChange({ ids })}
              />
            )}
          </Show>
        )}
      />
    </>
  );
}
