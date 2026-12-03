/**
 * The message protocol between an app's sandboxed frame and the workspace
 * page that hosts it. The frame sends calls; the host checks each one here
 * before anything runs, and answers with a result or a message safe to show.
 */
import { err, ok, type Result } from 'neverthrow';

/** The frame's first message, carrying the one port every later call uses. */
export const HELLO = 'workspace-app:hello';
export const CALL = 'workspace-app:call';
/** The app tried to open another page; the attempt was stopped. */
export const LEFT = 'workspace-app:left';
export const RESULT = 'workspace-app:result';
export const FRAME_ERROR = 'workspace-app:error';

/** Most cells one row write may carry. */
export const MAX_CELLS = 50;
/** Longest text a cell, a query, a task title or a toast may carry. */
export const MAX_TEXT = 10_000;
export const MAX_SQL = 4_000;
export const MAX_TITLE = 500;
export const MAX_TOAST = 200;
/** Most records a list call returns. */
export const MAX_LIMIT = 50;
/** Most CRM companies or contacts one list call returns. */
export const MAX_CRM_LIMIT = 500;
/** Longest search text a CRM list call takes. */
export const MAX_QUERY = 200;
/** Largest input, as JSON, one action call carries. */
export const MAX_ACTION_INPUT = 100_000;
/** Largest workspace image `showFile` hands an app. */
export const MAX_FILE_BYTES = 10 * 1024 * 1024;
/** Largest file `download` saves. */
export const MAX_DOWNLOAD_BYTES = 25 * 1024 * 1024;
/** Longest file name a download keeps. */
export const MAX_FILE_NAME = 200;
/** Longest HTML plus CSS a print snapshot may carry. */
export const MAX_PRINT_TEXT = 2_000_000;
/** Longest markdown a created document may hold. */
export const MAX_DOCUMENT_TEXT = 200_000;
/** Longest text `copyText` copies. */
export const MAX_COPY_TEXT = 100_000;

/** The file types an app may hand the person to save. */
const DOWNLOAD_TYPES: ReadonlySet<string> = new Set([
  'text/csv',
  'text/plain',
  'text/markdown',
  'application/json',
  'application/pdf',
  'application/zip',
  'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
  'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
  'application/vnd.openxmlformats-officedocument.presentationml.presentation',
]);

/** Whether a download of this type is allowed: the list above or any image. */
export function downloadType(type: string): boolean {
  const bare = type.split(';')[0]?.trim().toLowerCase() ?? '';
  return DOWNLOAD_TYPES.has(bare) || /^image\/[a-z0-9.+-]+$/.test(bare);
}

export type CellValue =
  | { type: 'text'; value: string }
  | { type: 'number'; value: number }
  | { type: 'boolean'; value: boolean }
  | { type: 'date'; value: string }
  | { type: 'link'; value: string[] }
  | { type: 'options'; value: OptionRef[] }
  | { type: 'clear' };

/** A select option by its id, or by its label (the server matches it). */
export type OptionRef = { id: string } | { label: string };

/** Cells by column id. */
export type Cells = { column: string; value: CellValue }[];

/** One checked call, ready for its handler. */
export type BridgeCall =
  | { method: 'runQuery'; name: string }
  | { method: 'readRows'; databaseId: string; sql: string }
  | { method: 'addRow'; databaseId: string; tableId: string; cells: Cells }
  | {
      method: 'updateRow';
      databaseId: string;
      tableId: string;
      rowId: string;
      cells: Cells;
    }
  | { method: 'listTasks'; limit: number }
  | { method: 'createTask'; title: string }
  | { method: 'listContacts'; limit: number; query: string | null }
  | { method: 'listCompanies'; limit: number; query: string | null }
  | { method: 'runAction'; name: string; input: Record<string, unknown> }
  | { method: 'me' }
  | { method: 'toast'; message: string; kind: 'info' | 'error' }
  | { method: 'showFile'; fileId: string }
  | { method: 'download'; name: string; data: Blob }
  | { method: 'print'; title: string; html: string; css: string }
  | { method: 'createDocument'; title: string; markdown: string }
  | { method: 'copyText'; text: string };

export type BridgeMethod = BridgeCall['method'];

/** Calls that change workspace data, limited more tightly than reads. */
export const WRITE_METHODS: ReadonlySet<BridgeMethod> = new Set([
  'addRow',
  'updateRow',
  'createTask',
  'createDocument',
  'runAction',
  // Not writes, but each one acts outside the frame for the person.
  'download',
  'print',
  'copyText',
]);

/** A frame's call, before it is checked. */
export type RawCall = { id: number; method: unknown; args: unknown };

export type BridgeResponse =
  | { type: typeof RESULT; id: number; ok: true; value: unknown }
  | {
      type: typeof RESULT;
      id: number;
      ok: false;
      error: string;
      /** Set by the published runtime for a call it does not answer. */
      code?: 'not_available';
    };

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const QUERY_NAME = /^[A-Za-z][A-Za-z0-9_]{0,63}$/;

type Fields = Record<string, unknown>;

function isFields(value: unknown): value is Fields {
  return !!value && typeof value === 'object' && !Array.isArray(value);
}

/** Whether a message reports that the app tried to open another page. */
export function isLeft(data: unknown): boolean {
  return isFields(data) && data.type === LEFT;
}

/** The frame's hello, with the port its calls arrive on. */
export function helloPort(data: unknown, ports: readonly MessagePort[]) {
  if (!isFields(data) || data.type !== HELLO || ports.length !== 1) return null;
  return ports[0] ?? null;
}

/** A frame message that is a call, with a numeric id to answer. */
export function rawCall(data: unknown): RawCall | null {
  if (!isFields(data) || data.type !== CALL) return null;
  if (typeof data.id !== 'number' || !Number.isSafeInteger(data.id))
    return null;
  return { id: data.id, method: data.method, args: data.args };
}

/** A frame message reporting an uncaught error in the app's code. */
export function frameError(data: unknown): string | null {
  if (!isFields(data) || data.type !== FRAME_ERROR) return null;
  const message = typeof data.message === 'string' ? data.message : '';
  return message.slice(0, 500) || 'The app stopped with an error.';
}

function uuid(args: Fields, key: string): Result<string, string> {
  const value = args[key];
  return typeof value === 'string' && UUID.test(value)
    ? ok(value.toLowerCase())
    : err(`${key} must be an id`);
}

function text(args: Fields, key: string, max: number): Result<string, string> {
  const value = args[key];
  if (typeof value !== 'string' || !value.trim())
    return err(`${key} must be text`);
  if (value.length > max) return err(`${key} is longer than ${max} characters`);
  return ok(value);
}

function limit(args: Fields, max = MAX_LIMIT): Result<number, string> {
  const value = args.limit ?? 20;
  if (typeof value !== 'number' || !Number.isFinite(value))
    return err(`limit must be a whole number from 1 to ${max}`);
  // A limit past the cap reads as many as allowed instead of failing the
  // call, so an app asking for "all" still gets its records.
  return ok(Math.min(max, Math.max(1, Math.floor(value))));
}

/** Optional search text for a CRM list call; blank is no search. */
function query(args: Fields): Result<string | null, string> {
  const value = args.query ?? args.search;
  if (value === undefined || value === null) return ok(null);
  if (typeof value !== 'string') return err('query must be text');
  const trimmed = value.trim();
  if (trimmed.length > MAX_QUERY)
    return err(`query is longer than ${MAX_QUERY} characters`);
  return ok(trimmed || null);
}

/** An action's input: a plain object of JSON values, kept small. */
function actionInput(value: unknown): Result<Record<string, unknown>, string> {
  if (value === undefined || value === null) return ok({});
  if (!isFields(value)) return err('runAction input must be an object');
  let text: string;
  try {
    text = JSON.stringify(value);
  } catch {
    return err('runAction input must be plain values');
  }
  if (text.length > MAX_ACTION_INPUT)
    return err('runAction input is too large');
  return ok(JSON.parse(text) as Record<string, unknown>);
}

/**
 * One option an app names: an id or exact label as text, `{id}`, `{label}`,
 * or the `{id, label}` a select cell reads as, which names its id.
 */
function optionRef(option: unknown): OptionRef | null {
  if (typeof option === 'string') {
    if (UUID.test(option)) return { id: option.toLowerCase() };
    const label = option.trim();
    return label && label.length <= MAX_TEXT ? { label } : null;
  }
  if (!isFields(option)) return null;
  if (typeof option.id === 'string' && UUID.test(option.id))
    return { id: option.id.toLowerCase() };
  if (option.id === undefined || option.id === null)
    return typeof option.label === 'string' ? optionRef(option.label) : null;
  return null;
}

function options(inner: unknown): Result<CellValue, string> {
  // One option alone is taken as a list of one.
  const list = Array.isArray(inner) ? inner : [inner];
  if (list.length > MAX_CELLS)
    return err(`an options cell holds at most ${MAX_CELLS} options`);
  const refs: OptionRef[] = [];
  for (const option of list) {
    const ref = optionRef(option);
    if (ref === null)
      return err('an options cell needs a list of option ids or exact labels');
    refs.push(ref);
  }
  return ok({ type: 'options', value: refs });
}

function cellValue(value: unknown): Result<CellValue, string> {
  if (!isFields(value)) return err('each cell must be {type, value}');
  const inner = value.value;
  switch (value.type) {
    case 'text':
    case 'date':
      return typeof inner === 'string' && inner.length <= MAX_TEXT
        ? ok({ type: value.type, value: inner })
        : err(`a ${value.type} cell needs text`);
    case 'number':
      return typeof inner === 'number' && Number.isFinite(inner)
        ? ok({ type: 'number', value: inner })
        : err('a number cell needs a finite number');
    case 'boolean':
      return typeof inner === 'boolean'
        ? ok({ type: 'boolean', value: inner })
        : err('a boolean cell needs true or false');
    case 'link':
      return Array.isArray(inner) &&
        inner.length <= MAX_CELLS &&
        inner.every((url) => typeof url === 'string' && url.length <= MAX_TEXT)
        ? ok({ type: 'link', value: inner })
        : err('a link cell needs a list of URLs');
    case 'options':
      return options(inner);
    case 'clear':
      return ok({ type: 'clear' });
    default:
      return err(
        'a cell type is text, number, boolean, date, link, options or clear'
      );
  }
}

function cells(args: Fields): Result<Cells, string> {
  const value = args.cells;
  if (!isFields(value))
    return err('cells must be an object keyed by column id');
  const entries = Object.entries(value);
  if (entries.length === 0) return err('cells must name at least one column');
  if (entries.length > MAX_CELLS)
    return err(`a row write holds at most ${MAX_CELLS} cells`);
  const written: Cells = [];
  for (const [column, raw] of entries) {
    if (!UUID.test(column)) return err(`${column} is not a column id`);
    const checked = cellValue(raw);
    if (checked.isErr()) return err(`${column}: ${checked.error}`);
    written.push({ column: column.toLowerCase(), value: checked.value });
  }
  return ok(written);
}

/**
 * A file name safe to offer for saving: no folders, no control characters,
 * no leading dots, and no longer than the limit. `null` when nothing usable
 * is left.
 */
export function safeFileName(name: string): string | null {
  const cleaned = name
    // biome-ignore lint/suspicious/noControlCharactersInRegex: stripping control characters from a file name is the point.
    .replace(/[\u0000-\u001f\u007f/\\:*?"<>|]/g, '')
    .replace(/\s+/g, ' ')
    .trim()
    .replace(/^\.+/, '')
    .slice(0, MAX_FILE_NAME)
    .trim();
  return cleaned ? cleaned : null;
}

function download(args: Fields): Result<BridgeCall, string> {
  const name = typeof args.name === 'string' ? safeFileName(args.name) : null;
  if (name === null) return err('download needs a file name');
  const raw = args.data;
  const data =
    typeof raw === 'string'
      ? new Blob([raw], { type: 'text/plain' })
      : raw instanceof Blob
        ? raw
        : null;
  if (data === null) return err('download needs data: a Blob or text');
  if (data.size === 0) return err('download has no data');
  if (data.size > MAX_DOWNLOAD_BYTES)
    return err(
      `download is larger than ${MAX_DOWNLOAD_BYTES / 1024 / 1024} MB`
    );
  if (!downloadType(data.type || 'text/plain'))
    return err(`a download of type ${data.type.slice(0, 80)} is not allowed`);
  return ok({ method: 'download', name, data });
}

function print(args: Fields): Result<BridgeCall, string> {
  const html = args.html;
  const css = args.css ?? '';
  if (typeof html !== 'string' || !html.trim())
    return err('print needs the html to print');
  if (typeof css !== 'string') return err('print css must be text');
  if (html.length + css.length > MAX_PRINT_TEXT)
    return err('print html and css are too large');
  const title =
    typeof args.title === 'string' && args.title.trim()
      ? args.title.trim().slice(0, MAX_TITLE)
      : '';
  return ok({ method: 'print', title, html, css });
}

/** Check a call's method and arguments; anything unexpected is refused. */
export function parseCall(
  method: unknown,
  args: unknown
): Result<BridgeCall, string> {
  const fields: Fields = isFields(args) ? args : {};
  switch (method) {
    case 'runQuery': {
      const name = fields.name;
      return typeof name === 'string' && QUERY_NAME.test(name)
        ? ok({ method, name })
        : err('runQuery needs the name of one of the app’s queries');
    }
    case 'readRows':
      return uuid(fields, 'databaseId').andThen((databaseId) =>
        text(fields, 'sql', MAX_SQL).map((sql) => ({
          method,
          databaseId,
          sql,
        }))
      );
    case 'addRow':
      return uuid(fields, 'databaseId').andThen((databaseId) =>
        uuid(fields, 'tableId').andThen((tableId) =>
          cells(fields).map((written) => ({
            method,
            databaseId,
            tableId,
            cells: written,
          }))
        )
      );
    case 'updateRow':
      return uuid(fields, 'databaseId').andThen((databaseId) =>
        uuid(fields, 'tableId').andThen((tableId) =>
          uuid(fields, 'rowId').andThen((rowId) =>
            cells(fields).map((written) => ({
              method,
              databaseId,
              tableId,
              rowId,
              cells: written,
            }))
          )
        )
      );
    case 'listTasks':
      return limit(fields).map((count) => ({ method, limit: count }));
    case 'listContacts':
    case 'listCompanies':
      return limit(fields, MAX_CRM_LIMIT).andThen((count) =>
        query(fields).map((search) => ({ method, limit: count, query: search }))
      );
    case 'me':
      return ok({ method });
    case 'runAction': {
      const name = fields.name;
      if (typeof name !== 'string' || !QUERY_NAME.test(name))
        return err('runAction needs the name of one of the app’s actions');
      return actionInput(fields.input).map((input) => ({
        method,
        name,
        input,
      }));
    }
    case 'createTask':
      return text(fields, 'title', MAX_TITLE).map((title) => ({
        method,
        title: title.trim(),
      }));
    case 'toast':
      return text(fields, 'message', MAX_TOAST).map((message) => ({
        method,
        message,
        kind: fields.kind === 'error' ? 'error' : 'info',
      }));
    case 'showFile':
      return uuid(fields, 'fileId').map((fileId) => ({ method, fileId }));
    case 'download':
      return download(fields);
    case 'print':
      return print(fields);
    case 'createDocument':
      return text(fields, 'title', MAX_TITLE).andThen((title) => {
        const markdown = fields.markdown ?? '';
        if (typeof markdown !== 'string') return err('markdown must be text');
        if (markdown.length > MAX_DOCUMENT_TEXT)
          return err(`markdown is longer than ${MAX_DOCUMENT_TEXT} characters`);
        return ok({ method, title: title.trim(), markdown });
      });
    case 'copyText':
      return text(fields, 'text', MAX_COPY_TEXT).map((copied) => ({
        method,
        text: copied,
      }));
    default:
      return err(`workspace.${String(method).slice(0, 40)} does not exist`);
  }
}
