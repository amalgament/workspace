import { describe, expect, it } from 'vitest';
import { sendsOutward } from './outward-approval';

describe('sendsOutward', () => {
  it('names what leaves the workspace', () => {
    expect(sendsOutward('macro', 'SendConfirmedEmail')).toBe(true);
    expect(sendsOutward('macro', 'InviteOutsideTeamMember')).toBe(true);
    expect(sendsOutward('macro', 'AddDomainRecords')).toBe(true);
    expect(sendsOutward('gohighlevel', 'GOHIGHLEVEL_CREATE_CONTACT')).toBe(
      true
    );
    expect(sendsOutward('shopify', 'do_something')).toBe(true);
    expect(sendsOutward('custom-abc', 'get_contacts')).toBe(true);
  });

  it('leaves internal work alone and never offers Always allow on an app', () => {
    expect(sendsOutward('macro', 'CreateDocument')).toBe(false);
    expect(sendsOutward('macro', 'QueryDatabase')).toBe(false);
    expect(sendsOutward('gohighlevel', 'GOHIGHLEVEL_GET_CONTACTS')).toBe(true);
    expect(sendsOutward('github', 'github_get_or_create_label')).toBe(true);
  });
});
