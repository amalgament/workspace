/**
 * The `/workers` routes of `crates/workspace_workers`, mounted by the agent
 * harness. People see a worker as an app that runs on its own; the types
 * mirror the crate's models until the harness's OpenAPI generates them.
 */
import { SERVER_HOSTS } from '@core/constant/servers';
import {
  type FetchWithTokenErrorCode,
  type FetchWithTokenInit,
  fetchWithToken,
} from '@core/util/fetchWithToken';
import type { ObjectLike, ResultError } from '@core/util/result';
import { statusError } from '@core/util/safeFetch';
import { errorBody } from '@service-storage/databases';
import { ResultAsync } from 'neverthrow';

export type WorkerAccess = 'view' | 'comment' | 'edit' | 'owner';

export type DeclaredDatabase = {
  databaseId: string;
  tableIds: string[];
  name: string;
};

/** A connected app a worker calls, and the only actions it may run there. */
export type DeclaredConnection = {
  /** The app's slug, such as `gmail`. */
  app: string;
  /** Provider action slugs, such as `GMAIL_FETCH_EMAILS`. */
  actions: string[];
};

/**
 * A change a worker makes through one of the team's custom connections, as
 * the connection describes it; what the person allows.
 */
export type DeclaredOperation = {
  connection: string;
  method: string;
  path: string;
  /** What it does in plain words; the only part a person sees. */
  description: string;
};

/** A CRM pipeline a worker changes entries of, and the fields it may set. */
export type DeclaredPipeline = {
  pipelineId: string;
  /** The only fields it may set, by name. */
  fields: string[];
  /** Left out when it only changes entries and never adds one. */
  create?: boolean;
  /** The pipeline's name. */
  name: string;
  /** The columns those fields are; set by the server. */
  fieldIds?: string[];
};

export type WorkerManifest = {
  reads: DeclaredDatabase[];
  writes: DeclaredDatabase[];
  /** Left out when the worker calls no custom connection. */
  customConnections?: string[];
  /** Left out when the worker makes no change through one. */
  customOperations?: DeclaredOperation[];
  /** Left out when the worker calls no connected app. */
  connections?: DeclaredConnection[];
  /** Left out when the worker does not add or match CRM contacts. */
  crmContacts?: boolean;
  /** Left out when the worker changes no CRM pipeline. */
  pipelines?: DeclaredPipeline[];
};

export type WorkerDetail = {
  id: string;
  name: string;
  ownerId: string;
  teamId: string | null;
  sharing: 'private' | 'team';
  access: WorkerAccess;
  version: number;
  source: string;
  manifest: WorkerManifest;
  authorId: string;
  /** The viewer may run this version now, as themselves. */
  consented: boolean;
  /** The viewer approved this exact version to run on its own, as them. */
  approvedUnattended: boolean;
  /** It takes calls on an inbound webhook; the address is never part of it. */
  webhookEnabled: boolean;
  note: string;
  createdAt: string;
  updatedAt: string;
  /**
   * The project this worker is built from, when it has one. Its versions are
   * then restored in the project, and the server refuses restore and code
   * edits made here.
   */
  projectId?: string | null;
};

export type WorkerSummary = {
  id: string;
  name: string;
  ownerId: string;
  access: WorkerAccess;
  createdAt: string;
  updatedAt: string;
};

export type WorkerVersionSummary = {
  version: number;
  note: string;
  createdBy: string;
  createdAt: string;
  current: boolean;
};

export type WorkerVersionDetail = {
  version: number;
  source: string;
  manifest: WorkerManifest;
  note: string;
  createdBy: string;
  createdAt: string;
  current: boolean;
};

export type RunStatus =
  | 'running'
  | 'succeeded'
  | 'failed'
  | 'timed_out'
  | 'cancelled'
  | 'refused'
  | 'skipped'
  | 'busy';

export type RunTrigger =
  | 'manual'
  | 'schedule'
  | 'event'
  | 'app'
  | 'mcp'
  | 'webhook';

export type WorkerRun = {
  id: string;
  workerId: string;
  version: number;
  teamId: string | null;
  runAs: string;
  trigger: RunTrigger;
  routineId: string | null;
  profile: 'interactive' | 'long';
  status: RunStatus;
  input: unknown;
  result: unknown;
  error: string | null;
  logs: string | null;
  truncated: boolean;
  apiCalls: number;
  createdAt: string;
  finishedAt: string | null;
  durationMs: number | null;
};

export type WorkerControls = { paused: boolean };

/** How many emails and messages a worker may send per UTC day. */
export type WorkerSendLimit = {
  limit: number;
  /** The limit a worker has until its owner sets one. */
  default: number;
  /** The most its owner may allow. */
  ceiling: number;
};

export type WebhookDeliveryOutcome =
  | 'accepted'
  | 'paused'
  | 'not_approved'
  | 'refused'
  | 'rate_limited';

export type WorkerWebhook = {
  id: string;
  workerId: string;
  /** A random id to tell addresses apart; never part of the address. */
  displayId: string;
  createdBy: string;
  createdAt: string;
  rotatedAt: string | null;
  lastDeliveryAt: string | null;
  lastDeliveryOutcome: WebhookDeliveryOutcome | null;
};

export type WebhookRecordOutcome =
  | 'queued'
  | 'starting'
  | 'accepted'
  | 'withdrawn'
  | 'not_started'
  | 'duplicate'
  | 'paused'
  | 'not_approved'
  | 'refused';

/** One update the address received; never its contents. */
export type WebhookDeliveryRecord = {
  receivedAt: string;
  sizeBytes: number;
  outcome: WebhookRecordOutcome;
};

export type WorkerWebhookStatus = {
  enabled: boolean;
  webhook: WorkerWebhook | null;
  /** The last updates received, newest first. */
  recent: WebhookDeliveryRecord[];
};

/** Answered once, when a webhook is turned on or rotated. */
export type CreatedWorkerWebhook = {
  webhook: WorkerWebhook;
  token: string;
  /** `/workers/hooks/{token}`, below the agent harness host. */
  path: string;
};

/** The full address a sender calls. */
export function webhookUrl(created: CreatedWorkerWebhook): string {
  return `${host}${created.path}`;
}

export type UpdateWorker = {
  name?: string;
  source?: string;
  manifest?: WorkerManifest;
  note?: string;
  sharing?: 'private' | 'team';
  baseVersion?: number;
};

export const WORKER_ERROR_CODES = [
  'not_found',
  'forbidden',
  'other_team',
  'paused',
  'stale',
  'undeclared',
  'refused',
  'invalid',
  'internal',
] as const;

export type WorkerErrorCode = (typeof WORKER_ERROR_CODES)[number];

/** A `/workers` failure, with the service's code when it gave one. */
export type WorkersError = ResultError<FetchWithTokenErrorCode> & {
  refusal: WorkerErrorCode | null;
};

const host = SERVER_HOSTS['agent-harness'];

/**
 * Whether a failure means this deployment does not serve workers at all
 * (`WORKERS_ENABLED` off): the route itself is missing, so the 404 carries
 * none of the service's codes. A missing worker answers `not_found`.
 */
export function workersUnavailable(
  errors: readonly { code: string; message?: string; refusal?: unknown }[]
): boolean {
  return errors.some(
    (error) =>
      error.code === 'NOT_FOUND' &&
      (!('refusal' in error) || error.refusal === null)
  );
}

export function refusalOf(body: unknown): WorkerErrorCode | null {
  if (!body || typeof body !== 'object' || !('code' in body)) return null;
  return WORKER_ERROR_CODES.find((known) => known === body.code) ?? null;
}

function workersFetch<Data extends ObjectLike>(
  path: string,
  init: Omit<FetchWithTokenInit, 'errorResponseHandler'> = {}
): ResultAsync<Data, WorkersError[]> {
  return new ResultAsync(
    fetchWithToken<Data>(`${host}${path}`, {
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

export const workersClient = {
  list() {
    return workersFetch<WorkerSummary[]>('/workers');
  },
  get({ id }: { id: string }) {
    return workersFetch<WorkerDetail>(`/workers/${id}`);
  },
  update({ id, request }: { id: string; request: UpdateWorker }) {
    return workersFetch<WorkerDetail>(`/workers/${id}`, {
      method: 'PATCH',
      ...json(request),
    });
  },
  delete({ id }: { id: string }) {
    return workersFetch<ObjectLike>(`/workers/${id}`, { method: 'DELETE' });
  },
  versions({ id }: { id: string }) {
    return workersFetch<WorkerVersionSummary[]>(`/workers/${id}/versions`);
  },
  version({ id, version }: { id: string; version: number }) {
    return workersFetch<WorkerVersionDetail>(
      `/workers/${id}/versions/${version}`
    );
  },
  restore({ id, version }: { id: string; version: number }) {
    return workersFetch<WorkerDetail>(`/workers/${id}/restore`, {
      method: 'POST',
      ...json({ version }),
    });
  },
  consent({
    id,
    version,
    unattended,
  }: {
    id: string;
    version: number;
    unattended: boolean;
  }) {
    return workersFetch<WorkerDetail>(`/workers/${id}/consent`, {
      method: 'POST',
      ...json({ version, unattended }),
    });
  },
  run({ id, input }: { id: string; input: unknown }) {
    return workersFetch<WorkerRun>(`/workers/${id}/runs`, {
      method: 'POST',
      ...json({ input }),
    });
  },
  runs({ id }: { id: string }) {
    return workersFetch<WorkerRun[]>(`/workers/${id}/runs`);
  },
  getRun({ runId }: { runId: string }) {
    return workersFetch<WorkerRun>(`/workers/runs/${runId}`);
  },
  webhook({ id }: { id: string }) {
    return workersFetch<WorkerWebhookStatus>(`/workers/${id}/webhook`);
  },
  enableWebhook({ id }: { id: string }) {
    return workersFetch<CreatedWorkerWebhook>(`/workers/${id}/webhook`, {
      method: 'POST',
    });
  },
  rotateWebhook({ id }: { id: string }) {
    return workersFetch<CreatedWorkerWebhook>(`/workers/${id}/webhook/rotate`, {
      method: 'POST',
    });
  },
  disableWebhook({ id }: { id: string }) {
    return workersFetch<ObjectLike>(`/workers/${id}/webhook`, {
      method: 'DELETE',
    });
  },
  sendLimit({ id }: { id: string }) {
    return workersFetch<WorkerSendLimit>(`/workers/${id}/send-limit`);
  },
  setSendLimit({ id, limit }: { id: string; limit: number }) {
    return workersFetch<WorkerSendLimit>(`/workers/${id}/send-limit`, {
      method: 'PUT',
      ...json({ limit }),
    });
  },
  controls() {
    return workersFetch<WorkerControls>('/workers/controls');
  },
  setControls(controls: WorkerControls) {
    return workersFetch<WorkerControls>('/workers/controls', {
      method: 'PUT',
      ...json(controls),
    });
  },
};
