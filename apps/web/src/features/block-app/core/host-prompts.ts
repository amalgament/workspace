/**
 * What an app asks the host to do for the person outside its frame (save a
 * file, print), held until the person answers in the host. One request at a
 * time: a second one while the first waits is refused, so an app cannot
 * stack prompts.
 */
import { type Accessor, createSignal } from 'solid-js';

export type HostPrompt =
  | { kind: 'download'; name: string; bytes: number }
  | { kind: 'print'; title: string };

export type HostPrompts = {
  /** The request waiting for an answer, if any. */
  current: Accessor<HostPrompt | null>;
  /** Wait for the person's answer; `false` when another request waits. */
  ask: (prompt: HostPrompt) => Promise<boolean>;
  /** The person's answer to the waiting request. */
  answer: (allowed: boolean) => void;
};

export function createHostPrompts(): HostPrompts {
  const [current, setCurrent] = createSignal<HostPrompt | null>(null);
  let settle: ((allowed: boolean) => void) | null = null;
  return {
    current,
    ask(prompt) {
      if (settle) return Promise.resolve(false);
      return new Promise<boolean>((resolve) => {
        settle = resolve;
        setCurrent(prompt);
      });
    },
    answer(allowed) {
      const resolve = settle;
      settle = null;
      setCurrent(null);
      resolve?.(allowed);
    },
  };
}
