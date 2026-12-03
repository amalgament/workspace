/**
 * @vitest-environment jsdom
 */

import { createRoot, createSignal } from 'solid-js';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  createPersistedComposerDraft,
  HOME_CONVERSATION_DRAFT_KEY,
  NEW_CONVERSATION_DRAFT_KEY,
} from './composer-draft';

describe('createPersistedComposerDraft', () => {
  it('never restores shared storage and follows a late or changed identity', () => {
    sessionStorage.setItem(
      NEW_CONVERSATION_DRAFT_KEY,
      JSON.stringify('legacy secret')
    );
    createRoot((dispose) => {
      const [identity, setIdentity] = createSignal<string>();
      const draft = createPersistedComposerDraft(undefined, identity);
      expect(draft.draft()).toBe('');
      draft.setDraft('anonymous memory only');
      expect(sessionStorage.getItem(`${NEW_CONVERSATION_DRAFT_KEY}:`)).toBeNull();
      setIdentity('alice');
      expect(draft.draft()).toBe('');
      draft.setDraft('Alice private');
      setIdentity('bob');
      expect(draft.draft()).toBe('');
      draft.setDraft('Bob private');
      setIdentity(undefined);
      expect(draft.draft()).toBe('');
      setIdentity('alice');
      expect(draft.draft()).toBe('Alice private');
      dispose();
    });
  });
  it('restores each account draft without exposing another account draft', () => {
    createRoot((dispose) => {
      const alice = createPersistedComposerDraft(
        HOME_CONVERSATION_DRAFT_KEY,
        () => 'alice'
      );
      alice.setDraft('Private Alice draft');
      dispose();
    });
    createRoot((dispose) => {
      const bob = createPersistedComposerDraft(
        HOME_CONVERSATION_DRAFT_KEY,
        () => 'bob'
      );
      expect(bob.draft()).toBe('');
      bob.setDraft('Private Bob draft');
      const alice = createPersistedComposerDraft(
        HOME_CONVERSATION_DRAFT_KEY,
        () => 'alice'
      );
      expect(alice.draft()).toBe('Private Alice draft');
      expect(bob.draft()).toBe('Private Bob draft');
      dispose();
    });
  });
  it('keeps Home and Agents drafts independent when either is cleared', () => {
    createRoot((dispose) => {
      const home = createPersistedComposerDraft(
        HOME_CONVERSATION_DRAFT_KEY,
        () => 'user'
      );
      const agents = createPersistedComposerDraft(undefined, () => 'user');
      home.setDraft('Home prompt');
      agents.setDraft('Agents prompt');
      dispose();
    });
    createRoot((dispose) => {
      const home = createPersistedComposerDraft(
        HOME_CONVERSATION_DRAFT_KEY,
        () => 'user'
      );
      const agents = createPersistedComposerDraft(undefined, () => 'user');
      expect(home.draft()).toBe('Home prompt');
      expect(agents.draft()).toBe('Agents prompt');
      home.setDraft('');
      expect(agents.draft()).toBe('Agents prompt');
      dispose();
    });
    expect(
      sessionStorage.getItem(`${HOME_CONVERSATION_DRAFT_KEY}:user`)
    ).toBeNull();
  });
  beforeEach(() => {
    localStorage.clear();
    sessionStorage.clear();
  });

  it('rehydrates the persisted draft for the same key', () => {
    createRoot((dispose) => {
      const draft = createPersistedComposerDraft(undefined, () => 'user');
      draft.setDraft('keep this prompt');
      expect(draft.draft()).toBe('keep this prompt');
      dispose();
    });

    createRoot((dispose) => {
      const draft = createPersistedComposerDraft(undefined, () => 'user');
      expect(draft.draft()).toBe('keep this prompt');
      dispose();
    });
  });

  it('keeps composers mounted on one draft in step', () => {
    createRoot((dispose) => {
      const page = createPersistedComposerDraft(undefined, () => 'user');
      const list = createPersistedComposerDraft(undefined, () => 'user');
      page.setDraft('typed on the page');
      expect(list.draft()).toBe('typed on the page');

      list.setDraft('typed on the page, then in the list');
      expect(page.draft()).toBe('typed on the page, then in the list');

      page.setDraft('');
      expect(list.draft()).toBe('');
      dispose();
    });
  });

  it('keeps the draft shared while another composer still holds it', () => {
    const list = createRoot((dispose) => ({
      draft: createPersistedComposerDraft(undefined, () => 'user'),
      dispose,
    }));
    createRoot((dispose) => {
      const page = createPersistedComposerDraft(undefined, () => 'user');
      page.setDraft('typed on the page');
      dispose();
    });
    expect(list.draft.draft()).toBe('typed on the page');
    list.dispose();

    sessionStorage.setItem(
      `${NEW_CONVERSATION_DRAFT_KEY}:user`,
      JSON.stringify('written elsewhere')
    );
    createRoot((dispose) => {
      const draft = createPersistedComposerDraft(undefined, () => 'user');
      expect(draft.draft()).toBe('written elsewhere');
      dispose();
    });
  });

  it('removes the persisted value when the draft becomes empty', () => {
    createRoot((dispose) => {
      const draft = createPersistedComposerDraft(undefined, () => 'user');
      draft.setDraft('keep this prompt');
      draft.setDraft('');
      dispose();
    });

    expect(
      sessionStorage.getItem(`${NEW_CONVERSATION_DRAFT_KEY}:user`)
    ).toBeNull();

    createRoot((dispose) => {
      const draft = createPersistedComposerDraft(undefined, () => 'user');
      expect(draft.draft()).toBe('');
      dispose();
    });
  });
});

/** A store of its own, as each browser tab has for sessionStorage. */
function tabStorage(): Storage {
  const items = new Map<string, string>();
  return {
    get length() {
      return items.size;
    },
    clear: () => items.clear(),
    getItem: (key) => items.get(key) ?? null,
    key: (index) => [...items.keys()][index] ?? null,
    removeItem: (key) => {
      items.delete(key);
    },
    setItem: (key, value) => {
      items.set(key, String(value));
    },
  };
}

/**
 * The Home composer as a tab loads it: its own modules and tab store, and the
 * localStorage every tab of the browser shares. Reloading a tab keeps its store.
 */
async function openTab(storage = tabStorage()) {
  vi.resetModules();
  vi.stubGlobal('sessionStorage', storage);
  const solid = await import('solid-js');
  const drafts = await import('./composer-draft');
  return solid.createRoot(() => ({
    ...drafts.createPersistedComposerDraft(
      drafts.HOME_CONVERSATION_DRAFT_KEY,
      () => 'seat'
    ),
    files: drafts.createPersistedComposerAttachments(
      drafts.HOME_CONVERSATION_ATTACHMENTS_KEY,
      'seat'
    ),
  }));
}

describe('new-conversation drafts in two tabs on one account', () => {
  const unsent = 'Build us a tracker for every job quote.';

  beforeEach(() => {
    localStorage.clear();
  });
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('keeps an unsent prompt and its files out of a second tab', async () => {
    const first = await openTab();
    first.setDraft(unsent);
    first.files.addAttachment({
      id: 'quote',
      name: 'quote.pdf',
      kind: 'document',
    });

    const second = await openTab();
    expect(second.draft()).toBe('');
    expect(second.files.attachments()).toEqual([]);

    // What the second tab sends is only what was typed there, and sending
    // it leaves the first tab's draft alone.
    second.setDraft('Hello');
    expect(second.draft()).toBe('Hello');
    second.setDraft('');
    expect(first.draft()).toBe(unsent);
    expect(first.files.attachments().map((file) => file.name)).toEqual([
      'quote.pdf',
    ]);

    const third = await openTab();
    expect(third.draft()).toBe('');
  });

  it('never writes the draft where another tab can read it', async () => {
    const tab = await openTab();
    tab.setDraft(unsent);
    tab.files.addAttachment({
      id: 'quote',
      name: 'quote.pdf',
      kind: 'document',
    });
    const shared = Object.values({ ...localStorage }).join('\n');
    expect(shared).not.toContain(unsent);
    expect(shared).not.toContain('quote.pdf');
  });

  it('restores the draft and files when the same tab reloads', async () => {
    const storage = tabStorage();
    const before = await openTab(storage);
    before.setDraft(unsent);
    before.files.addAttachment({
      id: 'quote',
      name: 'quote.pdf',
      kind: 'document',
    });

    const after = await openTab(storage);
    expect(after.draft()).toBe(unsent);
    expect(after.files.attachments().map((file) => file.name)).toEqual([
      'quote.pdf',
    ]);
  });
});
