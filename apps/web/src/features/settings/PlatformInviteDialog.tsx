import { t } from '@app/lib/i18n';
import { hasUnsavedWork } from '@components/app/unsaved-work';
import { fireAndForget } from '@core/util/fireAndForget';
import { setPostLoginRedirect } from '@core/util/postLoginRedirect';
import SpinnerIcon from '@icon/system/regular/spinner.svg';
import XIcon from '@icon/system/regular/x.svg';
import { fetchTeamPlatformOrg } from '@queries/team/platform-org';
import { Button, confirmDialog, Dialog, Panel } from '@ui';
import { ResultAsync } from 'neverthrow';
import {
  createSignal,
  For,
  getOwner,
  Match,
  onMount,
  Show,
  Switch,
} from 'solid-js';
import { z } from 'zod';
import {
  type InviteRole,
  type InviteTarget,
  resolveInviteTarget,
  sendPlatformInvite,
} from './platform-invite';
import {
  type InviteDraft,
  type InviteSurface,
  leavePage,
  stepUpForPlatformAction,
} from './platform-step-up';

const EMAIL_SCHEMA = z.string().email();

type Status = { tone: 'success' | 'failure'; text: string };

/**
 * This team's invite target: its linked organization, checked against the
 * browser's platform session. Shared by the dialog and the pending list.
 */
export async function loadInviteTarget(
  origin: string,
  fetchImpl?: typeof fetch
): Promise<InviteTarget> {
  const linked = await ResultAsync.fromPromise(
    fetchTeamPlatformOrg(),
    () => 'unavailable' as const
  );
  if (linked.isErr()) return { kind: 'error', message: undefined };
  return resolveInviteTarget(origin, linked.value, fetchImpl);
}

/**
 * The Amalgament team invite: the platform creates the invitation and emails
 * it, and the person joins through their account. It only ever invites into
 * the team's own linked organization. Mounted only while open.
 */
export function PlatformInviteDialog(props: {
  /** The platform's origin (`accountOrigin()`). */
  origin: string;
  onClose: () => void;
  /** Called after the platform accepted an invitation. */
  onSent?: () => void;
  /**
   * Where the dialog is open. With it, an invitation that needs a recent
   * sign-in reopens here, filled in, after the person signs in again.
   */
  surface?: InviteSurface;
  /** The invitation to start from: one kept across a fresh sign-in. */
  initial?: InviteDraft;
  /** Tests pass a fake. */
  fetch?: typeof fetch;
}) {
  const [resolution, setResolution] = createSignal<InviteTarget | null>(null);
  const [email, setEmail] = createSignal(props.initial?.email ?? '');
  const [chosenRole, setRole] = createSignal<InviteRole>(
    props.initial?.role ?? 'member'
  );
  const [pending, setPending] = createSignal(false);
  const [status, setStatus] = createSignal<Status | null>(null);
  // The platform wants a recent sign-in before it sends this invitation.
  const [needsSignIn, setNeedsSignIn] = createSignal(false);

  const resolve = async () => {
    setResolution(await loadInviteTarget(props.origin, props.fetch));
  };
  onMount(() => fireAndForget(resolve(), 'settings.platform-invite.orgs'));

  const org = () => {
    const r = resolution();
    return r?.kind === 'org' ? r.org : undefined;
  };
  const roles = (): InviteRole[] => {
    const r = resolution();
    return r?.kind === 'org' ? r.roles : [];
  };
  // Only a role the platform offers this account: one kept from before a
  // fresh sign-in may no longer be.
  const role = (): InviteRole =>
    roles().includes(chosenRole()) ? chosenRole() : 'member';
  // The account's members page is for the business's own people; Amalgament
  // support has no page there.
  const membersUrl = () => {
    const current = org();
    return current && current.role !== 'support'
      ? `${props.origin}/orgs/${encodeURIComponent(current.id)}`
      : undefined;
  };
  const roleLabel = (r: InviteRole) => {
    if (r === 'owner') return t('teamInvite.roleOwner');
    return r === 'admin'
      ? t('teamInvite.roleAdmin')
      : t('teamInvite.roleMember');
  };

  const updateEmail = (value: string) => {
    setEmail(value);
    setStatus(null);
  };

  const send = async () => {
    const current = org();
    const address = email().trim();
    if (!current || pending()) return;
    if (!EMAIL_SCHEMA.safeParse(address).success) {
      setStatus({ tone: 'failure', text: t('teamInvite.invalidEmail') });
      return;
    }
    setPending(true);
    setStatus(null);
    const result = await sendPlatformInvite(
      props.origin,
      current.id,
      address,
      role(),
      props.fetch
    );
    setPending(false);
    if (!result.ok) {
      setNeedsSignIn(result.reauth);
      if (result.reauth) return;
      setStatus({
        tone: 'failure',
        text: result.message ?? t('teamInvite.failed'),
      });
      return;
    }
    setNeedsSignIn(false);
    setEmail('');
    props.onSent?.();
    setStatus({
      tone: 'success',
      text: result.delivered
        ? t('teamInvite.sent', { email: result.email })
        : t('teamInvite.sentMailFailed', { email: result.email }),
    });
  };

  return (
    <Dialog open onOpenChange={(open) => !open && props.onClose()}>
      <Panel depth={2} class="max-h-[75vh] text-ink rounded-xl">
        <Panel.Header class="px-2 gap-1">
          <Dialog.CloseButton
            as={Button}
            variant="ghost"
            size="icon-sm"
            aria-label={t('teamInvite.close')}
          >
            <XIcon class="size-3.5 touch:size-6 shrink-0 pointer-events-none" />
          </Dialog.CloseButton>
          <Dialog.Title as="span" class="text-sm font-medium p-0 m-0">
            {t('teamInvite.title')}
          </Dialog.Title>
        </Panel.Header>

        <Panel.Body class="p-3 flex flex-col gap-3">
          <p class="text-xs text-ink-muted">{t('teamInvite.description')}</p>
          <Switch>
            <Match when={resolution() === null}>
              <div class="flex items-center gap-2 text-sm text-ink-muted">
                <SpinnerIcon class="size-4 animate-spin" />
                {t('teamInvite.loading')}
              </div>
            </Match>
            <Match when={resolution()?.kind === 'error'}>
              <p class="text-sm text-failure-ink" role="alert">
                {(() => {
                  const r = resolution();
                  return (
                    (r?.kind === 'error' ? r.message : undefined) ??
                    t('teamInvite.orgUnavailable')
                  );
                })()}
              </p>
            </Match>
            <Match when={resolution()?.kind === 'mismatch'}>
              <AccountMismatch origin={props.origin} />
            </Match>
            <Match when={resolution()?.kind === 'not-linked'}>
              <p class="text-sm text-ink">{t('teamInvite.notLinked')}</p>
            </Match>
            <Match when={org()}>
              <form
                class="flex flex-col gap-3"
                onSubmit={(event) => {
                  event.preventDefault();
                  fireAndForget(send(), 'settings.platform-invite.send');
                }}
              >
                <label class="flex flex-col gap-1 text-sm text-ink">
                  {t('teamInvite.emailLabel')}
                  <input
                    type="email"
                    value={email()}
                    onInput={(e) => updateEmail(e.currentTarget.value)}
                    placeholder={t('teamInvite.emailPlaceholder')}
                    class="settings-input w-full"
                    autocomplete="off"
                  />
                </label>
                <Show when={roles().length > 1}>
                  <label class="flex flex-col gap-1 text-sm text-ink">
                    {t('teamInvite.roleLabel')}
                    <select
                      class="settings-input w-full"
                      value={role()}
                      onChange={(e) => {
                        const picked = e.currentTarget.value;
                        // Only a role the platform offered this account.
                        setRole(roles().find((r) => r === picked) ?? 'member');
                      }}
                    >
                      <For each={roles()}>
                        {(r) => <option value={r}>{roleLabel(r)}</option>}
                      </For>
                    </select>
                  </label>
                </Show>
                <div class="flex justify-end gap-1 pt-1">
                  <Button
                    type="button"
                    variant="ghost"
                    disabled={pending()}
                    onClick={() => props.onClose()}
                  >
                    {t('teamInvite.cancel')}
                  </Button>
                  <Button
                    type="submit"
                    variant="primary"
                    disabled={pending() || email().trim() === ''}
                  >
                    <Show when={pending()} fallback={t('teamInvite.send')}>
                      <SpinnerIcon class="size-4 animate-spin" />
                    </Show>
                  </Button>
                </div>
              </form>
            </Match>
          </Switch>

          <Show when={needsSignIn() && org()}>
            {(current) => (
              <RecentSignInNotice
                origin={props.origin}
                orgId={current().id}
                resume={() =>
                  props.surface
                    ? {
                        surface: props.surface,
                        draft: { email: email().trim(), role: role() },
                      }
                    : undefined
                }
              />
            )}
          </Show>

          <Show when={status()}>
            {(s) => (
              <p
                class={
                  s().tone === 'success'
                    ? 'text-sm text-ink'
                    : 'text-sm text-failure-ink'
                }
                role={s().tone === 'success' ? 'status' : 'alert'}
              >
                {s().text}
              </p>
            )}
          </Show>

          <Show when={membersUrl()}>
            {(url) => (
              <a
                href={url()}
                target="_blank"
                rel="noopener"
                class="text-xs text-accent-ink underline self-start"
              >
                {t('teamInvite.manageMembers')}
              </a>
            )}
          </Show>
        </Panel.Body>
      </Panel>
    </Dialog>
  );
}

/**
 * The platform answered `reauthentication_required`: this account is signed
 * in, but the action needs a recent sign-in. Offers a fresh sign-in on the
 * account site that comes back to this page; asks first when other work on
 * the page would be lost. Never leaves by itself.
 */
export function RecentSignInNotice(props: {
  /** The platform's origin (`accountOrigin()`). */
  origin: string;
  /** The organization to come back into. */
  orgId: string;
  /** What to reopen after the sign-in, read when the person leaves. */
  resume?: () => { surface: InviteSurface; draft: InviteDraft } | undefined;
}) {
  const owner = getOwner();
  const [leaving, setLeaving] = createSignal(false);
  const signIn = async () => {
    setLeaving(true);
    const outcome = await stepUpForPlatformAction(
      {
        accountOrigin: props.origin,
        orgId: props.orgId,
        resume: props.resume?.(),
      },
      {
        hasUnsavedWork,
        confirmLeave: () =>
          confirmDialog(
            {
              title: t('teamInvite.reauthLeaveTitle'),
              body: t('teamInvite.reauthLeaveBody'),
              confirmLabel: t('teamInvite.reauthLeaveConfirm'),
            },
            { owner }
          ),
        keepReturnPage: setPostLoginRedirect,
        leave: leavePage,
        href: window.location.href,
        now: Date.now(),
      }
    );
    if (outcome === 'stayed') setLeaving(false);
  };
  return (
    <div class="flex flex-col gap-2" role="alert">
      <p class="text-sm text-ink">{t('teamInvite.reauthRequired')}</p>
      <Button
        type="button"
        variant="primary"
        class="self-start"
        disabled={leaving()}
        onClick={() => fireAndForget(signIn(), 'settings.platform-invite.step-up')}
      >
        {t('teamInvite.reauthSignIn')}
      </Button>
    </div>
  );
}

/**
 * The browser's account session is someone else, or one the account does not
 * let invite into this team's business: the person can switch accounts. The
 * dialog says nothing was sent; the pending list passes its own `message`.
 */
export function AccountMismatch(props: { origin: string; message?: string }) {
  return (
    <div class="flex flex-col gap-2" role="alert">
      <p class="text-sm text-ink">
        {props.message ?? t('teamInvite.accountMismatch')}
      </p>
      <a
        href={`${props.origin}/`}
        target="_blank"
        rel="noopener"
        class="text-sm text-accent-ink underline self-start"
      >
        {t('teamInvite.switchAccount')}
      </a>
    </div>
  );
}
