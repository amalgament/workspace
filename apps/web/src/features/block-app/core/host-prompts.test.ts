import { createRoot } from 'solid-js';
import { describe, expect, it } from 'vitest';
import { createHostPrompts } from './host-prompts';

describe('host prompts', () => {
  it('waits for the answer, one request at a time', async () => {
    await createRoot(async (dispose) => {
      const prompts = createHostPrompts();
      const first = prompts.ask({ kind: 'download', name: 'a.csv', bytes: 3 });
      expect(prompts.current()).toEqual({
        kind: 'download',
        name: 'a.csv',
        bytes: 3,
      });
      await expect(prompts.ask({ kind: 'print', title: '' })).resolves.toBe(false);
      prompts.answer(true);
      await expect(first).resolves.toBe(true);
      expect(prompts.current()).toBeNull();
      const second = prompts.ask({ kind: 'print', title: '' });
      prompts.answer(false);
      await expect(second).resolves.toBe(false);
      dispose();
    });
  });
});
