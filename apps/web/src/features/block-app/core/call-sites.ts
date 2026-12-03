/**
 * Where in an app's script a call sits, in words the owner knows: the event
 * handler or named function whose body holds it, such as "the submit handler
 * on form" or "function loadEntries". A plain text scan: braces in strings
 * and comments count, so it only names a place when one is clear and never
 * decides anything.
 *
 * Mirrors `crates/app_publishing/src/domain/visitor_reach/sites.rs`; change
 * both together.
 */

/** Longest element expression named, such as `document.getElementById('x')`. */
const MAX_TARGET_CHARS = 80;
const LISTENER = '.addEventListener(';

type Opening = { at: number; words: string };

const isNameChar = (char: string | undefined): boolean =>
  char !== undefined && /[A-Za-z0-9_$]/.test(char);

/** The identifier that ends just before `end`, if any. */
function nameBefore(js: string, end: number): string | null {
  let start = end;
  while (start > 0 && isNameChar(js[start - 1])) start -= 1;
  return start === end ? null : js.slice(start, end);
}

/** The element expression before `.addEventListener`: names, dots and whole `(...)` groups. */
function targetBefore(js: string, end: number): string | null {
  let start = end;
  while (start > 0) {
    const char = js[start - 1];
    if (isNameChar(char) || char === '.') {
      start -= 1;
      continue;
    }
    if (char !== ')') break;

    // Step back over one balanced group.
    let depth = 0;
    let at = start;
    while (at > 0) {
      at -= 1;
      if (js[at] === ')') depth += 1;
      if (js[at] === '(') {
        depth -= 1;
        if (depth === 0) break;
      }
    }
    if (depth !== 0) break;
    start = at;
  }
  const target = js.slice(start, end).replace(/^\.+|\.+$/g, '');
  return target && target.length <= MAX_TARGET_CHARS ? target : null;
}

/** The quoted text that starts at `at` (after spaces), as in `'submit'`. */
function quotedAt(js: string, at: number): string | null {
  let start = at;
  while (start < js.length && /\s/.test(js[start] ?? '')) start += 1;
  const quote = js[start];
  if (quote !== "'" && quote !== '"' && quote !== '`') return null;
  const close = js.indexOf(quote, start + 1);
  return close === -1 ? null : js.slice(start + 1, close);
}

/** Whether `value` starts with `(...) =>`. */
function isArrowWithParameters(value: string): boolean {
  if (!value.startsWith('(')) return false;
  let depth = 0;
  for (let at = 0; at < value.length; at += 1) {
    if (value[at] === '(') depth += 1;
    if (value[at] === ')') {
      depth -= 1;
      if (depth === 0)
        return value
          .slice(at + 1)
          .trimStart()
          .startsWith('=>');
    }
  }
  return false;
}

function indexesOf(js: string, text: string): number[] {
  const found: number[] = [];
  for (let at = js.indexOf(text); at !== -1; at = js.indexOf(text, at + 1))
    found.push(at);
  return found;
}

/** Every handler and named function the script opens, in order. */
function openings(js: string): Opening[] {
  const found: Opening[] = [];

  for (const at of indexesOf(js, LISTENER)) {
    const event = quotedAt(js, at + LISTENER.length);
    const target = targetBefore(js, at);
    if (event !== null && target !== null)
      found.push({ at, words: `the ${event} handler on ${target}` });
  }

  // `function load(` and `async function load(`.
  for (const at of indexesOf(js, 'function ')) {
    if (at > 0 && isNameChar(js[at - 1])) continue;
    const name = /^[A-Za-z0-9_$]+/.exec(js.slice(at + 'function '.length));
    if (name) found.push({ at, words: `function ${name[0]}` });
  }

  // `const load = async () => {`, `load = function () {`, `load = async x => {`.
  for (const at of indexesOf(js, '=')) {
    const next = js[at + 1];
    const before = js[at - 1];
    if (next === '=' || next === '>') continue;
    if (before === '=' || before === '!' || before === '<' || before === '>')
      continue;
    let nameEnd = at;
    while (nameEnd > 0 && js[nameEnd - 1] === ' ') nameEnd -= 1;
    const name = nameBefore(js, nameEnd);
    if (name === null) continue;

    const rest = js.slice(at + 1).trimStart();
    const value = rest.startsWith('async ') ? rest.slice(6).trimStart() : rest;
    const arrowAt = value.indexOf('=>');
    const isFunction =
      value.startsWith('function') ||
      isArrowWithParameters(value) ||
      (arrowAt !== -1 &&
        /^[A-Za-z0-9_$]*$/.test(value.slice(0, arrowAt).trim()));
    if (isFunction) found.push({ at, words: `function ${name}` });
  }

  return found.sort((a, b) => a.at - b.at);
}

/** Whether the block `opening` starts is still open at `at`. */
function isOpenAt(js: string, opening: Opening, at: number): boolean {
  const brace = js.slice(opening.at, at).indexOf('{');
  if (brace === -1) return false;
  let depth = 0;
  for (let index = opening.at + brace; index < at; index += 1) {
    if (js[index] === '{') depth += 1;
    if (js[index] === '}') depth -= 1;
    if (depth === 0) return false;
  }
  return depth > 0;
}

/** The innermost handler or named function whose body holds byte `at`. */
export function siteOf(js: string, at: number): string | null {
  const open = openings(js).filter(
    (opening) => opening.at < at && isOpenAt(js, opening, at)
  );
  return open.at(-1)?.words ?? null;
}

/** The places each of `offsets` sits, each named once, in script order. */
export function sitesOf(js: string, offsets: number[]): string[] {
  const sites: string[] = [];
  for (const at of offsets) {
    const site = siteOf(js, at);
    if (site !== null && !sites.includes(site)) sites.push(site);
  }
  return sites;
}

/** Where `js` has `word` as a whole identifier. */
export function wordOffsets(js: string, word: string): number[] {
  return indexesOf(js, word).filter(
    (at) => !isNameChar(js[at - 1]) && !isNameChar(js[at + word.length])
  );
}

/** Where `js` names `text` as a string, in any quote. */
export function stringOffsets(js: string, text: string): number[] {
  return ["'", '"', '`']
    .flatMap((quote) => indexesOf(js, `${quote}${text}${quote}`))
    .sort((a, b) => a - b);
}
