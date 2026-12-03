/**
 * The page where a team owner or admin connects an app that has no
 * built-in connection, in plain words: no technical terms in our own copy.
 * What the app calls each field comes from the AI that set it up.
 */
export default {
  title: 'Connect {{name}}',
  loading: 'Loading connection',
  notFound: "This link can't be used",
  notFoundBody:
    'This connection does not exist, or it belongs to another team. Ask the AI for a new link.',
  forbidden: 'Only a team owner or admin can finish this',
  forbiddenBody: 'Ask an owner or admin of your team to open this link.',
  loadFailed: 'This connection could not be loaded. Try again.',
  sentOnlyTo: 'What you enter here is sent only to {{host}}.',
  sentToSignInHostThenDataHost:
    'What you enter here is sent to {{signInHost}} to sign in, then to {{host}} for your data.',
  accessTitle: 'What {{name}} can be used for',
  accessIntro:
    'The AI suggested these. Untick anything it should not do, then confirm. Nothing is used until you confirm.',
  accessReads: 'It can look up:',
  accessChanges: 'It can change:',
  accessReachesPeople:
    'Contacts people. That is not available here, so it stays off.',
  accessConfirm: 'Confirm',
  accessConfirming: 'Confirming…',
  accessConfirmFailed: 'That could not be confirmed. Try again.',
  accessConfirmNotAllowed:
    'Only a team owner or admin can confirm what it may do. Ask one to open this link; until then nobody can use it.',
  accessConfirmed: 'Confirmed. It can only do what is listed here.',
  accessNothing:
    'Nothing was suggested for it to look up or change. Ask the AI what it needs.',
  intro:
    'Copy each item below from {{name}} and paste it here. It is stored safely and never shown again, to you or to the AI.',
  fieldSecretCode: 'Secret code',
  fieldUsername: 'Username',
  fieldPassword: 'Password',
  fieldClientId: 'Client ID',
  fieldClientSecret: 'Client secret',
  fieldSigningSecret: 'Signing secret',
  optional: 'Optional',
  helpLink: 'Where to find it',
  save: 'Save',
  saving: 'Saving…',
  saveFailed:
    'That could not be saved. Check that every box is filled in and try again.',
  saved: 'Saved',
  savedBody: 'Your {{name}} sign-in is saved.',
  replace: 'Replace',
  cancel: 'Cancel',
  test: 'Test the connection',
  testing: 'Testing…',
  testConnected: 'Connected to {{name}}',
  testRefused:
    '{{name}} did not accept that. Check what you pasted and try again.',
  testUnexpected:
    '{{name}} answered, but did not confirm the connection. Check what you pasted, or ask the AI for help.',
  testUnreachable: "{{name}} couldn't be reached right now. Try again shortly.",
  testNotReady: 'Save the sign-in first, then test it.',
  testNotConfirmed: 'Confirm what it may use first, then test it.',
  testLoginEchoed:
    "{{name}} answered with your sign-in in it, so we didn't show the answer. Nothing was shared. Test with a page that doesn't repeat what it is sent.",
  saveRefused: 'That could not be saved: {{reason}}.',
  signInRefused: '{{name}} says {{reason}} ({{detail}}).',
  signInInvalidGrant: 'the username or password is wrong',
  signInInvalidClient: 'it does not know this client id or secret',
  signInInvalidScope: 'it refused the scope it was asked for',
  signInUnauthorizedClient: 'this client may not sign in this way',
  signInUnsupportedGrantType: 'it does not take this kind of sign-in',
  signInInvalidRequest: 'the sign-in is missing something it needs',
  signInOther: 'it refused the sign-in',
  done: 'You can close this tab and go back to the AI.',
  remove: 'Remove this connection',
  removeConfirm:
    'Removing it here does not cancel the code inside {{name}}. To stop it working everywhere, also cancel it in {{name}}.',
  removeConfirmButton: 'Remove',
  removing: 'Removing…',
  removed: 'Removed. Anything that used it here stops working.',
  removeFailed: 'This connection could not be removed. Try again.',
};
