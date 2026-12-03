/** The `/dashboards` routes of `crates/dashboards`, mounted by the document storage service. */
import { SERVER_HOSTS } from '@core/constant/servers';
import {
  type FetchWithTokenErrorCode,
  type FetchWithTokenInit,
  fetchWithToken,
} from '@core/util/fetchWithToken';
import type { ObjectLike, ResultError } from '@core/util/result';
import { statusError } from '@core/util/safeFetch';
import { ResultAsync } from 'neverthrow';
import { errorBody } from './databases';
import type { CreateDashboard } from './generated/schemas/createDashboard';
import { DashboardErrorCode } from './generated/schemas/dashboardErrorCode';
import type { DashboardSummary } from './generated/schemas/dashboardSummary';
import type { RenderedDashboard } from './generated/schemas/renderedDashboard';
import type { UpdateDashboard } from './generated/schemas/updateDashboard';

/** A `/dashboards` failure, with the dashboards service's code when it gave one. */
export type DashboardsError = ResultError<FetchWithTokenErrorCode> & {
  refusal: DashboardErrorCode | null;
};

const documentStorageHost = SERVER_HOSTS['document-storage-service'];

const DASHBOARD_ERROR_CODES: readonly DashboardErrorCode[] =
  Object.values(DashboardErrorCode);

function refusalOf(body: unknown): DashboardErrorCode | null {
  if (!body || typeof body !== 'object' || !('code' in body)) return null;
  return DASHBOARD_ERROR_CODES.find((known) => known === body.code) ?? null;
}

function dashboardsFetch<Data extends ObjectLike>(
  path: string,
  init: Omit<FetchWithTokenInit, 'errorResponseHandler'> = {}
): ResultAsync<Data, DashboardsError[]> {
  return new ResultAsync(
    fetchWithToken<Data>(`${documentStorageHost}${path}`, {
      ...init,
      errorResponseHandler: async (response) => {
        const { body, message } = await errorBody(response);
        return {
          ...statusError(response.status),
          message,
          refusal: refusalOf(body),
        };
      },
    })
  ).mapErr((errors) =>
    errors.map((error) => ({
      ...error,
      refusal:
        'refusal' in error && typeof error.refusal === 'string'
          ? refusalOf({ code: error.refusal })
          : null,
    }))
  );
}

const json = (body: unknown) => ({ body: JSON.stringify(body) });

export const dashboardsClient = {
  create(request: CreateDashboard) {
    return dashboardsFetch<RenderedDashboard>('/dashboards', {
      method: 'POST',
      ...json(request),
    });
  },
  list() {
    return dashboardsFetch<DashboardSummary[]>('/dashboards');
  },
  get({ id }: { id: string }) {
    return dashboardsFetch<RenderedDashboard>(`/dashboards/${id}`);
  },
  update({ id, request }: { id: string; request: UpdateDashboard }) {
    return dashboardsFetch<RenderedDashboard>(`/dashboards/${id}`, {
      method: 'PATCH',
      ...json(request),
    });
  },
  delete({ id }: { id: string }) {
    return dashboardsFetch<ObjectLike>(`/dashboards/${id}`, {
      method: 'DELETE',
    });
  },
};
