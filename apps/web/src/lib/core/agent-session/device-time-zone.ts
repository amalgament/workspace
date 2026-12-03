/**
 * The IANA time zone this device keeps, e.g. "America/Denver". Sent with the
 * prompts typed on it, so the agent's "today" and "tomorrow" are the person's
 * and not UTC's. Undefined when the browser reports none.
 */
export function deviceTimeZone(): string | undefined {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || undefined;
  } catch {
    return undefined;
  }
}
