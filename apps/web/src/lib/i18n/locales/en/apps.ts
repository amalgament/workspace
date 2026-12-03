export default {
  // App block.
  untitled: 'Untitled app',
  loading: 'Loading app',
  loadFailed: 'This app could not be loaded.',
  otherTeam: 'This app belongs to another team.',
  retry: 'Retry',
  readOnly: 'You can use this app but not change it.',
  sharing: 'Who can use this app',
  sharingPrivate: 'Only me',
  sharingTeam: 'Team can use',
  sharingTeamEdit: 'Team can edit',
  sharingFailed: 'Sharing could not be changed. Try again.',
  // A share with a person (their DM) or a channel, besides the team.
  sharingInConversations: {
    one: 'Shared in {{count}} conversation',
    other: 'Shared in {{count}} conversations',
  },
  sharingAlsoInConversations: {
    one: 'Also shared in {{count}} conversation',
    other: 'Also shared in {{count}} conversations',
  },
  // The data an app needs is shared with it.
  sharingAlsoShares: 'Also shares: {{list}}',
  sharingWouldShare: 'Sharing with your team also shares: {{list}}',
  sharingKeepsData:
    'Its data stays shared with your team. Unshare it from each database if you need to.',
  sharingNotShared: 'Not shared: {{list}}',
  sharingWaiting: 'Waiting for {{owner}} to share {{name}}',
  sharingCanView: '{{name}} (can view)',
  sharingCanEdit: '{{name}} (can edit)',
  sharingSkippedNotOwner: '{{name}} (only its owner can share it)',
  sharingSkippedUnavailable: "{{name}} (you can't open it)",
  sharingSkippedFailed: '{{name}} (try sharing again)',
  moveToTrash: 'Move to trash',
  trashTitle: 'Move this app to the trash?',
  trashBody:
    'It leaves the sidebar and Drive for everyone it is shared with. Its data stays where it is, and the AI can restore the app.',
  trashFailed: 'This app could not be moved to the trash. Try again.',
  askAi: 'Ask AI to change this',
  askAiPrompt: 'Change this app: ',
  askAiInstructions:
    'The person is looking at the app "{{name}}" (id {{id}}). To change it, call ReadApp with appId {{id}}, then EditApp with the version it returns as baseVersion and a short note. Keep everything they did not ask to change.',
  history: 'Version history',
  closeHistory: 'Close version history',
  version: 'Version {{version}}',
  current: 'Current',
  restore: 'Restore',
  restoring: 'Restoring',
  restoreFailed: 'This version could not be restored.',
  restoreNoData:
    "You can't open {{name}}, which this version uses. Ask the owner to share it.",
  restoreFailedBecause: 'This version could not be restored: {{reason}}',
  historyFailed: 'The version history could not be loaded.',

  // Before an app runs for someone who did not write it.
  consentTitle: 'Allow {{name}}?',
  consentHint:
    'Someone else wrote this version of the app. It runs as you, so it can use only what you allow here.',
  consentReads: 'Reads',
  consentWrites: 'Changes',
  consentDatabase: '{{name}} (database)',
  consentUnnamed: 'An unnamed database',
  consentContacts: 'Your contacts',
  consentCompanies: 'Your companies',
  consentTasks: 'Your tasks',
  consentDocuments: 'Your documents',
  consentProjects: 'Your projects',
  consentCreateTasks: 'New tasks, created as you',
  consentCreateDocuments: 'New documents, created as you',
  consentFiles: {
    one: 'Shows one of your workspace images',
    other: 'Shows {{count}} of your workspace images',
  },
  consentImageHosts: 'Shows images from {{hosts}}',
  consentImageHostsData:
    'Shows images from {{hosts}}, which can also receive data this app reads',
  consentGives: 'When you click',
  consentDownloads: 'Saves files to your computer, after you confirm',
  consentPrint: 'Prints what it shows, after you confirm',
  consentClipboard: 'Copies text to your clipboard',
  promptDownload: '{{app}} wants to save {{name}} ({{size}}).',
  promptPrint: '{{app}} wants to print.',
  promptSave: 'Save',
  promptPrintAction: 'Print',
  promptCancel: 'Cancel',
  consentNothing: 'It reads and changes nothing in your workspace.',
  consentAllow: 'Allow',
  consentCancel: 'Cancel',
  consentDeclined: 'You did not allow this app, so it is not running.',
  consentFailed: 'Your choice could not be saved. Try again.',

  // When the app's own code fails.
  crashed: 'This app stopped working',
  crashedHint:
    'Its code hit an error. Restore an earlier version, or ask AI to fix it.',
  reload: 'Run it again',
  errorDetail: 'Error: {{message}}',

  // The owner's Publish card, for visitors outside the workspace.
  publish: 'Publish',
  published: 'Published',
  publishTitle: 'Publish {{name}}',
  publishHint: 'People outside your workspace can open this app from a link.',
  publishSee: 'What visitors can see',
  publishSeeNone: 'This version has no saved queries.',
  publishAdd: 'What visitors can add',
  publishAddNone: 'This version adds rows to no tables.',
  publishAddRows: 'Add rows to {{table}}',
  publishColumns: 'Columns they can fill',
  publishNoWritableColumns: 'No column in this table can be filled.',
  publishTablesLoading: 'Loading tables',
  publishTablesFailed: 'Some tables could not be loaded.',
  publishUnnamedTable: 'An unnamed table',
  publishWhoAnyone: 'Anyone with the link',
  publishGapReadRows:
    'This app reads rows directly, and visitors can’t see those. Those parts stay empty for them. To show visitors rows, ask AI to switch the app to a saved query, then tick it here.',
  publishAsSite:
    'Make this the website at the root of your domain, with each page at its own address',
  publishIndexed: 'Let search engines like Google find it',
  publishGapBreaks: 'These won’t work for visitors:',
  publishGapUse: '{{what}}: {{call}}',
  publishGapUseIn: '{{what}}: {{call}} in {{sites}}',
  publishActionNotDeclared: 'an action the app doesn’t declare',
  publishActionNotAnAdd: 'a button that changes rows or makes a task',
  publishActionTableNotGranted:
    'a form whose table visitors can’t add rows to; allow it above',
  publishActionColumnNotGranted:
    'a form that fills a column visitors can’t fill; tick it above',
  publishActionWritesViewer:
    'a button that records who pressed it, which visitors can’t',
  publishAddress: 'It goes live on your domain, at {{address}}',
  publishTeamAddress:
    'This goes live on your team’s web address. A team owner can see or change it in Settings, Domains.',
  publishTeamAddressUnchecked:
    'This goes live on your team’s web address, which we couldn’t check right now. A team owner can see or change it in Settings, Domains.',
  publishNoAddress:
    'Published apps go live on your own domain, and you have none connected yet. Connect one in Settings, then publish.',
  publishBlocked:
    'This app can’t be published because it {{reasons}}. Those only work for someone signed in to your workspace, and visitors are not. Ask AI for a version without them to publish it.',
  publishBlockContacts: 'reads your CRM contacts',
  publishBlockCompanies: 'reads your CRM companies',
  publishBlockTasks: 'reads your tasks',
  publishBlockCreateTasks: 'creates tasks',
  publishBlockDocuments: 'reads your documents',
  publishBlockProjects: 'reads your projects',
  publishBlockCreateDocuments: 'creates documents',
  publishBlockFiles: 'shows files from your workspace',
  publishGapQueries:
    'This app shows {{queries}}, which visitors won’t see unless you tick it.',
  publishFeatureUpdateRow: 'changing rows',
  publishFeatureTasks: 'tasks',
  publishFeatureContacts: 'contacts',
  publishFeatureCompanies: 'companies',
  publishFeatureShowFile: 'workspace images',
  publishFeatureDownload: 'downloads',
  publishFeaturePrint: 'printing',
  publishFeatureCreateDocument: 'creating documents',
  publishFeatureCopyText: 'copying text',
  publishChangedBy: 'Version {{version}} was changed by {{name}}.',
  publishChangedByTeammate: 'Version {{version}} was changed by a teammate.',
  publishWasInvited:
    'Only invited people can open it now. Updating opens it to anyone with the link.',
  publishSummarySee: '{{who}} can see {{queries}}.',
  publishSummaryAdd: '{{who}} can add rows to {{tables}}.',
  publishSummarySeeAndAdd:
    '{{who}} can see {{queries}} and add rows to {{tables}}.',
  publishSummaryNothing:
    '{{who}} can open the app, but it shows them nothing from your workspace and they can’t add anything.',
  publishSummaryTable: '{{table}}, filling {{columns}}',
  publishSummaryTableOfMany: '{{table}} ({{columns}})',
  publishSummaryLimits:
    'They can’t change or delete anything, open anything else in your workspace, or use AI.',
  publishVersion:
    'Version {{version}} goes live. Later edits are not live until you publish again.',
  publishVersionBehind:
    'Visitors see version {{published}}. Update to put version {{version}} live.',
  publishConfirm: 'Publish',
  publishUpdate: 'Update',
  publishing: 'Publishing',
  publishFailed: 'This app could not be published. Try again.',
  publishOpenDomains: 'Set up a domain',
  publishLink: 'Public link',
  publishOffline:
    'Offline: your team has no live domain right now, so visitors can’t reach it.',
  publishCopyLink: 'Copy link',
  publishNoColumns: 'Pick at least one column for {{table}}.',
  unpublish: 'Unpublish',
  unpublishConfirm: 'Unpublish? The link stops working for everyone.',
  unpublishKeep: 'Keep it',
  unpublishFailed: 'This app could not be unpublished. Try again.',
  publishClose: 'Close',
};
