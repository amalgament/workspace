import { t } from '@app/lib/i18n';
import XIcon from '@icon/system/regular/x.svg';
import type {
  PostContent,
  PostTarget,
  ScheduledPost,
  SocialAccount,
  SocialPlatform,
} from '@service-cognition/content';
import { Button, Checkbox, cn, TextField } from '@ui';
import { For, Show } from 'solid-js';
import { createStore } from 'solid-js/store';
import { documentIdFrom, textLength } from '../core/posts';
import { postStateLabel } from './post-row';

/** What the composer saves. */
export type ComposerSave = {
  content: PostContent;
  targets: PostTarget[];
  scheduledAt: string | undefined;
  schedule: boolean;
};

type Draft = {
  title: string;
  text: string;
  link: string;
  media: string;
  /** Selected platforms, with where on each. */
  targets: { platform: SocialPlatform; destination: string }[];
  variants: Partial<Record<SocialPlatform, string>>;
  /** `YYYY-MM-DDTHH:mm`, local to the viewer. */
  time: string;
};

/** A UTC instant as the value of a `datetime-local` field, in local time. */
function localInputValue(iso: string | undefined): string {
  if (!iso) return '';
  const date = new Date(iso);
  const offset = date.getTimezoneOffset() * 60_000;
  return new Date(date.getTime() - offset).toISOString().slice(0, 16);
}

function draftFrom(post: ScheduledPost | undefined): Draft {
  return {
    title: post?.title ?? '',
    text: post?.text ?? '',
    link: post?.link ?? '',
    media: post?.media.map((file) => file.documentId).join('\n') ?? '',
    targets:
      post?.deliveries.map((delivery) => ({
        platform: delivery.platform,
        destination: delivery.destination,
      })) ?? [],
    variants: { ...post?.variants },
    time: localInputValue(post?.scheduledAt),
  };
}

function saveFrom(draft: Draft, schedule: boolean): ComposerSave {
  const media = draft.media
    .split('\n')
    .map(documentIdFrom)
    .filter((id): id is string => id !== undefined)
    .map((documentId) => ({ documentId }));
  const variants: Partial<Record<SocialPlatform, string>> = {};
  for (const target of draft.targets) {
    const text = draft.variants[target.platform];
    if (text?.trim()) variants[target.platform] = text;
  }
  return {
    content: {
      title: draft.title.trim() || undefined,
      text: draft.text,
      link: draft.link.trim() || undefined,
      media,
      variants,
    },
    targets: draft.targets.map((target) => ({
      platform: target.platform,
      destination: target.destination.trim(),
    })),
    scheduledAt: draft.time ? new Date(draft.time).toISOString() : undefined,
    schedule,
  };
}

/**
 * Write or change a post: its words, link and media, the channels it goes
 * to with per-channel text and limits, and its time. Opened as the view's
 * detail pane.
 */
export function PostComposer(props: {
  post: ScheduledPost | undefined;
  accounts: readonly SocialAccount[];
  timeZone: string;
  pending: boolean;
  error: string | undefined;
  onSave: (save: ComposerSave) => void;
  onCancelPost: () => void;
  /** `checked`: the person checked the platform for an unknown outcome. */
  onRetry: (checked: boolean) => void;
  onClose: () => void;
}) {
  const [draft, setDraft] = createStore<Draft>(draftFrom(props.post));
  // An account may already have it: it is neither edited nor sent again
  // until the person checks the platform.
  const unknownOutcome = () =>
    props.post?.deliveries.some((delivery) => delivery.status === 'unknown') ??
    false;
  const cancelable = () =>
    props.post !== undefined &&
    ['draft', 'scheduled', 'failed'].includes(props.post.status);
  const editable = () =>
    props.post === undefined ||
    (['draft', 'scheduled', 'failed'].includes(props.post.status) &&
      !unknownOutcome());

  const selected = (platform: SocialPlatform) =>
    draft.targets.some((target) => target.platform === platform);

  const toggle = (platform: SocialPlatform, on: boolean) => {
    if (on) {
      setDraft('targets', (targets) => [
        ...targets,
        { platform, destination: '' },
      ]);
      return;
    }
    setDraft('targets', (targets) =>
      targets.filter((target) => target.platform !== platform)
    );
  };

  const account = (platform: SocialPlatform) =>
    props.accounts.find((candidate) => candidate.platform === platform);

  return (
    <section
      aria-label={
        props.post ? t('content.composerEdit') : t('content.composerNew')
      }
      class="flex size-full min-h-0 flex-col"
    >
      <header class="flex shrink-0 items-center gap-2 px-4 py-3">
        <h2 class="min-w-0 flex-1 truncate text-sm font-semibold text-ink">
          {props.post ? t('content.composerEdit') : t('content.composerNew')}
        </h2>
        <Show when={props.post}>
          {(post) => (
            <span class="shrink-0 text-xs text-ink-muted">
              {postStateLabel(post())}
            </span>
          )}
        </Show>
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={t('content.close')}
          onClick={props.onClose}
        >
          <XIcon class="size-4" />
        </Button>
      </header>

      <div class="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto px-4 pb-4">
        <Show when={props.post?.waitingForApproval && props.post.approvalUrl}>
          {(url) => (
            <a class="text-sm text-ink underline" href={url()}>
              {t('content.openApproval')}
            </a>
          )}
        </Show>

        <TextField
          value={draft.title}
          onChange={(value) => setDraft('title', value)}
          disabled={!editable()}
        >
          <TextField.Label>{t('content.fieldTitle')}</TextField.Label>
          <TextField.Input />
          <TextField.Description>
            {t('content.fieldTitleHint')}
          </TextField.Description>
        </TextField>

        <TextField
          value={draft.text}
          onChange={(value) => setDraft('text', value)}
          disabled={!editable()}
        >
          <TextField.Label>{t('content.fieldText')}</TextField.Label>
          <TextField.TextArea rows={5} />
        </TextField>

        <TextField
          value={draft.link}
          onChange={(value) => setDraft('link', value)}
          disabled={!editable()}
        >
          <TextField.Label>{t('content.fieldLink')}</TextField.Label>
          <TextField.Input type="url" />
        </TextField>

        <TextField
          value={draft.media}
          onChange={(value) => setDraft('media', value)}
          disabled={!editable()}
        >
          <TextField.Label>{t('content.fieldMedia')}</TextField.Label>
          <TextField.TextArea rows={2} />
          <TextField.Description>
            {t('content.fieldMediaHint')}
          </TextField.Description>
        </TextField>

        <fieldset class="flex flex-col gap-2" disabled={!editable()}>
          <legend class="mb-1 text-sm font-medium text-ink">
            {t('content.fieldChannels')}
          </legend>
          <For each={props.accounts}>
            {(item) => (
              <div class="flex flex-col gap-2">
                <Checkbox
                  class="flex items-center gap-3 text-sm"
                  checked={selected(item.platform)}
                  disabled={!item.connected && !selected(item.platform)}
                  onChange={(on: boolean) => toggle(item.platform, on)}
                >
                  <Checkbox.Control />
                  <Checkbox.Label>{item.label}</Checkbox.Label>
                  <Show when={!item.connected}>
                    <span class="text-xs text-ink-muted">
                      {t('content.notConnected')}
                    </span>
                  </Show>
                </Checkbox>
                <Show when={selected(item.platform)}>
                  <ChannelFields
                    account={item}
                    draft={draft}
                    onDestination={(value) =>
                      setDraft(
                        'targets',
                        (target) => target.platform === item.platform,
                        'destination',
                        value
                      )
                    }
                    onVariant={(value) =>
                      setDraft('variants', item.platform, value)
                    }
                  />
                </Show>
              </div>
            )}
          </For>
        </fieldset>

        <TextField
          value={draft.time}
          onChange={(value) => setDraft('time', value)}
          disabled={!editable()}
        >
          <TextField.Label>{t('content.fieldTime')}</TextField.Label>
          <TextField.Input type="datetime-local" />
          <TextField.Description>
            {t('content.fieldTimeZone', { zone: props.timeZone })}
          </TextField.Description>
        </TextField>

        <Show when={props.post}>
          {(post) => (
            <ul class="flex flex-col gap-1 text-xs text-ink-muted">
              <For each={post().deliveries}>
                {(delivery) => (
                  <li>
                    {account(delivery.platform)?.label ?? delivery.platform}:{' '}
                    <span
                      class={cn(
                        (delivery.status === 'failed' ||
                          delivery.status === 'unknown' ||
                          delivery.status === 'needs_approval') &&
                          'text-failure'
                      )}
                    >
                      {deliveryLabel(delivery.status, delivery.error)}
                    </span>
                  </li>
                )}
              </For>
            </ul>
          )}
        </Show>

        <Show when={props.post?.error ?? props.error}>
          {(message) => (
            <p role="alert" class="text-sm text-failure">
              {message()}
            </p>
          )}
        </Show>

        <p class="text-xs text-ink-muted">{t('content.approvalNote')}</p>
      </div>

      <footer class="flex shrink-0 flex-wrap items-center justify-end gap-2 border-t border-edge-frame px-4 py-3">
        <Show when={props.post && props.post.status === 'failed'}>
          <Show
            when={unknownOutcome()}
            fallback={
              <Button
                variant="secondary"
                size="md"
                disabled={props.pending}
                onClick={() => props.onRetry(false)}
              >
                {t('content.retryPost')}
              </Button>
            }
          >
            <p class="text-xs text-ink-muted">{t('content.retryCheckedNote')}</p>
            <Button
              variant="secondary"
              size="md"
              disabled={props.pending}
              onClick={() => props.onRetry(true)}
            >
              {t('content.retryCheckedPost')}
            </Button>
          </Show>
        </Show>
        <Show when={props.post && cancelable()}>
          <Button
            variant="ghost"
            size="md"
            disabled={props.pending}
            onClick={props.onCancelPost}
          >
            {t('content.cancelPost')}
          </Button>
        </Show>
        <Show when={editable()}>
          <Button
            variant="secondary"
            size="md"
            disabled={props.pending}
            onClick={() => props.onSave(saveFrom(draft, false))}
          >
            {t('content.saveDraft')}
          </Button>
          <Button
            variant="primary"
            size="md"
            disabled={props.pending}
            onClick={() => props.onSave(saveFrom(draft, true))}
          >
            {t('content.schedule')}
          </Button>
        </Show>
      </footer>
    </section>
  );
}

function deliveryLabel(
  status: ScheduledPost['deliveries'][number]['status'],
  error: ScheduledPost['deliveries'][number]['error']
): string {
  const reason = error?.message ?? '';
  switch (status) {
    case 'posted':
      return t('content.deliveryPosted');
    case 'failed':
      return t('content.deliveryFailed', { reason });
    case 'unknown':
      return t('content.deliveryUnknown', { reason });
    case 'needs_approval':
      return t('content.deliveryNeedsApproval', { reason });
    case 'sending':
      return t('content.deliverySending');
    default:
      return t('content.deliveryPending');
  }
}

/** One selected channel's destination, its own text, and its character count. */
function ChannelFields(props: {
  account: SocialAccount;
  draft: Draft;
  onDestination: (value: string) => void;
  onVariant: (value: string) => void;
}) {
  const platform = () => props.account.platform;
  const destination = () =>
    props.draft.targets.find((target) => target.platform === platform())
      ?.destination ?? '';
  const text = () => props.draft.variants[platform()] || props.draft.text;
  const length = () =>
    textLength(props.account, text(), props.draft.link || undefined);
  const over = () => length() > props.account.textLimit;

  return (
    <div class="ml-7 flex flex-col gap-2">
      <Show when={props.account.destination}>
        {(described) => (
          <TextField value={destination()} onChange={props.onDestination}>
            <TextField.Label>
              {t('content.fieldDestination', { platform: props.account.label })}
            </TextField.Label>
            <TextField.Input placeholder={described()} />
          </TextField>
        )}
      </Show>
      <TextField
        value={props.draft.variants[platform()] ?? ''}
        onChange={props.onVariant}
      >
        <TextField.Label>
          {t('content.fieldVariant', { platform: props.account.label })}
        </TextField.Label>
        <TextField.TextArea rows={2} />
      </TextField>
      <span class={cn('text-xs text-ink-muted', over() && 'text-failure')}>
        {t('content.characters', {
          used: length(),
          limit: props.account.textLimit,
        })}
      </span>
    </div>
  );
}
