/** Block types accepted by the application. Keep this module free of BlockLoader imports. */
export const BlockRegistry = [
  'call',
  'calendar',
  'chat',
  'database',
  // A custom screen the AI wrote, sandboxed over the viewer's data.
  'app',
  // An app that runs on its own: server code the AI wrote (a worker).
  'worker',
  // A team dashboard of live workspace questions.
  'dashboard',
  // A questionnaire whose answers are rows of a database table.
  'form',
  'write',
  'pdf',
  'md',
  'code',
  'image',
  'canvas',
  'spreadsheet',
  // PowerPoint presentations, edited in the browser.
  'pptx',
  // Photoshop documents, edited in the browser.
  'psd',
  // Figma files, viewed in the browser.
  'fig',
  // Illustrator files, edited in the browser.
  'ai',
  'channel',
  'project',
  'unknown',
  'video',
  'email',
  'contact',
  'company',
  'routine',
  'pr',
  'agent',
  // A task project (`project` is a folder).
  'initiative',
  // A CRM pipeline, shown in the Customers view.
  'pipeline',
] as const;

/** Aliases for block types that share a concrete block implementation. */
export const BlockAliasRegistry = ['csv', 'task', 'snippet', 'skill'] as const;
