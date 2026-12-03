import { readdirSync, readFileSync } from 'node:fs';
import { join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

// Every way this worker can reach a model provider, replaced with a recorder.
// A case that touches one of these while the model routes are off fails.
const provider = vi.hoisted(() => {
  const built = vi.fn();
  const factory = (name: string) => (options: unknown) => {
    built(name, options);
    throw new Error(`provider client built: ${name}`);
  };
  return { built, factory, called: vi.fn() };
});
vi.mock('@ai-sdk/anthropic', () => ({
  createAnthropic: provider.factory('anthropic'),
}));
vi.mock('@ai-sdk/openai', () => ({
  createOpenAI: provider.factory('openai'),
}));
vi.mock('@ai-sdk/cerebras', () => ({
  createCerebras: provider.factory('cerebras'),
}));
vi.mock('@ai-sdk/google', () => ({
  createGoogleGenerativeAI: provider.factory('google'),
}));
vi.mock('ai-fallback', () => ({
  createFallback: provider.factory('fallback'),
}));
vi.mock('ai', async (original) => {
  const send = (name: string) => () => {
    provider.called(name);
    throw new Error(`provider request sent: ${name}`);
  };
  return {
    ...(await original<typeof import('ai')>()),
    generateText: send('generateText'),
    streamText: send('streamText'),
    generateObject: send('generateObject'),
    streamObject: send('streamObject'),
  };
});
// The tracing wrapper imports `cloudflare:workers`, which only workerd has.
// The route table under it is the real one.
vi.mock('@macro-inc/observability/worker', () => ({
  createWorkerTraceConfig: () => ({}),
  instrument: (handler: unknown) => handler,
}));
// The sandbox and the spreadsheet calculator load wasm modules vitest cannot
// resolve. Neither is a provider path.
vi.mock('./sandbox', () => ({ runInSandbox: vi.fn() }));
vi.mock('./spreadsheet/calculator', () => ({
  createWorkerSpreadsheetCalculator: vi.fn(),
}));
const work = vi.hoisted(() => ({
  editSession: vi.fn(),
  editCanvas: vi.fn(),
  source: vi.fn(),
}));
vi.mock('./run-edit', () => ({ runEditSession: work.editSession }));
vi.mock('./canvas/agent', () => ({ editCanvas: work.editCanvas }));
vi.mock('./sources', () => ({ createWorkerSyncSource: work.source }));

const { default: worker } = await import('./index');
const { getEnv } = await import('./env');
const { LLM_ROUTES_OFF, llmRoutesEnabled } = await import('./llm-routes');

const fetched = vi.fn();
beforeEach(() => {
  vi.clearAllMocks();
  fetched.mockImplementation(() => {
    throw new Error('network request sent');
  });
  vi.stubGlobal('fetch', fetched);
});
afterEach(() => vi.unstubAllGlobals());

// A worker with no provider key of any kind, as the mechanical mode runs it.
const bare = (extra: Record<string, string> = {}) => ({
  SYNC_WS_BASE: 'ws://sync.test',
  ...extra,
});
const context = { waitUntil() {}, passThroughOnException() {} };
const send = (path: string, body: unknown, env: Record<string, string>) =>
  worker.fetch(
    new Request(`http://worker${path}`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(body),
    }),
    env as never,
    context as never
  );
const editToken = [
  'header',
  btoa(JSON.stringify({ access_level: 'edit' })),
  'signature',
].join('.');
const documentId = '019fd3b9-3c6c-7c05-89c2-a27f0121813b';
const editBody = {
  documentToken: editToken,
  documentId,
  prompt: 'Rewrite the introduction.',
  mode: 'fast',
  models: { fast: [{ provider: 'anthropic', model: 'claude-sonnet-4-6' }] },
};
const canvasEdit = {
  documentId,
  documentToken: editToken,
  request: { action: 'edit', instructions: 'Tidy the layout.' },
};

const nothingRan = () => {
  expect(provider.built).not.toHaveBeenCalled();
  expect(provider.called).not.toHaveBeenCalled();
  expect(work.editSession).not.toHaveBeenCalled();
  expect(work.editCanvas).not.toHaveBeenCalled();
  expect(work.source).not.toHaveBeenCalled();
  expect(fetched).not.toHaveBeenCalled();
};

describe('the model routes switch', () => {
  it('is on only for the exact value on', () => {
    expect(llmRoutesEnabled({ AI_EDITING_LLM_ROUTES: 'on' })).toBe(true);
    for (const value of [undefined, '', 'off', 'ON', 'true', '1', ' on'])
      expect(llmRoutesEnabled({ AI_EDITING_LLM_ROUTES: value })).toBe(false);
  });
});

describe('the worker with the model routes off', () => {
  // Unset is off: a host that never set the flag is in this mode too.
  const settings = [bare(), bare({ AI_EDITING_LLM_ROUTES: 'off' })];

  it('answers the fixed refusal on POST /edit and does no work', async () => {
    for (const env of settings) {
      const response = await send('/edit', editBody, env);
      expect(response.status).toBe(403);
      expect(await response.json()).toEqual(LLM_ROUTES_OFF);
    }
    nothingRan();
  });

  it('refuses POST /edit before it reads the body', async () => {
    const response = await send('/edit', { not: 'an edit request' }, bare());
    expect(response.status).toBe(403);
    expect(await response.json()).toEqual(LLM_ROUTES_OFF);
    nothingRan();
  });

  it('answers the fixed refusal on the canvas edit action and does no work', async () => {
    for (const env of settings) {
      const response = await send('/canvas', canvasEdit, env);
      expect(response.status).toBe(403);
      expect(await response.json()).toEqual(LLM_ROUTES_OFF);
    }
    nothingRan();
  });

  it('answers the fixed refusal on spreadsheet instructions and does no work', async () => {
    for (const env of settings) {
      const response = await send(
        '/spreadsheet/instructions',
        { not: 'read before the refusal' },
        env
      );
      expect(response.status).toBe(403);
      expect(await response.json()).toEqual(LLM_ROUTES_OFF);
    }
    nothingRan();
  });

  it('answers the probe infra/amalgament/setup-host.sh sends after start', async () => {
    const env = bare({ AI_EDITING_LLM_ROUTES: 'off' });
    const edit = await send('/edit', {}, env);
    const canvas = await send(
      '/canvas',
      {
        documentId: '00000000-0000-4000-8000-000000000000',
        documentToken: editToken,
        request: { action: 'edit', instructions: 'check' },
      },
      env
    );
    for (const response of [edit, canvas]) {
      expect(response.status).toBe(403);
      expect((await response.json()).code).toBe('llm_routes_off');
    }
    nothingRan();
  });

  it('refuses even when provider keys are present, and reads none of them', async () => {
    const env = bare({
      AI_EDITING_LLM_ROUTES: 'off',
      ANTHROPIC_API_KEY: 'present-a',
      OPENAI_API_KEY: 'present-o',
      CEREBRAS_API_KEY: 'present-c',
      GOOGLE_GENERATIVE_AI_API_KEY: 'present-g',
    });
    expect((await send('/edit', editBody, env)).status).toBe(403);
    expect((await send('/canvas', canvasEdit, env)).status).toBe(403);
    nothingRan();
    const validated = getEnv(env as never);
    expect(validated.llmRoutes).toBe(false);
    expect(validated.ANTHROPIC_API_KEY).toBe('');
    expect(validated.OPENAI_API_KEY).toBe('');
    expect(validated.CEREBRAS_API_KEY).toBe('');
    expect(validated.GOOGLE_GENERATIVE_AI_API_KEY).toBe('');
  });

  it('starts and serves mechanical routes with no provider key', async () => {
    const env = bare();
    expect(() => getEnv(env as never)).not.toThrow();
    // /traces validates the env first; without keys it used to fail there.
    const traces = await worker.fetch(
      new Request(`http://worker/traces/${documentId}`, { method: 'DELETE' }),
      env as never,
      context as never
    );
    expect(traces.status).toBe(503);
    expect(await traces.json()).toEqual({
      error: 'traces endpoint not configured',
    });
    // /forms is a stateless transform: a bad snapshot is its own 422.
    const forms = await send(
      '/forms',
      { snapshot: 'invalid', layout: { sections: [] } },
      env
    );
    expect(forms.status).toBe(422);
    // A mechanical canvas action passes the switch and reaches the sync
    // service check, which this test fails on purpose.
    const read = await send(
      '/canvas',
      { documentId, documentToken: editToken, request: { action: 'read' } },
      env
    );
    expect(read.status).toBe(502);
    expect(fetched).toHaveBeenCalledTimes(1);
    expect(String(fetched.mock.calls[0]?.[0])).toBe(
      `http://sync.test/document/${documentId}/exists`
    );
    expect(provider.built).not.toHaveBeenCalled();
    expect(provider.called).not.toHaveBeenCalled();
  });
});

// Mechanical routes run no model, so they need no credit hold. Each one is
// called here with every provider path replaced by a recorder; whatever else
// happens to the request (the sync service is not there), no provider client
// is built and no provider request is sent.
describe('the mechanical routes', () => {
  const requests: [string, string, unknown][] = [
    ['canvas read', '/canvas', { action: 'read' }],
    ['canvas render', '/canvas', { action: 'render' }],
    [
      'canvas apply',
      '/canvas',
      {
        action: 'apply',
        expectedRevision: 'a'.repeat(64),
        code: 'editor.delete(["box"])',
      },
    ],
    ['spreadsheet read', '/spreadsheet', { action: 'read' }],
    ['docx read', '/docx', { action: 'read' }],
    [
      'docx edit',
      '/docx',
      {
        action: 'edit',
        operations: [{ type: 'delete', id: 'p1' }],
      },
    ],
  ];

  it('never build a provider client or send a provider request', async () => {
    fetched.mockImplementation(async () => new Response(null, { status: 200 }));
    for (const env of [bare(), bare({ AI_EDITING_LLM_ROUTES: 'off' })]) {
      for (const [label, path, request] of requests) {
        const response = await send(
          path,
          { documentId, documentToken: editToken, request },
          env
        );
        const body = await response.text();
        expect(body, label).not.toContain('llm_routes_off');
        expect(response.status, label).not.toBe(403);
      }
      const mark = await send(
        '/comment-mark',
        {
          documentId,
          documentToken: editToken,
          change: {
            action: 'add',
            markId: '019fd3b9-3c6c-7c05-89c2-a27f0121813c',
            text: 'a passage',
          },
        },
        env
      );
      expect(mark.status).not.toBe(403);
      const forms = await send(
        '/forms',
        { snapshot: 'invalid', layout: { sections: [] } },
        env
      );
      expect(forms.status).toBe(422);
    }
    expect(provider.built).not.toHaveBeenCalled();
    expect(provider.called).not.toHaveBeenCalled();
    expect(work.editSession).not.toHaveBeenCalled();
    expect(work.editCanvas).not.toHaveBeenCalled();
    // Each one got past the switch to its own work: it opened a document.
    expect(work.source).toHaveBeenCalled();
  });
});

describe('the worker with the model routes on', () => {
  it('still requires the provider keys', () => {
    expect(() =>
      getEnv(bare({ AI_EDITING_LLM_ROUTES: 'on' }) as never)
    ).toThrow();
  });

  it('lets POST /edit through to model resolution', async () => {
    const env = bare({
      AI_EDITING_LLM_ROUTES: 'on',
      ANTHROPIC_API_KEY: 'a',
      OPENAI_API_KEY: 'o',
    });
    const response = await send('/edit', editBody, env);
    // The recorder throws where the real factory would build a client.
    expect(response.status).toBe(502);
    expect(provider.built).toHaveBeenCalledWith('anthropic', { apiKey: 'a' });
  });
});

// The grep behind the note in AI_EDITING.md ("Model provider call sites").
// A new file that builds a provider client or sends a provider request fails
// here until it is listed with the guard in front of it.
describe('provider call sites', () => {
  const src = fileURLToPath(new URL('.', import.meta.url));
  const files = (dir: string): string[] =>
    readdirSync(dir, { withFileTypes: true }).flatMap((entry) =>
      entry.isDirectory()
        ? files(join(dir, entry.name))
        : entry.name.endsWith('.ts') && !entry.name.endsWith('.test.ts')
          ? [join(dir, entry.name)]
          : []
    );
  const matching = (pattern: RegExp) =>
    files(src)
      .filter((file) => pattern.test(readFileSync(file, 'utf8')))
      .map((file) => relative(src, file))
      .sort();

  it('builds provider clients in one file', () => {
    expect(
      matching(/^import (?!type\b)[^;]*from '(@ai-sdk\/[a-z-]+|ai-fallback)'/m)
    ).toEqual(['endpoints/edit.ts']);
  });

  it('sends provider requests from the listed agent files only', () => {
    expect(
      matching(
        /\b(generateText|streamText|generateObject|streamObject|embed|embedMany)\(/
      )
    ).toEqual([
      'ai-editing/agents/coder.ts',
      'ai-editing/agents/fast.ts',
      'ai-editing/agents/interpreter.ts',
      'ai-editing/agents/supervisor.ts',
      'canvas/agent.ts',
      'spreadsheet/writer.ts',
    ]);
  });

  it('reads provider keys in two files', () => {
    expect(
      matching(/(ANTHROPIC|OPENAI|CEREBRAS|GOOGLE_GENERATIVE_AI)_API_KEY/)
    ).toEqual(['endpoints/edit.ts', 'env.ts']);
  });
});
