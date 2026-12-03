import { formatLocale, t } from '@app/lib/i18n';
import { toast } from '@core/component/Toast/Toast';
import { useUserId } from '@core/context/user';
import { getDisplayName, tryMacroId } from '@core/user';
import {
  useConnectionSharesQuery,
  useConnectionShareUsesQuery,
  useRevokeConnectionShareMutation,
  useShareConnectionMutation,
} from '@queries/connection-shares/shares';
import { useCurrentTeamQuery } from '@queries/team/teams';
import type {
  ShareGrantee,
  ShareMode,
  ShareUse,
} from '@service-cognition/client';
import { ToggleSwitch } from '@ui';
import { For, Show } from 'solid-js';
import { match } from 'ts-pattern';
import { SettingsSelect } from '../components/settings-select';
import { ConnectAction } from '../integration-ui';
import { SettingsRow, SettingsSection } from '../primitives';

function nameOf(userId: string) {
  return getDisplayName(tryMacroId(userId)) || userId;
}

function modeLabel(mode: ShareMode) {
  return match(mode)
    .with('read_only', () => t('connectionSharing.canView'))
    .with('read_write', () => t('connectionSharing.canMakeChanges'))
    .with('routine_drafts', () => t('connectionSharing.routineDraftsLabel'))
    .exhaustive();
}

/**
 * Mailbox apps team routines may create drafts in, by slug, with the name
 * the question shows. Matches the server's draft actions list.
 */
const DRAFT_APPS: Record<string, string> = {
  outlook: 'Outlook',
  gmail: 'Gmail',
};

function outcomeLabel(outcome: ShareUse['outcome']) {
  return match(outcome)
    .with('pending', () => t('connectionSharing.outcomePending'))
    .with('ok', () => t('connectionSharing.outcomeOk'))
    .with('error', () => t('connectionSharing.outcomeError'))
    .with('refused', () => t('connectionSharing.outcomeRefused'))
    .exhaustive((): string => '');
}

function grantedTo(share: SharingGrant) {
  return match(share.grantee)
    .with({ kind: 'team' }, () => t('connectionSharing.everyoneOnTeam'))
    .with({ kind: 'member' }, (member) => nameOf(member.user_id))
    .exhaustive();
}

function accessOptions(withNone: boolean) {
  const modes = [
    { id: 'read_only', name: t('connectionSharing.canView') },
    { id: 'read_write', name: t('connectionSharing.canMakeChanges') },
  ];
  return withNone
    ? [{ id: 'none', name: t('connectionSharing.noAccess') }, ...modes]
    : modes;
}

/** A mode a person's AI uses, as the access pickers offer. */
function isMode(value: string): value is ShareMode {
  return value === 'read_only' || value === 'read_write';
}

/** A live grant, as the controls need it: an app's or a custom server's. */
export type SharingGrant = {
  id: string;
  grantee: ShareGrantee;
  mode: ShareMode;
  /** Set on a routine draft grant made for one routine. */
  routine_id?: string | null;
};

/** One use through a share, as the log needs it. */
export type SharingUse = Pick<
  ShareUse,
  'grantee_id' | 'owner_id' | 'tool' | 'outcome' | 'used_at'
>;

/**
 * The owner's view of who may use their connection to `appSlug`: share it
 * with the whole team or chosen members, each able to view or make changes,
 * revoke any grant, and see who used it.
 */
export function ConnectionSharing(props: { appSlug: string }) {
  const shares = useConnectionSharesQuery(() => props.appSlug);
  const uses = useConnectionShareUsesQuery(() => props.appSlug);
  const share = useShareConnectionMutation();
  const revoke = useRevokeConnectionShareMutation();
  const failed = () => toast.failure(t('connectionSharing.updateFailed'));

  return (
    <SharingControls
      appSlug={props.appSlug}
      shares={shares.isPending ? [] : (shares.data ?? [])}
      uses={uses.isPending ? [] : (uses.data ?? [])}
      loading={shares.isPending}
      loadFailed={shares.isError}
      busy={share.isPending || revoke.isPending}
      shareHint={t('connectionSharing.shareWithTeamHint')}
      noTeam={t('connectionSharing.noTeam')}
      onGrant={(grantee, mode) =>
        share.mutate(
          { app_slug: props.appSlug, grantee, mode },
          { onError: failed }
        )
      }
      onRevoke={(existing) =>
        revoke.mutate(
          { id: existing.id, app_slug: props.appSlug },
          { onError: failed }
        )
      }
    />
  );
}

/**
 * The sharing controls themselves, for a connected app or a custom MCP
 * server: the team switch (view only when first switched on), a mode per
 * teammate, the live grants with Revoke, and the use log.
 */
export function SharingControls(props: {
  /**
   * The connected app, for its routine drafts switch (mailbox apps only);
   * left out for a custom MCP server.
   */
  appSlug?: string;
  shares: SharingGrant[];
  uses: SharingUse[];
  loading: boolean;
  loadFailed: boolean;
  busy: boolean;
  /** What sharing with the team means, under the team switch. */
  shareHint: string;
  /** Shown when the owner is on no team. */
  noTeam: string;
  /** A plain caution shown above the controls. */
  note?: string;
  onGrant: (grantee: ShareGrantee, mode: ShareMode) => void;
  onRevoke: (existing: SharingGrant) => void;
}) {
  const me = useUserId();
  const team = useCurrentTeamQuery();

  const hasTeam = () => !team.isPending && Boolean(team.data);
  const teammates = () =>
    team.isPending
      ? []
      : (team.data?.members ?? []).filter((member) => member.user_id !== me());
  const live = () => props.shares;
  const usesLog = () => props.uses;
  // Grants for people's AI; routine draft grants have their own switch.
  const forPeople = () => live().filter((s) => s.mode !== 'routine_drafts');
  const teamShare = () => forPeople().find((s) => s.grantee.kind === 'team');
  const memberShare = (userId: string) =>
    forPeople().find(
      (s) => s.grantee.kind === 'member' && s.grantee.user_id === userId
    );
  const draftApp = () =>
    props.appSlug === undefined ? undefined : DRAFT_APPS[props.appSlug];
  const routineShare = () =>
    live().find(
      (s) =>
        s.mode === 'routine_drafts' &&
        s.grantee.kind === 'team' &&
        !s.routine_id
    );
  const busy = () => props.busy;

  const grant = (grantee: ShareGrantee, mode: ShareMode) =>
    props.onGrant(grantee, mode);

  const remove = (existing: SharingGrant | undefined) => {
    if (!existing) return;
    props.onRevoke(existing);
  };

  const setMemberAccess = (userId: string, access: string) => {
    if (isMode(access)) {
      grant({ kind: 'member', user_id: userId }, access);
      return;
    }
    remove(memberShare(userId));
  };

  return (
    <SettingsSection title={t('connectionSharing.sectionTitle')}>
      <Show
        when={hasTeam()}
        fallback={<p class="text-sm text-ink-muted">{props.noTeam}</p>}
      >
        <Show when={props.loadFailed}>
          <p class="text-sm text-failure">
            {t('connectionSharing.loadFailed')}
          </p>
        </Show>
        <Show when={props.note}>
          {(note) => <p class="text-sm text-ink-muted">{note()}</p>}
        </Show>
        <SettingsRow
          label={t('connectionSharing.shareWithTeam')}
          description={props.shareHint}
          stackOnNarrow
        >
          <Show when={teamShare()}>
            {(existing) => (
              <SettingsSelect
                label={t('connectionSharing.teamAccess')}
                options={accessOptions(false)}
                value={existing().mode}
                disabled={busy()}
                triggerClass="settings-input w-44"
                class="min-w-0"
                onChange={(mode) => {
                  if (isMode(mode)) grant({ kind: 'team' }, mode);
                }}
              />
            )}
          </Show>
          <ToggleSwitch
            size="md"
            label={
              <span class="sr-only">
                {t('connectionSharing.shareWithTeam')}
              </span>
            }
            checked={Boolean(teamShare())}
            disabled={busy() || props.loading}
            onChange={(on: boolean) =>
              on ? grant({ kind: 'team' }, 'read_only') : remove(teamShare())
            }
          />
        </SettingsRow>

        <Show when={draftApp()}>
          {(app) => (
            <SettingsRow
              label={t('connectionSharing.routineDrafts', { app: app() })}
              description={t('connectionSharing.routineDraftsHint', {
                app: app(),
              })}
              stackOnNarrow
            >
              <ToggleSwitch
                size="md"
                label={
                  <span class="sr-only">
                    {t('connectionSharing.routineDrafts', { app: app() })}
                  </span>
                }
                checked={Boolean(routineShare())}
                disabled={busy() || props.loading}
                onChange={(on: boolean) =>
                  on
                    ? grant({ kind: 'team' }, 'routine_drafts')
                    : remove(routineShare())
                }
              />
            </SettingsRow>
          )}
        </Show>

        <h3 class="mt-2 text-sm font-medium text-ink">
          {t('connectionSharing.choosePeople')}
        </h3>
        <Show
          when={teammates().length > 0}
          fallback={
            <p class="text-sm text-ink-muted">
              {t('connectionSharing.noTeammates')}
            </p>
          }
        >
          <For each={teammates()}>
            {(member) => (
              <SettingsRow label={nameOf(member.user_id)}>
                <SettingsSelect
                  label={t('connectionSharing.accessFor', {
                    name: nameOf(member.user_id),
                  })}
                  options={accessOptions(true)}
                  value={memberShare(member.user_id)?.mode ?? 'none'}
                  disabled={busy() || props.loading}
                  triggerClass="settings-input w-44"
                  class="min-w-0"
                  onChange={(access) => setMemberAccess(member.user_id, access)}
                />
              </SettingsRow>
            )}
          </For>
        </Show>

        <h3 class="mt-2 text-sm font-medium text-ink">
          {t('connectionSharing.whoHasAccess')}
        </h3>
        <Show
          when={live().length > 0}
          fallback={
            <p class="text-sm text-ink-muted">
              {t('connectionSharing.notShared')}
            </p>
          }
        >
          <ul class="flex flex-col">
            <For each={live()}>
              {(existing) => (
                <li class="flex items-center justify-between gap-3 py-1.5">
                  <span class="min-w-0 truncate text-sm text-ink">
                    {grantedTo(existing)}
                    <span class="text-ink-muted">
                      {' · '}
                      {modeLabel(existing.mode)}
                    </span>
                  </span>
                  <ConnectAction
                    label={t('connectionSharing.revoke')}
                    ariaLabel={t('connectionSharing.revokeFor', {
                      name: grantedTo(existing),
                    })}
                    variant="danger"
                    disabled={busy()}
                    onClick={() => remove(existing)}
                  />
                </li>
              )}
            </For>
          </ul>
        </Show>

        <h3 class="mt-2 text-sm font-medium text-ink">
          {t('connectionSharing.usedBy')}
        </h3>
        <ShareUseLog
          uses={usesLog()}
          who={(used) => nameOf(used.grantee_id)}
          empty={t('connectionSharing.noUses')}
        />
      </Show>
    </SettingsSection>
  );
}

/** Uses through a share, newest first: who (or whose), action, outcome, when. */
export function ShareUseLog(props: {
  uses: SharingUse[];
  who: (used: SharingUse) => string;
  empty: string;
}) {
  const when = (iso: string) =>
    new Intl.DateTimeFormat(formatLocale(), {
      dateStyle: 'medium',
      timeStyle: 'short',
    }).format(new Date(iso));
  return (
    <Show
      when={props.uses.length > 0}
      fallback={<p class="text-sm text-ink-muted">{props.empty}</p>}
    >
      <ul class="flex flex-col text-sm">
        <For each={props.uses}>
          {(used) => (
            <li class="flex flex-wrap items-baseline justify-between gap-x-3 py-1">
              <span class="min-w-0 truncate text-ink">
                {props.who(used)}
                <span class="text-ink-muted">
                  {' · '}
                  <code class="text-xs">{used.tool}</code>
                  {' · '}
                  {outcomeLabel(used.outcome)}
                </span>
              </span>
              <span class="shrink-0 text-xs text-ink-muted">
                {when(used.used_at)}
              </span>
            </li>
          )}
        </For>
      </ul>
    </Show>
  );
}
