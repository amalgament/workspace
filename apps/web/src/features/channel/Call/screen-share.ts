import type { Span } from '@macro-inc/observability';
import type { Room, ScreenShareCaptureOptions } from 'livekit-client';

export type ScreenShareStart = 'shared' | 'cancelled';

/** Starts sharing a screen; the browser shows its own picker. */
export async function startScreenShare(
  room: Room,
  span: Span,
  browserOptions?: ScreenShareCaptureOptions
): Promise<ScreenShareStart> {
  span.setAttr('call.media.screen_share.picker', 'browser');
  await room.localParticipant.setScreenShareEnabled(true, browserOptions);
  return 'shared';
}
