import type { ScheduledPost } from '@service-cognition/content';
import { describe, expect, it } from 'vitest';
import {
  calendarEntries,
  documentIdFrom,
  postsForView,
  searchPosts,
  textLength,
} from '../core/posts';

function post(
  id: string,
  status: ScheduledPost['status'],
  scheduledAt?: string
): ScheduledPost {
  return {
    id,
    text: `Post ${id}`,
    media: [],
    variants: {},
    deliveries: [],
    scheduledAt,
    timeZone: 'America/Denver',
    status,
    approval: 'not_asked',
    waitingForApproval: status === 'scheduled',
    updatedAt: '2026-11-27T00:00:00Z',
  };
}

describe('content posts', () => {
  const posts = [
    post('late', 'scheduled', '2026-12-02T15:00:00Z'),
    post('draft', 'draft'),
    post('early', 'posting', '2026-12-01T15:00:00Z'),
    post('done', 'posted', '2026-11-20T15:00:00Z'),
    post('gone', 'canceled', '2026-12-03T15:00:00Z'),
    post('broke', 'failed', '2026-11-21T15:00:00Z'),
  ];

  it('puts each post in its view, earliest first, untimed last', () => {
    expect(postsForView(posts, 'queue').map((p) => p.id)).toEqual([
      'early',
      'late',
    ]);
    expect(postsForView(posts, 'drafts').map((p) => p.id)).toEqual(['draft']);
    expect(postsForView(posts, 'failed').map((p) => p.id)).toEqual(['broke']);
    expect(postsForView(posts, 'calendar').map((p) => p.id)).toEqual([
      'done',
      'broke',
      'early',
      'late',
      'draft',
    ]);
  });

  it('shows only timed posts on the calendar', () => {
    expect(
      calendarEntries(postsForView(posts, 'calendar')).map((e) => e.id)
    ).toEqual(['done', 'broke', 'early', 'late']);
  });

  it('finds posts by every word typed', () => {
    expect(searchPosts(posts, 'post LATE').map((p) => p.id)).toEqual(['late']);
    expect(searchPosts(posts, '  ')).toHaveLength(posts.length);
  });

  it('counts a link toward the limit only where it goes in the text', () => {
    expect(textLength({ linkInText: true }, 'Hi', 'https://a.co')).toBe(15);
    expect(textLength({ linkInText: false }, 'Hi', 'https://a.co')).toBe(2);
  });

  it('reads a document id from an id or an app link', () => {
    expect(documentIdFrom('https://app.example.com/app/md/abc-123')).toBe(
      'abc-123'
    );
    expect(documentIdFrom(' abc-123 ')).toBe('abc-123');
    expect(documentIdFrom('   ')).toBeUndefined();
  });
});
