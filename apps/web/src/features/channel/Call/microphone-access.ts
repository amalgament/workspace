import { callMediaErrorType } from './call-media-telemetry';

export function isMicrophoneAccessError(error: unknown): boolean {
  return callMediaErrorType(error) === 'NotAllowedError';
}
