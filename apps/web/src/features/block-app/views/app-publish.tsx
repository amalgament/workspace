import { useDomainsQuery } from '@app/features/custom-domains/queries/domains';
import { t } from '@app/lib/i18n';
import { useSettingsState } from '@core/constant/SettingsState';
import { fireAndForget } from '@core/util/fireAndForget';
import { ThrownResultError } from '@core/util/result';
import {
  normalizeUserNameQueryId,
  useUserNames,
} from '@queries/auth/user-names';
import {
  publishApp,
  unpublishApp,
  useAppPublicationQuery,
  useAppVersionsQuery,
} from '@queries/storage/apps';
import type { PublicationView } from '@service-storage/app-publications';
import type { AppDetail } from '@service-storage/generated/schemas/appDetail';
import { Button, Dialog } from '@ui';
import { createMemo, createSignal, Show } from 'solid-js';
import { AppPublishCard } from '../components/app-publish-card';
import { type DeclaredAction, NOTHING } from '../core/manifest';
import {
  changedVersions,
  type PublishDraft,
  personName,
  publishAddress,
  publishBlockers,
  publishRequest,
} from '../core/publication';
import { useWritableTables } from '../queries/publication-tables';

// The server's own wording for these refusals says what to change, such as
// a version that reads contacts or a feature that is not on yet.
const SHOWN_CODES = ['invalid', 'forbidden', 'disabled', 'no_domain'];

function failureText(
  errors: readonly { code: string; message: string }[],
  fallback: string
): string {
  const shown = errors.find((error) => SHOWN_CODES.includes(error.code));
  return shown?.message || fallback;
}

/** Why the publication could not be read, in the server's words when it gave them. */
function loadFailureText(error: Error | null): string | undefined {
  if (!error) return undefined;
  const errors = error instanceof ThrownResultError ? error.errors : [];
  return failureText(errors, t('apps.publishFailed'));
}

function draftFrom(publication: PublicationView | null): PublishDraft {
  if (!publication) return { queries: [], inserts: [] };
  return {
    queries: publication.queries,
    inserts: publication.inserts,
    home: publication.home,
    indexed: publication.indexed,
  };
}

async function copyText(text: string): Promise<boolean> {
  if (!navigator.clipboard) return false;
  await navigator.clipboard.writeText(text);
  return true;
}

/**
 * The owner's Publish button in the app bar and the card it opens. Only the
 * app's current version is published; a later edit is not live until the
 * owner publishes again. The server refuses anyone but the owner.
 */
/** The version's declared actions; the generated manifest type leaves them out. */
function declaredActions(manifest: object): DeclaredAction[] {
  const actions = (manifest as { actions?: unknown }).actions;
  return Array.isArray(actions) ? (actions as DeclaredAction[]) : [];
}

export function AppPublish(props: { app: AppDetail }) {
  const publication = useAppPublicationQuery(
    () => props.app.id,
    () => true
  );
  const published = () =>
    publication.isSuccess ? (publication.data ?? undefined) : undefined;
  const [open, setOpen] = createSignal(false);

  return (
    <>
      <Button variant="secondary" size="sm" onClick={() => setOpen(true)}>
        {published() ? t('apps.published') : t('apps.publish')}
      </Button>
      <Dialog
        open={open()}
        onOpenChange={setOpen}
        position="center"
        visibleScrim
      >
        <Show when={open() && !publication.isPending}>
          <PublishCardHost
            app={props.app}
            publication={published() ?? null}
            loadError={loadFailureText(publication.error)}
            onClose={() => setOpen(false)}
          />
        </Show>
      </Dialog>
    </>
  );
}

/** The card's draft and requests; mounted each time the card opens. */
function PublishCardHost(props: {
  app: AppDetail;
  publication: PublicationView | null;
  loadError?: string;
  onClose: () => void;
}) {
  // The draft starts from what is published when the card opens and is the
  // owner's own until they publish or close.
  const [draft, setDraft] = createSignal(draftFrom(props.publication));
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string>();
  // Publishing needs a live domain; the card then links to where it is set up.
  const [needsDomain, setNeedsDomain] = createSignal(false);
  const { openSettings } = useSettingsState();
  const [confirmingUnpublish, setConfirmingUnpublish] = createSignal(false);
  const manifest = () => props.app.manifest ?? NOTHING;
  // Where a first publish puts the app, said before Publish.
  const domains = useDomainsQuery(
    () => props.app.teamId ?? '',
    () => !!props.app.teamId
  );
  const host = () =>
    publishAddress({
      hasTeam: !!props.app.teamId,
      status: domains.status,
      domains: domains.data,
      errorCodes:
        domains.error instanceof ThrownResultError
          ? domains.error.errors.map((error) => error.code)
          : [],
    });
  const writable = useWritableTables(manifest);
  // Who else changed what this publish puts live, by name, never email.
  const versions = useAppVersionsQuery(
    () => props.app.id,
    () => true
  );
  const changed = createMemo(() =>
    changedVersions(
      versions.data ?? [],
      props.app.ownerId,
      props.publication?.version,
      props.app.version
    )
  );
  const names = useUserNames({
    userIds: () => changed().map((change) => change.authorId),
  });
  const changedBy = () =>
    changed().map((change) => {
      const id = normalizeUserNameQueryId(change.authorId);
      const entry = names().find(
        (state) =>
          !!state.name && normalizeUserNameQueryId(state.name.id) === id
      );
      return {
        version: change.version,
        name: personName(entry?.name ?? undefined),
      };
    });

  async function publish() {
    setBusy(true);
    setError(undefined);
    setNeedsDomain(false);
    const result = await publishApp(props.app.id, publishRequest(draft()));
    setBusy(false);
    if (result.isErr()) {
      setError(failureText(result.error, t('apps.publishFailed')));
      setNeedsDomain(
        result.error.some((failure) => failure.code === 'no_domain')
      );
    }
  }

  async function unpublish() {
    setBusy(true);
    setError(undefined);
    const result = await unpublishApp(props.app.id);
    setBusy(false);
    setConfirmingUnpublish(false);
    if (result.isErr()) {
      setError(failureText(result.error, t('apps.unpublishFailed')));
    }
  }

  return (
    <AppPublishCard
      name={props.app.name}
      version={props.app.version}
      published={!!props.publication}
      publishedUrl={props.publication?.url}
      publishedVersion={props.publication?.version}
      publishedToInvited={props.publication?.audience === 'invite'}
      queryNames={props.app.queries.map((query) => query.name)}
      js={props.app.source.js ?? ''}
      changedBy={changedBy()}
      hasWrites={(manifest().writes ?? []).length > 0}
      blockers={publishBlockers(manifest())}
      publishAddress={host()}
      actions={declaredActions(manifest())}
      tables={writable.tables()}
      tablesPending={writable.pending()}
      tablesFailed={writable.failed()}
      draft={draft()}
      busy={busy()}
      error={error() ?? props.loadError}
      needsDomain={needsDomain()}
      onOpenDomains={() => {
        props.onClose();
        openSettings('Domains');
      }}
      confirmingUnpublish={confirmingUnpublish()}
      onDraftChange={setDraft}
      onPublish={() => fireAndForget(publish(), 'app-publish')}
      onAskUnpublish={() => setConfirmingUnpublish(true)}
      onCancelUnpublish={() => setConfirmingUnpublish(false)}
      onUnpublish={() => fireAndForget(unpublish(), 'app-unpublish')}
      onCopyLink={copyText}
      onClose={props.onClose}
    />
  );
}
