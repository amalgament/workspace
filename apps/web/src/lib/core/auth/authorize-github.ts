import { githubLinkAuthorizationUrl } from '@queries/auth';

/**
 * Run a GitHub OAuth grant. The browser navigates to GitHub and the callback
 * returns to this page, so nothing after the call runs. Rejects when the
 * authorization URL cannot be obtained.
 */
export async function authorizeGithub(
  getAuthorizationUrl: (callbackUrl: string) => Promise<string>
): Promise<void> {
  window.location.href = await getAuthorizationUrl(window.location.href);
}

/**
 * Link the user's GitHub account, or relink one whose token stopped working.
 * The link also authorizes GitHub for Macro AI. The page navigates away, so
 * this resolves to false: the link is not made yet when it returns.
 */
export async function linkGithubAccount(
  _failureMessage: string
): Promise<boolean> {
  await authorizeGithub(githubLinkAuthorizationUrl);
  return false;
}
