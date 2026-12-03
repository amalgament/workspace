import type { BackgroundEffect } from '@core/media/background-effect';
import type { CallTokenResponse } from '@service-call/client';

/** Live capture tracks acquired before joining, e.g. by a waiting room. */
export type CallPrejoinTracks = {
  microphone?: MediaStreamTrack;
  camera?: MediaStreamTrack;
};

export function stopPrejoinTracks(tracks: CallPrejoinTracks | undefined) {
  tracks?.microphone?.stop();
  tracks?.camera?.stop();
}

export type CallSessionConnectMetadata = {
  channelTitle?: string | null;
  microphoneEnabled?: boolean;
  cameraEnabled?: boolean;
  microphoneDeviceId?: string;
  cameraDeviceId?: string;
  speakerDeviceId?: string;
  backgroundEffect?: BackgroundEffect;
  /** Session-owned tracks: reuse without prompting again, or stop if unused. */
  localTracks?: CallPrejoinTracks;
  /** Reconnects and restored visits must not announce a new participant. */
  recovery?: boolean;
};

/**
 * Upstream's name, kept so its callers and tests still apply. In the browser
 * `endNativeCall: false` means the leave was not the user's own (a failed
 * join's cleanup), so the session skips its leaving sound.
 */
export type CallSessionDisconnectOptions = {
  endNativeCall?: boolean;
};

export type CallSessionController = {
  connectWithToken: (
    tokenResponse: CallTokenResponse,
    metadata?: CallSessionConnectMetadata
  ) => Promise<void>;
  disconnect: (options?: CallSessionDisconnectOptions) => Promise<void>;
};
