import { ResultAsync } from 'neverthrow';

/**
 * Team invitations in the Amalgament build go through the platform
 * (`VITE_ACCOUNT_ORIGIN`), where people sign in and join an organization: an
 * invitation from the workspace's own flow cannot be accepted there. Every
 * call carries the platform session cookie. The platform and the workspace
 * are the same site, and the platform allows this origin, with credentials,
 * on exactly the routes used here (its `workspaceCors` routes). There is no
 * service client for the platform, so this module is its whole wire adapter.
 *
 * The organization is always the one linked to the workspace's own team
 * (`amalgament_team_link`), never whichever one the browser's platform
 * session belongs to: that session can be another person's account.
 */

/**
 * How the platform session stands in the organization. `support` is
 * Amalgament support acting for the business: only the platform says who that
 * is (its `invitations/access` answer), never anything in this app.
 */
export type PlatformOrgRole = 'owner' | 'admin' | 'member' | 'support';

export type PlatformOrg = { id: string; name: string; role: PlatformOrgRole };

export type InviteRole = 'member' | 'admin' | 'owner';

const INVITE_ROLES: readonly InviteRole[] = ['member', 'admin', 'owner'];

/** Where this team's invitations go, or why they cannot go anywhere. */
export type InviteTarget =
  /**
   * The team's own organization, where this platform session may invite, and
   * the roles it may offer.
   */
  | { kind: 'org'; org: PlatformOrg; roles: InviteRole[] }
  /**
   * The platform session is another account, or one the platform does not
   * let invite into the team's organization.
   */
  | { kind: 'mismatch' }
  /** The team has no linked organization. */
  | { kind: 'not-linked' }
  | { kind: 'error'; message: string | undefined };

export type InviteResult =
  | { ok: true; email: string; delivered: boolean }
  /**
   * `reauth`: the platform wants a recent sign-in for this action
   * (`reauthentication_required`); a fresh sign-in on the account site, then
   * the same action again, gets it through.
   */
  | { ok: false; message: string | undefined; reauth: boolean };

/** A pending invitation, as the platform lists it (never its link). */
export type PendingInvite = {
  id: string;
  email: string;
  role: string;
  createdAt: string;
  expiresAt: string;
  expired: boolean;
};

export type PendingList =
  | { ok: true; items: PendingInvite[] }
  /** `denied`: the platform refused this account, as opposed to failing. */
  | { ok: false; message: string | undefined; denied: boolean };

export type Done =
  | { ok: true }
  | { ok: false; message: string | undefined; reauth: boolean };

type Fetch = typeof fetch;

const NO_RESPONSE = 'no-response' as const;

/** The parsed body, or undefined when there is none or it is not JSON. */
async function bodyOf(res: Response): Promise<unknown> {
  const parsed = await ResultAsync.fromPromise(res.json(), () => undefined);
  return parsed.isOk() ? parsed.value : undefined;
}

/** The platform's refusal text (`{ error: { message } }`), when it sent one. */
function errorText(body: unknown): string | undefined {
  const message = (body as { error?: { message?: unknown } } | undefined)?.error
    ?.message;
  return typeof message === 'string' && message ? message : undefined;
}

/** The platform's refusal code (`{ error: { code } }`), when it sent one. */
function errorCode(body: unknown): string | undefined {
  const code = (body as { error?: { code?: unknown } } | undefined)?.error
    ?.code;
  return typeof code === 'string' ? code : undefined;
}

/**
 * The platform signs this session in but wants a more recent sign-in for this
 * one action. Not an ended session: that is `unauthenticated`.
 */
function needsRecentSignIn(res: Response, body: unknown): boolean {
  return (
    res.status === 401 && errorCode(body) === 'reauthentication_required'
  );
}

function isOrg(value: unknown): value is PlatformOrg {
  const v = value as Partial<PlatformOrg> | null;
  return (
    !!v &&
    typeof v.id === 'string' &&
    typeof v.name === 'string' &&
    (v.role === 'owner' || v.role === 'admin' || v.role === 'member')
  );
}

/** Whether this membership role may invite on the platform (owners and admins). */
export function canInvite(role: PlatformOrgRole): boolean {
  return role === 'owner' || role === 'admin';
}

/**
 * The platform's own answer for one organization (`invitations/access`): how
 * the caller stands there and the roles it may invite as. Undefined unless it
 * names this organization, a standing that invites, and at least one role.
 */
function accessTarget(
  body: unknown,
  orgId: string
): Extract<InviteTarget, { kind: 'org' }> | undefined {
  const v = body as
    | { org?: { id?: unknown; name?: unknown }; as?: unknown; roles?: unknown }
    | undefined;
  const as = v?.as;
  if (as !== 'owner' && as !== 'admin' && as !== 'support') return undefined;
  if (v?.org?.id !== orgId || typeof v.org.name !== 'string') return undefined;
  const offered = Array.isArray(v.roles) ? v.roles : [];
  const roles = INVITE_ROLES.filter((role) => offered.includes(role));
  if (roles.length === 0) return undefined;
  return { kind: 'org', org: { id: orgId, name: v.org.name, role: as }, roles };
}

type Sent = { res: Response; body: unknown } | typeof NO_RESPONSE;

async function request(
  fetchImpl: Fetch,
  url: string,
  init: RequestInit
): Promise<Sent> {
  const sent = await ResultAsync.fromPromise(
    fetchImpl(url, { credentials: 'include', ...init }),
    () => NO_RESPONSE
  );
  if (sent.isErr()) return NO_RESPONSE;
  return { res: sent.value, body: await bodyOf(sent.value) };
}

/**
 * The team's own organization, `linkedOrgId`, when the browser's platform
 * session may invite into it: as an owner or admin, or because the platform
 * says so for this account (Amalgament support). Never another organization:
 * not the session's only one, not one with the team's name.
 */
export async function resolveInviteTarget(
  origin: string,
  linkedOrgId: string | null,
  fetchImpl: Fetch = fetch
): Promise<InviteTarget> {
  if (!linkedOrgId) return { kind: 'not-linked' };
  const sent = await request(fetchImpl, `${origin}/api/v1/orgs`, {
    method: 'GET',
    headers: { accept: 'application/json' },
  });
  if (sent === NO_RESPONSE) return { kind: 'error', message: undefined };
  if (!sent.res.ok) return { kind: 'error', message: errorText(sent.body) };
  const items = (sent.body as { items?: unknown } | undefined)?.items;
  const orgs = Array.isArray(items) ? items.filter(isOrg) : [];
  const linked = orgs.find((o) => o.id === linkedOrgId);
  if (linked && canInvite(linked.role)) {
    return { kind: 'org', org: linked, roles: invitableRoles(linked.role) };
  }
  // Not an owner or admin by membership: the platform decides whether this
  // account may still invite here, and as what.
  const asked = await request(
    fetchImpl,
    `${origin}/api/v1/orgs/${encodeURIComponent(linkedOrgId)}/invitations/access`,
    { method: 'GET', headers: { accept: 'application/json' } }
  );
  if (asked === NO_RESPONSE) return { kind: 'error', message: undefined };
  if (!asked.res.ok) return { kind: 'mismatch' };
  return accessTarget(asked.body, linkedOrgId) ?? { kind: 'mismatch' };
}

function refusal(sent: Sent): {
  ok: false;
  message: string | undefined;
  reauth: boolean;
} {
  if (sent === NO_RESPONSE) {
    return { ok: false, message: undefined, reauth: false };
  }
  return {
    ok: false,
    message: errorText(sent.body),
    reauth: needsRecentSignIn(sent.res, sent.body),
  };
}

function inviteResult(sent: Sent, email: string): InviteResult {
  if (sent === NO_RESPONSE || !sent.res.ok) return refusal(sent);
  const delivery = (sent.body as { delivery?: unknown } | undefined)?.delivery;
  return { ok: true, email, delivered: delivery !== 'failed' };
}

function isPending(value: unknown): value is PendingInvite {
  const v = value as Partial<PendingInvite> | null;
  return (
    !!v &&
    typeof v.id === 'string' &&
    typeof v.email === 'string' &&
    typeof v.role === 'string' &&
    typeof v.createdAt === 'string' &&
    typeof v.expiresAt === 'string' &&
    typeof v.expired === 'boolean'
  );
}

/** The organization's pending invitations, for whoever the platform lets list them. */
export async function listPlatformInvites(
  origin: string,
  orgId: string,
  fetchImpl: Fetch = fetch
): Promise<PendingList> {
  const sent = await request(
    fetchImpl,
    `${origin}/api/v1/orgs/${encodeURIComponent(orgId)}/invitations`,
    { method: 'GET', headers: { accept: 'application/json' } }
  );
  if (sent === NO_RESPONSE) {
    return { ok: false, message: undefined, denied: false };
  }
  if (!sent.res.ok) {
    return {
      ok: false,
      message: errorText(sent.body),
      denied: sent.res.status === 403 || sent.res.status === 404,
    };
  }
  const items = (sent.body as { items?: unknown } | undefined)?.items;
  return {
    ok: true,
    items: Array.isArray(items) ? items.filter(isPending) : [],
  };
}

/** Sends a pending invitation again, with a new link. */
export async function resendPlatformInvite(
  origin: string,
  orgId: string,
  invite: { id: string; email: string },
  fetchImpl: Fetch = fetch
): Promise<InviteResult> {
  const sent = await request(
    fetchImpl,
    `${origin}/api/v1/orgs/${encodeURIComponent(orgId)}/invitations/${encodeURIComponent(invite.id)}/resend`,
    {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: '{}',
    }
  );
  return inviteResult(sent, invite.email);
}

/** Withdraws a pending invitation; its link stops working. */
export async function cancelPlatformInvite(
  origin: string,
  inviteId: string,
  fetchImpl: Fetch = fetch
): Promise<Done> {
  const sent = await request(
    fetchImpl,
    `${origin}/api/v1/invitations/${encodeURIComponent(inviteId)}`,
    { method: 'DELETE' }
  );
  if (sent === NO_RESPONSE || !sent.res.ok) return refusal(sent);
  return { ok: true };
}

/** Invites one address to the organization; the platform sends the email. */
export async function sendPlatformInvite(
  origin: string,
  orgId: string,
  email: string,
  role: InviteRole,
  fetchImpl: Fetch = fetch
): Promise<InviteResult> {
  const sent = await request(
    fetchImpl,
    `${origin}/api/v1/orgs/${encodeURIComponent(orgId)}/invitations`,
    {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ email, role }),
    }
  );
  return inviteResult(sent, email);
}

/**
 * Roles an owner or admin may offer by membership: admin only when they own
 * the organization. Anyone else's roles come from the platform's answer.
 */
export function invitableRoles(role: PlatformOrgRole): InviteRole[] {
  if (role === 'owner') return ['member', 'admin'];
  return role === 'admin' ? ['member'] : [];
}
