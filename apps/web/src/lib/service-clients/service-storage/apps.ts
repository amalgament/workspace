/** The `/apps` routes of `crates/workspace_apps`, mounted by the document storage service. */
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
import type { AddAppRow } from './generated/schemas/addAppRow';
import type { AppDetail } from './generated/schemas/appDetail';
import { AppErrorCode } from './generated/schemas/appErrorCode';
import type { AppRows } from './generated/schemas/appRows';
import type { AppRowWritten } from './generated/schemas/appRowWritten';
import type { AppSummary } from './generated/schemas/appSummary';
import type { AppVersionSummary } from './generated/schemas/appVersionSummary';
import type { CreateApp } from './generated/schemas/createApp';
import type { QueryResult } from './generated/schemas/queryResult';
import type { ReadAppRows } from './generated/schemas/readAppRows';
import type { SharedDatabase } from './generated/schemas/sharedDatabase';
import type { UpdateApp } from './generated/schemas/updateApp';
import type { UpdateAppRow } from './generated/schemas/updateAppRow';

/** What running an app action did (`AppActionRun` in `crates/workspace_apps`). */
export type AppActionRun = {
  action: string;
  rowId?: string | null;
  changedRowId?: string | null;
  taskId?: string | null;
};

/** The signed-in viewer an app runs for (`AppViewer` in `crates/workspace_apps`). */
export type AppViewer = { userId: string; email: string; name?: string | null };

/** An `/apps` failure, with the apps service's code when it gave one. */
export type AppsError = ResultError<FetchWithTokenErrorCode> & {
  refusal: AppErrorCode | null;
  /** For `data_unavailable`: the database the caller cannot open, when named. */
  database?: string | null;
};

const documentStorageHost = SERVER_HOSTS['document-storage-service'];

const APP_ERROR_CODES: readonly AppErrorCode[] = Object.values(AppErrorCode);

function databaseOf(body: unknown): string | null {
  if (!body || typeof body !== 'object' || !('database' in body)) return null;
  return typeof body.database === 'string' ? body.database : null;
}

function refusalOf(body: unknown): AppErrorCode | null {
  if (!body || typeof body !== 'object' || !('code' in body)) return null;
  return APP_ERROR_CODES.find((known) => known === body.code) ?? null;
}

function appsFetch<Data extends ObjectLike>(
  path: string,
  init: Omit<FetchWithTokenInit, 'errorResponseHandler'> = {}
): ResultAsync<Data, AppsError[]> {
  return new ResultAsync(
    fetchWithToken<Data>(`${documentStorageHost}${path}`, {
      ...init,
      errorResponseHandler: async (response) => {
        const { body, message } = await errorBody(response);
        return {
          ...statusError(response.status),
          message,
          refusal: refusalOf(body),
          database: databaseOf(body),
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
      database:
        'database' in error && typeof error.database === 'string'
          ? error.database
          : null,
    }))
  );
}

const json = (body: unknown) => ({ body: JSON.stringify(body) });

export const appsClient = {
  create(request: CreateApp) {
    return appsFetch<AppDetail>('/apps', { method: 'POST', ...json(request) });
  },
  createExample() {
    return appsFetch<AppDetail>('/apps/examples/intake-board', {
      method: 'POST',
    });
  },
  list() {
    return appsFetch<AppSummary[]>('/apps');
  },
  get({ id }: { id: string }) {
    return appsFetch<AppDetail>(`/apps/${id}`);
  },
  update({ id, request }: { id: string; request: UpdateApp }) {
    return appsFetch<AppDetail>(`/apps/${id}`, {
      method: 'PATCH',
      ...json(request),
    });
  },
  delete({ id }: { id: string }) {
    return appsFetch<ObjectLike>(`/apps/${id}`, { method: 'DELETE' });
  },
  /** Move the app to the trash (`trashed`) or restore it; owner only. */
  trash({ id, trashed }: { id: string; trashed: boolean }) {
    return appsFetch<ObjectLike>(`/apps/${id}/trash`, {
      method: 'PUT',
      ...json({ trashed }),
    });
  },
  versions({ id }: { id: string }) {
    return appsFetch<AppVersionSummary[]>(`/apps/${id}/versions`);
  },
  restore({ id, version }: { id: string; version: number }) {
    return appsFetch<AppDetail>(`/apps/${id}/restore`, {
      method: 'POST',
      ...json({ version }),
    });
  },
  approveDataShare({
    id,
    databaseId,
    level,
  }: {
    id: string;
    databaseId: string;
    level: 'view' | 'edit';
  }) {
    return appsFetch<SharedDatabase>(`/apps/${id}/data-share/approve`, {
      method: 'POST',
      ...json({ databaseId, level }),
    });
  },
  consent({ id, version }: { id: string; version: number }) {
    return appsFetch<AppDetail>(`/apps/${id}/consent`, {
      method: 'POST',
      ...json({ version }),
    });
  },
  authorizeBridge({
    id,
    capability,
  }: {
    id: string;
    capability:
      | 'listTasks'
      | 'createTask'
      | 'listContacts'
      | 'listCompanies'
      | 'createDocument';
  }) {
    return appsFetch<ObjectLike>(`/apps/${id}/bridge/authorize`, {
      method: 'POST',
      ...json(capability),
    });
  },
  /**
   * Whether the running version declares `fileId` and the viewer allowed
   * it. The file itself is then read through the document API as the
   * viewer, so the viewer's own access still decides.
   */
  authorizeFile({ id, fileId }: { id: string; fileId: string }) {
    return appsFetch<ObjectLike>(`/apps/${id}/files/${fileId}/authorize`, {
      method: 'POST',
    });
  },
  readRows({ id, request }: { id: string; request: ReadAppRows }) {
    return appsFetch<AppRows>(`/apps/${id}/rows/read`, {
      method: 'POST',
      ...json(request),
    });
  },
  addRow({ id, request }: { id: string; request: AddAppRow }) {
    return appsFetch<AppRowWritten>(`/apps/${id}/rows/add`, {
      method: 'POST',
      ...json(request),
    });
  },
  updateRow({ id, request }: { id: string; request: UpdateAppRow }) {
    return appsFetch<AppRowWritten>(`/apps/${id}/rows/update`, {
      method: 'POST',
      ...json(request),
    });
  },
  /**
   * Run one of the app's declared actions as the viewer: the same server
   * path the AI's RunAppAction takes, held to the manifest and consent.
   */
  runAction({
    id,
    name,
    input,
  }: {
    id: string;
    name: string;
    input: Record<string, unknown>;
  }) {
    return appsFetch<AppActionRun>(
      `/apps/${id}/actions/${encodeURIComponent(name)}`,
      { method: 'POST', ...json({ input }) }
    );
  },
  /** Who the app runs for: the signed-in viewer, from the server. */
  me({ id }: { id: string }) {
    return appsFetch<AppViewer>(`/apps/${id}/me`);
  },
  runQuery({ id, name }: { id: string; name: string }) {
    return appsFetch<QueryResult>(
      `/apps/${id}/queries/${encodeURIComponent(name)}`,
      { method: 'POST' }
    );
  },
};
