import { describe, expect, it } from 'vitest';
import { memberIdentity } from './team-member-identity';

const SEAT =
  'support+2f0c1d9e-5b7a-4c3d-9e1f-0a1b2c3d4e5f@support.amalgament.com';

describe('how a member is shown', () => {
  it('shows a support seat by name, never by its seat address', () => {
    for (const name of [SEAT, 'support+2f0c1d9e', 'Amalgament support']) {
      expect(memberIdentity(SEAT, name, 'Amalgament support')).toEqual({
        name: 'Amalgament support',
        email: undefined,
        support: true,
      });
    }
    expect(
      memberIdentity(SEAT.toUpperCase(), SEAT, 'Amalgament support').name
    ).toBe('Amalgament support');
  });

  it('shows anyone else by name, with their address when it differs', () => {
    expect(memberIdentity('ana@example.com', 'Ana Ruiz', 'S')).toEqual({
      name: 'Ana Ruiz',
      email: 'ana@example.com',
      support: false,
    });
    expect(
      memberIdentity('ana@example.com', 'ana@example.com', 'S').email
    ).toBeUndefined();
    expect(memberIdentity(undefined, 'Someone', 'S')).toEqual({
      name: 'Someone',
      email: undefined,
      support: false,
    });
  });

  it('does not take a lookalike address for a support seat', () => {
    for (const email of [
      'support@amalgament.com',
      'support+2f0c1d9e-5b7a-4c3d-9e1f-0a1b2c3d4e5f@support.amalgament.com.evil.example',
      'support+someone@support.amalgament.com',
      'xsupport+2f0c1d9e-5b7a-4c3d-9e1f-0a1b2c3d4e5f@support.amalgament.com',
    ]) {
      expect(memberIdentity(email, 'Name', 'S').support).toBe(false);
    }
  });
});
