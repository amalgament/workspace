import { brand } from '@core/constant/brand';
import { isKnownAppHostname } from '@core/util/macroAppUrl';

interface CalendarCallContent {
  conferenceUrl?: string | null;
  location?: string | null;
  description?: string | null;
}

/** Accept only this app's meeting links, including local development links. */
export function macroCallUrl(value: string): string | undefined {
  try {
    const url = new URL(value);
    const local =
      url.hostname === 'localhost' ||
      url.hostname.endsWith('.localhost') ||
      url.hostname === '127.0.0.1';
    if (
      (url.protocol !== 'https:' && !(local && url.protocol === 'http:')) ||
      (!local && !isKnownAppHostname(url.hostname)) ||
      url.username ||
      url.password ||
      !/^\/(?:app\/)?meet\/(?:join\/)?[A-Za-z0-9_-]{16,128}\/?$/.test(
        url.pathname
      )
    ) {
      return undefined;
    }
    url.search = '';
    url.hash = '';
    url.pathname = url.pathname.replace(/\/$/, '');
    return url.toString();
  } catch {
    return undefined;
  }
}

/** The shared meeting travels in ordinary calendar fields and external invites. */
export function calendarMacroCallUrl(event: CalendarCallContent) {
  for (const content of [
    event.conferenceUrl,
    event.location,
    event.description,
  ]) {
    for (const candidate of content?.match(/https?:\/\/[^\s<>"']+/gi) ?? []) {
      const url = macroCallUrl(candidate.replace(/&amp;/g, '&'));
      if (url) return url;
    }
  }
  return undefined;
}

/** Remove only the paragraph generated for this meeting, preserving user text. */
export function removeCalendarMacroCall(
  content: Pick<CalendarCallContent, 'description' | 'location'>,
  existingUrl: string | undefined
) {
  const description = content.description ?? '';
  const location = content.location ?? '';
  if (!existingUrl) return { description, location };
  return {
    description: description
      .replace(
        /<(p|div)\b[^>]*>(?:(?!<(?:p|div)\b)[\s\S])*?<\/\1>/gi,
        (paragraph) => {
          const text = paragraph
            .replace(/<[^>]+>/g, '')
            .replace(/&amp;/g, '&')
            .trim();
          const linkedUrl = calendarMacroCallUrl({ description: paragraph });
          const textUrl = joinCallLineUrl(text);
          const generated =
            isJoinCallLabel(text) ||
            (textUrl !== undefined && macroCallUrl(textUrl) === linkedUrl);
          return generated && linkedUrl ? '' : paragraph;
        }
      )
      .trim(),
    location: macroCallUrl(location.trim()) === existingUrl ? '' : location,
  };
}

/**
 * The join-line labels this app and the backend write into event
 * descriptions: the current brand's, plus the pre-rebrand "Join Macro call"
 * so existing events still read as calls.
 */
function joinCallLabels(): string[] {
  return [`Join ${brand().name} call`, 'Join Macro call'];
}

function isJoinCallLabel(text: string): boolean {
  const lower = text.toLowerCase();
  return joinCallLabels().some((label) => label.toLowerCase() === lower);
}

/** The URL after a generated `Join … call: <url>` line, if it is one. */
function joinCallLineUrl(text: string): string | undefined {
  const lower = text.toLowerCase();
  for (const label of joinCallLabels()) {
    const prefix = `${label.toLowerCase()}:`;
    if (lower.startsWith(prefix)) {
      return text.slice(prefix.length).trim().split(/\s+/)[0] || undefined;
    }
  }
  return undefined;
}

/** The location event details show: empty when it is only the meeting's call link. */
export function calendarEventLocation(event: CalendarCallContent) {
  return removeCalendarMacroCall(
    { location: event.location },
    calendarMacroCallUrl(event)
  ).location.trim();
}

/** Attach one invitation link without replacing a physical location or notes. */
export function attachCalendarMacroCall(
  content: Pick<CalendarCallContent, 'description' | 'location'>,
  url: string,
  existingUrl?: string
) {
  const clean = removeCalendarMacroCall(content, existingUrl ?? url);
  return {
    description: `${clean.description}${clean.description ? '\n' : ''}<p>Join ${brand().name} call: <a href="${url}">${url}</a></p>`,
    location: clean.location.trim() ? clean.location : url,
  };
}
