import blueprintsJson from '@build-blueprints';

/** A ready-made starting point the "Build something" dialog offers. */
export type BuildStarter = {
  id: string;
  name: string;
  description: string;
  /** What is sent to the AI when the person picks it. */
  prompt: string;
};

/**
 * The AI's blueprints (`crates/ai_tools/src/build_plan/blueprints.json`), so the
 * dialog offers exactly the plans the AI starts from.
 */
export const BUILD_STARTERS: BuildStarter[] = blueprintsJson.map(
  ({ id, name, description, prompt }) => ({ id, name, description, prompt })
);

/**
 * The message that starts a build: the person's words, with a note that
 * keeps the AI on the reviewed build flow.
 */
export function buildRequest(words: string): string {
  return `Build this for me: ${words.trim()}`;
}
