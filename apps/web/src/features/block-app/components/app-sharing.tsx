import { t } from '@app/lib/i18n';
import CaretDown from '@icon/system/regular/caret-down.svg';
import Check from '@icon/system/regular/check.svg';
import type { CollectionNode } from '@kobalte/core';
import type { AppSharing as Sharing } from '@service-storage/generated/schemas/appSharing';
import type { SharedDatabase } from '@service-storage/generated/schemas/sharedDatabase';
import { Select } from '@ui/components/Select';
import { createMemo, For, Show } from 'solid-js';
import { match } from 'ts-pattern';
import type { AppManifest } from '../core/manifest';

type Choice = { value: Sharing; label: string };

/** The sharing choices, from least to most the team may do. */
export function sharingChoices(): Choice[] {
  return [
    { value: 'private', label: t('apps.sharingPrivate') },
    { value: 'team', label: t('apps.sharingTeam') },
    { value: 'team_edit', label: t('apps.sharingTeamEdit') },
  ];
}

/** A database the app declares and the access its team needs to use it. */
export type DataNeed = {
  databaseId: string;
  name: string;
  level: 'view' | 'edit';
};

/**
 * What sharing the app with the team also shares, as the server decides
 * it: each declared database once, edit when the app writes it, view when
 * it only reads it.
 */
export function dataNeeds(manifest: AppManifest): DataNeed[] {
  const needs = new Map<string, DataNeed>();
  const add = (list: AppManifest['reads'], level: DataNeed['level']) => {
    for (const declared of list ?? []) {
      const key = declared.databaseId.toLowerCase();
      const name = declared.name || t('apps.consentUnnamed');
      const known = needs.get(key);
      if (known) known.level = level === 'edit' ? 'edit' : known.level;
      else needs.set(key, { databaseId: key, name, level });
    }
  };
  add(manifest.reads, 'view');
  add(manifest.writes, 'edit');
  return [...needs.values()];
}

function needText(need: DataNeed): string {
  return need.level === 'edit'
    ? t('apps.sharingCanEdit', { name: need.name })
    : t('apps.sharingCanView', { name: need.name });
}

function skippedText(shared: SharedDatabase): string | null {
  if (shared.outcome.kind !== 'skipped') return null;
  const name = shared.name || t('apps.consentUnnamed');
  return match(shared.outcome.reason)
    .with('not_owner', () => t('apps.sharingSkippedNotOwner', { name }))
    .with('unavailable', () => t('apps.sharingSkippedUnavailable', { name }))
    .with('failed', () => t('apps.sharingSkippedFailed', { name }))
    .exhaustive();
}

/**
 * "Waiting for <owner> to share <database>" for each database the app's
 * team still waits on its owner to share.
 */
export function waitingTexts(shared: SharedDatabase[] | undefined): string[] {
  return (shared ?? []).flatMap((data) =>
    data.outcome.kind === 'pending_owner'
      ? [
          t('apps.sharingWaiting', {
            owner: data.outcome.ownerName,
            name: data.name || t('apps.consentUnnamed'),
          }),
        ]
      : []
  );
}

/** The databases an app is waiting on, for everyone who opens it. */
export function AppDataWaiting(props: {
  shared: SharedDatabase[] | undefined;
}) {
  const lines = createMemo(() => waitingTexts(props.shared));
  return (
    <Show when={lines().length > 0}>
      <div
        role="status"
        class="flex w-full min-w-0 flex-col gap-0.5 text-xs break-words text-ink-muted"
        data-testid="app-data-waiting"
      >
        <For each={lines()}>{(line) => <p>{line}</p>}</For>
      </div>
    </Show>
  );
}

/**
 * Who besides the owner can open the app, and whether they can change it.
 * Only the owner sees it; the server refuses anyone else's change. It says
 * plainly which databases sharing the app also shares, which of them the
 * last share could not share, and that making the app private keeps them
 * shared.
 */
export function AppSharingSelect(props: {
  value: Sharing;
  saving: boolean;
  failed: boolean;
  /** The current version's manifest. */
  manifest: AppManifest;
  /** What the owner's last sharing change did to each database. */
  shared?: SharedDatabase[];
  /** Whether the owner just made the app private. */
  unshared?: boolean;
  /** How many conversations the app is shared in directly (a person's DM counts). */
  sharedChannels?: number;
  onChange: (sharing: Sharing) => void;
}) {
  const channels = () => props.sharedChannels ?? 0;
  // "Only me" would hide a share with a person or a channel, so a private
  // app shared that way says where it is shared instead.
  const triggerLabel = (choice: Choice) =>
    choice.value === 'private' && channels() > 0
      ? t('apps.sharingInConversations', { count: channels() })
      : choice.label;
  // Rebuilt only when the interface language changes, so the select keeps
  // its selection.
  const choices = createMemo(sharingChoices);
  // A database still waiting for its owner, or that could not be shared,
  // is not shared yet: it is named by the waiting or "Not shared" line, so
  // "Also shares" never claims it too.
  const notSharedYet = createMemo(
    () =>
      new Set(
        (props.shared ?? [])
          .filter(
            (data) =>
              data.outcome.kind === 'pending_owner' ||
              data.outcome.kind === 'skipped'
          )
          .map((data) => data.databaseId.toLowerCase())
      )
  );
  const needs = createMemo(() =>
    dataNeeds(props.manifest)
      .filter(
        (need) =>
          props.value === 'private' || !notSharedYet().has(need.databaseId)
      )
      .map(needText)
  );
  const skipped = createMemo(() =>
    (props.shared ?? [])
      .map(skippedText)
      .filter((text): text is string => text !== null)
  );
  const list = (items: string[]) => items.join(', ');
  return (
    // At least 16rem wide (or the whole row), so on a narrow toolbar it
    // wraps onto its own full-width row instead of squeezing its notes
    // into a column one letter wide beside the buttons.
    <div
      class="mr-auto flex min-w-[min(100%,16rem)] flex-1 flex-col gap-1"
      data-testid="app-sharing"
    >
      <div class="flex flex-wrap items-center gap-2">
        <Select<Choice>
          options={choices()}
          value={choices().find((choice) => choice.value === props.value)}
          disabled={props.saving}
          onChange={(choice) => {
            if (choice && choice.value !== props.value)
              props.onChange(choice.value);
          }}
          optionValue="value"
          optionTextValue="label"
          itemComponent={(item: { item: CollectionNode<Choice> }) => (
            <Select.Item
              item={item.item}
              class="flex items-center justify-between gap-3 rounded-md px-2 py-1.5 text-xs outline-none data-highlighted:bg-hover"
            >
              <Select.ItemLabel>{item.item.rawValue.label}</Select.ItemLabel>
              <Select.ItemIndicator>
                <Check class="size-3" />
              </Select.ItemIndicator>
            </Select.Item>
          )}
        >
          <Select.Trigger
            aria-label={t('apps.sharing')}
            class="flex h-7 min-w-0 max-w-full items-center gap-2 rounded-md border border-edge-muted px-2 text-xs font-normal text-ink"
          >
            <Select.Value<Choice>>
              {(state) => (
                <span class="truncate">
                  {triggerLabel(state.selectedOption())}
                </span>
              )}
            </Select.Value>
            <CaretDown class="size-3 shrink-0 text-ink-muted" />
          </Select.Trigger>
          <Select.Content class="max-h-72" portalScope="local">
            <Select.Listbox />
          </Select.Content>
        </Select>
        <Show when={props.value !== 'private' && channels() > 0}>
          <p
            class="min-w-0 truncate text-xs text-ink-muted"
            data-testid="app-shared-in-conversations"
          >
            {t('apps.sharingAlsoInConversations', { count: channels() })}
          </p>
        </Show>
        <Show when={props.failed}>
          <p role="alert" class="min-w-0 truncate text-xs text-ink-muted">
            {t('apps.sharingFailed')}
          </p>
        </Show>
      </div>
      <Show when={needs().length > 0}>
        <p
          class="text-xs break-words text-ink-muted"
          data-testid="app-shares-data"
        >
          {props.value === 'private'
            ? props.unshared
              ? t('apps.sharingKeepsData')
              : t('apps.sharingWouldShare', { list: list(needs()) })
            : t('apps.sharingAlsoShares', { list: list(needs()) })}
        </p>
      </Show>
      <Show when={props.value !== 'private' && skipped().length > 0}>
        <p
          class="text-xs break-words text-ink-muted"
          data-testid="app-not-shared"
        >
          {t('apps.sharingNotShared', { list: list(skipped()) })}
        </p>
      </Show>
    </div>
  );
}
