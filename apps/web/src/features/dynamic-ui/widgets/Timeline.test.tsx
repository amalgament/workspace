import { cleanup, render, screen } from '@solidjs/testing-library';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { timelineEventTime } from '../core/timeline-time';
import { Timeline } from './Timeline';

vi.mock('@core/component/ItemPreview', () => ({
  ItemPreview: (props: { id: string; type?: string }) => (
    <span
      data-testid="item-preview"
      data-id={props.id}
      data-type={props.type}
    />
  ),
}));

afterEach(cleanup);

describe('timeline entity compatibility', () => {
  it('keeps database events readable without document previews or navigation', () => {
    render(() => (
      <Timeline
        events={[
          {
            time: 'Today',
            title: 'Database updated',
            entity: { id: 'database-id', type: 'database' },
          },
        ]}
      />
    ));
    expect(screen.getByText('Database updated')).toBeTruthy();
    expect(screen.queryByTestId('item-preview')).toBeNull();
    expect(screen.queryByRole('link')).toBeNull();
  });

  it('keeps previews for supported document entities', () => {
    render(() => (
      <Timeline
        events={[
          {
            time: 'Today',
            title: 'Document updated',
            entity: { id: 'document-id', type: 'document' },
          },
        ]}
      />
    ));
    const preview = screen.getByTestId('item-preview');
    expect(preview.getAttribute('data-id')).toBe('document-id');
    expect(preview.getAttribute('data-type')).toBe('document');
  });
});

describe('timeline event times', () => {
  it("shows a moment in the viewer's own time, not the label written beside it", () => {
    const event = {
      time: '05:45 UTC',
      at: '2026-11-19T05:45:00Z',
      title: 'Deploy finished',
    };
    render(() => <Timeline events={[event]} />);
    expect(screen.queryByText('05:45 UTC')).toBeNull();
    // Whatever zone this runs in; `timeline-time.test.ts` pins the zones.
    expect(screen.getByText(timelineEventTime(event))).toBeTruthy();
  });

  it('shows the label of an event with no moment', () => {
    render(() => (
      <Timeline events={[{ time: 'Yesterday', title: 'Kickoff' }]} />
    ));
    expect(screen.getByText('Yesterday')).toBeTruthy();
  });
});
