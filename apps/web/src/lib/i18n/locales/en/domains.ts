export default {
  // Settings: hostnames a team serves its published apps from.
  title: 'Domains',
  description:
    'Published apps are served from your own domain, at https://your-domain/a/app-name. Apps can be published once a domain is live.',
  connectLabel: 'Connect a domain',
  connectPlaceholder: 'tools.example.com',
  connect: 'Connect',
  connecting: 'Connecting',
  empty: 'No domains yet.',
  loading: 'Loading domains',
  loadFailed: 'Domains could not be loaded.',
  retry: 'Retry',
  onlyAdmins: 'Only team owners and admins can manage domains.',
  stateWaiting: 'Waiting for DNS',
  stateLive: 'Live',
  primary: 'Primary',
  checkAgain: 'Check again',
  checking: 'Checking',
  makePrimary: 'Make primary',
  remove: 'Remove',
  removeConfirm:
    'Remove {{hostname}}? Apps published there stop opening from it.',
  removeKeep: 'Keep it',
  recordsHint: 'Add these records at your DNS provider:',
  recordType: 'Type',
  recordName: 'Name',
  recordValue: 'Value',
  recordHost: 'Host: {{host}}',
  copyName: 'Copy name',
  copyValue: 'Copy value',
  aiNote:
    'Connect your DNS provider below and the AI adds the record for you. Your main website stays where it is.',
  dnsTitle: 'Connect your DNS provider',
  dnsWhy:
    'So the AI can add the subdomain record for you. It only adds the record for the subdomain you ask for, after you approve it, and never changes your main site or email.',
  dnsAtConnected:
    'The DNS for {{hostname}} is at {{name}}, which is connected. Ask the AI to set up a subdomain and it adds the record for you.',
  dnsAtConnect:
    'The DNS for {{hostname}} is at {{name}}. Connect it so the AI can add the record for you.',
  dnsAtManual:
    'The DNS for {{hostname}} is at {{name}}, which the AI can’t add records at yet. Add the records shown below there yourself.',
  dnsAtUnknown:
    'We couldn’t tell where the DNS for {{hostname}} is managed. If it is one of these, connect it; otherwise add the records shown below yourself.',
  dnsYours: 'Your DNS',
  dnsConnected: 'Connected',
  dnsConnect: 'Connect',
  dnsConnectName: 'Connect {{name}}',
  dnsConnectedToast: '{{name}} connected',
  failed: 'That did not work. Try again.',
};
