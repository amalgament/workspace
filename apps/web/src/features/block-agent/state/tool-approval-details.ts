/**
 * What a held call would do with its arguments, in a few short lines a
 * person reads before approving: `name: site`, `private: yes`. Never a
 * secret: keys that name one, and values shaped like one, are left out.
 */

/** Most lines one card shows. */
const MAX_LINES = 8;

/** Most people one line names before it says how many more. */
const MAX_PEOPLE = 5;

/**
 * Where an outward call goes and what it says, shown first so a person
 * reads exactly who it reaches before anything else: recipients, guests,
 * then the subject or title and the message itself.
 */
const FIRST_KEYS = [
  'to',
  'cc',
  'bcc',
  'attendees',
  'guests',
  'recipients',
  'email',
  'emails',
  'phone',
  'subject',
  'title',
  'name',
  'body',
  'message',
  'text',
];

/** Longest value shown before it is cut. */
const MAX_VALUE_LENGTH = 80;

/** Longest message shown before it is cut: enough to read what it says. */
const MAX_MESSAGE_LENGTH = 600;

/** Arguments that hold the message itself. */
const MESSAGE_KEYS = new Set(['body', 'message', 'text', 'description']);

/** Argument names that hold a credential, never shown. */
const SECRET_KEY =
  /token|secret|password|passwd|api[_-]?key|credential|cookie|authorization|private[_-]?key/i;

/** Values shaped like a credential: known prefixes, or one long unbroken run. */
const SECRET_VALUE =
  /^(gh[pousr]_|github_pat_|sk-|xox[abprs]-|Bearer\s|eyJ)|^[A-Za-z0-9_\-+/=]{40,}$/;

/** Arguments the platform adds that say nothing about the action. */
const PLATFORM_KEYS = new Set([
  'acting_as',
  'actingAs',
  'turn_id',
  'turnId',
  'execution_id',
  'executionId',
  'timeout_ms',
  'timeoutMs',
  // The model's quote of a reply: never the approval, so never shown as one.
  'userConfirmation',
  'user_confirmation',
]);

/** `repoName` → `repo name`, `is_private` → `is private`. */
function words(key: string): string {
  return key
    .replace(/([a-z0-9])([A-Z])/g, '$1 $2')
    .replace(/[-_]+/g, ' ')
    .trim()
    .toLowerCase();
}

function shown(
  value: unknown,
  limit: number = MAX_VALUE_LENGTH
): string | undefined {
  if (typeof value === 'boolean') return value ? 'yes' : 'no';
  if (typeof value === 'number') return String(value);
  if (typeof value !== 'string') return undefined;
  const text = value.replace(/\s+/g, ' ').trim();
  if (!text || SECRET_VALUE.test(text)) return undefined;
  return text.length > limit ? `${text.slice(0, limit - 1)}…` : text;
}

/** A person in a list: an address, or `{email, name}` as a draft names one. */
function person(value: unknown): string | undefined {
  if (typeof value === 'string') return shown(value);
  if (typeof value !== 'object' || value === null) return undefined;
  const record = value as Record<string, unknown>;
  const address = [record.email, record.phone, record.address].find(
    (field) => typeof field === 'string'
  );
  return address === undefined ? undefined : shown(address);
}

/** `ada@example.com, bob@example.com and 3 more`, or undefined for a list of anything else. */
function people(values: unknown[]): string | undefined {
  const named = values.map(person);
  if (named.some((name) => name === undefined)) return undefined;
  const shownNames = named.slice(0, MAX_PEOPLE) as string[];
  const more = named.length - shownNames.length;
  return more > 0
    ? `${shownNames.join(', ')} and ${more} more`
    : shownNames.join(', ');
}

/** Recipients and the message first, then the rest in their own order. */
function ordered(args: Record<string, unknown>): [string, unknown][] {
  const entries = Object.entries(args);
  const rank = (key: string) => {
    const index = FIRST_KEYS.indexOf(key);
    return index === -1 ? FIRST_KEYS.length : index;
  };
  return entries
    .map((entry, index) => ({ entry, index }))
    .sort((a, b) => rank(a.entry[0]) - rank(b.entry[0]) || a.index - b.index)
    .map(({ entry }) => entry);
}

/**
 * One line per plain argument; a list of people names them, other lists say
 * how many, objects are skipped.
 */
function argumentLines(args: Record<string, unknown>): string[] {
  const lines: string[] = [];
  for (const [key, value] of ordered(args)) {
    if (PLATFORM_KEYS.has(key) || SECRET_KEY.test(key)) continue;
    if (Array.isArray(value)) {
      if (value.length === 0) continue;
      const names = people(value);
      lines.push(
        names === undefined
          ? `${words(key)}: ${value.length} items`
          : `${words(key)}: ${names}`
      );
      continue;
    }
    const text = shown(
      value,
      MESSAGE_KEYS.has(key) ? MAX_MESSAGE_LENGTH : MAX_VALUE_LENGTH
    );
    if (text !== undefined) lines.push(`${words(key)}: ${text}`);
  }
  return lines;
}

/** Each distinct match of `pattern`'s first group in `source`, in order. */
function distinct(source: string, pattern: RegExp): string[] {
  return [...new Set([...source.matchAll(pattern)].map((match) => match[1]))];
}

/**
 * What a program may call, read from its source: the SDK areas it uses
 * (`macro.email.…`) and the connected apps and tools it names the way the
 * SDK guide shows (`app.key === 'github'`, `tool.name === 'create_issue'`).
 * A program can compute names this misses, so it is a hint, not a list of
 * everything the program can do.
 */
function programLines(source: string): string[] {
  const areas = distinct(source, /\bmacro\.([A-Za-z]+)\b/g).map(words);
  const apps = distinct(source, /\.key\s*===?\s*['"]([\w.-]+)['"]/g);
  const tools = distinct(source, /\.name\s*===?\s*['"]([\w.-]+)['"]/g);
  const lines: string[] = [];
  if (areas.length > 0) lines.push(`uses: ${areas.join(', ')}`);
  if (apps.length > 0) lines.push(`apps: ${apps.join(', ')}`);
  if (tools.length > 0) lines.push(`tools: ${tools.map(words).join(', ')}`);
  return lines;
}

/** The lines a held call's card shows under what it would do. */
export function describeToolArguments(
  server: { slug: string },
  tool: string,
  args: unknown
): string[] {
  if (typeof args !== 'object' || args === null || Array.isArray(args)) {
    return [];
  }
  const record = args as Record<string, unknown>;
  const lines =
    server.slug === 'macro' &&
    tool === 'ExecuteCode' &&
    typeof record.source === 'string'
      ? programLines(record.source)
      : argumentLines(record);
  return lines.slice(0, MAX_LINES);
}
