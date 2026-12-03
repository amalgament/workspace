import { formatLocale, t } from '@app/lib/i18n';
import { fireAndForget } from '@core/util/fireAndForget';
import EnvelopeIcon from '@phosphor/envelope.svg';
import { Button } from '@ui';
import {
  createEffect,
  createSignal,
  For,
  Match,
  on,
  onMount,
  Show,
  Switch,
} from 'solid-js';
import {
  AccountMismatch,
  loadInviteTarget,
  RecentSignInNotice,
} from './PlatformInviteDialog';
import {
  cancelPlatformInvite,
  type InviteTarget,
  listPlatformInvites,
  type PendingInvite,
  type PendingList,
  resendPlatformInvite,
} from './platform-invite';
import { SettingsCard, SettingsSection } from './primitives';

type Status = { tone: 'success' | 'failure'; text: string };

function sentOn(iso: string): string {
  const date = new Date(iso);
  return Number.isNaN(date.getTime())
    ? ''
    : new Intl.DateTimeFormat(formatLocale(), { dateStyle: 'medium' }).format(
        date
      );
}

/**
 * The Amalgament build's pending invitations: the ones the team's linked
 * organization has outstanding on the platform, with Resend and Cancel. Shown
 * to whoever the platform lets list them (the business's owners and admins,
 * and Amalgament support when the platform says so); anyone else is told this
 * account cannot manage them, in the list's own words.
 */
export function PlatformPendingInvites(props: {
  /** The platform's origin (`accountOrigin()`). */
  origin: string;
  /** Bumped by the caller after an invitation is sent, to reload the list. */
  version?: number;
  /** Tests pass a fake. */
  fetch?: typeof fetch;
}) {
  const [target, setTarget] = createSignal<InviteTarget | null>(null);
  const [list, setList] = createSignal<PendingList | null>(null);
  const [busy, setBusy] = createSignal<string | null>(null);
  const [status, setStatus] = createSignal<Status | null>(null);
  // The platform wants a recent sign-in before it resends or cancels.
  const [needsSignIn, setNeedsSignIn] = createSignal(false);

  const orgId = () => {
    const current = target();
    return current?.kind === 'org' ? current.org.id : undefined;
  };

  const reload = async () => {
    const id = orgId();
    if (!id) return;
    setList(await listPlatformInvites(props.origin, id, props.fetch));
  };

  const load = async () => {
    setTarget(await loadInviteTarget(props.origin, props.fetch));
    await reload();
  };
  onMount(() => fireAndForget(load(), 'settings.platform-invites.load'));

  // Re-list when the caller says an invitation was sent.
  createEffect(
    on(
      () => props.version,
      () => fireAndForget(reload(), 'settings.platform-invites.reload'),
      { defer: true }
    )
  );
  const items = () => {
    const current = list();
    return current?.ok ? current.items : [];
  };

  const resend = async (invite: PendingInvite) => {
    const id = orgId();
    if (!id || busy()) return;
    setBusy(invite.id);
    setStatus(null);
    const result = await resendPlatformInvite(
      props.origin,
      id,
      invite,
      props.fetch
    );
    setBusy(null);
    setNeedsSignIn(!result.ok && result.reauth);
    if (!result.ok) {
      if (!result.reauth) {
        setStatus({
          tone: 'failure',
          text: result.message ?? t('teamInvite.pendingFailed'),
        });
      }
      return;
    }
    setStatus({
      tone: result.delivered ? 'success' : 'failure',
      text: result.delivered
        ? t('teamInvite.pendingResent', { email: invite.email })
        : t('teamInvite.pendingResentMailFailed', { email: invite.email }),
    });
    await reload();
  };

  const cancel = async (invite: PendingInvite) => {
    if (busy()) return;
    setBusy(invite.id);
    setStatus(null);
    const result = await cancelPlatformInvite(
      props.origin,
      invite.id,
      props.fetch
    );
    setBusy(null);
    setNeedsSignIn(!result.ok && result.reauth);
    if (!result.ok) {
      if (!result.reauth) {
        setStatus({
          tone: 'failure',
          text: result.message ?? t('teamInvite.pendingFailed'),
        });
      }
      return;
    }
    setStatus({
      tone: 'success',
      text: t('teamInvite.pendingCancelled', { email: invite.email }),
    });
    await reload();
  };

  // The account, or the platform's refusal to list, says this session cannot
  // manage the business's invitations.
  const denied = () => {
    const current = list();
    return (
      target()?.kind === 'mismatch' || (current?.ok === false && current.denied)
    );
  };
  const roleLabel = (role: string) => {
    if (role === 'owner') return t('teamInvite.pendingRoleOwner');
    return role === 'admin'
      ? t('teamInvite.pendingRoleAdmin')
      : t('teamInvite.pendingRoleMember');
  };

  const visible = () =>
    target()?.kind === 'mismatch' ||
    (list() !== null && (list()?.ok === false || items().length > 0)) ||
    status() !== null ||
    needsSignIn();

  return (
    <Show when={visible()}>
      <SettingsSection title={t('teamInvite.pendingTitle')}>
        <Switch>
          <Match when={denied()}>
            <AccountMismatch
              origin={props.origin}
              message={t('teamInvite.pendingNoAccess')}
            />
          </Match>
          <Match when={list()?.ok === false}>
            <p class="text-sm text-failure-ink" role="alert">
              {(() => {
                const current = list();
                return (
                  (current?.ok === false ? current.message : undefined) ??
                  t('teamInvite.pendingUnavailable')
                );
              })()}
            </p>
          </Match>
          <Match when={items().length > 0}>
            <SettingsCard>
              <For each={items()}>
                {(invite) => (
                  <div class="flex items-center justify-between gap-2 px-4 py-4">
                    <div class="flex items-center gap-3 min-w-0 flex-1">
                      <div class="size-8 rounded-full bg-accent/10 flex items-center justify-center shrink-0">
                        <EnvelopeIcon class="size-4 text-accent" />
                      </div>
                      <div class="min-w-0 flex-1">
                        <div class="text-sm text-ink truncate">
                          {invite.email}
                        </div>
                        <div class="text-xs text-ink-muted">
                          {roleLabel(invite.role)}
                          {' · '}
                          {t('teamInvite.pendingSent', {
                            date: sentOn(invite.createdAt),
                          })}
                          <Show when={invite.expired}>
                            {' · '}
                            {t('teamInvite.pendingExpired')}
                          </Show>
                        </div>
                      </div>
                    </div>
                    <Button
                      variant="ghost"
                      size="sm"
                      disabled={busy() !== null}
                      onClick={() =>
                        fireAndForget(
                          resend(invite),
                          'settings.platform-invites.resend'
                        )
                      }
                    >
                      {t('teamInvite.pendingResend')}
                    </Button>
                    <Button
                      variant="ghost"
                      size="sm"
                      disabled={busy() !== null}
                      onClick={() =>
                        fireAndForget(
                          cancel(invite),
                          'settings.platform-invites.cancel'
                        )
                      }
                    >
                      {t('teamInvite.pendingCancel')}
                    </Button>
                  </div>
                )}
              </For>
            </SettingsCard>
          </Match>
        </Switch>
        <Show when={needsSignIn() && orgId()}>
          {(id) => <RecentSignInNotice origin={props.origin} orgId={id()} />}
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
      </SettingsSection>
    </Show>
  );
}
