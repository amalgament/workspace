import { EntityPropertiesSection } from '@app/features/property/side-panel/properties/EntityPropertiesSection';
import type { SidePanelSectionLayout } from '@components/app/side-panel/SidePanel';
import { useCrmPermissions } from './use-crm';

/**
 * A contact's own properties: the team's contact properties, such as the
 * custom fields a CRM import brought in. Unlike a company there are no
 * builtin Stage, Owner or Revenue rows. Editing follows CRM access.
 */
export function ContactPropertiesSection(props: {
  contactId: string;
  renderSection: SidePanelSectionLayout;
}) {
  const { canEditCrm } = useCrmPermissions();
  return (
    <EntityPropertiesSection
      entityId={props.contactId}
      entityType="CONTACT"
      canEdit={canEditCrm()}
      renderSection={props.renderSection}
    />
  );
}
