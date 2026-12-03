export default {
  // Page
  title: 'Prospecting',
  notAvailable: "Prospecting isn't available on this workspace yet.",
  loadFailed: "Couldn't load Prospecting.",
  retry: 'Retry',
  loading: 'Loading lists',
  newList: 'New list',

  // List rows
  kindCompanies: 'Companies',
  kindPeople: 'People',
  listActions: 'Actions for {{name}}',
  refresh: 'Refresh',
  findEmails: 'Find work emails',
  sendToCrm: 'Send to CRM',
  exportCsv: 'Export CSV',

  // Run summaries
  added: {
    one: 'Added {{count}} row ({{duplicates}} already in the list)',
    other: 'Added {{count}} rows ({{duplicates}} already in the list)',
  },
  addedNoDuplicates: {
    one: 'Added {{count}} row',
    other: 'Added {{count}} rows',
  },
  stoppedRunLimit: "Stopped at this run's research limit.",
  stoppedDayLimit:
    "Stopped at the workspace's daily research limit; it resets at midnight UTC.",
  stoppedOutOfCredit:
    "There isn't enough credit left. Add credits to continue.",
  stoppedSpendLimit:
    'This workspace has reached its monthly spending limit. An owner can raise it.',
  stoppedExhausted: 'The data source has no more matches.',
  stoppedProviderFailed:
    'The data source failed partway; what was found so far is saved.',
  failed: 'Something went wrong. Try again shortly.',
  notBillable: "This workspace can't pay for research right now.",

  // New list form
  name: 'Name',
  namePlaceholder: 'e.g. Denver dentists',
  nameRequired: 'Give the list a name.',
  searchKind: 'Search for',
  kindLocal: 'Local businesses',
  industries: 'Industries',
  industriesPlaceholder: 'Dentists, Software Development',
  locations: 'Locations',
  locationsPlaceholder: 'US; Denver, US',
  locationsHint:
    'A country code, or a city with its country. Separate several with semicolons.',
  keywords: 'Keywords',
  keywordsPlaceholder: 'orthodontics',
  minEmployees: 'Fewest employees',
  maxEmployees: 'Most employees',
  rowsToFind: 'Rows to find',
  searchText: 'Search',
  searchTextPlaceholder: 'dentists in Denver, CO',
  searchRequired: 'Say what to search for.',
  country: 'Country',
  countryPlaceholder: 'us',
  titles: 'Job titles',
  titlesPlaceholder: 'Owner, Office Manager',
  companyWebsites: 'Company websites',
  companyWebsitesPlaceholder: 'example.com',
  separateHint: 'Separate several with commas.',
  cancel: 'Cancel',
  close: 'Close',

  // Send to CRM
  crmTitle: 'Send to CRM',
  crmBody:
    'Adds every row to the CRM as a company or contact, and optionally to a pipeline.',
  pipeline: 'Pipeline',
  noPipeline: 'No pipeline',
  newPipeline: 'New pipeline',
  pipelineName: 'Pipeline name',
  pipelineNameRequired: 'Name the new pipeline.',
  stage: 'Stage',
  stagePlaceholder: 'Optional',
  send: 'Send',
  sending: 'Sending…',
  crmSent: 'Sent to CRM: {{created}} new, {{existing}} already there',
  crmAddedToPipeline: {
    one: '{{count}} added to the pipeline',
    other: '{{count}} added to the pipeline',
  },
  crmSkipped: { one: '{{count}} skipped', other: '{{count}} skipped' },

  crmDoNotContact: {
    one: '{{count}} left out: marked do not contact',
    other: '{{count}} left out: marked do not contact',
  },

  // Export
  exported: 'Exported to your files',

  // App shell
  navigation: 'Prospecting navigation',
  lists: 'Lists',
  listsNavigation: 'Prospect lists',
  runs: 'Runs',
  runHistory: 'Run history',
  limitsTitle: 'Spending limits',
  noListsYet: 'Lists you build show here.',
  newSearch: 'New search',
  findPeople: 'Find people',
  findPeopleDescription: 'People by job title, employer and place.',
  findCompanies: 'Find companies',
  findCompaniesDescription: 'Companies by industry, place, size and keywords.',
  findLocal: 'Find local businesses',
  findLocalDescription:
    'Shops and offices from Google Maps, such as dentists in Denver.',
  emptyStateTitle: 'Find your next customers.',
  emptyStateBody:
    'Describe who you sell to and build a list of people and companies to reach.',
  listEmpty: 'No rows yet. Refresh the list to search again.',
  loadMore: 'Load more',
  rowsLoadFailed: "Couldn't load this list's rows.",
  openDatabase: 'Open as database',

  // Table
  columnName: 'Name',
  columnCompany: 'Company',
  columnWebsite: 'Website',
  columnRole: 'Role',
  columnIndustry: 'Industry',
  columnLocation: 'Location',
  columnSource: 'Source',
  columnStatus: 'Status',
  statusReady: 'Ready',
  statusNeedsEmail: 'No email',
  statusNeedsWebsite: 'No website',

  // Run panel
  runPanelTitle: 'New search',
  runPanelBody:
    'Say who to look for in plain words. Each run is paid from prepaid credits at cost.',
  estimate: 'Up to {{amount}} for this run',
  estimateCapped: 'Up to {{amount}}: the run stops at its limit',
  estimateWaiting: 'Describe the search to see what it may cost.',
  estimateFailed: "Couldn't price this search.",
  limitsLine: 'Limits: {{run}} a run, {{day}} a day. Today so far: {{today}}.',
  run: 'Run search',
  running: 'Searching…',

  // Run history
  runFind: 'New list',
  runRefresh: 'Refresh',
  runEmails: 'Work emails',
  runAdded: { one: '{{count}} added', other: '{{count}} added' },
  runSettling: 'Settling',
  runNotCharged: 'Not charged',
  runRunning: 'This run is still going; its list fills when it finishes.',
  runsEmpty: 'No runs yet.',
  runsLoadFailed: "Couldn't load the run history.",
  limitsBody:
    'Every search is paid from the workspace’s prepaid credits at what the data costs, with no fee. A run stops at {{run}} and the workspace at {{day}} a day (resets at midnight UTC).',
  limitsToday: 'Charged today: {{today}} of {{day}}',
};
