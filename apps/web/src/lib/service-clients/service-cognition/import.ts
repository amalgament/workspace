/**
 * Client for the import pipeline on the document cognition service.
 *
 * Types are hand-written mirrors of the `import` crate's API models (not
 * yet in the generated schemas; replace with generated types on the next
 * codegen run).
 */
import { SERVER_HOSTS } from '@core/constant/servers';
import {
  type FetchWithTokenErrorCode,
  fetchWithToken,
} from '@core/util/fetchWithToken';
import type { ObjectLike, ResultError } from '@core/util/result';
import type { SafeFetchInit } from '@core/util/safeFetch';
import type { Result } from 'neverthrow';
import {
  type AI_USAGE_LIMIT_ERROR,
  aiUsageErrorResponseHandler,
} from '../ai-usage-limit';
import type {
  MappedImportReport,
  NotionImportReport,
} from './generated/schemas';

export type {
  MappedImportReport,
  NotionImportReport,
} from './generated/schemas';

const dcsHost: string = SERVER_HOSTS['cognition-service'];

function importFetch(
  url: string,
  init?: SafeFetchInit
): Promise<Result<void, ResultError<FetchWithTokenErrorCode>[]>>;
function importFetch<T extends ObjectLike>(
  url: string,
  init?: SafeFetchInit
): Promise<Result<T, ResultError<FetchWithTokenErrorCode>[]>>;
function importFetch<T extends ObjectLike = never>(
  url: string,
  init?: SafeFetchInit
):
  | Promise<Result<T, ResultError<FetchWithTokenErrorCode>[]>>
  | Promise<Result<void, ResultError<FetchWithTokenErrorCode>[]>> {
  return fetchWithToken<T>(`${dcsHost}${url}`, init);
}

import type {
  ImportKind,
  ImportRun,
  ImportSource,
  RunStatus,
} from './generated/schemas';

export type { ImportKind, ImportRun, ImportSource } from './generated/schemas';

export type ImportEntityStatus =
  | 'staged'
  | 'importing'
  | 'imported'
  | 'discarded';

export type ImportInitiator =
  | 'onboarding'
  | 'chat'
  | 'archive'
  | 'manual'
  | 'one_click';

export type ImportRunStatus = RunStatus;

/** Metadata shape for staged Linear issues (`source === 'linear'`). */
export type LinearIssueMeta = {
  identifier?: string | null;
  title: string;
  description?: string | null;
  status?: string | null;
  priority?: string | null;
  assignee?: string | null;
  assignee_email?: string | null;
  url?: string | null;
};

/** Metadata shape for staged Notion pages (`source === 'notion'`). */
export type NotionDocMeta = {
  title: string;
  url?: string | null;
  summary?: string | null;
};

export type SlackParticipant = {
  name: string;
  email?: string | null;
};

/** Metadata shape for staged Slack channels (`source === 'slack'`). */
export type SlackChannelMeta = {
  name: string;
  channel_id?: string | null;
  purpose?: string | null;
  participants?: SlackParticipant[];
  member_count?: number | null;
  archived?: boolean;
  members_resolved?: boolean;
};

/** One row of the import ledger. */
export type ImportEntity = {
  id: string;
  /** Owner; teammates' team-imported rows carry the teammate's id. */
  user_id: string;
  team_id?: string | null;
  source: ImportSource;
  kind: ImportKind;
  foreign_id: string;
  /** The row this item was imported under, when it was part of a tree. */
  parent_id?: string | null;
  /** The agent session review that approved importing it, if any. */
  review_id?: string | null;
  status: ImportEntityStatus;
  initiator: ImportInitiator;
  /** Per-source metadata; shape keyed by `source` (see the Meta types). */
  metadata: Record<string, unknown>;
  entity_id?: string | null;
  entity_type?: string | null;
  last_error?: string | null;
  created_at: string;
  updated_at: string;
};

export type ImportState = {
  runs: ImportRun[];
  entities: ImportEntity[];
};

export type RunImportOutcome = {
  discarded: number;
  importing: number;
};

/** CRMs whose companies, contacts, pipelines and deals import into the CRM. */
export type CrmImportSource =
  | 'hubspot'
  | 'pipedrive'
  | 'attio'
  | 'salesforce'
  | 'close'
  | 'gohighlevel';

/** Task tools, imported only in one click. */
export type TaskToolImportSource =
  | 'asana'
  | 'trello'
  | 'clickup'
  | 'github'
  | 'todoist'
  | 'monday';

/** Workspaces a one-click import can copy whole. */
export type WorkspaceImportSource =
  | 'notion'
  | 'linear'
  | 'jira'
  | CrmImportSource
  | TaskToolImportSource;

/**
 * A workspace report with the one-click fields the server adds: whether the
 * run imports everything with no review, and where Notion pages land.
 */
export type EverythingReport = NotionImportReport & {
  oneClick?: boolean;
  rootFolderId?: string | null;
};

/** One past one-click import, with its report once it ended. */
export type OneClickRun = {
  id: string;
  source: WorkspaceImportSource;
  status: ImportRunStatus;
  error?: string | null;
  report?: EverythingReport | null;
  startedAt: string;
  finishedAt?: string | null;
};

export const importClient = {
  /**
   * Import everything the source holds, with no AI and no review. Rerunning
   * adds only what is new.
   */
  async importEverything(
    source: WorkspaceImportSource,
    sharing?: 'team' | 'personal'
  ) {
    return await importFetch<EverythingReport>(`/import/everything/${source}`, {
      method: 'POST',
      body: JSON.stringify(sharing ? { sharing } : {}),
    });
  },
  /** Where a one-click import of `source` stands. */
  async getEverythingReport(source: WorkspaceImportSource) {
    return await importFetch<EverythingReport>(`/import/everything/${source}`, {
      method: 'GET',
    });
  },
  /** The user's one-click imports, newest first. */
  async listEverythingRuns() {
    return await importFetch<OneClickRun[]>('/import/everything', {
      method: 'GET',
    });
  },

  /** Report on the selected reviewed workspace source. */
  async getWorkspaceReport(source: WorkspaceImportSource) {
    return await importFetch<NotionImportReport>(
      `/import/workspaces/${source}`,
      { method: 'GET' }
    );
  },
  /**
   * Approve this source's ready plan, as the signed-in person: the plan is
   * written as staged. The server refuses anything but a person's own
   * session (403) and a source with no plan waiting (409).
   */
  async approveWorkspace(source: WorkspaceImportSource, planId: string) {
    return await importFetch<NotionImportReport>(
      `/import/workspaces/${source}/approve`,
      { method: 'POST', body: JSON.stringify({ planId }) }
    );
  },
  /** Stop this source only, preserving completed entities. */
  async cancelWorkspace(source: WorkspaceImportSource) {
    return await importFetch<NotionImportReport>(
      `/import/workspaces/${source}/cancel`,
      { method: 'POST' }
    );
  },
  /** Where an import through a mapping stands: mapping, estimate, progress. */
  async getMappedImport(id: string) {
    return await importFetch<MappedImportReport>(`/import/mapped/${id}`, {
      method: 'GET',
    });
  },
  /** Dismiss a proposed mapping or stop its copy; copied records stay. */
  async cancelMappedImport(id: string) {
    return await importFetch<MappedImportReport>(
      `/import/mapped/${id}/cancel`,
      { method: 'POST' }
    );
  },
  /**
   * Forget the records a stopped copy left to check, so the next import
   * writes them again; any that were written are then duplicated.
   */
  async retryUnconfirmed(id: string) {
    return await importFetch<MappedImportReport>(
      `/import/mapped/${id}/retry-unconfirmed`,
      { method: 'POST' }
    );
  },
  /** Discovery runs plus visible ledger rows for the authenticated user. */
  async getState() {
    return await importFetch<ImportState>('/import/state', { method: 'GET' });
  },

  /** Accept staged rows (starts import jobs) and/or discard staged rows. */
  async runImport(args: { import_ids: string[]; discard_ids: string[] }) {
    return await fetchWithToken<RunImportOutcome, typeof AI_USAGE_LIMIT_ERROR>(
      `${dcsHost}/import/run`,
      {
        method: 'POST',
        body: JSON.stringify(args),
        errorResponseHandler: aiUsageErrorResponseHandler,
      }
    );
  },

  /** Discover candidates for manual selection. */
  async discover(source: ImportSource) {
    return await importFetch(`/import/runs/${source}/discover`, {
      method: 'POST',
    });
  },

  /** Where the Notion workspace import stands. */
  async getNotionReport() {
    return await importFetch<NotionImportReport>('/import/notion', {
      method: 'GET',
    });
  },

  /** Stop planning or writing the Notion workspace import. */
  async cancelNotion() {
    return await importFetch<NotionImportReport>('/import/notion/cancel', {
      method: 'POST',
    });
  },
};
