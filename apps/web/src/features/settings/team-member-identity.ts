import { supportSeatOrgId } from '@core/user/supportSeat';

/**
 * How a team member is shown in the Members list. A support seat signs in
 * under a seat address (`support+<org id>@support.amalgament.com`), which is
 * nobody's mailbox: it is shown by `supportName` alone, never by the address.
 * Anyone else is shown by name, with their address beneath when it differs.
 */
export function memberIdentity(
  email: string | undefined,
  name: string,
  supportName: string
): { name: string; email: string | undefined; support: boolean } {
  if (supportSeatOrgId(email) !== undefined) {
    return { name: supportName, email: undefined, support: true };
  }
  return {
    name,
    email: email && email !== name ? email : undefined,
    support: false,
  };
}
