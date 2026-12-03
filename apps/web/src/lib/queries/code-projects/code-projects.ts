import { throwOnErr } from '@core/util/result';
import { codeProjectsClient } from '@service-agent-harness/code-projects';
import { queryOptions, useQuery } from '@tanstack/solid-query';
import type { Accessor } from 'solid-js';
import { codeProjectsKeys } from './keys';

function codeProjectsQueryOptions(enabled = true) {
  return queryOptions({
    queryKey: codeProjectsKeys.list,
    queryFn: () => throwOnErr(async () => codeProjectsClient.list()),
    enabled,
  });
}

/** The team's code projects; `enabled` holds the request until it is wanted. */
export function useCodeProjectsQuery(enabled: Accessor<boolean> = () => true) {
  return useQuery(() => codeProjectsQueryOptions(enabled()));
}

function codeProjectFilesQueryOptions(
  id: string | undefined,
  reference: string | undefined,
  folder: string | undefined
) {
  return queryOptions({
    queryKey: codeProjectsKeys.files(id ?? '', reference, folder),
    queryFn: () =>
      throwOnErr(async () =>
        codeProjectsClient.files(id ?? '', reference, folder)
      ),
    enabled: Boolean(id),
  });
}

export function useCodeProjectFilesQuery(
  id: Accessor<string | undefined>,
  reference: Accessor<string | undefined>,
  folder: Accessor<string | undefined>
) {
  return useQuery(() =>
    codeProjectFilesQueryOptions(id(), reference(), folder())
  );
}

function codeProjectFileQueryOptions(
  id: string | undefined,
  file: string | undefined,
  reference: string | undefined
) {
  return queryOptions({
    queryKey: codeProjectsKeys.file(id ?? '', file, reference),
    queryFn: () =>
      throwOnErr(async () =>
        codeProjectsClient.read(id ?? '', file ?? '', reference)
      ),
    enabled: Boolean(id && file),
  });
}

export function useCodeProjectFileQuery(
  id: Accessor<string | undefined>,
  file: Accessor<string | undefined>,
  reference: Accessor<string | undefined>
) {
  return useQuery(() => codeProjectFileQueryOptions(id(), file(), reference()));
}

function codeProjectHistoryQueryOptions(id: string | undefined) {
  return queryOptions({
    queryKey: codeProjectsKeys.history(id ?? ''),
    queryFn: () => throwOnErr(async () => codeProjectsClient.history(id ?? '')),
    enabled: Boolean(id),
  });
}

export function useCodeProjectHistoryQuery(id: Accessor<string | undefined>) {
  return useQuery(() => codeProjectHistoryQueryOptions(id()));
}

function codeProjectDraftsQueryOptions(id: string | undefined) {
  return queryOptions({
    queryKey: codeProjectsKeys.drafts(id ?? ''),
    queryFn: () => throwOnErr(async () => codeProjectsClient.drafts(id ?? '')),
    enabled: Boolean(id),
  });
}

export function useCodeProjectDraftsQuery(id: Accessor<string | undefined>) {
  return useQuery(() => codeProjectDraftsQueryOptions(id()));
}

function codeProjectRunStateQueryOptions(
  id: string | undefined,
  enabled: boolean
) {
  return queryOptions({
    queryKey: codeProjectsKeys.runState(id ?? ''),
    queryFn: () =>
      throwOnErr(async () => codeProjectsClient.runState(id ?? '')),
    enabled: Boolean(id) && enabled,
  });
}

/** Whether a project that runs on its own can run, and as which app. */
export function useCodeProjectRunStateQuery(
  id: Accessor<string | undefined>,
  enabled: Accessor<boolean>
) {
  return useQuery(() => codeProjectRunStateQueryOptions(id(), enabled()));
}
