import { brand } from '@core/constant/brand';
/**
 * What a held tool call wants to do, in words a person reads at a glance:
 * "read your email", not `ListInboxes {"limit": 5}`. `whose` is the
 * possessive of the owner whose access the call spends ("your", "Alice's").
 */

import type { ToolName as MacroToolName } from '@service-cognition/generated/tools/tool';

type Wording = (whose: string) => string;

/**
 * Every Macro tool, so a new one does not type-check until it is worded.
 * `null` for the tools that use nobody's access and so are never held.
 */
const MACRO_TOOLS: Record<MacroToolName, Wording | null> = {
  AddSharedCalendarEvent: (whose) => `add a shared event to ${whose} calendar`,
  AddToPipeline: (whose) => `add deals to ${whose} pipelines`,
  BashCodeExecution: (whose) => `run code with ${whose} access`,
  BulkSetEntityPropertyOptions: (whose) =>
    `change property options in ${whose} workspace`,
  CalculateSpreadsheet: (whose) => `calculate in ${whose} spreadsheets`,
  ChangeBooking: (whose) => `change a booking on ${whose} calendar`,
  Comment: (whose) => `comment on ${whose} items`,
  CommentOnText: (whose) => `comment on ${whose} documents`,
  ConfigureAgent: (whose) => `change ${whose} agents`,
  ConfigureBot: (whose) => `change ${whose} bots`,
  ConnectMcpServer: (whose) => `connect an MCP server to ${whose} account`,
  ContentSearch: (whose) => `search ${whose} workspace`,
  CreateBookingLink: (whose) => `create a booking link for ${whose} calendar`,
  CreateBot: (whose) => `create a bot in ${whose} workspace`,
  CreateCalendarEvent: (whose) => `add an event to ${whose} calendar`,
  CreateChannel: (whose) => `create a channel from ${whose} account`,
  CreateCompany: (whose) => `add a company to ${whose} CRM`,
  CreateConfirmedCalendarEvent: (whose) =>
    `add an event to ${whose} calendar and invite its guests`,
  CreateContact: (whose) => `add a contact to ${whose} CRM`,
  CreateDocument: (whose) => `create a document in ${whose} workspace`,
  CreateDashboard: (whose) => `create a dashboard in ${whose} workspace`,
  CreateApp: (whose) => `create an app in ${whose} workspace`,
  CreateWorker: (whose) => `create an app in ${whose} workspace`,
  CreateForm: (whose) => `create a form in ${whose} workspace`,
  CreateImportEntity: (whose) => `import into ${whose} workspace`,
  CreateInitiative: (whose) => `create an initiative in ${whose} workspace`,
  CreatePipeline: (whose) => `create a pipeline in ${whose} CRM`,
  CreateProject: (whose) => `create a project in ${whose} workspace`,
  CreateRoutine: (whose) => `create a routine for ${whose} account`,
  CreateSkill: (whose) => `create a skill in ${whose} workspace`,
  CreateTag: (whose) => `create a tag in ${whose} workspace`,
  CreatePropertyDefinition: (whose) =>
    `create a property in ${whose} workspace`,
  CreateDatabaseWebhook: (whose) =>
    `set up a webhook on one of ${whose} databases`,
  DeleteBot: (whose) => `delete ${whose} bots`,
  DeleteCalendarEvent: (whose) => `delete an event from ${whose} calendar`,
  DeleteCallRecord: (whose) => `delete ${whose} calls`,
  DeleteChannelMessage: (whose) => `delete messages from ${whose} account`,
  DeleteDatabaseView: (whose) => `delete a view from ${whose} databases`,
  DeleteComment: (whose) => `delete comments on ${whose} items`,
  DeleteImportEntity: (whose) => `delete an import from ${whose} workspace`,
  DeleteInitiative: (whose) => `delete ${whose} initiatives`,
  DeleteRoutine: (whose) => `delete ${whose} routines`,
  DeleteTag: (whose) => `delete tags in ${whose} workspace`,
  DescribeDatabase: (whose) => `read ${whose} databases`,
  DisconnectConnection: (whose) => `disconnect an app from ${whose} account`,
  DiscoverConnectors: null,
  DescribeCodeTools: null,
  DispatchCodingAgent: (whose) => `start a coding agent with ${whose} access`,
  DuplicateItem: (whose) => `duplicate items in ${whose} workspace`,
  EditBookingLink: (whose) => `edit ${whose} booking links`,
  ApplyCanvasEdits: (whose) => `edit ${whose} canvases`,
  EditCanvas: (whose) => `edit ${whose} canvases`,
  EditChannelMessage: (whose) => `edit messages from ${whose} account`,
  EditDocument: (whose) => `edit ${whose} documents`,
  EditComment: (whose) => `edit comments on ${whose} items`,
  EditApp: (whose) => `change ${whose} apps`,
  EditContact: (whose) => `change contacts in ${whose} CRM`,
  EditWorker: (whose) => `change ${whose} apps`,
  EditForm: (whose) => `edit ${whose} forms`,
  EditPipeline: (whose) => `change ${whose} pipelines`,
  EditPresentation: (whose) => `edit ${whose} presentations`,
  EditSpreadsheet: (whose) => `edit ${whose} spreadsheets`,
  EditTag: (whose) => `edit tags in ${whose} workspace`,
  EditWordDocument: (whose) => `edit ${whose} documents`,
  ExportPipelineCsv: (whose) => `export ${whose} pipelines to CSV`,
  FindPipelineEntries: (whose) => `read ${whose} pipelines`,
  ExecuteCode: (whose) => `run a program that can use ${whose} access`,
  GenerateObject: (whose) => `generate an AI answer using ${whose} allowance`,
  Decide: (whose) => `classify information using ${whose} AI allowance`,
  DecideTeamMemoryProposal: (whose) =>
    `decide a proposed change to ${whose} team memory`,
  ProposeTeamMemory: (whose) => `propose a change to ${whose} team memory`,
  GenerateImage: (whose) => `generate an image with ${whose} account`,
  GetBookingInsights: (whose) => `read ${whose} booking statistics`,
  GetBookingRescheduleSlots: (whose) =>
    `check replacement times on ${whose} calendar`,
  GetBotWebhooks: (whose) => `read ${whose} bot webhooks`,
  GetCompany: (whose) => `look up companies in ${whose} workspace`,
  GetContact: (whose) => `look up contacts in ${whose} CRM`,
  GetEntityProperties: (whose) => `read properties in ${whose} workspace`,
  GetTeamAvailability: (whose) => `check availability for ${whose} team`,
  GetUserActivity: (whose) => `read activity with ${whose} access`,
  GetThread: (whose) => `read ${whose} email`,
  ImportCompaniesCsv: (whose) => `import companies into ${whose} CRM`,
  ImportFromLinear: (whose) =>
    `import a Linear workspace into ${whose} workspace`,
  ImportFromCrm: (whose) => `import a CRM into ${whose} workspace`,
  ImportFromJira: (whose) => `import a Jira workspace into ${whose} workspace`,
  ImportFromNotion: (whose) =>
    `import a Notion workspace into ${whose} workspace`,
  ImportNotionPage: (whose) => `import a Notion page into ${whose} workspace`,
  ImportPipelineCsv: (whose) => `import deals into ${whose} pipelines`,
  ImportWithMapping: (whose) =>
    `propose importing an app's records into ${whose} workspace`,
  IssueBotCredential: (whose) => `issue credentials for ${whose} bots`,
  ListAgents: (whose) => `list ${whose} agents`,
  ListWorkerRuns: (whose) => `read the run history of ${whose} apps`,
  ListApps: (whose) => `list ${whose} apps`,
  ListWorkers: (whose) => `list ${whose} apps`,
  ListBookings: (whose) => `read ${whose} bookings`,
  ListBookingLinks: (whose) => `read ${whose} booking links`,
  ListBots: (whose) => `list ${whose} bots`,
  ListCalendarEvents: (whose) => `read ${whose} calendar`,
  ListCalendars: (whose) => `read ${whose} calendar`,
  ListCodingAgents: (whose) => `list ${whose} coding agents`,
  ListAgentUpdates: (whose) => `read ${whose} coding agent updates`,
  ListCompanies: (whose) => `look up companies in ${whose} workspace`,
  ListDatabases: (whose) => `list ${whose} databases`,
  ListDatabaseWebhooks: (whose) => `list webhooks on ${whose} databases`,
  ListEntities: (whose) => `list ${whose} files and tasks`,
  ListDashboards: (whose) => `list ${whose} dashboards`,
  ListForms: (whose) => `list ${whose} forms`,
  ListImportEntities: (whose) => `list imports in ${whose} workspace`,
  ListInboxes: (whose) => `look through ${whose} email`,
  ListInitiatives: (whose) => `list ${whose} initiatives`,
  ListLabels: (whose) => `read ${whose} email labels`,
  ListNotifications: (whose) => `read ${whose} notifications`,
  ListPipelines: (whose) => `list ${whose} pipelines`,
  ListRoutines: (whose) => `list ${whose} routines`,
  ListSkills: (whose) => `list ${whose} skills`,
  ListConnections: (whose) => `see ${whose} connected apps`,
  ListTags: (whose) => `list tags in ${whose} workspace`,
  ListTeamMembers: (whose) => `look up ${whose} teammates`,
  LoadTools: null,
  ManageBotChannelAccess: (whose) =>
    `change which channels ${whose} bots can use`,
  ManageChannelParticipants: (whose) => `change who is in ${whose} channels`,
  MarkNotificationsDone: (whose) => `mark ${whose} notifications done`,
  MarkNotificationsSeen: (whose) => `mark ${whose} notifications seen`,
  MoveToProject: (whose) => `reorganize ${whose} projects`,
  MoveToTrash: (whose) => `delete items in ${whose} workspace`,
  MuteNotifications: (whose) => `change ${whose} notifications`,
  NameSearch: (whose) => `search ${whose} workspace`,
  OpenDirectMessage: (whose) => `open a direct message from ${whose} account`,
  QueryDatabase: (whose) => `query ${whose} databases`,
  ReactToChannelMessage: (whose) => `react to messages from ${whose} account`,
  ReadActivity: (whose) => `read ${whose} recent activity`,
  ReadBookingSettings: (whose) => `read ${whose} booking settings`,
  ReadCalendarEvent: (whose) => `read ${whose} calendar`,
  ReadCallRecord: (whose) => `read ${whose} call recordings`,
  ReadChannelMessageContext: (whose) => `read ${whose} channel messages`,
  ReadChannelMessages: (whose) => `read ${whose} channel messages`,
  ReadChannelThread: (whose) => `read ${whose} channel messages`,
  CreateAgentSession: (whose) => `start an agent session with ${whose} access`,
  ManageAgentSession: (whose) => `manage ${whose} agent sessions`,
  ReadAgentSessionSharing: (whose) => `read ${whose} session sharing`,
  StartConnection: (whose) => `start connecting an app to ${whose} account`,
  UpdateAgentSessionSharing: (whose) => `change ${whose} session sharing`,
  ReadAgentSession: (whose) => `read ${whose} agent sessions`,
  ReadChat: (whose) => `read ${whose} chats`,
  ReadCodeDocs: null,
  ReadCanvas: (whose) => `read ${whose} canvases`,
  RenderCanvas: (whose) => `view ${whose} canvases`,
  ReadContent: (whose) => `read ${whose} documents`,
  ReadDashboard: (whose) => `read ${whose} dashboards`,
  ReadDiscussion: (whose) => `read comments on ${whose} items`,
  ReadDesign: (whose) => `read ${whose} designs`,
  ReadApp: (whose) => `read ${whose} apps`,
  ReadWorker: (whose) => `read ${whose} apps`,
  ReadForm: (whose) => `read ${whose} forms`,
  ReadIllustratorDocument: (whose) => `read ${whose} Illustrator files`,
  ReadInitiative: (whose) => `read ${whose} initiatives`,
  ReadInitiativeActivity: (whose) => `read activity on ${whose} initiatives`,
  ReadMemory: (whose) => `read ${whose} private memory`,
  ReadMetadata: (whose) => `look up details in ${whose} workspace`,
  ReadPhotoshopDocument: (whose) => `read ${whose} Photoshop files`,
  ReadPresentation: (whose) => `read ${whose} presentations`,
  ReadProject: (whose) => `read ${whose} projects`,
  ReadRoutine: (whose) => `read ${whose} routines`,
  ReadSkill: (whose) => `read ${whose} skills`,
  ReadTeamMemory: (whose) => `read ${whose} team memory`,
  ReadSpreadsheet: (whose) => `read ${whose} spreadsheets`,
  ReadThread: (whose) => `read ${whose} email`,
  ReadToolResult: null,
  ReadWordDocument: (whose) => `read ${whose} documents`,
  RemoveFromPipeline: (whose) => `remove deals from ${whose} pipelines`,
  RunWorker: (whose) => `run ${whose} apps, with ${whose} access`,
  RenameChannel: (whose) => `rename ${whose} channels`,
  RenameDocument: (whose) => `rename ${whose} documents`,
  RenameItem: (whose) => `rename items in ${whose} workspace`,
  RestoreFromTrash: (whose) =>
    `restore items from the trash in ${whose} workspace`,
  RequestImportApproval: (whose) =>
    `ask for approval of an import into ${whose} workspace`,
  ResolveComment: (whose) => `resolve or reopen comments on ${whose} items`,
  RunRoutine: (whose) => `run ${whose} routines`,
  SaveDatabaseQuery: (whose) => `save a query in ${whose} databases`,
  SaveDatabaseView: (whose) => `save a view in ${whose} databases`,
  SearchSkills: (whose) => `search ${whose} skills`,
  SearchContacts: (whose) => `search contacts in ${whose} CRM`,
  SearchTools: null,
  SelfKnowledge: null,
  SendChannelMessage: (whose) => `post a message from ${whose} account`,
  SendConfirmedEmail: (whose) => `send email from ${whose} account`,
  SendEmail: (whose) => `send email from ${whose} account`,
  SetEntityProperty: (whose) => `set properties in ${whose} workspace`,
  SetFavorite: (whose) => `change ${whose} favorites`,
  SetFormAccess: (whose) => `change who can respond to ${whose} forms`,
  SetSenderPolicy: (whose) => `change ${whose} email sender rules`,
  ShareWithChannel: (whose) =>
    `share an item from ${whose} account with a channel`,
  Subagent: (whose) => `start a helper agent with ${whose} access`,
  TextEditorCodeExecution: (whose) => `edit files with ${whose} access`,
  UpdateBookingSettings: (whose) => `change ${whose} booking settings`,
  UpdateCalendarEvent: (whose) => `change an event on ${whose} calendar`,
  UpdateCallRecord: (whose) => `change ${whose} calls`,
  UpdateInitiative: (whose) => `change ${whose} initiatives`,
  UpdateInitiativeSharing: (whose) => `change who can see ${whose} initiatives`,
  UpdatePipelineEntries: (whose) => `update deals in ${whose} pipelines`,
  UpdateDashboard: (whose) => `change ${whose} dashboards`,
  UpdateMemory: (whose) => `update ${whose} private memory`,
  UpdateTeamMemory: (whose) => `update ${whose} team memory`,
  ShareMcpServer: (whose) => `share an MCP server from ${whose} account`,
  UnshareMcpServer: (whose) =>
    `stop sharing an MCP server from ${whose} account`,
  UpdateRoutine: (whose) => `change ${whose} routines`,
  UpdateSharing: (whose) => `change sharing in ${whose} workspace`,
  UpdateThreadLabels: (whose) => `relabel ${whose} email`,
  UploadFile: (whose) => `upload a file to ${whose} workspace`,
  WebFetch: null,
  WebSearch: null,
};

/**
 * Wording for tools the generated list leaves out on purpose
 * (`WEB_GENERIC_CARD_TOOLS` in `crates/ai_tools/src/lib.rs`): they have no
 * card of their own, but a held call that changes who is on a team, a
 * setting, or what an item holds still says so, rather than only its name.
 * A name here must never also be in the generated list.
 */
export const UNLISTED_TOOLS: Readonly<Record<string, Wording>> = {
  InviteTeamMember: (whose) => `send an invitation to join ${whose} team`,
  InviteOutsideTeamMember: (whose) =>
    `send an invitation to someone outside to join ${whose} team`,
  MakeTeamAdmin: (whose) => `make someone an admin of ${whose} team`,
  RemoveMember: (whose) => `remove someone from ${whose} team`,
  SetMemberRole: (whose) => `change someone's role on ${whose} team`,
  TurnOnDomainAutoJoin: (whose) =>
    `let everyone with ${whose} email domain join ${whose} team`,
  UpdateTeamSettings: (whose) => `change ${whose} team settings`,
  CreateCustomConnection: (whose) => `connect a custom app to ${whose} account`,
  DeleteChannel: (whose) => `delete ${whose} channels`,
  DeleteDashboard: (whose) => `delete ${whose} dashboards`,
  ReplaceDocumentContent: (whose) =>
    `replace the content of ${whose} documents`,
  SetCrmDefaultStages: (whose) => `change the stages in ${whose} CRM`,
  ListAppActions: (whose) => `read what ${whose} apps can do`,
  RunAppAction: (whose) => `use ${whose} apps, as their buttons do`,
  TestApp: (whose) => `test ${whose} apps, adding test rows`,
  RemoveAppTestRows: (whose) =>
    `delete the rows a test added to ${whose} tables`,
  RestoreApp: (whose) => `bring back an earlier version of ${whose} apps`,
  ConvertPipelineToContacts: (whose) =>
    `convert a pipeline in ${whose} CRM to track contacts`,
  CopyPipelineFieldsToContacts: (whose) =>
    `copy pipeline fields onto contacts in ${whose} CRM`,
  ListCrmReviews: (whose) => `list the items waiting for review in ${whose} CRM`,
  ResolveCrmReview: (whose) => `decide a review item in ${whose} CRM`,
};

/** Every generated tool name, for the test that keeps the two maps apart. */
export const LISTED_TOOL_NAMES: readonly string[] = Object.keys(MACRO_TOOLS);

function isMacroTool(tool: string): tool is MacroToolName {
  return Object.hasOwn(MACRO_TOOLS, tool);
}

/** `ListEntities` → `list entities`, `linear-create-issue` → `linear create issue`. */
function toolWords(tool: string): string {
  return tool
    .replace(/([a-z0-9])([A-Z])/g, '$1 $2')
    .replace(/[-_]+/g, ' ')
    .trim()
    .toLowerCase();
}

/** The verb phrase for a held call, e.g. `read your email`. */
export function describeToolCall(
  server: { slug: string; name: string },
  tool: string,
  whose: string
): string {
  if (server.slug !== 'macro') {
    return `use ${whose} ${server.name} account (${toolWords(tool)})`;
  }
  // A tool newer than this build, or one never held, reads by its name.
  const wording = isMacroTool(tool)
    ? MACRO_TOOLS[tool]
    : Object.hasOwn(UNLISTED_TOOLS, tool)
      ? UNLISTED_TOOLS[tool]
      : null;
  return wording
    ? wording(whose)
    : `use ${whose} ${brand().name} workspace (${toolWords(tool)})`;
}

/**
 * What approving a call for good covers, as a verb phrase: the same tool on
 * Macro, whose one server reaches all of the owner's data, or the whole
 * connected app.
 */
export function describeStandingApproval(
  server: { slug: string; name: string },
  tool: string,
  whose: string
): string {
  return server.slug === 'macro'
    ? describeToolCall(server, tool, whose)
    : `use ${whose} ${server.name} account`;
}

/** `Alice Seed` → `Alice Seed's`; a name ending in s takes a bare apostrophe. */
export function possessive(name: string): string {
  return name.endsWith('s') ? `${name}'` : `${name}'s`;
}
