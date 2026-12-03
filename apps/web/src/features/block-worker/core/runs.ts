import type { TranslationKey } from '@app/lib/i18n/dictionary';
import type {
  RunStatus,
  WorkerManifest,
  WorkerRun,
} from '@service-agent-harness/workers';

/** The results people see for a run's statuses. */
export type RunResult =
  | 'finished'
  | 'failed'
  | 'stopped'
  | 'running'
  | 'waiting';

export function runResult(status: RunStatus): RunResult {
  switch (status) {
    case 'succeeded':
      return 'finished';
    case 'failed':
    case 'timed_out':
      return 'failed';
    case 'cancelled':
    case 'refused':
    case 'skipped':
      return 'stopped';
    case 'running':
      return 'running';
    // A routine firing refused for a passing reason; it is tried again.
    case 'busy':
      return 'waiting';
  }
}

/** A duration in its largest sensible unit, as numbers for `t()`. */
export type Duration =
  | { unit: 'ms'; ms: number }
  | { unit: 'seconds'; seconds: number }
  | { unit: 'minutes'; minutes: number; seconds: number };

export function splitDuration(durationMs: number): Duration {
  const ms = Math.max(0, Math.round(durationMs));
  if (ms < 1000) return { unit: 'ms', ms };
  if (ms < 60_000)
    return { unit: 'seconds', seconds: Math.round(ms / 100) / 10 };
  const total = Math.round(ms / 1000);
  return {
    unit: 'minutes',
    minutes: Math.floor(total / 60),
    seconds: total % 60,
  };
}

/** One line of the consent card: a database and what it may do there. */
export type AccessLine = {
  databaseId: string;
  name: string;
  read: boolean;
  write: boolean;
};

/** The manifest as one line per database, in the order it declares them. */
export function accessLines(manifest: WorkerManifest): AccessLine[] {
  const lines = new Map<string, AccessLine>();
  const line = (databaseId: string, name: string) => {
    const existing = lines.get(databaseId);
    if (existing) {
      if (!existing.name && name) existing.name = name;
      return existing;
    }
    const created = { databaseId, name, read: false, write: false };
    lines.set(databaseId, created);
    return created;
  };
  for (const declared of manifest.reads ?? [])
    line(declared.databaseId, declared.name).read = true;
  for (const declared of manifest.writes ?? [])
    line(declared.databaseId, declared.name).write = true;
  return [...lines.values()];
}

/** One connected-app action as the consent card shows it. */
export type ConnectionAction = {
  app: string;
  action: string;
  /** The app in plain words. */
  appName: string;
  /** The sentence for an action we know, such as "Read your Gmail messages". */
  known?: TranslationKey;
  /** For any other action: its name in plain words, without the app's. */
  label: string;
  /** Not known to only read: it may send, change or delete something. */
  mayChange: boolean;
};

/**
 * Actions people see as a plain sentence, and whether each can send or
 * change something: the common ones of the apps clients connect, by their
 * Composio action names (checked against Composio's catalog, 2026-11-14).
 * Any other action shows the app's name and the action's own name in words.
 */
export const KNOWN_ACTIONS: Record<
  string,
  { key: TranslationKey; changes: boolean }
> = {
  GMAIL_FETCH_EMAILS: { key: 'workers.actionGmailRead', changes: false },
  GMAIL_FETCH_MESSAGE_BY_MESSAGE_ID: {
    key: 'workers.actionGmailRead',
    changes: false,
  },
  GMAIL_FETCH_MESSAGE_BY_THREAD_ID: {
    key: 'workers.actionGmailRead',
    changes: false,
  },
  GMAIL_LIST_THREADS: { key: 'workers.actionGmailRead', changes: false },
  GMAIL_GET_ATTACHMENT: {
    key: 'workers.actionGmailAttachments',
    changes: false,
  },
  GMAIL_LIST_LABELS: { key: 'workers.actionGmailLabels', changes: false },
  GMAIL_SEARCH_PEOPLE: { key: 'workers.actionGmailPeople', changes: false },
  GMAIL_LIST_DRAFTS: { key: 'workers.actionGmailReadDrafts', changes: false },
  GMAIL_GET_DRAFT: { key: 'workers.actionGmailReadDrafts', changes: false },
  GMAIL_SEND_EMAIL: { key: 'workers.actionGmailSend', changes: true },
  GMAIL_REPLY_TO_THREAD: { key: 'workers.actionGmailReply', changes: true },
  GMAIL_CREATE_EMAIL_DRAFT: { key: 'workers.actionGmailDraft', changes: true },
  GMAIL_UPDATE_DRAFT: { key: 'workers.actionGmailChangeDraft', changes: true },
  GMAIL_SEND_DRAFT: { key: 'workers.actionGmailSendDraft', changes: true },
  GMAIL_DELETE_DRAFT: { key: 'workers.actionGmailDeleteDraft', changes: true },
  OUTLOOK_LIST_MESSAGES: { key: 'workers.actionOutlookRead', changes: false },
  OUTLOOK_GET_MESSAGE: { key: 'workers.actionOutlookRead', changes: false },
  OUTLOOK_SEARCH_MESSAGES: { key: 'workers.actionOutlookRead', changes: false },
  OUTLOOK_QUERY_EMAILS: { key: 'workers.actionOutlookRead', changes: false },
  OUTLOOK_LIST_OUTLOOK_ATTACHMENTS: {
    key: 'workers.actionOutlookAttachments',
    changes: false,
  },
  OUTLOOK_SEARCH_PEOPLE: { key: 'workers.actionOutlookPeople', changes: false },
  OUTLOOK_LIST_EVENTS: {
    key: 'workers.actionOutlookCalendarRead',
    changes: false,
  },
  OUTLOOK_GET_EVENT: {
    key: 'workers.actionOutlookCalendarRead',
    changes: false,
  },
  OUTLOOK_SEND_EMAIL: { key: 'workers.actionOutlookSend', changes: true },
  OUTLOOK_REPLY_EMAIL: { key: 'workers.actionOutlookReply', changes: true },
  OUTLOOK_CREATE_DRAFT_REPLY: {
    key: 'workers.actionOutlookDraftReply',
    changes: true,
  },
  OUTLOOK_SEND_DRAFT: { key: 'workers.actionOutlookSendDraft', changes: true },
  GOOGLECALENDAR_EVENTS_LIST: {
    key: 'workers.actionCalendarRead',
    changes: false,
  },
  GOOGLECALENDAR_EVENTS_GET: {
    key: 'workers.actionCalendarRead',
    changes: false,
  },
  GOOGLECALENDAR_EVENTS_INSTANCES: {
    key: 'workers.actionCalendarRead',
    changes: false,
  },
  GOOGLECALENDAR_FIND_EVENT: {
    key: 'workers.actionCalendarRead',
    changes: false,
  },
  GOOGLECALENDAR_FIND_FREE_SLOTS: {
    key: 'workers.actionCalendarFree',
    changes: false,
  },
  GOOGLECALENDAR_LIST_CALENDARS: {
    key: 'workers.actionCalendarList',
    changes: false,
  },
  GOOGLECALENDAR_GET_CALENDAR: {
    key: 'workers.actionCalendarList',
    changes: false,
  },
  GOOGLECALENDAR_CREATE_EVENT: {
    key: 'workers.actionCalendarCreate',
    changes: true,
  },
  GOOGLECALENDAR_QUICK_ADD: {
    key: 'workers.actionCalendarCreate',
    changes: true,
  },
  GOOGLECALENDAR_UPDATE_EVENT: {
    key: 'workers.actionCalendarChange',
    changes: true,
  },
  GOOGLECALENDAR_PATCH_EVENT: {
    key: 'workers.actionCalendarChange',
    changes: true,
  },
  HUBSPOT_LIST_CONTACTS: {
    key: 'workers.actionHubspotReadContacts',
    changes: false,
  },
  HUBSPOT_READ_CONTACTS: {
    key: 'workers.actionHubspotReadContacts',
    changes: false,
  },
  HUBSPOT_SEARCH_CONTACTS_BY_CRITERIA: {
    key: 'workers.actionHubspotReadContacts',
    changes: false,
  },
  HUBSPOT_LIST_DEALS: { key: 'workers.actionHubspotReadDeals', changes: false },
  HUBSPOT_SEARCH_DEALS: {
    key: 'workers.actionHubspotReadDeals',
    changes: false,
  },
  HUBSPOT_RETRIEVE_OWNERS: {
    key: 'workers.actionHubspotOwners',
    changes: false,
  },
  HUBSPOT_READ_APAGE_OF_OBJECTS_BY_TYPE: {
    key: 'workers.actionHubspotReadRecords',
    changes: false,
  },
  HUBSPOT_CREATE_CONTACT: {
    key: 'workers.actionHubspotCreateContact',
    changes: true,
  },
  HUBSPOT_UPDATE_CONTACT: {
    key: 'workers.actionHubspotChangeContact',
    changes: true,
  },
  HUBSPOT_CREATE_DEALS: {
    key: 'workers.actionHubspotCreateDeal',
    changes: true,
  },
  HUBSPOT_CREATE_NOTE: { key: 'workers.actionHubspotNote', changes: true },
  HUBSPOT_CREATE_TASK: { key: 'workers.actionHubspotTask', changes: true },
  HUBSPOT_CREATE_ENGAGEMENT: {
    key: 'workers.actionHubspotActivity',
    changes: true,
  },
  HIGHLEVEL_MCP_CONTACTS_GET_CONTACTS: {
    key: 'workers.actionHighlevelReadContacts',
    changes: false,
  },
  HIGHLEVEL_MCP_CONTACTS_GET_CONTACT: {
    key: 'workers.actionHighlevelReadContacts',
    changes: false,
  },
  HIGHLEVEL_MCP_CONTACTS_GET_ALL_TASKS: {
    key: 'workers.actionHighlevelReadTasks',
    changes: false,
  },
  HIGHLEVEL_LOCATION_LOCATIONS_TASK_SEARCH: {
    key: 'workers.actionHighlevelReadTasks',
    changes: false,
  },
  HIGHLEVEL_MCP_OPPORTUNITIES_SEARCH_OPPORTUNITY: {
    key: 'workers.actionHighlevelReadOpportunities',
    changes: false,
  },
  HIGHLEVEL_LOCATION_OPPORTUNITIES_SEARCH_OPPORTUNITY: {
    key: 'workers.actionHighlevelReadOpportunities',
    changes: false,
  },
  HIGHLEVEL_LOCATION_OPPORTUNITIES_SEARCH_OPPORTUNITIES_ADVANCED: {
    key: 'workers.actionHighlevelReadOpportunities',
    changes: false,
  },
  HIGHLEVEL_LOCATION_OPPORTUNITIES_GET_OPPORTUNITY: {
    key: 'workers.actionHighlevelReadOpportunities',
    changes: false,
  },
  HIGHLEVEL_MCP_OPPORTUNITIES_GET_PIPELINES: {
    key: 'workers.actionHighlevelPipelines',
    changes: false,
  },
  HIGHLEVEL_LOCATION_OPPORTUNITIES_GET_PIPELINES: {
    key: 'workers.actionHighlevelPipelines',
    changes: false,
  },
  HIGHLEVEL_LOCATION_OPPORTUNITIES_GET_PIPELINE: {
    key: 'workers.actionHighlevelPipelines',
    changes: false,
  },
  HIGHLEVEL_MCP_LOCATIONS_GET_CUSTOM_FIELDS: {
    key: 'workers.actionHighlevelFields',
    changes: false,
  },
  GOOGLEDRIVE_FIND_FILE: { key: 'workers.actionDriveFind', changes: false },
  GOOGLEDRIVE_LIST_FILES: { key: 'workers.actionDriveFind', changes: false },
  GOOGLEDRIVE_FIND_FOLDER: { key: 'workers.actionDriveFind', changes: false },
  GOOGLEDRIVE_GET_FILE_METADATA: {
    key: 'workers.actionDriveFind',
    changes: false,
  },
  GOOGLEDRIVE_DOWNLOAD_FILE: { key: 'workers.actionDriveOpen', changes: false },
  GOOGLEDRIVE_EXPORT_GOOGLE_WORKSPACE_FILE: {
    key: 'workers.actionDriveOpen',
    changes: false,
  },
  GOOGLEDRIVE_UPLOAD_FILE: { key: 'workers.actionDriveUpload', changes: true },
  GOOGLEDRIVE_CREATE_PERMISSION: {
    key: 'workers.actionDriveShare',
    changes: true,
  },
  GOOGLEDRIVE_ADD_FILE_SHARING_PREFERENCE: {
    key: 'workers.actionDriveShare',
    changes: true,
  },
  GOOGLEDRIVE_UPDATE_PERMISSION: {
    key: 'workers.actionDriveShare',
    changes: true,
  },
  GOOGLESHEETS_BATCH_GET: { key: 'workers.actionSheetsRead', changes: false },
  GOOGLESHEETS_VALUES_GET: { key: 'workers.actionSheetsRead', changes: false },
  GOOGLESHEETS_GET_SHEET_NAMES: {
    key: 'workers.actionSheetsRead',
    changes: false,
  },
  GOOGLESHEETS_GET_SPREADSHEET_INFO: {
    key: 'workers.actionSheetsRead',
    changes: false,
  },
  GOOGLESHEETS_SEARCH_SPREADSHEETS: {
    key: 'workers.actionSheetsRead',
    changes: false,
  },
  GOOGLESHEETS_SPREADSHEETS_VALUES_APPEND: {
    key: 'workers.actionSheetsAdd',
    changes: true,
  },
  GOOGLESHEETS_UPSERT_ROWS: { key: 'workers.actionSheetsAdd', changes: true },
  GOOGLESHEETS_VALUES_UPDATE: {
    key: 'workers.actionSheetsChange',
    changes: true,
  },
  GOOGLESHEETS_SPREADSHEETS_VALUES_UPDATE: {
    key: 'workers.actionSheetsChange',
    changes: true,
  },
  GOOGLESHEETS_UPDATE_VALUES_BATCH: {
    key: 'workers.actionSheetsChange',
    changes: true,
  },
  SLACK_FETCH_CONVERSATION_HISTORY: {
    key: 'workers.actionSlackRead',
    changes: false,
  },
  SLACK_FETCH_MESSAGE_THREAD_FROM_A_CONVERSATION: {
    key: 'workers.actionSlackRead',
    changes: false,
  },
  SLACK_SEARCH_MESSAGES: { key: 'workers.actionSlackRead', changes: false },
  SLACK_LIST_ALL_CHANNELS: {
    key: 'workers.actionSlackChannels',
    changes: false,
  },
  SLACK_FIND_CHANNELS: { key: 'workers.actionSlackChannels', changes: false },
  SLACK_LIST_CONVERSATIONS: {
    key: 'workers.actionSlackChannels',
    changes: false,
  },
  SLACK_RETRIEVE_CONVERSATION_INFORMATION: {
    key: 'workers.actionSlackChannels',
    changes: false,
  },
  SLACK_SEND_MESSAGE: { key: 'workers.actionSlackSend', changes: true },
  SLACK_OPEN_DM: { key: 'workers.actionSlackDm', changes: true },
  QUICKBOOKS_QUERY_CUSTOMERS: {
    key: 'workers.actionQuickbooksCustomers',
    changes: false,
  },
  QUICKBOOKS_READ_CUSTOMER: {
    key: 'workers.actionQuickbooksCustomers',
    changes: false,
  },
  QUICKBOOKS_QUERY_INVOICES: {
    key: 'workers.actionQuickbooksInvoices',
    changes: false,
  },
  QUICKBOOKS_READ_INVOICE: {
    key: 'workers.actionQuickbooksInvoices',
    changes: false,
  },
  QUICKBOOKS_GET_INVOICE_PDF: {
    key: 'workers.actionQuickbooksInvoices',
    changes: false,
  },
  QUICKBOOKS_QUERY_ACCOUNTS: {
    key: 'workers.actionQuickbooksAccounts',
    changes: false,
  },
  QUICKBOOKS_QUERY_ITEMS: {
    key: 'workers.actionQuickbooksItems',
    changes: false,
  },
  QUICKBOOKS_QUERY_ENTITIES: {
    key: 'workers.actionQuickbooksRecords',
    changes: false,
  },
  QUICKBOOKS_CREATE_CUSTOMER: {
    key: 'workers.actionQuickbooksCreateCustomer',
    changes: true,
  },
  QUICKBOOKS_CREATE_INVOICE: {
    key: 'workers.actionQuickbooksCreateInvoice',
    changes: true,
  },
  QUICKBOOKS_CREATE_PAYMENT: {
    key: 'workers.actionQuickbooksPayment',
    changes: true,
  },
};

/** Words that only read, when nothing else in the action could change. */
const READ_WORDS = new Set([
  'GET',
  'LIST',
  'FETCH',
  'SEARCH',
  'READ',
  'FIND',
  'RETRIEVE',
  'LOOKUP',
  'QUERY',
  'COUNT',
  'DESCRIBE',
  'VIEW',
]);

/**
 * Words that can change something or reach someone. An action holding any
 * of them may make changes even when it also reads (`GET_OR_CREATE`).
 */
const CHANGE_WORDS = [
  'ADD',
  'APPLY',
  'APPROVE',
  'ARCHIVE',
  'ASSIGN',
  'BROADCAST',
  'BULK',
  'CALL',
  'CAMPAIGN',
  'CANCEL',
  'CLOSE',
  'COMPLETE',
  'CREATE',
  'DELETE',
  'DIAL',
  'DISABLE',
  'EDIT',
  'ENABLE',
  'ENROLL',
  'EXECUTE',
  'FORWARD',
  'IMPORT',
  'INSERT',
  'INVITE',
  'MARK',
  'MERGE',
  'MESSAGE',
  'MODIFY',
  'MOVE',
  'NOTIFY',
  'PATCH',
  'POST',
  'PUBLISH',
  'PUT',
  'REMOVE',
  'RENAME',
  'REPLY',
  'RUN',
  'SCHEDULE',
  'SEND',
  'SEQUENCE',
  'SET',
  'SHARE',
  'SMS',
  'START',
  'STOP',
  'SUBMIT',
  'TEXT',
  'TRASH',
  'TRIGGER',
  'UPDATE',
  'UPLOAD',
  'UPSERT',
  'VOICEMAIL',
  'WORKFLOW',
  'WRITE',
];

/**
 * Whether an action is known only to read: it names a read word and none
 * that could change anything. Anything else is marked as able to make
 * changes, so a wrong guess errs toward warning the person.
 */
export function onlyReads(action: string): boolean {
  const words = action
    .toUpperCase()
    .split(/[^A-Z0-9]+/)
    .filter(Boolean);
  const reads = words.some((word) => READ_WORDS.has(word));
  const changes = words.some((word) =>
    CHANGE_WORDS.some((mark) => word.startsWith(mark))
  );
  return reads && !changes;
}

/** A readable name for an app known only by its slug (`google_sheets`). */
export function appName(app: string): string {
  return app
    .replace(/_(oauth|mcp)$/, '')
    .split(/[_-]+/)
    .filter(Boolean)
    .map((word) => word.charAt(0).toUpperCase() + word.slice(1))
    .join(' ');
}

/** An action in plain words: `GMAIL_FETCH_EMAILS` on `gmail` is "Fetch emails". */
export function actionLabel(app: string, action: string): string {
  const appWords = app
    .toUpperCase()
    .split(/[^A-Z0-9]+/)
    .filter(Boolean);
  // Providers also write the app as one word (`google_sheets` as GOOGLESHEETS).
  appWords.push(appWords.join(''));
  let words = action.split(/[^A-Za-z0-9]+/).filter(Boolean);
  // Drop the app's own name from the front (`HIGHLEVEL_MCP_...`, `GMAIL_...`).
  while (words.length > 1 && appWords.includes(words[0].toUpperCase())) {
    words = words.slice(1);
  }
  const text = words.join(' ').toLowerCase();
  return text.charAt(0).toUpperCase() + text.slice(1);
}

/** Every connected-app action the manifest declares, in its order. */
export function connectionActions(
  manifest: WorkerManifest
): ConnectionAction[] {
  return (manifest.connections ?? []).flatMap((declared) =>
    declared.actions.map((action) => {
      const known = KNOWN_ACTIONS[action];
      return {
        app: declared.app,
        action,
        appName: appName(declared.app),
        known: known?.key,
        label: actionLabel(declared.app, action).toLowerCase(),
        mayChange: known ? known.changes : !onlyReads(action),
      };
    })
  );
}

/**
 * The run input from the text box: nothing when empty, else its JSON.
 * Plain text that is not JSON is an error, so a typo never runs as a string.
 */
export function parseInput(
  text: string
): { ok: true; value: unknown } | { ok: false } {
  const trimmed = text.trim();
  if (!trimmed) return { ok: true, value: null };
  try {
    return { ok: true, value: JSON.parse(trimmed) };
  } catch {
    return { ok: false };
  }
}

/** A run's JSON value for reading, or undefined when there is none. */
export function shownValue(value: unknown): string | undefined {
  if (value === null || value === undefined) return undefined;
  if (typeof value === 'string') return value;
  return JSON.stringify(value, null, 2);
}

/** Whether a run needs a fix: it ended without finishing. */
export function needsFix(run: Pick<WorkerRun, 'status'>): boolean {
  const result = runResult(run.status);
  return result === 'failed' || result === 'stopped';
}
