/** Ask first: whether the AI asks before it changes anything in your own messages. */
export default {
  title: 'Ask first',
  description:
    'Before the AI creates, changes or sends anything for you, it shows an approval card in the chat. Reading never asks. Deleting always asks.',
  toggleLabel: 'Ask before acting',
  toggleDescription:
    'Turn off to let the AI create, change and send without asking. It still asks before it deletes anything.',
  askFirst: 'Ask first',
  askFirstDescription: 'Approve each change before it happens',
  dontAsk: "Don't ask",
  dontAskDescription: 'Act without asking. Deletes still ask',
  menuValue: 'Ask first: {{value}}',
  saveFailed: 'Could not save Ask first. Try again.',
};
