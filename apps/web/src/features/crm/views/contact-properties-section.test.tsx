import { cleanup, render, screen } from '@solidjs/testing-library';
import { afterEach, expect, it, vi } from 'vitest';

const state = vi.hoisted(() => ({ canEdit: true }));

vi.mock('./use-crm', () => ({
  useCrmPermissions: () => ({ canEditCrm: () => state.canEdit }),
}));
vi.mock(
  '@app/features/property/side-panel/properties/EntityPropertiesSection',
  () => ({
    EntityPropertiesSection: (props: {
      entityId: string;
      entityType: string;
      canEdit: boolean;
      defaultProperties?: unknown;
    }) => (
      <span>
        {`${props.entityType} ${props.entityId} ${props.canEdit ? 'editable' : 'read-only'} ${props.defaultProperties ? 'with defaults' : 'no defaults'}`}
      </span>
    ),
  })
);

import { ContactPropertiesSection } from './contact-properties-section';

afterEach(() => {
  cleanup();
  state.canEdit = true;
});

const layout = ((content: unknown) => content) as never;

it("shows the contact's own properties, with no company defaults", () => {
  render(() => (
    <ContactPropertiesSection contactId="contact-1" renderSection={layout} />
  ));
  expect(
    screen.getByText('CONTACT contact-1 editable no defaults')
  ).toBeTruthy();
});

it('is read-only for a viewer who cannot edit the CRM', () => {
  state.canEdit = false;
  render(() => (
    <ContactPropertiesSection contactId="contact-1" renderSection={layout} />
  ));
  expect(
    screen.getByText('CONTACT contact-1 read-only no defaults')
  ).toBeTruthy();
});
