/** Pages shown in the Agents workspace in place of a conversation. */
export type AgentsPage =
  | 'new'
  | 'agents'
  | 'connections'
  | 'routines'
  | 'skills'
  | 'code-projects';

export function parseAgentsPage(value: unknown): AgentsPage | undefined {
  if (
    value === 'new' ||
    value === 'agents' ||
    value === 'connections' ||
    value === 'routines' ||
    value === 'skills' ||
    value === 'code-projects'
  )
    return value;
}
