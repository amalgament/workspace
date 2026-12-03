import type { ScheduledPost, SocialAccount } from '@service-cognition/content';
import { cleanup, render, screen } from '@solidjs/testing-library';
import userEvent from '@testing-library/user-event';
import { For, type JSX, type ParentProps } from 'solid-js';
import { afterEach, expect, it, vi } from 'vitest';

const data = vi.hoisted(() => ({
  posts: [] as ScheduledPost[],
  accounts: [] as SocialAccount[],
  created: [] as unknown[],
}));

vi.mock('@queries/content/content', () => {
  const idle = () => ({ isPending: false, mutate: vi.fn() });
  return {
    useScheduledPostsQuery: () => ({
      isPending: false,
      isError: false,
      get data() {
        return data.posts;
      },
      refetch: vi.fn(),
    }),
    useSocialAccountsQuery: () => ({
      isPending: false,
      get data() {
        return data.accounts;
      },
    }),
    useCreatePostMutation: () => ({
      isPending: false,
      mutate: (body: unknown) => data.created.push(body),
    }),
    useEditPostMutation: idle,
    useCancelPostMutation: idle,
    useRetryPostMutation: idle,
    useConnectSocialAccountMutation: idle,
  };
});

// The shell's layout and the calendar grid need a real split; their own
// suites cover them. These stand-ins keep the view's composition.
vi.mock('@app/components/view-shell', () => {
  const Slot = (props: ParentProps) => <div>{props.children}</div>;
  const Item = (props: JSX.ButtonHTMLAttributes<HTMLButtonElement>) => (
    <button
      aria-label={props['aria-label']}
      aria-current={props['aria-current']}
      disabled={props.disabled}
      onClick={props.onClick}
    >
      {props.children}
    </button>
  );
  return {
    ViewShell: {
      Root: Slot,
      Aside: Slot,
      Main: Slot,
      Content: Slot,
      Detail: Slot,
    },
    ViewSidebar: {
      Root: Slot,
      Title: Slot,
      Content: Slot,
      Nav: Slot,
      Item,
      Icon: () => null,
      Footer: Slot,
    },
    CollapsibleSection: {
      Root: Slot,
      Header: Slot,
      Trigger: Slot,
      Indicator: () => null,
      Content: Slot,
    },
  };
});
vi.mock('@app/components/view-shell/ListHeader', () => ({
  ListHeader: (props: ParentProps<{ title: JSX.Element }>) => (
    <header>
      {props.title}
      {props.children}
    </header>
  ),
  ListHeaderSearch: () => null,
}));
vi.mock('@app/components/view-shell/SidebarCreateButton', () => ({
  SidebarCreateHeader: (props: { label: string; onCreate: () => void }) => (
    <button onClick={props.onCreate}>{props.label}</button>
  ),
}));
vi.mock('@app/components/view-shell/ViewCreateButton', () => ({
  ViewCreateButton: () => null,
}));
vi.mock('../components/post-calendar', () => ({
  PostCalendar: (props: { entries: { title: string }[] }) => (
    <ul aria-label="Calendar">
      <For each={props.entries}>{(entry) => <li>{entry.title}</li>}</For>
    </ul>
  ),
}));

const { ContentView } = await import('../views/content-view');

afterEach(() => {
  cleanup();
  data.posts = [];
  data.accounts = [];
  data.created = [];
});

const ACCOUNT: SocialAccount = {
  platform: 'twitter',
  label: 'X',
  app: 'twitter',
  connected: true,
  textLimit: 280,
  media: 'none',
  maxMedia: 0,
  linkInText: true,
};

function post(overrides: Partial<ScheduledPost>): ScheduledPost {
  return {
    id: 'p1',
    text: 'Open late Friday',
    media: [],
    variants: {},
    deliveries: [
      { platform: 'twitter', destination: '', status: 'pending', attempts: 0 },
    ],
    scheduledAt: '2026-12-05T18:30:00Z',
    timeZone: 'America/Denver',
    status: 'scheduled',
    approval: 'waiting',
    waitingForApproval: true,
    approvalUrl: '/app/approvals/h1',
    updatedAt: '2026-11-27T00:00:00Z',
    ...overrides,
  };
}

it('starts with the empty state, whose button opens a new post', async () => {
  data.accounts = [ACCOUNT];
  render(() => <ContentView />);
  const user = userEvent.setup();

  expect(screen.getByText('Plan your posts.')).toBeTruthy();
  const newPost = screen.getAllByRole('button', { name: 'New post' }).at(-1);
  if (!newPost) throw new Error('no New post button');
  await user.click(newPost);

  expect(screen.getByRole('region', { name: 'New post' })).toBeTruthy();
  expect(screen.getByRole('checkbox', { name: 'X' })).toBeTruthy();
});

it('shows a scheduled post waiting for its approval in the queue', async () => {
  data.accounts = [ACCOUNT];
  data.posts = [
    post({}),
    post({
      id: 'p2',
      text: 'Spring sale',
      status: 'failed',
      approval: 'approved',
      waitingForApproval: false,
    }),
  ];
  render(() => <ContentView />);
  const user = userEvent.setup();

  expect(screen.getByRole('list', { name: 'Calendar' }).textContent).toContain(
    'Open late Friday'
  );
  await user.click(screen.getByRole('button', { name: 'Queue' }));

  expect(screen.getByText('Open late Friday')).toBeTruthy();
  expect(screen.getByText('Waiting for approval')).toBeTruthy();
  expect(screen.queryByText('Spring sale')).toBeNull();

  await user.click(screen.getByRole('button', { name: 'Failed' }));
  expect(screen.getByText('Spring sale')).toBeTruthy();
});

it('opens a post with a link to its approval card', async () => {
  data.accounts = [ACCOUNT];
  data.posts = [post({})];
  render(() => <ContentView />);
  const user = userEvent.setup();

  await user.click(screen.getByRole('button', { name: 'Queue' }));
  await user.click(screen.getByText('Open late Friday'));

  expect(
    screen.getByRole('link', { name: 'Review approval' }).getAttribute('href')
  ).toBe('/app/approvals/h1');
});
