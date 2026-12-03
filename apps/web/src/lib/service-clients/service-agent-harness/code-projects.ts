/** The workspace's code projects. Names and copy stay free of storage terms. */
import { SERVER_HOSTS } from '@core/constant/servers';
import {
  type FetchWithTokenInit,
  fetchWithToken,
} from '@core/util/fetchWithToken';
import type { ObjectLike } from '@core/util/result';
import { ResultAsync } from 'neverthrow';

export type CodeProject = {
  id: string;
  kind: 'worker' | 'internal_app' | 'external_app' | 'site';
  name: string;
  head_sha: string | null;
  default_branch: string;
};

export type CodeCommit = {
  sha: string;
  branch: string;
  message: string;
  /** Null for a version the system recovered, which no person wrote. */
  author_user_id: string | null;
  created_at: string;
  /** `main` for a version made in a draft that was since used. */
  merged_into?: string;
};

export type CodeDraft = {
  branch: string;
  base_sha: string;
  /** The draft's version when the list was loaded; using the draft names it. */
  head_sha?: string | null;
  created_by: string;
  state: string;
};

export type CodeFile = {
  path: string;
  content: string | null;
  encoding: 'utf8' | 'base64' | null;
};

/** Whether a project of kind `worker` can run, and as which app. */
export type CodeProjectRunState = {
  /** The app this project runs as, or null when it cannot run yet. */
  worker_id: string | null;
  /**
   * Why the newest saved version cannot run, in plain language. The last
   * version that could run, if any, stays the one that runs.
   */
  cant_run_reason: string | null;
};

const host = SERVER_HOSTS['agent-harness'];
const path = (id: string) => `/code/projects/${encodeURIComponent(id)}`;
const json = (body: unknown) => ({ body: JSON.stringify(body) });

function request<Data extends ObjectLike>(
  route: string,
  init: FetchWithTokenInit = {}
) {
  return new ResultAsync(fetchWithToken<Data>(`${host}${route}`, init));
}

export const codeProjectsClient = {
  list: () => request<CodeProject[]>('/code/projects/'),
  files: (id: string, reference?: string, folder?: string) => {
    const query = new URLSearchParams();
    if (reference) query.set('ref', reference);
    if (folder) query.set('path', folder);
    return request<ObjectLike>(
      `${path(id)}/files${query.size ? `?${query}` : ''}`
    );
  },
  read: (id: string, file: string, reference?: string) =>
    request<CodeFile[]>(`${path(id)}/files`, {
      method: 'POST',
      ...json({ paths: [file], ref: reference }),
    }),
  history: (id: string) =>
    request<CodeCommit[]>(`${path(id)}/history?limit=100`),
  drafts: (id: string) => request<CodeDraft[]>(`${path(id)}/drafts`),
  runState: (id: string) =>
    request<CodeProjectRunState>(`${path(id)}/run-state`),
  createDraft: (id: string) =>
    request<CodeDraft>(`${path(id)}/drafts`, { method: 'POST' }),
  /** `head` is the draft version the person was shown; a draft that
   * changed since is refused, so nothing unseen becomes current. */
  mergeDraft: (id: string, branch: string, head: string) =>
    request<{ sha: string }>(`${path(id)}/drafts/merge`, {
      method: 'POST',
      ...json({ draft: branch, head }),
    }),
  dropDraft: (id: string, branch: string) =>
    request<ObjectLike>(`${path(id)}/drafts/drop`, {
      method: 'POST',
      ...json({ draft: branch }),
    }),
  /** `message` is the new version's name, shown in the versions list. */
  restore: (id: string, sha: string, baseSha: string, message: string) =>
    request<{ sha: string }>(`${path(id)}/restore`, {
      method: 'POST',
      ...json({ sha, base_sha: baseSha, message }),
    }),
};
