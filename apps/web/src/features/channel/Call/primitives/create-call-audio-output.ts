import type { CallState } from '../CallContext';

/** The call's audio outputs, from the browser's own device picker. */
export function createCallAudioOutput(
  call:
    | Pick<
        CallState,
        | 'activeCallId'
        | 'audioOutputDevices'
        | 'activeAudioOutputDeviceId'
        | 'switchAudioOutput'
      >
    | undefined
) {
  const browserSupported =
    typeof HTMLMediaElement !== 'undefined' &&
    'setSinkId' in HTMLMediaElement.prototype;
  const supported = () => browserSupported;
  const callId = () => call?.activeCallId() ?? null;

  const outputs = () =>
    call?.audioOutputDevices().map((device) => ({
      id: device.deviceId,
      label: device.label,
    })) ?? [];
  const selected = () => call?.activeAudioOutputDeviceId();
  async function select(id: string) {
    return call?.switchAudioOutput(id);
  }

  return { supported, callId, outputs, selected, select };
}
