# Content

Scheduled social posts, behind the web flag `enable-content-scheduler`
(`/content`, the rail's Content entry beside Calendar). Backend:
`crates/content_scheduler`.

## The page

- Sidebar: New post; views Calendar, Queue, Drafts, Posted, Failed; Channels
  (each platform, Connected or Connect, which opens the connect flow); footer
  Connect a channel.
- Header: the view's name, Month / Week / List on Calendar, New, search.
- Opening a post or New post shows the composer as the detail pane: title,
  text, link, media (workspace document ids or links), channels with each
  one's destination, own text and character count, and the time in the
  viewer's zone. Save draft or Schedule; Cancel post and Retry where they
  apply.
- With no posts the page shows the scheduler illustration, "Plan your
  posts." and New post. Phones show the list only.

## Approval

Every post goes out of the workspace, so none is sent without its owner's
click. Scheduling makes an approval card (an inbox note linking
`/app/approvals/{id}`); the post shows "Waiting for approval" until then.
An approved post goes out at its time, once. Changing it asks again;
canceling it after approval means it never goes out. A post still not
approved an hour after its time fails as not approved.

The approval covers the exact connected account and file versions: if the
account is disconnected or replaced, or a file gets a new version, that
account shows "Needs approval again" and Retry asks again. An account whose
platform did not answer in time shows "May have posted"; the post cannot be
edited, and Retry becomes "I checked the platform, retry", for after the
person checked it is not there.

## Platforms

Facebook Page, Instagram, LinkedIn, X, Threads, TikTok, Pinterest, Google
Business Profile and Reddit, through the person's Composio connections; the
rules per platform (`ListSocialAccounts`) are in
`crates/content_scheduler/src/domain/platforms.rs`. Bluesky and Mastodon have
no Composio toolkit.

## AI and MCP

`ListSocialAccounts`, `ListScheduledPosts`, `CreateScheduledPost`,
`EditScheduledPost`, `CancelScheduledPost`, `RetryScheduledPost`. No tool
sends: a scheduled post waits for the same approval card. All of it is
behind the `enable-content-scheduler` flag: off, the tools are not listed
and refuse. Routines create
posts through an Ask AI step that calls `CreateScheduledPost`.
