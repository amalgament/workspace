import { emailDomain } from './team';

/**
 * Staff email domain that gets internal shortcuts (onboarding Bypass, invite
 * links portal). None in this build: no account is treated as staff.
 */
const STAFF_DOMAIN: string | undefined = undefined;

/** Whether the address belongs to a staff account. */
export function isMacroStaffEmail(address: string | undefined): boolean {
  return STAFF_DOMAIN !== undefined && emailDomain(address) === STAFF_DOMAIN;
}

/** Whether this account gets the staff Bypass button on the onboarding flow. */
export function canBypassOnboarding(address: string | undefined): boolean {
  return isMacroStaffEmail(address?.trim());
}
