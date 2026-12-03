/**
 * Apps that run on its own (workers): the current version as the viewer
 * opens it, its versions and runs, the team switch, and the writes that
 * change them.
 */
import { catchToResult, type ResultError, throwOnErr } from '@core/util/result';
import { createQueryKeys } from '@lukemorales/query-key-factory';
import {
  type CreatedWorkerWebhook,
  type WorkerControls,
  type WorkerDetail,
  type WorkerRun,
  type WorkerSendLimit,
  type WorkersError,
  type WorkerWebhookStatus,
  workersClient,
  workersUnavailable,
} from '@service-agent-harness/workers';
import { queryOptions, useQuery } from '@tanstack/solid-query';
import { errAsync, okAsync, ResultAsync } from 'neverthrow';
import type { Accessor } from 'solid-js';
import { queryClient } from '../client';

export const workersKeys = createQueryKeys('workers', {
  list: null,
  controls: null,
  detail: (workerId: string) => ({ queryKey: [workerId] }),
  versions: (workerId: string) => ({ queryKey: [workerId] }),
  version: (workerId: string, version: number) => ({
    queryKey: [workerId, version],
  }),
  runs: (workerId: string) => ({ queryKey: [workerId] }),
  webhook: (workerId: string) => ({ queryKey: [workerId] }),
  sendLimit: (workerId: string) => ({ queryKey: [workerId] }),
});

const WORKER_STALE_TIME = 30 * 1000;

export function workerDetailQueryOptions(workerId: string) {
  return queryOptions({
    queryKey: workersKeys.detail(workerId).queryKey,
    queryFn: () => throwOnErr(async () => workersClient.get({ id: workerId })),
    staleTime: WORKER_STALE_TIME,
  });
}

/** A worker at its current version. */
export function useWorkerQuery(workerId: Accessor<string>) {
  return useQuery(() => workerDetailQueryOptions(workerId()));
}

/** A worker's versions, newest first. */
export function useWorkerVersionsQuery(
  workerId: Accessor<string>,
  enabled: Accessor<boolean>
) {
  return useQuery(() => workerVersionsQueryOptions(workerId(), enabled()));
}

function workerVersionsQueryOptions(workerId: string, enabled: boolean) {
  return queryOptions({
    queryKey: workersKeys.versions(workerId).queryKey,
    queryFn: () =>
      throwOnErr(async () => workersClient.versions({ id: workerId })),
    enabled,
  });
}

/** One version with its code; versions never change, so it stays cached. */
export function useWorkerVersionQuery(
  workerId: Accessor<string>,
  version: Accessor<number>,
  enabled: Accessor<boolean>
) {
  return useQuery(() =>
    workerVersionQueryOptions(workerId(), version(), enabled())
  );
}

function workerVersionQueryOptions(
  workerId: string,
  version: number,
  enabled: boolean
) {
  return queryOptions({
    queryKey: workersKeys.version(workerId, version).queryKey,
    queryFn: () =>
      throwOnErr(async () => workersClient.version({ id: workerId, version })),
    staleTime: Number.POSITIVE_INFINITY,
    enabled,
  });
}

/** A worker's runs the viewer may read, newest first. */
export function useWorkerRunsQuery(
  workerId: Accessor<string>,
  enabled: Accessor<boolean>
) {
  return useQuery(() => workerRunsQueryOptions(workerId(), enabled()));
}

function workerRunsQueryOptions(workerId: string, enabled: boolean) {
  return queryOptions({
    queryKey: workersKeys.runs(workerId).queryKey,
    queryFn: () => throwOnErr(async () => workersClient.runs({ id: workerId })),
    enabled,
  });
}

/** The workers the viewer can open, for Drive: none where they are off. */
export function useWorkersQuery(enabled: Accessor<boolean>) {
  return useQuery(() => workersQueryOptions(enabled()));
}

function workersQueryOptions(enabled: boolean) {
  return queryOptions({
    queryKey: workersKeys.list.queryKey,
    queryFn: () =>
      throwOnErr(async () =>
        workersClient
          .list()
          .orElse((errors) =>
            workersUnavailable(errors) ? okAsync([]) : errAsync(errors)
          )
      ),
    staleTime: WORKER_STALE_TIME,
    enabled,
  });
}

/**
 * The viewer's team switch for running on its own, or null where this
 * deployment does not serve workers.
 */
export function useWorkerControlsQuery(enabled: Accessor<boolean>) {
  return useQuery(() => workerControlsQueryOptions(enabled()));
}

function workerControlsQueryOptions(enabled: boolean) {
  return queryOptions({
    queryKey: workersKeys.controls.queryKey,
    queryFn: () =>
      throwOnErr(async () =>
        workersClient
          .controls()
          .map((controls): WorkerControls | null => controls)
          .orElse((errors) =>
            workersUnavailable(errors) ? okAsync(null) : errAsync(errors)
          )
      ),
    staleTime: WORKER_STALE_TIME,
    enabled,
  });
}

/** Read a worker through its cache entry, for the block loader. */
export function fetchWorker(
  workerId: string
): ResultAsync<WorkerDetail, ResultError[]> {
  return new ResultAsync(
    catchToResult(() =>
      queryClient.fetchQuery(workerDetailQueryOptions(workerId))
    )
  );
}

/** A write answered the worker as it now stands: cache it and refresh lists. */
function settle(worker: WorkerDetail) {
  queryClient.setQueryData(workersKeys.detail(worker.id).queryKey, worker);
  queryClient.invalidateQueries({
    queryKey: workersKeys.versions(worker.id).queryKey,
  });
  queryClient.invalidateQueries({ queryKey: workersKeys.list.queryKey });
  return worker;
}

/** Bring back an earlier version; it is saved as the newest. */
export function restoreWorkerVersion(
  workerId: string,
  version: number
): ResultAsync<WorkerDetail, WorkersError[]> {
  return workersClient.restore({ id: workerId, version }).map(settle);
}

/**
 * Allow `version` to run as the viewer and approve it to run on its own as
 * them. A seat that may not approve running on its own (a support seat) is
 * refused that part, so it allows running while it watches only.
 */
export function allowWorkerVersion(
  workerId: string,
  version: number
): ResultAsync<WorkerDetail, WorkersError[]> {
  return workersClient
    .consent({ id: workerId, version, unattended: true })
    .orElse((errors) =>
      errors.some((error) => error.refusal === 'forbidden')
        ? workersClient.consent({ id: workerId, version, unattended: false })
        : errAsync(errors)
    )
    .map((worker) => {
      queryClient.setQueryData(workersKeys.detail(worker.id).queryKey, worker);
      return worker;
    });
}

/** Run the current version with `input`, waiting for it to finish. */
export function runWorker(
  workerId: string,
  input: unknown
): ResultAsync<WorkerRun, WorkersError[]> {
  return workersClient.run({ id: workerId, input }).map((run) => {
    queryClient.invalidateQueries({
      queryKey: workersKeys.runs(workerId).queryKey,
    });
    return run;
  });
}

/** Turn running on its own on or off for the viewer's team. */
export function setWorkerControls(
  controls: WorkerControls
): ResultAsync<WorkerControls, WorkersError[]> {
  return workersClient.setControls(controls).map((saved) => {
    queryClient.setQueryData(workersKeys.controls.queryKey, saved);
    return saved;
  });
}

/** Refetch a worker whose code may have changed elsewhere, such as by the AI. */
export function invalidateWorker(workerId: string) {
  queryClient.invalidateQueries({
    queryKey: workersKeys.detail(workerId).queryKey,
  });
  queryClient.invalidateQueries({
    queryKey: workersKeys.versions(workerId).queryKey,
  });
  queryClient.invalidateQueries({ queryKey: workersKeys.list.queryKey });
}

/**
 * Whether a worker takes calls on its web address, or null when the viewer
 * may not manage it (only its owner and the team's owners and admins may).
 * The address itself is never part of it.
 */
export function workerWebhookQueryOptions(workerId: string) {
  return queryOptions({
    queryKey: workersKeys.webhook(workerId).queryKey,
    queryFn: () =>
      throwOnErr(async () =>
        workersClient
          .webhook({ id: workerId })
          .map((status): WorkerWebhookStatus | null => status)
          .orElse((errors) =>
            errors.some(
              (error) =>
                error.refusal === 'forbidden' || error.refusal === 'not_found'
            ) || workersUnavailable(errors)
              ? okAsync(null)
              : errAsync(errors)
          )
      ),
    staleTime: WORKER_STALE_TIME,
  });
}

export function useWorkerWebhookQuery(workerId: Accessor<string>) {
  return useQuery(() => workerWebhookQueryOptions(workerId()));
}

function webhookShown(workerId: string, created: CreatedWorkerWebhook) {
  queryClient.setQueryData(
    workersKeys.webhook(workerId).queryKey,
    (previous: WorkerWebhookStatus | null | undefined) => ({
      enabled: true,
      webhook: created.webhook,
      recent: previous?.recent ?? [],
    })
  );
  queryClient.invalidateQueries({
    queryKey: workersKeys.detail(workerId).queryKey,
  });
  return created;
}

/** Turn on a worker's web address; the answer holds it, shown only once. */
export function enableWorkerWebhook(
  workerId: string
): ResultAsync<CreatedWorkerWebhook, WorkersError[]> {
  return workersClient
    .enableWebhook({ id: workerId })
    .map((created) => webhookShown(workerId, created));
}

/** Replace a worker's web address; the old one stops at once. */
export function rotateWorkerWebhook(
  workerId: string
): ResultAsync<CreatedWorkerWebhook, WorkersError[]> {
  return workersClient
    .rotateWebhook({ id: workerId })
    .map((created) => webhookShown(workerId, created));
}

/** Turn a worker's web address off for good. */
export function disableWorkerWebhook(
  workerId: string
): ResultAsync<void, WorkersError[]> {
  return workersClient.disableWebhook({ id: workerId }).map(() => {
    queryClient.setQueryData(
      workersKeys.webhook(workerId).queryKey,
      (previous: WorkerWebhookStatus | null | undefined) => ({
        enabled: false,
        webhook: null,
        recent: previous?.recent ?? [],
      })
    );
    queryClient.invalidateQueries({
      queryKey: workersKeys.detail(workerId).queryKey,
    });
  });
}

/** How many emails and messages a worker may send per UTC day. */
export function useWorkerSendLimitQuery(
  workerId: Accessor<string>,
  enabled: Accessor<boolean>
) {
  return useQuery(() => ({
    queryKey: workersKeys.sendLimit(workerId()).queryKey,
    queryFn: () =>
      throwOnErr(async () => workersClient.sendLimit({ id: workerId() })),
    staleTime: WORKER_STALE_TIME,
    enabled: enabled(),
  }));
}

/** Set a worker's daily send limit (its owner only). */
export function setWorkerSendLimit(
  workerId: string,
  limit: number
): ResultAsync<WorkerSendLimit, WorkersError[]> {
  return workersClient.setSendLimit({ id: workerId, limit }).map((saved) => {
    queryClient.setQueryData(workersKeys.sendLimit(workerId).queryKey, saved);
    return saved;
  });
}
