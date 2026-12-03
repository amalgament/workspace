import type { Span } from '@macro-inc/observability';
import type { Room } from 'livekit-client';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { startScreenShare } from '../screen-share';

function fakeRoom() {
  const localParticipant = {
    setScreenShareEnabled: vi.fn(async () => undefined),
    publishTrack: vi.fn(async () => undefined),
  };
  return { room: { localParticipant } as unknown as Room, localParticipant };
}

const span = { setAttr: vi.fn() } as unknown as Span;

beforeEach(() => vi.clearAllMocks());

describe('startScreenShare', () => {
  it('uses the browser picker', async () => {
    const { room, localParticipant } = fakeRoom();

    const options = { audio: false };

    await expect(startScreenShare(room, span, options)).resolves.toBe('shared');
    expect(localParticipant.setScreenShareEnabled).toHaveBeenCalledWith(
      true,
      options
    );
    expect(localParticipant.publishTrack).not.toHaveBeenCalled();
  });
});
