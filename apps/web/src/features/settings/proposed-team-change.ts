/**
 * Checks for a team change an assistant proposed through a settings link.
 * The link's text is untrusted, so the dialog shows only what passes here.
 */

/**
 * Whether an address from a link is safe to show and invite: printable
 * ASCII only, so no control, bidirectional or look-alike characters can
 * hide what is being approved.
 */
export function isPlainEmailAddress(email: string): boolean {
  return /^[\x21-\x7e]+@[\x21-\x7e]+$/.test(email);
}

/** The domain of `email`, lowercased, or undefined when it has none. */
export function emailDomain(email: string): string | undefined {
  const at = email.lastIndexOf('@');
  return at < 0 ? undefined : email.slice(at + 1).toLowerCase();
}

/**
 * The invitee's domain when it differs from the owner's, so the dialog can
 * say the person is outside the organization; undefined when it matches.
 */
export function outsideDomain(
  inviteeEmail: string,
  ownerEmail: string | undefined
): string | undefined {
  const invitee = emailDomain(inviteeEmail);
  const owner = ownerEmail ? emailDomain(ownerEmail) : undefined;
  return invitee && invitee !== owner ? invitee : undefined;
}
