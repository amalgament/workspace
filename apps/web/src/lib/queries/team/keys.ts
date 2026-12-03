import { createQueryKeys } from '@lukemorales/query-key-factory';

export const teamKeys = createQueryKeys('team', {
  userTeams: null,
  userInvites: null,
  currentTeam: null,
  acceptInvite: null,
  rejectInvite: null,
  detail: (teamId: string) => [teamId],
  invites: (teamId: string) => [teamId],
  inviteLink: (teamId: string) => [teamId],
  supportAccess: (teamId: string) => [teamId],
  platformOrg: (userId: string) => [userId],
  inviteLinkTeam: (token: string) => [token],
});
