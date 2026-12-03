import { ListSkeleton } from '@app/components/view-shell/ListSkeleton';
import { SearchBar } from '@app/components/view-shell/SearchBar';
import { useFeatureFlag } from '@app/lib/analytics/posthog';
import { t } from '@app/lib/i18n';
import { AgentTag } from '@core/component/AgentTag';
import { toast } from '@core/component/Toast/Toast';
import { UserIcon } from '@core/component/UserIcon';
import { accountOrigin } from '@core/constant/brand';
import {
  amalgamentSurfaces,
  enableAgentTeammates,
  enableAiUsageBilling,
  isFeatureEnabled,
} from '@core/constant/featureFlags';
import { useUserId } from '@core/context/user';
import {
  getDisplayName,
  isAgentAccount,
  macroIdToEmail,
  tryMacroId,
} from '@core/user';
import { debouncedDependent } from '@core/util/debounce';
import { fireAndForget } from '@core/util/fireAndForget';
import { fuzzyFilter } from '@core/util/fuzzy';
import CaretDownIcon from '@icon/system/regular/caret-down.svg';
import CheckIcon from '@icon/system/regular/check.svg';
import PlusIcon from '@icon/system/regular/plus.svg';
import TrashIcon from '@icon/system/regular/trash.svg';
import type { CollectionNode } from '@kobalte/core';
import { Select } from '@kobalte/core/select';
import { useAiBillingSummaryQuery } from '@queries/auth';
import { useComputersQuery } from '@queries/computers/computers';
import {
  useCustomConnectionSettingsQuery,
  useSetMembersMayCreateMutation,
} from '@queries/custom-connections/settings';
import {
  useDeleteTeamInviteMutation,
  useInviteToTeamMutation,
  useResendTeamInviteMutation,
  useTeamInvitesQuery,
} from '@queries/team/invites';
import {
  useRemoveUserFromTeamMutation,
  useSetTeamMemberPlanMutation,
} from '@queries/team/members';
import {
  usePatchTeamMutation,
  useToggleAutoJoinDomainMutation,
  useToggleNonAdminInvitesMutation,
} from '@queries/team/teams';
import {
  useRemoveTeamAgentMutation,
  useTeamAgentsQuery,
} from '@queries/team-agents/team-agents';
import type { PaidPlan } from '@service-auth/ai-billing-types';
import type { Team as TeamSummary } from '@service-auth/generated/schemas/team';
import type { TeamInviteDetails } from '@service-auth/generated/schemas/teamInviteDetails';
import type { TeamMember } from '@service-auth/generated/schemas/teamMember';
import { TeamRole } from '@service-auth/generated/schemas/teamRole';
import type { TeamAgent } from '@service-auth/team-agents';
import { useSearchParams } from '@solidjs/router';
import { Button, ConfirmDialog, ToggleSwitch, Tooltip } from '@ui';
import {
  createEffect,
  createMemo,
  createSignal,
  For,
  mapArray,
  Show,
} from 'solid-js';
import { AgentVoiceDialog } from './components/agent-voice-dialog';
import { CustomConnectionsSettingsSection } from './components/custom-connections-settings-section';
import { TeamAgentRow } from './components/team-agent-row';
import { TeamInviteRow } from './components/team-invite-row';
import { TeamSeatPlanSelect } from './components/team-seat-plan-select';
import { teamAgentComputer, teamAgentSetupStep } from './core/team-agent-setup';
import { PlatformPendingInvites } from './PlatformPendingInvites';
import { takeInviteResume } from './platform-step-up';
import {
  SettingsCard,
  SettingsPage,
  SettingsRow,
  SettingsSection,
} from './primitives';
import { useRetryTeamAgentSetup } from './primitives/team-agent-status';
import { isPlainEmailAddress, outsideDomain } from './proposed-team-change';
import { InviteToTeamDialog, teamInvitesOffered, useTeamViewer } from './Team';
import { CopyTeamInviteLinkButton } from './TeamInviteLinkSection';
import { TeamSupportAccessSection } from './TeamSupportAccessSection';
import { memberIdentity } from './team-member-identity';
import {
  canInviteToTeam,
  canRemoveTeamMember,
  isTeamAdminOrOwner,
} from './teamMemberPermissions';
import { TeamAgentClaude } from './views/team-agent-claude';

const roleOrder: Record<string, number> = {
  [TeamRole.owner]: 0,
  [TeamRole.admin]: 1,
  [TeamRole.member]: 2,
};

type RoleOption = { value: TeamRole; label: string };

/**
 * A change an assistant proposed but may not apply on its own, read from the
 * link it gave: `?change=invite&email=…`, `?change=make-admin&member=…`,
 * `?change=remove&member=…`, or `?change=auto-join-on`.
 */
type ProposedChange =
  | { kind: 'invite'; email: string }
  | { kind: 'make-admin'; member: TeamMember }
  | { kind: 'remove'; member: TeamMember }
  | { kind: 'auto-join-on' };

const roleOptions: RoleOption[] = [
  { value: TeamRole.member, label: 'Member' },
  { value: TeamRole.admin, label: 'Admin' },
];

function RoleSelect(props: {
  value: TeamRole;
  onChange: (role: TeamRole) => void;
  disabled?: boolean;
}) {
  const selectedOption = () =>
    roleOptions.find((o) => o.value === props.value) ?? roleOptions[0];

  return (
    <Select<RoleOption>
      options={roleOptions}
      value={selectedOption()}
      onChange={(opt) => opt && props.onChange(opt.value)}
      optionValue="value"
      optionTextValue="label"
      gutter={4}
      placement="bottom-end"
      disabled={props.disabled}
      itemComponent={(itemProps: { item: CollectionNode<RoleOption> }) => (
        <Select.Item
          item={itemProps.item}
          class="flex items-center justify-between gap-2 px-2 py-1.5 text-sm rounded-xs hover:bg-hover outline-none data-highlighted:bg-hover"
        >
          <Select.ItemLabel>{itemProps.item.rawValue.label}</Select.ItemLabel>
          <Select.ItemIndicator>
            <CheckIcon class="size-3" />
          </Select.ItemIndicator>
        </Select.Item>
      )}
    >
      <Select.Trigger
        variant="ghost"
        as={Button}
        class="rounded-xs px-1 py-0.5 text-xs -ml-1 data-expanded:bg-ink/10"
        disabled={props.disabled}
      >
        <Select.Value<RoleOption>>
          {(state) => state.selectedOption().label}
        </Select.Value>
        <CaretDownIcon class="size-3 text-ink-muted shrink-0" />
      </Select.Trigger>
      <Select.Portal>
        <Select.Content class="menu-surface z-action-menu min-w-25 p-1">
          <Select.Listbox />
        </Select.Content>
      </Select.Portal>
    </Select>
  );
}

/**
 * The plan a member's seat is billed at. Until the generated `TeamMember`
 * schema carries `plan`, read it defensively; every seat starts on Pro.
 */
function memberPlan(member: TeamMember): PaidPlan {
  const plan = (member as TeamMember & { plan?: PaidPlan }).plan;
  return plan === 'max' ? 'max' : 'premium';
}

function MemberRow(props: {
  member: TeamMember;
  isOwner: boolean;
  isCurrentUser: boolean;
  canManageRemovals: boolean;
  canRemove: boolean;
  /** Whether seat plans apply (paid team) and the viewer may change them. */
  showPlan: boolean;
  canEditPlan: boolean;
  planPending: boolean;
  pendingDowngrade: boolean;
  onRemove: () => void;
  onRoleChange: (role: TeamRole) => void;
  onPlanChange: (plan: PaidPlan) => void;
}) {
  const aiUsageBilling = useFeatureFlag(enableAiUsageBilling);
  const email = () => {
    const id = tryMacroId(props.member.user_id);
    return id ? macroIdToEmail(id) : undefined;
  };
  // A support seat is shown by name; its address is a seat, not a person's.
  const identity = () =>
    memberIdentity(
      email(),
      getDisplayName(tryMacroId(props.member.user_id)),
      t('teamInvite.supportSeatName')
    );
  const displayName = () => identity().name;
  const isMemberOwner = () => props.member.role === TeamRole.owner;

  return (
    <div class="flex items-center justify-between gap-2 px-4 py-4">
      <div class="flex items-center gap-3 min-w-0 flex-1">
        <div class="shrink-0">
          <UserIcon id={props.member.user_id} isDeleted={false} size="lg" />
        </div>
        <div class="min-w-0 flex-1">
          <div class="flex items-center gap-1.5 min-w-0">
            <div class="text-sm font-medium text-ink truncate">
              {displayName()}
              {props.isCurrentUser && (
                <span class="text-ink-muted font-normal"> (you)</span>
              )}
            </div>
            <Show when={isAgentAccount(tryMacroId(props.member.user_id))}>
              <AgentTag />
            </Show>
          </div>
          <Show when={identity().email}>
            {(shown) => (
              <div class="text-xs text-ink-muted truncate">{shown()}</div>
            )}
          </Show>
        </div>
      </div>
      <div class="flex items-center gap-2 shrink-0">
        <Show when={props.showPlan}>
          <Show
            when={props.canEditPlan}
            fallback={
              <span class="text-xs text-ink-muted capitalize">
                {memberPlan(props.member)}
              </span>
            }
          >
            <TeamSeatPlanSelect
              value={memberPlan(props.member)}
              onChange={props.onPlanChange}
              disabled={props.planPending}
              aiUsageBilling={aiUsageBilling().enabled}
              pendingDowngrade={props.pendingDowngrade}
            />
          </Show>
        </Show>
        <Show
          when={props.isOwner && !isMemberOwner()}
          fallback={
            <span class="text-xs text-ink-muted capitalize">
              {props.member.role}
            </span>
          }
        >
          <RoleSelect value={props.member.role} onChange={props.onRoleChange} />
        </Show>
        <Show when={props.canManageRemovals}>
          <Show
            when={props.canRemove}
            fallback={
              <Tooltip
                label={
                  isMemberOwner()
                    ? 'Cannot remove team owner'
                    : 'Cannot remove yourself'
                }
              >
                <Button
                  variant="ghost"
                  size="sm"
                  disabled
                  class="opacity-50 cursor-not-allowed"
                >
                  <TrashIcon class="size-4" />
                </Button>
              </Tooltip>
            }
          >
            <Tooltip label="Remove member">
              <Button variant="ghost" size="sm" onClick={props.onRemove}>
                <TrashIcon class="size-4" />
              </Button>
            </Tooltip>
          </Show>
        </Show>
      </div>
    </div>
  );
}

function MemberName(props: { memberId: string }) {
  const displayName = () => getDisplayName(tryMacroId(props.memberId));
  return <span class="font-medium">{displayName()}</span>;
}

/** The account site's origin in the Amalgament build, where invitations live. */
function platformOrigin() {
  return isFeatureEnabled(amalgamentSurfaces) ? accountOrigin() : undefined;
}

/** Team › Members: the roster, roles and seats, and how people join. */
export function TeamMembers(props: { team: TeamSummary }) {
  const userId = useUserId();
  const {
    teamQuery,
    role: currentUserRole,
    isOwner,
    isAdminOrOwner,
    allowNonAdminInvites,
  } = useTeamViewer(() => props.team);
  const invitesQuery = useTeamInvitesQuery(() => props.team.id);

  const deleteInviteMutation = useDeleteTeamInviteMutation();
  const resendInviteMutation = useResendTeamInviteMutation();
  const removeUserMutation = useRemoveUserFromTeamMutation();
  const patchTeamMutation = usePatchTeamMutation();
  const toggleAutoJoinMutation = useToggleAutoJoinDomainMutation();
  const toggleNonAdminInvitesMutation = useToggleNonAdminInvitesMutation();
  const customConnectionSettings = useCustomConnectionSettingsQuery();
  const setMembersMayCreateMutation = useSetMembersMayCreateMutation();
  // Shown only where the workspace lets members make custom connections;
  // read guarded so a pending query never suspends the page.
  const connectionSettings = () =>
    customConnectionSettings.isSuccess
      ? customConnectionSettings.data
      : undefined;

  const [showRemoveModal, setShowRemoveModal] = createSignal<TeamMember | null>(
    null
  );
  const [showCancelInviteModal, setShowCancelInviteModal] =
    createSignal<TeamInviteDetails | null>(null);
  // An invitation that needed a recent sign-in, kept across it: it reopens
  // here, filled in, so the person can send it again.
  const [resumedInvite, setResumedInvite] = createSignal(
    platformOrigin() ? takeInviteResume('team-members', Date.now()) : null
  );
  const [showInviteModal, setShowInviteModal] = createSignal(
    resumedInvite() !== null
  );
  const [platformInvitesVersion, setPlatformInvitesVersion] = createSignal(0);
  const [agentToRemove, setAgentToRemove] = createSignal<TeamAgent | null>(
    null
  );

  // Agent teammates: listed with their status once the flag is on. Loading
  // is not on, and off leaves the roster exactly as it was.
  const agentFlag = useFeatureFlag(enableAgentTeammates);
  const agentsOn = () => !agentFlag().loading && agentFlag().enabled;
  const agentsQuery = useTeamAgentsQuery(() => props.team.id, agentsOn);
  const removeAgentMutation = useRemoveTeamAgentMutation();
  const agents = () =>
    agentsOn() && agentsQuery.isSuccess ? agentsQuery.data.agents : [];
  const agentUserIds = () => agents().map((agent) => agent.userId);
  // The step a new agent's computer is on, read while one is being set up
  // or has failed; any member can read the team's computers.
  const computersQuery = useComputersQuery(() =>
    agents().some(
      (agent) => agent.status === 'provisioning' || agent.status === 'failed'
    )
  );
  const agentSetupStep = (agent: TeamAgent) =>
    agent.status === 'provisioning'
      ? teamAgentSetupStep(
          teamAgentComputer(
            agent,
            computersQuery.isSuccess ? computersQuery.data : undefined
          )
        )
      : undefined;
  const retryAgent = useRetryTeamAgentSetup();
  // Voices are team-admin only on the server, like the rest of agent management.
  const canChangeVoice = () => agentsOn() && isAdminOrOwner();
  const [voiceAgent, setVoiceAgent] = createSignal<TeamAgent>();
  // Losing access closes the dialog for good, not until access returns.
  createEffect(() => {
    if (!canChangeVoice()) setVoiceAgent(undefined);
  });

  const members = createMemo(() => {
    const unsorted = teamQuery.data?.members ?? [];
    return [...unsorted].sort((a, b) => {
      const roleCompare = (roleOrder[a.role] ?? 3) - (roleOrder[b.role] ?? 3);
      if (roleCompare !== 0) return roleCompare;
      return a.user_id.localeCompare(b.user_id);
    });
  });

  const [memberQuery, setMemberQuery] = createSignal('');
  // The input stays live (`memberQuery`); filtering reads this debounced view so
  // a burst of typing collapses to one O(n) scan instead of one per keystroke.
  const debouncedMemberQuery = debouncedDependent(memberQuery, 120);

  // Resolve each member's display name reactively. `mapArray` keeps one stable
  // name lookup per member (not recreated on every keystroke / re-render), and
  // disposes it when the member leaves the list.
  const memberSearchIndex = mapArray(members, (member) => {
    const macroId = tryMacroId(member.user_id);
    const email = macroId ? macroIdToEmail(macroId) : '';
    // Matches what the row shows: a support seat is found by its name.
    const displayName = () =>
      memberIdentity(
        email,
        getDisplayName(macroId),
        t('teamInvite.supportSeatName')
      ).name;
    // Memoized so the lowercased search string is built once (and only rebuilt
    // when the name resolves), not re-allocated for every member on each scan.
    const haystack = createMemo(() =>
      `${displayName()} ${email}`.toLowerCase()
    );
    return { member, haystack };
  });

  // Only worth showing the filter once the list is long enough to scan.
  const showMemberSearch = () => members().length > 5;

  const filteredMembers = createMemo(() => {
    const q = debouncedMemberQuery().trim().toLowerCase();
    if (!q) return members();
    // Shared uFuzzy-backed filter (ranks by relevance, favoring contiguity).
    return fuzzyFilter(q, memberSearchIndex(), (entry) => entry.haystack()).map(
      (entry) => entry.member
    );
  });

  // Agents are team members too; they get their own rows, with status.
  const filteredPeople = () =>
    filteredMembers().filter(
      (member) => !agentUserIds().includes(member.user_id)
    );
  const filteredAgents = createMemo(() => {
    const q = debouncedMemberQuery().trim().toLowerCase();
    if (!q) return agents();
    return fuzzyFilter(q, agents(), (agent) =>
      `${agent.name} ${agent.jobDescription}`.toLowerCase()
    );
  });

  const canManageMemberRemovals = () => isAdminOrOwner();

  // The team's auto-join domain doubles as the toggle state: a string means
  // auto-join is on for that domain, null/undefined means it's off.
  const autoJoinDomain = () => teamQuery.data?.team.auto_join_domain ?? null;
  const autoJoinDescription = () => {
    const domain = autoJoinDomain();
    return domain
      ? `New sign-ups with an @${domain} email automatically join this team.`
      : "Automatically add new sign-ups whose email matches the team owner's domain.";
  };

  const handleToggleAutoJoin = () => {
    if (!props.team.id || toggleAutoJoinMutation.isPending) return;
    toggleAutoJoinMutation.mutate({ teamId: props.team.id });
  };

  const handleToggleNonAdminInvites = () => {
    if (!props.team.id || toggleNonAdminInvitesMutation.isPending) return;
    toggleNonAdminInvitesMutation.mutate({ teamId: props.team.id });
  };

  // Seat plans only exist on teams billed per seat: enterprise teams, and
  // paying teams, whose shared credits and overage are billed to the owner.
  // The team API does not expose its subscription, so a paying team is
  // recognised from the viewer's billing position: a paid tier whose payer is
  // the team owner and whose seat count spans more than one member (a free-team
  // owner with a personal subscription is billed for exactly one seat). A
  // paying team of one therefore shows no seat menu; its owner moves their own
  // seat from Billing.
  const billingSummary = useAiBillingSummaryQuery();
  const showSeatPlans = () => {
    // Seats are not sold as Macro plans where billing is on the account site.
    if (isFeatureEnabled(amalgamentSurfaces)) return false;
    const team = teamQuery.data?.team;
    if (!team) return false;
    if (team.enterprise) return true;
    return (
      billingSummary.isSuccess &&
      billingSummary.data.tier !== 'free' &&
      billingSummary.data.payer === team.owner_id &&
      billingSummary.data.seats > 1
    );
  };
  const setMemberPlanMutation = useSetTeamMemberPlanMutation();
  // Seat moves read and rewrite the subscription's item quantities, so only
  // one may be in flight per team: every plan menu waits while one runs.
  const planMovePending = () => setMemberPlanMutation.isPending;

  const handleRemoveMember = () => {
    const member = showRemoveModal();
    if (!props.team.id || !member) return;

    removeUserMutation.mutate(
      { teamId: props.team.id, userId: member.user_id },
      { onSuccess: () => setShowRemoveModal(null) }
    );
  };

  const [searchParams, setSearchParams] = useSearchParams();
  const inviteMutation = useInviteToTeamMutation();
  const searchParam = (key: string) => {
    const value = searchParams[key];
    return typeof value === 'string' ? value : undefined;
  };
  const proposedChange = createMemo<ProposedChange | undefined>(() => {
    if (!isAdminOrOwner()) return undefined;
    const memberParam = searchParam('member');
    const member = memberParam
      ? members().find((m) => m.user_id === memberParam)
      : undefined;
    switch (searchParam('change')) {
      case 'invite': {
        // The Amalgament server refuses the workspace's own invite.
        if (isFeatureEnabled(amalgamentSurfaces)) return undefined;
        const email = searchParam('email')?.trim();
        return email && isPlainEmailAddress(email)
          ? { kind: 'invite', email }
          : undefined;
      }
      case 'make-admin':
        return member && member.role === TeamRole.member
          ? { kind: 'make-admin', member }
          : undefined;
      case 'remove':
        return member && member.role !== TeamRole.owner
          ? { kind: 'remove', member }
          : undefined;
      case 'auto-join-on':
        return autoJoinDomain() ? undefined : { kind: 'auto-join-on' };
      default:
        return undefined;
    }
  });
  const clearProposedChange = () =>
    setSearchParams({ change: undefined, email: undefined, member: undefined });
  const applyProposedChange = () => {
    const change = proposedChange();
    if (!change || !props.team.id) return;
    const done = { onSuccess: clearProposedChange };
    switch (change.kind) {
      case 'invite':
        inviteMutation.mutate(
          {
            teamId: props.team.id,
            request: { invites: [{ email: change.email }] },
          },
          done
        );
        return;
      case 'make-admin':
        patchTeamMutation.mutate(
          {
            teamId: props.team.id,
            request: {
              user_role_updates: [
                { team_user_id: change.member.user_id, role: TeamRole.admin },
              ],
            },
          },
          done
        );
        return;
      case 'remove':
        removeUserMutation.mutate(
          { teamId: props.team.id, userId: change.member.user_id },
          done
        );
        return;
      case 'auto-join-on':
        toggleAutoJoinMutation.mutate({ teamId: props.team.id }, done);
        return;
    }
  };

  const handleRemoveAgent = () => {
    const agent = agentToRemove();
    if (!props.team.id || !agent) return;

    removeAgentMutation.mutate(
      { teamId: props.team.id, userId: agent.userId },
      {
        onSuccess: () => setAgentToRemove(null),
        onError: () =>
          toast.failure(t('teamAgents.removeFailed', { name: agent.name })),
      }
    );
  };

  const handleCancelInvite = () => {
    const invite = showCancelInviteModal();
    if (!props.team.id || !invite) return;

    deleteInviteMutation.mutate(
      { teamId: props.team.id, teamInviteId: invite.id },
      { onSuccess: () => setShowCancelInviteModal(null) }
    );
  };

  return (
    <>
      <SettingsPage
        title="Members"
        description={`Invite people to ${props.team.name} and manage their roles.`}
        actions={
          // Members can invite unless the team has restricted inviting
          // to admins; removals stay admin-only.
          <Show
            when={
              teamInvitesOffered() &&
              canInviteToTeam(currentUserRole(), allowNonAdminInvites())
            }
          >
            <div class="flex items-center gap-2">
              {/* A link someone sends themselves gets opened; keep it one
                  click from the page alongside the email invite. */}
              {/* The Amalgament build invites through the platform; the
                  workspace's own link cannot be accepted there. */}
              <Show when={!isFeatureEnabled(amalgamentSurfaces)}>
                <CopyTeamInviteLinkButton
                  teamId={props.team.id}
                  class="text-[15px]"
                />
              </Show>
              {/* Inverted (black on light, white on dark) so inviting is the
                  page's primary action. */}
              <Button
                variant="primary"
                class="text-[15px]"
                onClick={() => setShowInviteModal(true)}
              >
                <PlusIcon class="size-4" />
                Invite
              </Button>
            </div>
          </Show>
        }
      >
        <SettingsSection>
          <Show when={showMemberSearch()}>
            <SearchBar
              size="sm"
              label="Filter members"
              placeholder="Filter members"
              value={memberQuery()}
              onValueChange={setMemberQuery}
              onEscape={() => setMemberQuery('')}
            />
          </Show>

          <Show
            when={
              teamQuery.isSuccess &&
              showSeatPlans() &&
              isAdminOrOwner() &&
              !teamQuery.data?.team.enterprise &&
              // A successful team response omits this field only on lookup failure.
              teamQuery.data?.scheduled_seat_plans == null
            }
          >
            <div
              class="flex items-center gap-2 text-xs text-ink-muted"
              role="status"
            >
              <span>Couldn't load scheduled plan changes.</span>
              <Button
                variant="ghost"
                size="sm"
                onClick={() => teamQuery.refetch()}
              >
                Try again
              </Button>
            </div>
          </Show>

          <Show
            when={!teamQuery.isLoading}
            fallback={
              <SettingsCard>
                <ListSkeleton.Bar class="m-4 h-16 rounded-xl" />
              </SettingsCard>
            }
          >
            <Show
              when={filteredPeople().length + filteredAgents().length > 0}
              fallback={
                <SettingsCard>
                  <div class="px-6 py-8 text-center text-sm text-ink-muted">
                    No members match “{memberQuery()}”
                  </div>
                </SettingsCard>
              }
            >
              {/* Long rosters scroll inside the card so Invite settings
                  below stay in reach. The height cuts a row in half so the
                  list visibly continues. */}
              <SettingsCard class="max-h-[418px] overflow-y-auto! overscroll-contain">
                <For each={filteredPeople()}>
                  {(member) => (
                    <MemberRow
                      member={member}
                      isOwner={isOwner()}
                      isCurrentUser={member.user_id === userId()}
                      canManageRemovals={canManageMemberRemovals()}
                      canRemove={canRemoveTeamMember(
                        userId(),
                        currentUserRole(),
                        member
                      )}
                      showPlan={showSeatPlans()}
                      canEditPlan={isAdminOrOwner()}
                      planPending={planMovePending()}
                      pendingDowngrade={
                        teamQuery.data?.scheduled_seat_plans?.[member.user_id]
                          ?.plan === 'premium'
                      }
                      onPlanChange={(plan) => {
                        if (!props.team.id) return;
                        setMemberPlanMutation.mutate({
                          teamId: props.team.id,
                          userId: member.user_id,
                          plan,
                        });
                      }}
                      onRemove={() => setShowRemoveModal(member)}
                      onRoleChange={(newRole) => {
                        if (!props.team.id) return;
                        patchTeamMutation.mutate({
                          teamId: props.team.id,
                          request: {
                            user_role_updates: [
                              {
                                team_user_id: member.user_id,
                                role: newRole,
                              },
                            ],
                          },
                        });
                      }}
                    />
                  )}
                </For>
                <For each={filteredAgents()}>
                  {(agent) => (
                    <TeamAgentRow
                      agent={agent}
                      canRemove={isAdminOrOwner()}
                      onRemove={() => setAgentToRemove(agent)}
                      setupStep={agentSetupStep(agent)}
                      onRetry={
                        isAdminOrOwner() &&
                        agent.status === 'failed' &&
                        agent.computerId
                          ? () =>
                              fireAndForget(
                                retryAgent.run(agent),
                                'team-agent.retry'
                              )
                          : undefined
                      }
                      retrying={retryAgent.pending()}
                      claude={
                        isAdminOrOwner() ? (
                          <TeamAgentClaude agent={agent} />
                        ) : undefined
                      }
                      onChangeVoice={
                        canChangeVoice()
                          ? () => setVoiceAgent(agent)
                          : undefined
                      }
                    />
                  )}
                </For>
              </SettingsCard>
            </Show>
          </Show>
        </SettingsSection>

        <Show
          when={
            // Listing and cancelling invites are admin-only on the server.
            isTeamAdminOrOwner(currentUserRole()) &&
            (invitesQuery.data?.invites?.length ?? 0) > 0
          }
        >
          <SettingsSection title="Pending invites">
            <SettingsCard>
              <For each={invitesQuery.data?.invites ?? []}>
                {(invite) => (
                  <TeamInviteRow
                    invite={invite}
                    canChange={isTeamAdminOrOwner(currentUserRole())}
                    resending={
                      resendInviteMutation.isPending &&
                      resendInviteMutation.variables?.email === invite.email
                    }
                    onResend={() =>
                      resendInviteMutation.mutate({
                        teamId: props.team.id,
                        email: invite.email,
                      })
                    }
                    onCancel={() => setShowCancelInviteModal(invite)}
                  />
                )}
              </For>
            </SettingsCard>
          </SettingsSection>
        </Show>

        <Show when={platformOrigin()}>
          {(origin) => (
            <PlatformPendingInvites
              origin={origin()}
              version={platformInvitesVersion()}
            />
          )}
        </Show>

        <Show when={isAdminOrOwner()}>
          <SettingsSection title="Invite settings">
            <SettingsCard>
              <SettingsRow
                label="Auto-join on domain"
                description={autoJoinDescription()}
                hideDescriptionOnMobile
              >
                <ToggleSwitch
                  size="md"
                  checked={!!autoJoinDomain()}
                  disabled={
                    toggleAutoJoinMutation.isPending || teamQuery.isLoading
                  }
                  onChange={handleToggleAutoJoin}
                />
              </SettingsRow>

              <SettingsRow
                label="Members can invite"
                description="Let every team member invite people. When off, only admins and the owner can send invites."
                hideDescriptionOnMobile
              >
                <ToggleSwitch
                  size="md"
                  checked={allowNonAdminInvites()}
                  disabled={
                    toggleNonAdminInvitesMutation.isPending ||
                    teamQuery.isLoading
                  }
                  onChange={handleToggleNonAdminInvites}
                />
              </SettingsRow>
            </SettingsCard>
          </SettingsSection>
        </Show>

        <Show
          when={isAdminOrOwner() && connectionSettings()?.membersCanBeAllowed}
        >
          <CustomConnectionsSettingsSection
            membersMayCreate={!!connectionSettings()?.membersMayCreate}
            pending={setMembersMayCreateMutation.isPending}
            onChange={(membersMayCreate) =>
              setMembersMayCreateMutation.mutate(membersMayCreate)
            }
          />
        </Show>

        <Show when={isOwner()}>
          <TeamSupportAccessSection teamId={props.team.id} />
        </Show>
      </SettingsPage>

      <ConfirmDialog
        open={!!showRemoveModal()}
        onOpenChange={(open) => !open && setShowRemoveModal(null)}
        title="Remove Member"
        tone="danger"
        confirmLabel="Remove"
        pending={removeUserMutation.isPending}
        onConfirm={handleRemoveMember}
        body={
          <>
            Are you sure you want to remove{' '}
            <Show when={showRemoveModal()}>
              {(member) => <MemberName memberId={member().user_id} />}
            </Show>{' '}
            from the team?
          </>
        }
      />
      <ConfirmDialog
        open={!!proposedChange()}
        onOpenChange={(open) => !open && clearProposedChange()}
        title="Approve suggested change"
        tone={proposedChange()?.kind === 'remove' ? 'danger' : undefined}
        confirmLabel="Approve"
        pending={
          inviteMutation.isPending ||
          patchTeamMutation.isPending ||
          removeUserMutation.isPending ||
          toggleAutoJoinMutation.isPending
        }
        onConfirm={applyProposedChange}
        body={
          <Show when={proposedChange()}>
            {(change) => {
              const current = change();
              const ownerId = tryMacroId(teamQuery.data?.team.owner_id ?? '');
              const ownerEmail = ownerId ? macroIdToEmail(ownerId) : undefined;
              const warning = (
                <p class="mb-2 text-ink-muted">
                  This change came from a link or an assistant. Only approve if
                  you asked for this.
                </p>
              );
              switch (current.kind) {
                case 'invite': {
                  const outside = outsideDomain(current.email, ownerEmail);
                  return (
                    <>
                      {warning}
                      Invite <span class="font-medium">{current.email}</span> to
                      the team?
                      <Show when={outside}>
                        {(domain) => (
                          <>
                            {' '}
                            <span class="font-bold">{domain()}</span> is outside
                            your organization.
                          </>
                        )}
                      </Show>
                    </>
                  );
                }
                case 'make-admin':
                  return (
                    <>
                      {warning}
                      Make <MemberName memberId={current.member.user_id} /> an
                      admin?
                    </>
                  );
                case 'remove':
                  return (
                    <>
                      {warning}
                      Remove <MemberName memberId={current.member.user_id} />{' '}
                      from the team?
                    </>
                  );
                case 'auto-join-on':
                  return (
                    <>
                      {warning}
                      Turn on auto-join, so new sign-ups with the owner's email
                      domain join the team?
                    </>
                  );
              }
            }}
          </Show>
        }
      />
      <ConfirmDialog
        open={!!agentToRemove()}
        onOpenChange={(open) => !open && setAgentToRemove(null)}
        title={t('teamAgents.removeTitle', {
          name: agentToRemove()?.name ?? '',
        })}
        tone="danger"
        confirmLabel={t('teamAgents.removeConfirm')}
        pending={removeAgentMutation.isPending}
        onConfirm={handleRemoveAgent}
        body={t('teamAgents.removeBody')}
      />
      <ConfirmDialog
        open={!!showCancelInviteModal()}
        onOpenChange={(open) => !open && setShowCancelInviteModal(null)}
        title="Cancel Invitation"
        tone="danger"
        confirmLabel="Cancel Invite"
        cancelLabel="Keep"
        pending={deleteInviteMutation.isPending}
        onConfirm={handleCancelInvite}
        body={
          <>
            Are you sure you want to cancel the invitation for{' '}
            <span class="font-medium">{showCancelInviteModal()?.email}</span>?
          </>
        }
      />

      <AgentVoiceDialog
        teamId={props.team.id}
        agent={canChangeVoice() ? voiceAgent() : undefined}
        onClose={() => setVoiceAgent(undefined)}
      />
      <InviteToTeamDialog
        teamId={props.team.id}
        onSent={() => setPlatformInvitesVersion((v) => v + 1)}
        canManageLink={isAdminOrOwner()}
        canInviteAgents={isAdminOrOwner()}
        surface="team-members"
        initial={resumedInvite() ?? undefined}
        open={showInviteModal()}
        onClose={() => {
          setShowInviteModal(false);
          setResumedInvite(null);
        }}
      />
    </>
  );
}
