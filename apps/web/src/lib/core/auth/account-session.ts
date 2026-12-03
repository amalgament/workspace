/**
 * The workspace's half of the account site's session (`VITE_ACCOUNT_ORIGIN`).
 * People sign in on the account site, which launches the workspace through
 * the platform bridge, so ending or renewing a workspace session goes through
 * that site too: signing out here alone would leave it signed in, and its root
 * would launch the workspace again at once.
 */

let explicitSignOut = false;

/**
 * Marks that this document is signing out on purpose. A refresh rejected
 * while the sign-out tears the session down must not start the
 * expired-session sign-in, which would race the sign-out's own navigation.
 * Never reset: the sign-out ends this document.
 */
export function beginExplicitSignOut(): void {
  explicitSignOut = true;
}

/** Whether this document has started an explicit sign-out. */
export function explicitSignOutStarted(): boolean {
  return explicitSignOut;
}

/** The account site's sign-out (`POST /auth/sign-out`). */
export function accountSignOutUrl(accountOrigin: string): string {
  return `${accountOrigin.replace(/\/+$/, '')}/auth/sign-out`;
}

/**
 * Leaves for the account site's sign-out as a top-level form POST. The account
 * site ends its own session (and the identity provider's) and lands on its
 * sign-in page, which signs nobody in by itself. A navigation rather than a
 * fetch, so the account site's cookie is cleared in this browser and the
 * person lands on its page, and a POST, which another site cannot forge with
 * this browser's account cookie.
 */
export function leaveThroughAccountSignOut(
  accountOrigin: string,
  doc: Document = document
): void {
  const form = doc.createElement('form');
  form.method = 'POST';
  form.action = accountSignOutUrl(accountOrigin);
  form.hidden = true;
  doc.body.appendChild(form);
  form.submit();
}

/**
 * The account site's fresh sign-in for one organization (`GET /auth/step-up`):
 * the person signs in again and the account site launches this workspace
 * again for `orgId`, landing on `/app`.
 */
export function accountStepUpUrl(accountOrigin: string, orgId: string): string {
  return `${accountOrigin.replace(/\/+$/, '')}/auth/step-up?org=${encodeURIComponent(orgId)}`;
}
