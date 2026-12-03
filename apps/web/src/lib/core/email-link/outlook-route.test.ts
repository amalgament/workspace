import { beforeEach, describe, expect, it, vi } from 'vitest';
import { outlookConnectRoute } from './outlook-route';

const mocks = vi.hoisted(() => ({
  native: vi.fn<() => Promise<boolean | undefined>>(),
  isComposioLink: vi.fn<(linkId: string) => Promise<boolean>>(),
}));

vi.mock('@queries/auth/outlook-link', () => ({
  outlookConnectsNatively: mocks.native,
}));
vi.mock('@queries/email/composio-links', () => ({
  isComposioLink: mocks.isComposioLink,
}));

beforeEach(() => {
  vi.clearAllMocks();
  mocks.native.mockResolvedValue(true);
  mocks.isComposioLink.mockResolvedValue(false);
});

describe('Outlook connection route', () => {
  it('uses the deployment Microsoft app for a new inbox when it has one', async () => {
    expect(await outlookConnectRoute()).toBe('native');
    expect(mocks.isComposioLink).not.toHaveBeenCalled();
  });

  it('uses Composio when the deployment has no Microsoft app', async () => {
    mocks.native.mockResolvedValue(false);
    expect(await outlookConnectRoute()).toBe('composio');
  });

  it('reconnects a Composio inbox through Composio even with a Microsoft app', async () => {
    mocks.isComposioLink.mockResolvedValue(true);
    expect(await outlookConnectRoute('composio-link')).toBe('composio');
    expect(mocks.isComposioLink).toHaveBeenCalledWith('composio-link');
    expect(mocks.native).not.toHaveBeenCalled();
  });

  it('reconnects a native inbox through the Microsoft app', async () => {
    expect(await outlookConnectRoute('native-link')).toBe('native');
  });

  it('does not guess when the deployment cannot be asked', async () => {
    mocks.native.mockResolvedValue(undefined);
    expect(await outlookConnectRoute()).toBe('unavailable');
  });
});
