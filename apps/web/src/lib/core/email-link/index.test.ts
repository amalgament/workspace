/** @vitest-environment jsdom */

import {
  INBOX_LIMIT_MESSAGE,
  INBOX_LIMIT_REACHED_CODE,
} from '@core/constant/inbox-limit';
import { err } from 'neverthrow';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { useAddInboxFlow } from './index';

const mocks = vi.hoisted(() => ({
  composioUnsupported: false,
  connectComposio: vi.fn(),
  initGmail: vi.fn(),
  initOutlook: vi.fn(),
  native: vi.fn<() => Promise<boolean | undefined>>(),
  isComposioLink: vi.fn<(linkId: string) => Promise<boolean>>(),
  failure: vi.fn(),
  success: vi.fn(),
}));

vi.mock('./composio', () => ({
  composioMailUnsupported: () => mocks.composioUnsupported,
  connectMailThroughComposio: mocks.connectComposio,
}));
vi.mock('./ProviderDialog', () => ({ selectEmailProvider: vi.fn() }));
vi.mock('@queries/auth', () => ({
  useInitGmailLink: () => ({ mutateAsync: mocks.initGmail }),
}));
vi.mock('@queries/auth/outlook-link', () => ({
  useInitOutlookLink: () => ({ mutateAsync: mocks.initOutlook }),
  outlookConnectsNatively: mocks.native,
}));
vi.mock('@queries/auth/user-info', () => ({
  invalidateUserInfo: vi.fn(async () => {}),
}));
vi.mock('@queries/email/composio-links', () => ({
  invalidateComposioLinks: vi.fn(),
  isComposioLink: mocks.isComposioLink,
}));
vi.mock('@queries/email/link', () => ({
  invalidateEmailLinks: vi.fn(),
  useEmailLinksQuery: () => ({ isSuccess: true, data: { links: [] } }),
}));
vi.mock('@queries/gate', () => ({ queryReadyGate: () => true }));
vi.mock('@core/auth', () => ({ updateUserAuth: vi.fn(async () => {}) }));
vi.mock('@core/component/Toast/Toast', () => ({
  toast: { failure: mocks.failure, success: mocks.success },
}));
vi.mock('@service-email/client', () => ({
  ALREADY_INITIALIZED_CODE: 'ALREADY_INITIALIZED',
  MAILBOX_IN_ANOTHER_TEAM_CODE: 'MAILBOX_IN_ANOTHER_TEAM',
  NO_GMAIL_GRANT_CODE: 'NO_GMAIL_GRANT',
  SHARED_INBOX_CONFLICT_CODE: 'SHARED_INBOX_CONFLICT',
  emailClient: {},
}));

// A start that fails keeps the test from navigating to a consent page.
const declined = () => err([{ code: 'DECLINED', message: 'declined' }]);

beforeEach(() => {
  vi.clearAllMocks();
  mocks.composioUnsupported = false;
  mocks.connectComposio.mockResolvedValue({ kind: 'closed' });
  mocks.initGmail.mockResolvedValue(declined());
  mocks.initOutlook.mockResolvedValue(declined());
  mocks.native.mockResolvedValue(true);
  mocks.isComposioLink.mockResolvedValue(false);
});

describe('add inbox routing', () => {
  it('sends Outlook to the deployment Microsoft app when it has one', async () => {
    await useAddInboxFlow()({ provider: 'OUTLOOK' });

    expect(mocks.connectComposio).not.toHaveBeenCalled();
    expect(mocks.initOutlook).toHaveBeenCalledWith(
      expect.objectContaining({ calendar: false, reconnectLinkId: undefined })
    );
  });

  it('sends Outlook through Composio when the deployment has no Microsoft app', async () => {
    mocks.native.mockResolvedValue(false);

    await useAddInboxFlow()({ provider: 'OUTLOOK' });

    expect(mocks.connectComposio).toHaveBeenCalledWith({
      provider: 'OUTLOOK',
      scopes: 'gmail',
      reconnectLinkId: undefined,
    });
    expect(mocks.initOutlook).not.toHaveBeenCalled();
  });

  it('reconnects a Composio Outlook inbox through Composio', async () => {
    mocks.isComposioLink.mockResolvedValue(true);

    await useAddInboxFlow()({
      provider: 'OUTLOOK',
      reconnectLinkId: 'composio-link',
    });

    expect(mocks.connectComposio).toHaveBeenCalledWith(
      expect.objectContaining({
        provider: 'OUTLOOK',
        reconnectLinkId: 'composio-link',
      })
    );
    expect(mocks.initOutlook).not.toHaveBeenCalled();
  });

  it('starts neither connection when the deployment cannot be asked', async () => {
    mocks.native.mockResolvedValue(undefined);

    await useAddInboxFlow()({ provider: 'OUTLOOK' });

    expect(mocks.connectComposio).not.toHaveBeenCalled();
    expect(mocks.initOutlook).not.toHaveBeenCalled();
    expect(mocks.failure).toHaveBeenCalledWith(
      'Failed to start inbox connection'
    );
  });

  it('keeps Gmail on Composio without asking about Outlook', async () => {
    await useAddInboxFlow()({ provider: 'GMAIL' });

    expect(mocks.connectComposio).toHaveBeenCalledWith({
      provider: 'GMAIL',
      scopes: 'gmail',
      reconnectLinkId: undefined,
    });
    expect(mocks.native).not.toHaveBeenCalled();
    expect(mocks.isComposioLink).not.toHaveBeenCalled();
    expect(mocks.initGmail).not.toHaveBeenCalled();
  });

  it('keeps the provider consent fallback when Composio is not configured', async () => {
    mocks.composioUnsupported = true;

    await useAddInboxFlow()({ provider: 'GMAIL' });
    await useAddInboxFlow()({ provider: 'OUTLOOK' });

    expect(mocks.connectComposio).not.toHaveBeenCalled();
    expect(mocks.native).not.toHaveBeenCalled();
    expect(mocks.initGmail).toHaveBeenCalledTimes(1);
    expect(mocks.initOutlook).toHaveBeenCalledTimes(1);
  });
});

describe('inbox limit', () => {
  it('tells the person the limit when Composio refuses a sixth inbox', async () => {
    mocks.connectComposio.mockResolvedValue({ kind: 'inbox-limit' });

    await useAddInboxFlow()({ provider: 'GMAIL' });

    expect(mocks.failure).toHaveBeenCalledWith(INBOX_LIMIT_MESSAGE);
    expect(mocks.success).not.toHaveBeenCalled();
  });

  it('tells the person the limit when a native start is refused', async () => {
    mocks.composioUnsupported = true;
    const refused = err([
      { code: INBOX_LIMIT_REACHED_CODE, message: INBOX_LIMIT_MESSAGE },
    ]);
    mocks.initGmail.mockResolvedValue(refused);
    mocks.initOutlook.mockResolvedValue(refused);

    await useAddInboxFlow()({ provider: 'GMAIL' });
    await useAddInboxFlow()({ provider: 'OUTLOOK' });

    expect(mocks.failure).toHaveBeenCalledTimes(2);
    expect(mocks.failure).toHaveBeenNthCalledWith(1, INBOX_LIMIT_MESSAGE);
    expect(mocks.failure).toHaveBeenNthCalledWith(2, INBOX_LIMIT_MESSAGE);
    expect(INBOX_LIMIT_MESSAGE).not.toMatch(/subscription/i);
  });
});
