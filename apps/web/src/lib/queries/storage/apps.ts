/**
 * Apps: an app's current version as its viewer opens it, its version
 * history, the viewer's catalog, and the writes that change them.
 */
import { analytics } from '@app/lib/analytics';
import { catchToResult, type ResultError, throwOnErr } from '@core/util/result';
import type {
  PublicationError,
  PublicationView,
  PublishApp,
} from '@service-storage/app-publications';
import type { AppsError } from '@service-storage/apps';
import { storageServiceClient } from '@service-storage/client';
import type { AppDetail } from '@service-storage/generated/schemas/appDetail';
import type { AppSharing } from '@service-storage/generated/schemas/appSharing';
import type { AppSummary } from '@service-storage/generated/schemas/appSummary';
import { queryOptions, useQuery } from '@tanstack/solid-query';
import { ResultAsync } from 'neverthrow';
import type { Accessor } from 'solid-js';
import { queryClient } from '../client';
import { appsKeys } from './keys';

const APP_STALE_TIME = 30 * 1000;

export function appDetailQueryOptions(appId: string) {
  return queryOptions({
    queryKey: appsKeys.detail(appId).queryKey,
    queryFn: () =>
      throwOnErr(async () => storageServiceClient.apps.get({ id: appId })),
    staleTime: APP_STALE_TIME,
  });
}

/** An app at its current version. */
export function useAppQuery(appId: Accessor<string>) {
  return useQuery(() => appDetailQueryOptions(appId()));
}

/** An app's versions, newest first. */
export function useAppVersionsQuery(
  appId: Accessor<string>,
  enabled: Accessor<boolean>
) {
  return useQuery(() => appVersionsQueryOptions(appId(), enabled()));
}

function appVersionsQueryOptions(appId: string, enabled: boolean) {
  return queryOptions({
    queryKey: appsKeys.versions(appId).queryKey,
    queryFn: () =>
      throwOnErr(async () => storageServiceClient.apps.versions({ id: appId })),
    enabled,
  });
}

/** The apps the viewer can open, most recently changed first. */
export function useAppsQuery(enabled: Accessor<boolean>) {
  return useQuery(() => appsQueryOptions(enabled()));
}

function appsQueryOptions(enabled: boolean) {
  return queryOptions({
    queryKey: appsKeys.list.queryKey,
    queryFn: () => throwOnErr(async () => storageServiceClient.apps.list()),
    staleTime: APP_STALE_TIME,
    // The sidebar rail shows this list. An app a teammate shares, renames or
    // deletes changes it with no event here, so check again on return.
    refetchOnWindowFocus: true,
    enabled,
  });
}

/** Read an app through its cache entry, for the block loader. */
export function fetchApp(appId: string): ResultAsync<AppDetail, ResultError[]> {
  return new ResultAsync(
    catchToResult(() => queryClient.fetchQuery(appDetailQueryOptions(appId)))
  );
}

/** A write answered the app as it now stands: cache it and refresh its lists. */
function settle(app: AppDetail) {
  queryClient.setQueryData(appsKeys.detail(app.id).queryKey, app);
  queryClient.invalidateQueries({
    queryKey: appsKeys.versions(app.id).queryKey,
  });
  queryClient.invalidateQueries({ queryKey: appsKeys.list.queryKey });
  return app;
}

/** Create the built-in client intake example for the viewer. */
export function createExampleApp(
  source: string
): ResultAsync<AppDetail, AppsError[]> {
  return storageServiceClient.apps.createExample().map((app) => {
    analytics.track('create_entity', {
      entityType: 'app',
      entityId: app.id,
      source,
    });
    return settle(app);
  });
}

/** Bring back an earlier version; it is saved as the newest. */
export function restoreAppVersion(
  appId: string,
  version: number
): ResultAsync<AppDetail, AppsError[]> {
  return storageServiceClient.apps.restore({ id: appId, version }).map(settle);
}

/** Change who besides the owner can use or edit the app; owner only. */
export function setAppSharing(
  appId: string,
  sharing: AppSharing
): ResultAsync<AppDetail, AppsError[]> {
  return storageServiceClient.apps
    .update({ id: appId, request: { sharing } })
    .map(settle);
}

/**
 * Allow the app's `version` to read and write what its manifest declares,
 * for the viewer. Refused when the app moved past that version.
 */
export function consentToApp(
  appId: string,
  version: number
): ResultAsync<AppDetail, AppsError[]> {
  return storageServiceClient.apps
    .consent({ id: appId, version })
    .map((app) => {
      queryClient.setQueryData(appsKeys.detail(app.id).queryKey, app);
      return app;
    });
}

/**
 * Move the app to the trash; owner only. It leaves the apps list, Drive and
 * the sidebar at once. The AI brings it back with RestoreFromTrash.
 */
export function trashApp(appId: string): ResultAsync<void, AppsError[]> {
  return storageServiceClient.apps
    .trash({ id: appId, trashed: true })
    .map(() => {
      queryClient.setQueryData<AppSummary[]>(appsKeys.list.queryKey, (apps) =>
        apps?.filter((app) => app.id !== appId)
      );
      queryClient.removeQueries({ queryKey: appsKeys.detail(appId).queryKey });
      queryClient.invalidateQueries({ queryKey: appsKeys.list.queryKey });
    });
}

/** Refetch an app whose code may have changed elsewhere, such as by the AI. */
export function invalidateApp(appId: string) {
  queryClient.invalidateQueries({ queryKey: appsKeys.detail(appId).queryKey });
  queryClient.invalidateQueries({
    queryKey: appsKeys.versions(appId).queryKey,
  });
  queryClient.invalidateQueries({ queryKey: appsKeys.list.queryKey });
}

/** The app's publication to outside visitors, `null` when unpublished; owner only. */
export function useAppPublicationQuery(
  appId: Accessor<string>,
  enabled: Accessor<boolean>
) {
  return useQuery(() => appPublicationQueryOptions(appId(), enabled()));
}

function appPublicationQueryOptions(appId: string, enabled: boolean) {
  return queryOptions({
    queryKey: appsKeys.publication(appId).queryKey,
    queryFn: () =>
      throwOnErr(async () =>
        storageServiceClient.appPublications.get({ appId })
      ),
    staleTime: APP_STALE_TIME,
    enabled,
  });
}

/**
 * Publish the app's current version to outside visitors, or change what is
 * published. A later edit is not live until it is published again.
 */
export function publishApp(
  appId: string,
  request: PublishApp
): ResultAsync<PublicationView, PublicationError[]> {
  return storageServiceClient.appPublications
    .put({ appId, request })
    .map((publication) => {
      queryClient.setQueryData(
        appsKeys.publication(appId).queryKey,
        publication
      );
      return publication;
    });
}

/** Take the app down; its link stops working. */
export function unpublishApp(
  appId: string
): ResultAsync<{ unpublished: boolean }, PublicationError[]> {
  return storageServiceClient.appPublications
    .delete({ appId })
    .map((result) => {
      queryClient.setQueryData(appsKeys.publication(appId).queryKey, null);
      return result;
    });
}
