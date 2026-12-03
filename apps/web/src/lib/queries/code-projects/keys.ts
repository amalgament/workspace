const key = (id: string, name: string, reference?: string) =>
  ['code-projects', id, name, reference ?? 'main'] as const;

export const codeProjectsKeys = {
  list: ['code-projects', 'list'] as const,
  files: (id: string, reference?: string, folder?: string) =>
    key(id, `files:${folder ?? ''}`, reference),
  file: (id: string, file?: string, reference?: string) =>
    key(id, `file:${file ?? ''}`, reference),
  history: (id: string) => key(id, 'history'),
  drafts: (id: string) => key(id, 'drafts'),
  runState: (id: string) => key(id, 'run-state'),
};
