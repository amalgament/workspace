import { CollapsibleSection, ViewSidebar } from '@app/components/view-shell';
import { CreateMenuItem } from '@app/components/view-shell/CreateMenuItem';
import { ViewCreateButton } from '@app/components/view-shell/ViewCreateButton';
import { t } from '@app/lib/i18n';
import BuildingsIcon from '@icon/system/regular/buildings.svg';
import ClockIcon from '@icon/system/regular/clock-counter-clockwise.svg';
import ExportIcon from '@icon/system/regular/download-simple.svg';
import GearIcon from '@icon/system/regular/gear-six.svg';
import MapPinIcon from '@icon/system/regular/map-pin.svg';
import UserIcon from '@icon/system/regular/user.svg';
import type { ProspectList } from '@queries/prospecting/prospecting';
import { Dropdown } from '@ui';
import { createSignal, For, Show } from 'solid-js';
import type { SearchKind } from '../core/lists';

/** What the main area shows: a list, the run history, or the limits. */
export type ProspectingPage =
  | { kind: 'list'; id: string }
  | { kind: 'search'; search: SearchKind }
  | { kind: 'runs' }
  | { kind: 'limits' };

/** The Prospecting app's left panel, laid out like the CRM's. */
export function ProspectingSidebar(props: {
  page: ProspectingPage | undefined;
  lists: ProspectList[];
  listsLoading: boolean;
  listsError: boolean;
  onNavigate: (page: ProspectingPage) => void;
  onExport: () => void;
  canExport: boolean;
}) {
  const [listsOpen, setListsOpen] = createSignal(true);
  const [runsOpen, setRunsOpen] = createSignal(true);
  const activeList = () =>
    props.page?.kind === 'list' ? props.page.id : undefined;
  const search = (kind: SearchKind) => () =>
    props.onNavigate({ kind: 'search', search: kind });

  return (
    <ViewSidebar.Root aria-label={t('prospecting.navigation')}>
      <header class="flex shrink-0 flex-col">
        <ViewSidebar.Header>
          <div class="flex min-w-0 items-center gap-1">
            <ViewSidebar.CloseButton class="shrink-0" />
            <ViewSidebar.Title>{t('prospecting.title')}</ViewSidebar.Title>
          </div>
        </ViewSidebar.Header>
        <ViewSidebar.Primary>
          <Dropdown placement="bottom-start">
            <Dropdown.Trigger
              as={ViewCreateButton}
              presentation="sidebar"
              aria-label={t('prospecting.newList')}
              menu
            />
            <Dropdown.Content class="w-80 max-w-[calc(100vw-2rem)]">
              <Dropdown.Group>
                <CreateMenuItem
                  icon={UserIcon}
                  title={t('prospecting.findPeople')}
                  description={t('prospecting.findPeopleDescription')}
                  onSelect={search('people')}
                />
                <CreateMenuItem
                  icon={BuildingsIcon}
                  title={t('prospecting.findCompanies')}
                  description={t('prospecting.findCompaniesDescription')}
                  onSelect={search('companies')}
                />
                <CreateMenuItem
                  icon={MapPinIcon}
                  title={t('prospecting.findLocal')}
                  description={t('prospecting.findLocalDescription')}
                  onSelect={search('local_businesses')}
                />
              </Dropdown.Group>
            </Dropdown.Content>
          </Dropdown>
        </ViewSidebar.Primary>
      </header>
      <ViewSidebar.Content>
        <CollapsibleSection.Root open={listsOpen()} onOpenChange={setListsOpen}>
          <CollapsibleSection.Trigger>
            <span>{t('prospecting.lists')}</span>
            <CollapsibleSection.Indicator />
          </CollapsibleSection.Trigger>
          <CollapsibleSection.Content>
            <ViewSidebar.Nav aria-label={t('prospecting.listsNavigation')}>
              <For each={props.lists}>
                {(list) => (
                  <ViewSidebar.Item
                    active={activeList() === list.id}
                    onClick={() =>
                      props.onNavigate({ kind: 'list', id: list.id })
                    }
                  >
                    <ViewSidebar.Icon>
                      <Show
                        when={list.kind === 'people'}
                        fallback={<BuildingsIcon class="size-4" />}
                      >
                        <UserIcon class="size-4" />
                      </Show>
                    </ViewSidebar.Icon>
                    <span class="min-w-0 flex-1 truncate">{list.name}</span>
                    <span class="text-xs tabular-nums text-ink-extra-muted">
                      {list.rows}
                    </span>
                  </ViewSidebar.Item>
                )}
              </For>
              <Show when={!props.lists.length}>
                <p class="px-3 pb-2 text-xs leading-5 text-ink-extra-muted">
                  {props.listsLoading
                    ? t('prospecting.loading')
                    : props.listsError
                      ? t('prospecting.loadFailed')
                      : t('prospecting.noListsYet')}
                </p>
              </Show>
            </ViewSidebar.Nav>
          </CollapsibleSection.Content>
        </CollapsibleSection.Root>
        <CollapsibleSection.Root open={runsOpen()} onOpenChange={setRunsOpen}>
          <CollapsibleSection.Trigger>
            <span>{t('prospecting.runs')}</span>
            <CollapsibleSection.Indicator />
          </CollapsibleSection.Trigger>
          <CollapsibleSection.Content>
            <ViewSidebar.Nav aria-label={t('prospecting.runs')}>
              <ViewSidebar.Item
                active={props.page?.kind === 'runs'}
                onClick={() => props.onNavigate({ kind: 'runs' })}
              >
                <ViewSidebar.Icon>
                  <ClockIcon class="size-4" />
                </ViewSidebar.Icon>
                <span class="truncate">{t('prospecting.runHistory')}</span>
              </ViewSidebar.Item>
            </ViewSidebar.Nav>
          </CollapsibleSection.Content>
        </CollapsibleSection.Root>
      </ViewSidebar.Content>
      <ViewSidebar.Footer>
        <ViewSidebar.Nav aria-label={t('prospecting.navigation')}>
          <ViewSidebar.Item
            onClick={props.onExport}
            disabled={!props.canExport}
          >
            <ViewSidebar.Icon>
              <ExportIcon class="size-4" />
            </ViewSidebar.Icon>
            {t('prospecting.exportCsv')}
          </ViewSidebar.Item>
          <ViewSidebar.Item
            active={props.page?.kind === 'limits'}
            onClick={() => props.onNavigate({ kind: 'limits' })}
          >
            <ViewSidebar.Icon>
              <GearIcon class="size-4" />
            </ViewSidebar.Icon>
            {t('prospecting.limitsTitle')}
          </ViewSidebar.Item>
        </ViewSidebar.Nav>
      </ViewSidebar.Footer>
    </ViewSidebar.Root>
  );
}
