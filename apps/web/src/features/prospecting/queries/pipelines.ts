import { crmKeys } from '@app/features/crm/queries/keys';
import { throwOnErr } from '@core/util/result';
import { storageServiceClient } from '@service-storage/client';
import { queryOptions, useQuery } from '@tanstack/solid-query';

/** A company pipeline the viewer can add rows to. */
export type PipelineChoice = { id: string; name: string };

/**
 * The team's pipelines, read under the CRM's own key so both share one
 * cache entry and the CRM's invalidations reach this picker.
 */
function pipelinesQueryOptions(teamId: string | undefined) {
  return queryOptions({
    queryKey: crmKeys.pipelines(teamId).queryKey,
    queryFn: () => throwOnErr(() => storageServiceClient.listCrmPipelines()),
    enabled: !!teamId,
    throwOnError: false,
  });
}

export function useTeamPipelinesQuery(teamId: () => string | undefined) {
  return useQuery(() => pipelinesQueryOptions(teamId()));
}

type PipelineLike = {
  id: string;
  name: string;
  recordType?: string | null;
  trashedAt?: string | null;
  grant?: string;
};

/** Live pipelines of `recordType` the viewer can edit. */
export function pipelineChoices(
  pipelines: readonly PipelineLike[],
  recordType: 'company' | 'contact'
): PipelineChoice[] {
  return pipelines
    .filter(
      (pipeline) =>
        pipeline.recordType === recordType &&
        !pipeline.trashedAt &&
        (pipeline.grant === 'edit' || pipeline.grant === 'owner')
    )
    .map((pipeline) => ({ id: pipeline.id, name: pipeline.name }));
}
