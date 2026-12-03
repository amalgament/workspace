import { brand } from '@core/constant/brand';
import IconAirtable from '@icon/import/airtable.svg';
import IconAsana from '@icon/import/asana.svg';
import IconAttio from '@icon/import/attio.svg';
import IconBox from '@icon/import/box.svg';
import IconClickUp from '@icon/import/clickup.svg';
import IconClose from '@icon/import/close.svg';
import IconConfluence from '@icon/import/confluence.svg';
import IconDropbox from '@icon/import/dropbox.svg';
import IconGoHighLevel from '@icon/import/gohighlevel.svg';
import IconGoogleDrive from '@icon/import/google-drive.svg';
import IconHubSpot from '@icon/import/hubspot.svg';
import IconJira from '@icon/import/jira.svg';
import IconMonday from '@icon/import/monday.svg';
import IconNotion from '@icon/import/notion.svg';
import IconOneDrive from '@icon/import/onedrive.svg';
import IconPipedrive from '@icon/import/pipedrive.svg';
import IconSalesforce from '@icon/import/salesforce.svg';
import IconTodoist from '@icon/import/todoist.svg';
import IconTrello from '@icon/import/trello.svg';
import IconGithub from '@icon/mcp-github.svg';
import IconLinear from '@icon/mcp-linear.svg';
import IconSlack from '@icon/slack-color.svg';
import type {
  ImportCategory,
  ImportCategoryConfig,
  ImportIcon,
  ImportProvider,
} from './providers';

// Order is promotion order: the sidebar card shows these left to right and
// its copy names the first few. Sources with an import ledger lead.
// Each pitch fills one line and most of a second at the default sidebar width.
export const IMPORT_CATEGORIES: Record<ImportCategory, ImportCategoryConfig> = {
  files: {
    category: 'files',
    headline: `Bring your files to ${brand().name}`,
    pitch:
      'Import docs and files from Notion, Google Drive, Dropbox, and more.',
    action: 'Import files',
    dialogDescription:
      'Connect an app, then pick what to bring into your Drive with the agent.',
    items: 'documents and files',
    destination: `my ${brand().name} Drive`,
    providers: [
      {
        appSlug: 'notion',
        name: 'Notion',
        detail: 'Pages and wikis',
        icon: IconNotion as ImportIcon,
        ledger: 'notion',
      },
      {
        appSlug: 'google_drive',
        name: 'Google Drive',
        detail: 'Docs, PDFs, and files',
        icon: IconGoogleDrive as ImportIcon,
      },
      {
        appSlug: 'dropbox',
        name: 'Dropbox',
        detail: 'Files and folders',
        icon: IconDropbox as ImportIcon,
      },
      {
        appSlug: 'microsoft_onedrive',
        name: 'OneDrive',
        detail: 'Files and folders',
        icon: IconOneDrive as ImportIcon,
      },
      {
        appSlug: 'box',
        name: 'Box',
        detail: 'Files and folders',
        icon: IconBox as ImportIcon,
      },
      {
        appSlug: 'confluence',
        name: 'Confluence',
        detail: 'Spaces and pages',
        icon: IconConfluence as ImportIcon,
      },
    ],
  },
  tasks: {
    category: 'tasks',
    headline: `Bring your tasks to ${brand().name}`,
    pitch:
      'Import issues and tasks from Linear, Jira, Asana, GitHub, and more.',
    action: 'Import tasks',
    dialogDescription:
      'Connect an app, then pick which tasks to bring over with the agent.',
    items: 'issues and tasks',
    destination: `${brand().name} tasks`,
    providers: [
      {
        appSlug: 'linear',
        name: 'Linear',
        detail: 'Issues',
        icon: IconLinear as ImportIcon,
        ledger: 'linear',
      },
      {
        appSlug: 'jira',
        name: 'Jira',
        detail: 'Issues',
        icon: IconJira as ImportIcon,
        ledger: 'jira',
      },
      // Task tools import whole in one click through their connected app
      // (the importer reads its API), so each connects through Composio.
      {
        appSlug: 'asana',
        name: 'Asana',
        detail: 'Projects and tasks',
        icon: IconAsana as ImportIcon,
        ledger: 'asana',
      },
      {
        appSlug: 'trello',
        name: 'Trello',
        detail: 'Boards and cards',
        icon: IconTrello as ImportIcon,
        ledger: 'trello',
      },
      {
        appSlug: 'clickup',
        name: 'ClickUp',
        detail: 'Lists and tasks',
        icon: IconClickUp as ImportIcon,
        ledger: 'clickup',
      },
      {
        appSlug: 'github',
        name: 'GitHub',
        detail: 'Issues',
        icon: IconGithub as ImportIcon,
        // Connects through the GitHub account link (an overlaid app).
        ledger: 'github',
      },
      {
        appSlug: 'todoist',
        name: 'Todoist',
        detail: 'Projects and tasks',
        icon: IconTodoist as ImportIcon,
        ledger: 'todoist',
      },
      {
        appSlug: 'monday',
        name: 'monday.com',
        detail: 'Boards and items',
        icon: IconMonday as ImportIcon,
        ledger: 'monday',
      },
    ],
  },
  crm: {
    category: 'crm',
    headline: `Bring your customers to ${brand().name}`,
    pitch:
      'Import companies, contacts, and deals from HubSpot, Pipedrive, and more.',
    action: 'Import customers',
    dialogDescription:
      'Connect an app, and the agent brings its companies and contacts into your CRM.',
    items: 'companies and contacts',
    destination: `the ${brand().name} CRM`,
    providers: [
      // CRM app slugs are Composio toolkit slugs; `ledger` turns on Import
      // everything into the CRM.
      {
        appSlug: 'hubspot',
        name: 'HubSpot',
        detail: 'Companies, contacts, and deals',
        icon: IconHubSpot as ImportIcon,
        ledger: 'hubspot',
      },
      {
        appSlug: 'pipedrive',
        name: 'Pipedrive',
        detail: 'Organizations, people, and deals',
        icon: IconPipedrive as ImportIcon,
        ledger: 'pipedrive',
      },
      {
        appSlug: 'attio',
        name: 'Attio',
        detail: 'Companies, people, and deals',
        icon: IconAttio as ImportIcon,
        ledger: 'attio',
      },
      {
        appSlug: 'salesforce',
        name: 'Salesforce',
        detail: 'Accounts, contacts, and opportunities',
        icon: IconSalesforce as ImportIcon,
        ledger: 'salesforce',
      },
      {
        appSlug: 'close',
        name: 'Close',
        detail: 'Leads, contacts, and opportunities',
        icon: IconClose as ImportIcon,
        ledger: 'close',
      },
      // Connects with a private integration token the person pastes, so it
      // uses the token dialog (`features/token-connect`) instead of a sign-in.
      {
        appSlug: 'highlevel_mcp',
        name: 'GoHighLevel',
        detail: 'Contacts, opportunities, and pipelines',
        icon: IconGoHighLevel as ImportIcon,
        ledger: 'gohighlevel',
      },
      {
        appSlug: 'airtable_oauth',
        name: 'Airtable',
        detail: 'Records from a base',
        icon: IconAirtable as ImportIcon,
      },
    ],
  },
  channels: {
    category: 'channels',
    headline: 'Create or import channels',
    pitch:
      'Import Slack channels and members, with or without message history.',
    action: 'Import from Slack',
    dialogDescription:
      'Connect Slack to pick channels with the agent, or upload an export to bring history.',
    items: 'channels',
    destination: `${brand().name} channels`,
    providers: [
      {
        appSlug: 'slack',
        name: 'Slack',
        detail: 'Channels',
        icon: IconSlack as ImportIcon,
        ledger: 'slack',
      },
    ],
  },
};

/** Where Macro can import an app's data from, if it can. */
export function importSourceFor(
  appSlug: string
): { config: ImportCategoryConfig; provider: ImportProvider } | undefined {
  for (const config of Object.values(IMPORT_CATEGORIES)) {
    const provider = config.providers.find((row) => row.appSlug === appSlug);
    if (provider) return { config, provider };
  }
  return undefined;
}
