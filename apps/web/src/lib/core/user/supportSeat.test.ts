import { describe, expect, it } from 'vitest';
import { supportSeatOrgId } from './supportSeat';

const ORG_A = '11111111-1111-4111-8111-111111111111';

describe('supportSeatOrgId', () => {
  it('reads the organization from a support seat address only', () => {
    expect(supportSeatOrgId(`support+${ORG_A}@support.amalgament.com`)).toBe(
      ORG_A
    );
    expect(supportSeatOrgId(`SUPPORT+${ORG_A}@Support.Amalgament.com`)).toBe(
      ORG_A
    );
    expect(supportSeatOrgId(`support+${ORG_A}@amalgament.com`)).toBeUndefined();
    expect(
      supportSeatOrgId(`support+${ORG_A}@support.amalgament.com.evil.test`)
    ).toBeUndefined();
    expect(supportSeatOrgId('someone@support.amalgament.com')).toBeUndefined();
    expect(supportSeatOrgId(undefined)).toBeUndefined();
  });
});
