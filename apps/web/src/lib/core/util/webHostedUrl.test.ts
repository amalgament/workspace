import { afterEach, expect, it, vi } from 'vitest';
import { webHostedUrl } from './webHostedUrl';

const VIDEO = '/app/web-hosted/mail-BRY6OCv5.mp4';

afterEach(() => {
  vi.unstubAllEnvs();
});

it('keeps the build-relative URL on the web, where the file is same-origin', () => {
  vi.stubEnv('DEV', false);
  expect(webHostedUrl(VIDEO)).toBe(VIDEO);
});
