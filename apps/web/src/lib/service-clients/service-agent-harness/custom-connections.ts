/**
 * The `/custom-connections` routes of `crates/custom_connections`, mounted
 * by the agent harness for a team's owners and admins, from their own
 * session. No answer ever carries a login.
 */
import { SERVER_HOSTS } from '@core/constant/servers';
import {
  type FetchWithTokenErrorCode,
  fetchWithToken,
} from '@core/util/fetchWithToken';
import type { ObjectLike, ResultError } from '@core/util/result';
import { statusError } from '@core/util/safeFetch';
import type {
  ConnectionAccess,
  ConnectionSummary,
  ConnectionTest,
  Secrets,
} from '@service-agent-harness/generated/schemas';
import { errorBody } from '@service-storage/databases';
import { ResultAsync } from 'neverthrow';

export type {
  AuthKind,
  ConnectionAccess,
  ConnectionSummary,
  ConnectionTest,
  FieldGuide,
  ReadPath,
  SecretField,
  Secrets,
  SignInReason,
  SignInRefusal,
  TestOutcome,
  WriteOperation,
} from '@service-agent-harness/generated/schemas';

/** A `/custom-connections` failure. */
export type CustomConnectionsError = ResultError<FetchWithTokenErrorCode>;

const host = SERVER_HOSTS['agent-harness'];

function connectionsFetch<Data extends ObjectLike>(
  path: string,
  init: RequestInit = {}
): ResultAsync<Data, CustomConnectionsError[]> {
  return new ResultAsync(
    fetchWithToken<Data>(`${host}${path}`, {
      ...init,
      errorResponseHandler: async (response) => {
        const { message } = await errorBody(response);
        return { ...statusError(response.status), message };
      },
    })
  );
}

/** A team's settings for custom connections. */
export type TeamConnectionSettings = {
  /** Whether this workspace lets members make connections at all. */
  membersCanBeAllowed: boolean;
  /** Whether members who are not owners or admins may make connections. */
  membersMayCreate: boolean;
};

export const customConnectionsClient = {
  /** The caller's team's settings for custom connections. */
  settings() {
    return connectionsFetch<TeamConnectionSettings>(
      '/custom-connections/settings'
    );
  },
  /** Let the team's members make connections, or stop them (owners, admins). */
  setMembersMayCreate({ membersMayCreate }: { membersMayCreate: boolean }) {
    return connectionsFetch<TeamConnectionSettings>(
      '/custom-connections/settings',
      { method: 'PUT', body: JSON.stringify({ membersMayCreate }) }
    );
  },
  /** One of the caller's team's connections, without its login. */
  get({ id }: { id: string }) {
    return connectionsFetch<ConnectionSummary>(
      `/custom-connections/${encodeURIComponent(id)}`
    );
  },
  /** Remove a connection; what was entered stays valid inside the app. */
  delete({ id }: { id: string }) {
    return connectionsFetch<ObjectLike>(
      `/custom-connections/${encodeURIComponent(id)}`,
      { method: 'DELETE' }
    );
  },
  /** One GET with the stored login; answers only whether it was accepted. */
  test({ id }: { id: string }) {
    return connectionsFetch<ConnectionTest>(
      `/custom-connections/${encodeURIComponent(id)}/test`,
      { method: 'POST' }
    );
  },
  /**
   * Confirm what a connection may read and change: the suggested items the
   * person kept. Nothing is called through it before this.
   */
  confirmAccess({ id, access }: { id: string; access: ConnectionAccess }) {
    return connectionsFetch<ConnectionSummary>(
      `/custom-connections/${encodeURIComponent(id)}/access`,
      { method: 'PUT', body: JSON.stringify(access) }
    );
  },
  /**
   * Replace a connection's whole login; answers it without the login.
   * `signInHost` is the host the page showed the login goes to for sign-in
   * (the token host, else the API host): the server refuses the login once
   * the connection signs in anywhere else.
   */
  replaceSecrets({
    id,
    secrets,
    signInHost,
  }: {
    id: string;
    secrets: Secrets;
    signInHost: string;
  }) {
    return connectionsFetch<ConnectionSummary>(
      `/custom-connections/${encodeURIComponent(id)}/secrets`,
      { method: 'PUT', body: JSON.stringify({ secrets, signInHost }) }
    );
  },
};
