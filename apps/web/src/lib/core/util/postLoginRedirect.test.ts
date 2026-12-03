import { beforeEach, describe, expect, it } from 'vitest';
import {
  clearPostLoginRedirect,
  consumePostLoginRedirect,
  setPostLoginRedirect,
} from './postLoginRedirect';

beforeEach(() => {
  sessionStorage.clear();
});

describe('post-login destinations', () => {
  it('keeps the destination in session storage and consumes it once', () => {
    setPostLoginRedirect('/app/task/123');
    expect(sessionStorage.getItem('redirectUrl')).toBe('/app/task/123');
    expect(consumePostLoginRedirect()).toBe('/app/task/123');
    expect(consumePostLoginRedirect()).toBeNull();
  });

  it('clears destinations on explicit logout', () => {
    setPostLoginRedirect('/app/task/123');
    clearPostLoginRedirect();
    expect(consumePostLoginRedirect()).toBeNull();
  });
});
