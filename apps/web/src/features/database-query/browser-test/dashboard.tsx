import '@app/index.css';
import { createSignal } from 'solid-js';
import { render } from 'solid-js/web';
import type { QueryAnswer, QueryFailure } from '../core/query';
import { PlainAnswerDisplay } from '../tests/plain-answer-display';
import { LiveQuestion } from '../views/live-question';

function answer(count: number): QueryAnswer {
  return {
    columns: [
      { name: 'Status', kind: 'text' },
      { name: 'Count', kind: 'number' },
    ],
    rows: [
      [
        { type: 'text', value: 'Open' },
        { type: 'number', value: count },
      ],
    ],
    rowIds: [],
    readTables: [],
    readDatabaseIds: [],
    truncatedTables: [],
  };
}

function DashboardPreview() {
  const [current, setCurrent] = createSignal(answer(5));
  const [error, setError] = createSignal<QueryFailure>();
  return (
    <main class="mx-auto max-w-4xl space-y-4 p-6 text-ink">
      <h1>Operations dashboard</h1>
      <p>Current work by status</p>
      <PlainAnswerDisplay>
        <LiveQuestion
          source={{
            queryId: 'synthetic-status-count',
            title: 'Open work',
            prompt: 'How much work is open?',
            displayMode: 'bar',
            chart: { x: 'Status', y: ['Count'] },
          }}
          answer={current()}
          error={error()}
          loading={false}
          onRefresh={() => {}}
        />
      </PlainAnswerDisplay>
      <button type="button" onClick={() => setCurrent(answer(8))}>
        Update source
      </button>
      <button
        type="button"
        onClick={() =>
          setError({
            kind: 'question',
            error: { code: 'FORBIDDEN', message: 'Forbidden' },
          })
        }
      >
        Revoke access
      </button>
    </main>
  );
}

render(() => <DashboardPreview />, document.getElementById('root')!);
