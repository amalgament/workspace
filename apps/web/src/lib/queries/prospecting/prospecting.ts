import { throwOnErr } from '@core/util/result';
import type { QueryAccount } from '@queries/auth/account-scope';
import { useQueryAccount } from '@queries/auth/use-query-account';
import { queryClient } from '@queries/client';
import {
  type NewProspectList,
  type ProspectingCrmRequest,
  type ProspectingSearch,
  type ProspectRowsPage,
  prospectingClient,
} from '@service-cognition/prospecting';
import {
  infiniteQueryOptions,
  keepPreviousData,
  queryOptions,
  skipToken,
  useInfiniteQuery,
  useMutation,
  useQuery,
} from '@tanstack/solid-query';
import { prospectingKeys } from './keys';

export type {
  NewProspectList,
  ProspectFields,
  ProspectingCrmRequest,
  ProspectingCrmSent,
  ProspectingEstimate,
  ProspectingLimits,
  ProspectingPipelineChoice,
  ProspectingRun,
  ProspectingRunAction,
  ProspectingRunReport,
  ProspectingRunStatus,
  ProspectingSearch,
  ProspectingStopped,
  ProspectList,
  ProspectListKind,
  ProspectRow,
} from '@service-cognition/prospecting';

function statusQueryOptions(account: QueryAccount | undefined) {
  return queryOptions({
    queryKey: prospectingKeys.status(account?.userId, account?.session)
      .queryKey,
    queryFn: () => throwOnErr(() => prospectingClient.status()),
    enabled: account !== undefined,
    staleTime: 5 * 60 * 1000,
    throwOnError: false,
    retry: 1,
  });
}

function listsQueryOptions(
  account: QueryAccount | undefined,
  enabled: boolean
) {
  return queryOptions({
    queryKey: prospectingKeys.lists(account?.userId, account?.session).queryKey,
    queryFn: () => throwOnErr(() => prospectingClient.lists()),
    enabled: enabled && account !== undefined,
    throwOnError: false,
    reconcile: 'id',
  });
}

/** Whether this workspace can run Prospecting at all. */
export function useProspectingStatusQuery() {
  const account = useQueryAccount();
  return useQuery(() => statusQueryOptions(account()));
}

/** The workspace's saved lists; asked only once status says available. */
export function useProspectListsQuery(enabled: () => boolean) {
  const account = useQueryAccount();
  return useQuery(() => listsQueryOptions(account(), enabled()));
}

function rowsQueryOptions(account: QueryAccount | undefined, listId: string) {
  return infiniteQueryOptions({
    queryKey: prospectingKeys.rows(account?.userId, account?.session, listId)
      .queryKey,
    queryFn: ({ pageParam }) =>
      throwOnErr(() => prospectingClient.rows(listId, pageParam)),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page: ProspectRowsPage) => page.next ?? undefined,
    enabled: account !== undefined && listId !== '',
    throwOnError: false,
  });
}

function runsQueryOptions(
  account: QueryAccount | undefined,
  listId: string | undefined,
  enabled: boolean
) {
  return queryOptions({
    queryKey: prospectingKeys.runs(account?.userId, account?.session, listId)
      .queryKey,
    queryFn: () => throwOnErr(() => prospectingClient.runs(listId)),
    enabled: enabled && account !== undefined,
    throwOnError: false,
    reconcile: 'runId',
  });
}

function limitsQueryOptions(
  account: QueryAccount | undefined,
  enabled: boolean
) {
  return queryOptions({
    queryKey: prospectingKeys.limits(account?.userId, account?.session)
      .queryKey,
    queryFn: () => throwOnErr(() => prospectingClient.limits()),
    enabled: enabled && account !== undefined,
    throwOnError: false,
  });
}

function estimateQueryOptions(search: ProspectingSearch | undefined) {
  return queryOptions({
    queryKey: prospectingKeys.estimate(JSON.stringify(search ?? null)).queryKey,
    queryFn: search
      ? () => throwOnErr(() => prospectingClient.estimate(search))
      : skipToken,
    throwOnError: false,
    retry: false,
    staleTime: Number.POSITIVE_INFINITY,
    placeholderData: keepPreviousData,
  });
}

/** A list's rows, a page at a time. */
export function useProspectRowsQuery(listId: () => string) {
  const account = useQueryAccount();
  return useInfiniteQuery(() => rowsQueryOptions(account(), listId()));
}

/** The workspace's run history, of one list when given. */
export function useProspectRunsQuery(
  listId: () => string | undefined,
  enabled: () => boolean
) {
  const account = useQueryAccount();
  return useQuery(() => runsQueryOptions(account(), listId(), enabled()));
}

/** The research limits and what the workspace's runs charged today. */
export function useProspectingLimitsQuery(enabled: () => boolean) {
  const account = useQueryAccount();
  return useQuery(() => limitsQueryOptions(account(), enabled()));
}

/** The most a search can spend, asked once the form describes a search. */
export function useProspectingEstimateQuery(
  search: () => ProspectingSearch | undefined
) {
  return useQuery(() => estimateQueryOptions(search()));
}

/** A run changes the lists, their rows, the history and today's charges. */
function invalidateLists() {
  return Promise.all([
    queryClient.invalidateQueries({ queryKey: prospectingKeys.lists._def }),
    queryClient.invalidateQueries({ queryKey: prospectingKeys.rows._def }),
    queryClient.invalidateQueries({ queryKey: prospectingKeys.runs._def }),
    queryClient.invalidateQueries({ queryKey: prospectingKeys.limits._def }),
  ]);
}

export function useCreateProspectListMutation() {
  return useMutation(() => ({
    gcTime: 0,
    mutationFn: (vars: { body: NewProspectList; runId: string }) =>
      throwOnErr(() => prospectingClient.create(vars.body, vars.runId)),
    onSettled: invalidateLists,
  }));
}

export function useRefreshProspectListMutation() {
  return useMutation(() => ({
    gcTime: 0,
    mutationFn: (vars: { id: string; runId: string }) =>
      throwOnErr(() => prospectingClient.refresh(vars.id, vars.runId)),
    onSettled: invalidateLists,
  }));
}

export function useFindProspectEmailsMutation() {
  return useMutation(() => ({
    gcTime: 0,
    mutationFn: (vars: { id: string; runId: string }) =>
      throwOnErr(() => prospectingClient.findEmails(vars.id, vars.runId)),
    onSettled: invalidateLists,
  }));
}

export function useSendProspectsToCrmMutation() {
  return useMutation(() => ({
    gcTime: 0,
    mutationFn: (vars: { id: string; request: ProspectingCrmRequest }) =>
      throwOnErr(() => prospectingClient.sendToCrm(vars.id, vars.request)),
  }));
}

export function useExportProspectListMutation() {
  return useMutation(() => ({
    gcTime: 0,
    mutationFn: (vars: { id: string }) =>
      throwOnErr(() => prospectingClient.exportCsv(vars.id)),
  }));
}
