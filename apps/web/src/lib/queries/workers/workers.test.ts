import { errAsync, okAsync } from 'neverthrow';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const consent = vi.fn();

vi.mock('@service-agent-harness/workers', async (original) => ({
  ...(await original<typeof import('@service-agent-harness/workers')>()),
  workersClient: { consent: (...args: unknown[]) => consent(...args) },
}));
vi.mock('../client', () => ({
  queryClient: { setQueryData: vi.fn(), invalidateQueries: vi.fn() },
}));

const { allowWorkerVersion } = await import('./workers');

const detail = { id: 'w1', approvedUnattended: true };

function refused(refusal: string) {
  return errAsync([{ code: 'HTTP_ERROR', message: 'no', refusal }]);
}

beforeEach(() => consent.mockReset());

describe('allowWorkerVersion', () => {
  it('allows the version and approves it to run on its own', async () => {
    consent.mockReturnValue(okAsync(detail));
    const result = await allowWorkerVersion('w1', 4);
    expect(result.isOk()).toBe(true);
    expect(consent).toHaveBeenCalledOnce();
    expect(consent).toHaveBeenCalledWith({
      id: 'w1',
      version: 4,
      unattended: true,
    });
  });

  it('falls back to allowing runs only for a seat that may not approve', async () => {
    consent
      .mockReturnValueOnce(refused('forbidden'))
      .mockReturnValueOnce(okAsync({ ...detail, approvedUnattended: false }));
    const result = await allowWorkerVersion('w1', 4);
    expect(result.isOk()).toBe(true);
    expect(consent).toHaveBeenLastCalledWith({
      id: 'w1',
      version: 4,
      unattended: false,
    });
  });

  it('does not retry any other refusal', async () => {
    consent.mockReturnValue(refused('stale'));
    const result = await allowWorkerVersion('w1', 4);
    expect(result.isErr()).toBe(true);
    expect(consent).toHaveBeenCalledOnce();
  });
});

describe('workersUnavailable', async () => {
  const { workersUnavailable } = await import('@service-agent-harness/workers');

  it('reads a bare 404 as workers being off here', () => {
    expect(
      workersUnavailable([{ code: 'NOT_FOUND', message: 'x', refusal: null }])
    ).toBe(true);
  });

  it('reads a missing worker as a missing worker', () => {
    expect(
      workersUnavailable([
        { code: 'NOT_FOUND', message: 'x', refusal: 'not_found' },
      ])
    ).toBe(false);
    expect(
      workersUnavailable([{ code: 'FORBIDDEN', message: 'x', refusal: null }])
    ).toBe(false);
  });
});
