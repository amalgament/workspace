import { useTeamPipelinesQuery } from '@app/features/prospecting/queries/pipelines';
import { queryReadyGate } from '@queries/gate';
import { useCurrentTeamQuery } from '@queries/team/teams';
import { Input, RadioGroup } from '@ui';
import { createSignal, For, Show } from 'solid-js';
import type { EventTriggerDraft } from './core/routine-triggers';

/** A pipeline a pipeline trigger can watch. */
export type RoutinePipelineOption = { id: string; name: string };

type Scope = Pick<EventTriggerDraft, 'ids'>;

/** The team's live pipelines the viewer can see. */
function usePipelineOptions() {
  const team = useCurrentTeamQuery();
  const teamId = () =>
    queryReadyGate(team) ? (team.data?.team.id ?? undefined) : undefined;
  const listed = useTeamPipelinesQuery(teamId);
  return (): RoutinePipelineOption[] =>
    (listed.data ?? [])
      .filter((pipeline) => !pipeline.trashedAt)
      .map((pipeline) => ({ id: pipeline.id, name: pipeline.name }));
}

/** The trigger's pipeline in words. */
export function routinePipelineScopeLabel(
  pipelines: readonly RoutinePipelineOption[],
  scope: Scope
): string {
  const id = scope.ids?.[0];
  if (!id) return 'Choose a pipeline';
  return (
    pipelines.find((option) => option.id === id)?.name ?? 'Selected pipeline'
  );
}

export function RoutinePipelineScopeLabel(props: Scope) {
  const pipelines = usePipelineOptions();
  const label = () => routinePipelineScopeLabel(pipelines(), props);
  return <span title={label()}>{label()}</span>;
}

/** Choose the one pipeline a pipeline trigger watches. */
export function RoutinePipelinePicker(props: {
  pipelines: readonly RoutinePipelineOption[];
  scope: Scope;
  onChange: (scope: Scope) => void;
}) {
  const [search, setSearch] = createSignal('');
  const matching = () => {
    const wanted = search().trim().toLowerCase();
    return props.pipelines.filter((pipeline) =>
      pipeline.name.toLowerCase().includes(wanted)
    );
  };
  return (
    <div class="grid gap-1.5 p-2">
      <Input
        size="sm"
        aria-label="Search pipelines"
        placeholder="Search pipelines…"
        value={search()}
        onInput={(e) => setSearch(e.currentTarget.value)}
      />
      <Show
        when={matching().length}
        fallback={
          <p class="p-2 text-xs text-ink-muted">
            {props.pipelines.length
              ? 'No pipeline has that name.'
              : 'You have no pipelines yet.'}
          </p>
        }
      >
        <RadioGroup
          size="sm"
          aria-label="Pipeline"
          class="max-h-36 overflow-y-auto"
          value={props.scope.ids?.[0] ?? ''}
          onChange={(id) => props.onChange({ ids: [id] })}
        >
          <For each={matching()}>
            {(pipeline) => (
              <RadioGroup.Item value={pipeline.id} class="px-1 text-xs">
                <RadioGroup.ItemControl />
                <RadioGroup.ItemLabel class="truncate">
                  {pipeline.name}
                </RadioGroup.ItemLabel>
              </RadioGroup.Item>
            )}
          </For>
        </RadioGroup>
      </Show>
    </div>
  );
}

/** {@link RoutinePipelinePicker} over the team's pipelines. */
export function RoutinePipelineScope(props: {
  scope: Scope;
  onChange: (scope: Scope) => void;
}) {
  const pipelines = usePipelineOptions();
  return (
    <RoutinePipelinePicker
      pipelines={pipelines()}
      scope={props.scope}
      onChange={props.onChange}
    />
  );
}
