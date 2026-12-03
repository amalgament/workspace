/**
 * Dashboards: a dashboard as its viewer reads it (every widget's answer
 * computed by the server as that viewer), and the writes that change it.
 */
import { analytics } from '@app/lib/analytics';
import { catchToResult, type ResultError, throwOnErr } from '@core/util/result';
import { storageServiceClient } from '@service-storage/client';
import type { DashboardsError } from '@service-storage/dashboards';
import type { CreateDashboard } from '@service-storage/generated/schemas/createDashboard';
import type { RenderedDashboard } from '@service-storage/generated/schemas/renderedDashboard';
import type { UpdateDashboard } from '@service-storage/generated/schemas/updateDashboard';
import { queryOptions, useQuery } from '@tanstack/solid-query';
import { ResultAsync } from 'neverthrow';
import type { Accessor } from 'solid-js';
import { queryClient } from '../client';
import { dashboardsKeys } from './keys';

const DASHBOARD_STALE_TIME = 30 * 1000;

export function dashboardDetailQueryOptions(dashboardId: string) {
  return queryOptions({
    queryKey: dashboardsKeys.detail(dashboardId).queryKey,
    queryFn: () =>
      throwOnErr(async () =>
        storageServiceClient.dashboards.get({ id: dashboardId })
      ),
    staleTime: DASHBOARD_STALE_TIME,
  });
}

/** A dashboard with every widget answered for the viewer. */
export function useDashboardQuery(dashboardId: Accessor<string>) {
  return useQuery(() => dashboardDetailQueryOptions(dashboardId()));
}

/** Read a dashboard through its cache entry, for the block loader. */
export function fetchDashboard(
  dashboardId: string
): ResultAsync<RenderedDashboard, ResultError[]> {
  return new ResultAsync(
    catchToResult(() =>
      queryClient.fetchQuery(dashboardDetailQueryOptions(dashboardId))
    )
  );
}

function setDashboard(dashboard: RenderedDashboard) {
  queryClient.setQueryData(
    dashboardsKeys.detail(dashboard.id).queryKey,
    dashboard
  );
}

export function createDashboard(
  request: CreateDashboard,
  source: string
): ResultAsync<RenderedDashboard, DashboardsError[]> {
  return storageServiceClient.dashboards.create(request).map((dashboard) => {
    analytics.track('create_entity', {
      entityType: 'dashboard',
      entityId: dashboard.id,
      source,
    });
    setDashboard(dashboard);
    queryClient.invalidateQueries({ queryKey: dashboardsKeys.list.queryKey });
    return dashboard;
  });
}

/** Change a dashboard; the answer re-runs every widget, so it replaces the cache. */
export function updateDashboard(
  dashboardId: string,
  request: UpdateDashboard
): ResultAsync<RenderedDashboard, DashboardsError[]> {
  return storageServiceClient.dashboards
    .update({ id: dashboardId, request })
    .map((dashboard) => {
      setDashboard(dashboard);
      if (request.name !== undefined || request.sharing !== undefined)
        queryClient.invalidateQueries({
          queryKey: dashboardsKeys.list.queryKey,
        });
      return dashboard;
    });
}
