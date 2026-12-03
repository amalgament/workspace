/**
 * Client for the `/prospecting` routes on the cognition host (served by
 * `agent_harness_service`, mounted beside `/ai/skipped`). Hand-written mirror
 * of `prospecting::inbound::axum_router`; replace with the generated schema on
 * the next client regeneration.
 *
 * What a run charged is read from the run history (`runs`), never from a
 * run's report.
 */
import { SERVER_HOSTS } from '@core/constant/servers';
import { fetchWithToken } from '@core/util/fetchWithToken';
import type { ObjectLike, ResultError } from '@core/util/result';
import { type BaseFetchErrorCode, statusError } from '@core/util/safeFetch';
import { z } from 'zod';

export type ProspectListKind = 'companies' | 'people';

/** Why a run stopped before finding everything it looked for. */
export type ProspectingStopped =
  | 'run_limit'
  | 'day_limit'
  | 'out_of_credit'
  | 'spend_limit'
  | 'exhausted'
  | 'provider_failed';

export type ProspectList = {
  id: string;
  teamId: string;
  name: string;
  kind: ProspectListKind;
  databaseId: string;
  rows: number;
  recipe: unknown;
  createdAt: string;
  refreshedAt: string;
};

/** What a run did: rows only; its charge is in the run history. */
export type ProspectingRunReport = {
  runId: string;
  list: ProspectList;
  added: number;
  duplicates: number;
  stopped?: ProspectingStopped | null;
};

/**
 * A new list's search, in the server's camelCase field names.
 */
export type NewProspectList =
  | {
      name: string;
      kind: 'companies';
      industries?: string[];
      locations?: string[];
      keywords?: string[];
      minEmployees?: number;
      maxEmployees?: number;
      rows?: number;
    }
  | { name: string; kind: 'local_businesses'; search: string; country?: string }
  | {
      name: string;
      kind: 'people';
      titles?: string[];
      companyDomains?: string[];
      locations?: string[];
      rows?: number;
    };

/** A list's fields, by the server's field names. */
export type ProspectFields = Partial<
  Record<
    | 'name'
    | 'title'
    | 'company'
    | 'website'
    | 'email'
    | 'phone'
    | 'linkedin'
    | 'location'
    | 'industry'
    | 'employees'
    | 'rating'
    | 'description'
    | 'source'
    | 'fetched_at',
    string
  >
>;

export type ProspectRow = { rowId: string; fields: ProspectFields };

export type ProspectRowsPage = {
  list: ProspectList;
  rows: ProspectRow[];
  next?: string | null;
};

export type ProspectingPipelineChoice =
  | { kind: 'existing'; id: string }
  | { kind: 'new'; name: string };

export type ProspectingCrmRequest = {
  pipeline?: ProspectingPipelineChoice;
  stage?: string;
};

export type ProspectingCrmSent = {
  created: number;
  existing: number;
  addedToPipeline: number;
  pipelineId?: string | null;
  skipped: number;
  /** People left out because the workspace marks them do not contact. */
  doNotContact: number;
};

export type ProspectingRunAction = 'find' | 'refresh' | 'emails';

/** Where a run stands: paid runs are settled, then done once saved. */
export type ProspectingRunStatus = 'running' | 'failed' | 'settled' | 'done';

/** One run in the workspace's history, with what it charged. */
export type ProspectingRun = {
  runId: string;
  listId: string;
  teamId: string;
  action: ProspectingRunAction;
  status: ProspectingRunStatus;
  added: number;
  duplicates: number;
  calls: number;
  stopped?: ProspectingStopped | null;
  /** Credits (cents) charged; null while the run is still being settled. */
  chargedMinor?: number | null;
  startedAt: string;
  finishedAt?: string | null;
};

/** The research limits and what the workspace's runs charged today. */
export type ProspectingLimits = {
  runMicros: number;
  dayMicros: number;
  chargedTodayMinor: number;
};

/** The most a search can spend before it runs. */
export type ProspectingEstimate = {
  rows: number;
  calls: number;
  maxMicros: number;
  capped: boolean;
};

/** A search to price: a new list's body without its name. */
export type ProspectingSearch = DistributiveOmit<NewProspectList, 'name'>;

type DistributiveOmit<T, K extends PropertyKey> = T extends unknown
  ? Omit<T, K>
  : never;

export const PROSPECTING_ERROR_CODES = [
  'not_available',
  'not_found',
  'invalid',
  'not_billable',
  'run_running',
  'internal',
] as const;
export type ProspectingErrorCode = (typeof PROSPECTING_ERROR_CODES)[number];

const errorBody = z.object({
  code: z.enum(PROSPECTING_ERROR_CODES),
  message: z.string(),
});

/** Keeps the server's code and wording; other failures keep the status error. */
async function prospectingErrorResponse(
  response: Response
): Promise<ResultError<ProspectingErrorCode | BaseFetchErrorCode>> {
  try {
    const body = errorBody.safeParse(await response.json());
    if (body.success) return body.data;
  } catch {
    // Not a prospecting error body, such as a gateway timeout page.
  }
  return statusError(response.status);
}

const root = `${SERVER_HOSTS['cognition-service']}/prospecting`;
const list = (id: string) => `${root}/lists/${encodeURIComponent(id)}`;

function get<T extends ObjectLike>(url: string) {
  return fetchWithToken<T, ProspectingErrorCode>(url, {
    method: 'GET',
    errorResponseHandler: prospectingErrorResponse,
  });
}

function post<T extends ObjectLike>(url: string, body: unknown) {
  return fetchWithToken<T, ProspectingErrorCode>(url, {
    method: 'POST',
    body: JSON.stringify(body),
    headers: { 'Content-Type': 'application/json' },
    errorResponseHandler: prospectingErrorResponse,
  });
}

export const prospectingClient = {
  status: () => get<{ available: boolean }>(`${root}/status`),
  lists: () => get<ProspectList[]>(`${root}/lists`),
  /**
   * Each run carries its id: a request sent again with the same id is
   * answered from the first run and never paid for twice.
   */
  create: (body: NewProspectList, runId: string) =>
    post<ProspectingRunReport>(`${root}/lists`, { ...body, runId }),
  refresh: (id: string, runId: string) =>
    post<ProspectingRunReport>(`${list(id)}/refresh`, { runId }),
  findEmails: (id: string, runId: string, maxPeople?: number) =>
    post<ProspectingRunReport>(`${list(id)}/emails`, { maxPeople, runId }),
  sendToCrm: (id: string, body: ProspectingCrmRequest) =>
    post<ProspectingCrmSent>(`${list(id)}/crm`, body),
  exportCsv: (id: string) =>
    post<{ documentId: string }>(`${list(id)}/export`, {}),
  rows: (id: string, after?: string) =>
    get<ProspectRowsPage>(
      `${list(id)}/rows?limit=200${after ? `&after=${encodeURIComponent(after)}` : ''}`
    ),
  runs: (listId?: string) =>
    get<ProspectingRun[]>(
      `${root}/runs${listId ? `?list=${encodeURIComponent(listId)}` : ''}`
    ),
  limits: () => get<ProspectingLimits>(`${root}/limits`),
  estimate: (search: ProspectingSearch) =>
    post<ProspectingEstimate>(`${root}/estimate`, search),
};
