/**
 * Support seats sign in as `support+<org id>@support.amalgament.com`:
 * one workspace user per supported
 * organization, never a person's own address.
 */
const SUPPORT_SEAT_EMAIL =
  /^support\+([0-9a-f-]{36})@support\.amalgament\.com$/i;

/** The organization a support seat email names, if it is one. */
export function supportSeatOrgId(
  email: string | undefined
): string | undefined {
  return email ? SUPPORT_SEAT_EMAIL.exec(email.trim())?.[1] : undefined;
}
