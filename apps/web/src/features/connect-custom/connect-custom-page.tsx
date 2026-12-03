import { t } from '@app/lib/i18n';
import { useIsAuthenticated } from '@core/auth';
import { LoadingBlock } from '@core/component/LoadingBlock';
import { fireAndForget } from '@core/util/fireAndForget';
import { setPostLoginRedirect } from '@core/util/postLoginRedirect';
import {
  type AuthKind,
  type ConnectionSummary,
  customConnectionsClient,
  type FieldGuide,
  type ReadPath,
  type Secrets,
  type SignInReason,
  type SignInRefusal,
  type TestOutcome,
  type WriteOperation,
} from '@service-agent-harness/custom-connections';
import { useNavigate } from '@solidjs/router';
import { Button } from '@ui';
import {
  createEffect,
  createResource,
  createSignal,
  For,
  Match,
  on,
  Show,
  Switch,
} from 'solid-js';

type SecretField = keyof Secrets;

/** A field of a login: whether it is hidden as typed, and whether it may be left empty. */
type FieldSpec = { field: SecretField; hidden: boolean; optional?: boolean };

/** The fields each login kind needs, as the server checks them. */
export const FIELDS: Record<AuthKind, FieldSpec[]> = {
  bearer: [{ field: 'token', hidden: true }],
  header: [{ field: 'headerValue', hidden: true }],
  basic: [
    { field: 'username', hidden: false },
    { field: 'password', hidden: true },
  ],
  oauth_password: [
    { field: 'username', hidden: false },
    { field: 'password', hidden: true },
    { field: 'clientId', hidden: false },
    { field: 'clientSecret', hidden: true, optional: true },
  ],
  oauth_client_credentials: [
    { field: 'clientId', hidden: false },
    { field: 'clientSecret', hidden: true },
  ],
  signing_secret: [{ field: 'signingSecret', hidden: true }],
};

/** Our own name for a field, when the AI gave none. */
function defaultLabel(field: SecretField): string {
  switch (field) {
    case 'token':
    case 'headerValue':
      return t('customConnections.fieldSecretCode');
    case 'username':
      return t('customConnections.fieldUsername');
    case 'password':
      return t('customConnections.fieldPassword');
    case 'clientId':
      return t('customConnections.fieldClientId');
    case 'clientSecret':
      return t('customConnections.fieldClientSecret');
    case 'signingSecret':
      return t('customConnections.fieldSigningSecret');
  }
}

function guideFor(
  connection: ConnectionSummary,
  field: SecretField
): FieldGuide | undefined {
  return connection.fieldGuides.find((guide) => guide.field === field);
}

// `not_confirmed` and `login_echoed` are listed until the generated client
// is regenerated from the server's OpenAPI document, which adds them to
// `TestOutcome`.
function testMessage(
  outcome: TestOutcome | 'not_confirmed' | 'login_echoed',
  name: string
): string {
  switch (outcome) {
    case 'connected':
      return t('customConnections.testConnected', { name });
    case 'refused':
      return t('customConnections.testRefused', { name });
    case 'unexpected':
      return t('customConnections.testUnexpected', { name });
    case 'not_ready':
      return t('customConnections.testNotReady');
    case 'not_confirmed':
      return t('customConnections.testNotConfirmed');
    case 'login_echoed':
      return t('customConnections.testLoginEchoed', { name });
    case 'unreachable':
    case 'not_configured':
      return t('customConnections.testUnreachable', { name });
  }
}

/** What a sign-in host's OAuth error means, in plain words. */
function signInReason(reason: SignInReason): string {
  switch (reason) {
    case 'invalid_grant':
      return t('customConnections.signInInvalidGrant');
    case 'invalid_client':
      return t('customConnections.signInInvalidClient');
    case 'invalid_scope':
      return t('customConnections.signInInvalidScope');
    case 'unauthorized_client':
      return t('customConnections.signInUnauthorizedClient');
    case 'unsupported_grant_type':
      return t('customConnections.signInUnsupportedGrantType');
    case 'invalid_request':
      return t('customConnections.signInInvalidRequest');
    case 'other':
      return t('customConnections.signInOther');
  }
}

/**
 * A refused sign-in in plain words, with the host's own error and code in
 * brackets so the app's support can look it up.
 */
function signInMessage(refusal: SignInRefusal, name: string): string {
  const detail = [refusal.reason, refusal.code].filter(Boolean).join(', ');
  return t('customConnections.signInRefused', {
    name,
    reason: signInReason(refusal.reason),
    detail,
  });
}

type Tested = {
  outcome: TestOutcome | 'login_echoed';
  signIn?: SignInRefusal | null;
};

const ALL_FIELDS: SecretField[] = [
  'token',
  'headerValue',
  'username',
  'password',
  'clientId',
  'clientSecret',
  'signingSecret',
];

/**
 * Why the server refused a login, in the page's own words: each field's
 * name as the page labels it, and lengths in characters. Undefined when the
 * failure carries no reason of the server's (a network error, a sign-in
 * that expired, a server error).
 */
export function saveRefusalReason(
  error: { code?: string; message?: string } | undefined,
  labelFor: (field: SecretField) => string
): string | undefined {
  const message = error?.message?.trim();
  if (error?.code !== 'HTTP_ERROR' || !message) return undefined;
  if (message.startsWith('HTTP error!')) return undefined;
  // The server names a field by its id: as the first word ("token is at
  // least 8 bytes"), or anywhere when the id cannot be a plain word
  // (`clientSecret`).
  let reason = message;
  const first = ALL_FIELDS.find(
    (field) => reason === field || reason.startsWith(`${field} `)
  );
  if (first) reason = labelFor(first) + reason.slice(first.length);
  for (const field of ALL_FIELDS.filter((field) => /[A-Z]/.test(field))) {
    reason = reason.replaceAll(field, labelFor(field));
  }
  reason = reason.replace(/\b(\d+) bytes\b/g, '$1 characters');
  return reason.replace(/[.\s]+$/, '');
}

/** A test's answer: why the sign-in was refused when the host said so. */
function testText(test: Tested, name: string): string {
  if (test.signIn) return signInMessage(test.signIn, name);
  return testMessage(test.outcome, name);
}

type Loaded =
  | { kind: 'ok'; connection: ConnectionSummary }
  | { kind: 'not_found' }
  | { kind: 'forbidden' }
  | { kind: 'failed' };

/**
 * Where a team owner or admin types a custom connection's login, in their
 * own session. The page shows what the connection reaches and how it signs
 * in, sends the login once, and never shows it again: after saving it only
 * says the login is saved and offers to replace it.
 */
export function ConnectCustomPage(props: { connectionId: string }) {
  const navigate = useNavigate();
  const isAuthenticated = useIsAuthenticated();

  createEffect(
    on(isAuthenticated, (authenticated) => {
      if (authenticated !== false) return;
      setPostLoginRedirect(window.location.href);
      navigate('/login', { replace: true });
    })
  );

  const [loaded, { mutate }] = createResource(
    () => (isAuthenticated() === true ? props.connectionId : undefined),
    async (id): Promise<Loaded> => {
      const result = await customConnectionsClient.get({ id });
      if (result.isOk()) return { kind: 'ok', connection: result.value };
      const code = result.error[0]?.code;
      if (code === 'NOT_FOUND') return { kind: 'not_found' };
      if (code === 'FORBIDDEN') return { kind: 'forbidden' };
      return { kind: 'failed' };
    }
  );

  return (
    <Switch fallback={<LoadingBlock />}>
      <Match when={isAuthenticated() !== true || loaded.loading}>
        <LoadingBlock />
      </Match>
      <Match when={loaded()?.kind === 'not_found'}>
        <Notice
          title={t('customConnections.notFound')}
          body={t('customConnections.notFoundBody')}
        />
      </Match>
      <Match when={loaded()?.kind === 'forbidden'}>
        <Notice
          title={t('customConnections.forbidden')}
          body={t('customConnections.forbiddenBody')}
        />
      </Match>
      <Match when={loaded()?.kind === 'failed'}>
        <Notice title={t('customConnections.loadFailed')} body="" />
      </Match>
      <Match
        when={(() => {
          const value = loaded();
          return value?.kind === 'ok' ? value.connection : undefined;
        })()}
      >
        {(connection) => (
          <LoginForm
            connection={connection()}
            onSaved={(saved) => mutate({ kind: 'ok', connection: saved })}
          />
        )}
      </Match>
    </Switch>
  );
}

function LoginForm(props: {
  connection: ConnectionSummary;
  onSaved: (connection: ConnectionSummary) => void;
}) {
  const [replacing, setReplacing] = createSignal(false);
  const [saving, setSaving] = createSignal(false);
  // The save failed: the server's reason when it gave one, else `true`.
  const [failed, setFailed] = createSignal<string | boolean>(false);
  // What the person typed, held only until it is sent.
  const labelFor = (field: SecretField) =>
    guideFor(props.connection, field)?.label ?? defaultLabel(field);
  const [values, setValues] = createSignal<
    Partial<Record<SecretField, string>>
  >({});
  const [removal, setRemoval] = createSignal<
    'idle' | 'confirming' | 'removing' | 'removed' | 'failed'
  >('idle');
  const [testing, setTesting] = createSignal(false);
  const [tested, setTested] = createSignal<Tested>();
  const fields = () => FIELDS[props.connection.authKind];

  const remove = async () => {
    setRemoval('removing');
    const result = await customConnectionsClient.delete({
      id: props.connection.id,
    });
    setRemoval(result.isOk() ? 'removed' : 'failed');
  };

  const runTest = async () => {
    setTesting(true);
    const result = await customConnectionsClient.test({
      id: props.connection.id,
    });
    setTesting(false);
    setTested(result.isOk() ? result.value : { outcome: 'unreachable' });
  };
  const editing = () => !props.connection.hasSecret || replacing();
  const complete = () =>
    fields().every(
      (spec) => spec.optional || (values()[spec.field] ?? '').length > 0
    );

  const save = async () => {
    setSaving(true);
    setFailed(false);
    const secrets: Secrets = {};
    for (const spec of fields()) {
      const value = values()[spec.field];
      if (value) secrets[spec.field] = value;
    }
    const result = await customConnectionsClient.replaceSecrets({
      id: props.connection.id,
      secrets,
      // The sign-in host the person was shown (the line above the form); the
      // server refuses the login once it has changed.
      signInHost: props.connection.tokenHost ?? props.connection.hosts[0] ?? '',
    });
    setValues({});
    setSaving(false);
    if (result.isErr()) {
      setFailed(saveRefusalReason(result.error[0], labelFor) ?? true);
      return;
    }
    setReplacing(false);
    props.onSaved(result.value);
    if (result.value.testable) await runTest();
  };

  return (
    <div class="size-full flex items-center justify-center p-8">
      <form
        class="flex w-full max-w-md flex-col gap-5"
        autocomplete="off"
        onSubmit={(event) => {
          event.preventDefault();
          if (complete() && !saving()) fireAndForget(save(), 'connect-custom');
        }}
      >
        <h1 class="text-lg font-medium text-ink">
          {t('customConnections.title', { name: props.connection.name })}
        </h1>
        <p class="text-sm text-ink-muted" data-testid="connection-host">
          {props.connection.tokenHost
            ? t('customConnections.sentToSignInHostThenDataHost', {
                signInHost: props.connection.tokenHost,
                host: props.connection.hosts[0] ?? '',
              })
            : t('customConnections.sentOnlyTo', {
                host: props.connection.hosts[0] ?? '',
              })}
        </p>
        <Show when={props.connection.authKind !== 'signing_secret'}>
          <AccessReview connection={props.connection} onSaved={props.onSaved} />
        </Show>
        <Show
          when={editing()}
          fallback={
            <div class="flex flex-col gap-3">
              <p class="text-sm font-medium text-ink">
                {t('customConnections.saved')}
              </p>
              <p class="text-sm text-ink-muted">
                {t('customConnections.savedBody', {
                  name: props.connection.name,
                })}
              </p>
              <Show when={props.connection.testable}>
                <Button
                  disabled={testing()}
                  onClick={() =>
                    fireAndForget(runTest(), 'connect-custom-test')
                  }
                >
                  {testing()
                    ? t('customConnections.testing')
                    : t('customConnections.test')}
                </Button>
              </Show>
              <Show when={tested()}>
                {(test) => (
                  <p
                    role="status"
                    class={
                      test().outcome === 'connected'
                        ? 'text-sm text-ink'
                        : 'text-sm text-failure'
                    }
                  >
                    {testText(test(), props.connection.name)}
                  </p>
                )}
              </Show>
              <Show when={tested()?.outcome === 'connected'}>
                <p class="text-sm text-ink-muted">
                  {t('customConnections.done')}
                </p>
              </Show>
              <Button
                onClick={() => {
                  setTested(undefined);
                  setReplacing(true);
                }}
              >
                {t('customConnections.replace')}
              </Button>
            </div>
          }
        >
          <p class="text-sm text-ink-muted">
            {t('customConnections.intro', { name: props.connection.name })}
          </p>
          <For each={fields()}>
            {(spec) => {
              const guide = () => guideFor(props.connection, spec.field);
              return (
                <label class="flex flex-col gap-1">
                  <span class="text-sm text-ink">
                    {guide()?.label ?? defaultLabel(spec.field)}
                    <Show when={spec.optional}>
                      <span class="text-ink-muted">
                        {' '}
                        ({t('customConnections.optional')})
                      </span>
                    </Show>
                  </span>
                  <Show when={guide()?.instructions}>
                    {(instructions) => (
                      <span class="whitespace-pre-line text-xs text-ink-muted">
                        {instructions()}
                      </span>
                    )}
                  </Show>
                  <Show when={guide()?.helpUrl}>
                    {(url) => (
                      <a
                        href={url()}
                        target="_blank"
                        rel="noopener noreferrer"
                        class="text-xs text-accent underline"
                      >
                        {t('customConnections.helpLink')}
                      </a>
                    )}
                  </Show>
                  <input
                    name={spec.field}
                    type={spec.hidden ? 'password' : 'text'}
                    autocomplete={spec.hidden ? 'new-password' : 'off'}
                    spellcheck={false}
                    value={values()[spec.field] ?? ''}
                    onInput={(event) =>
                      setValues((current) => ({
                        ...current,
                        [spec.field]: event.currentTarget.value,
                      }))
                    }
                    class="rounded-md border border-edge-muted bg-transparent px-3 py-2 text-sm text-ink"
                  />
                </label>
              );
            }}
          </For>
          <Show when={failed()}>
            {(failure) => {
              const reason = failure();
              return (
                <p class="text-sm text-failure" data-testid="save-failed">
                  {typeof reason === 'string'
                    ? t('customConnections.saveRefused', { reason })
                    : t('customConnections.saveFailed')}
                </p>
              );
            }}
          </Show>
          <div class="flex gap-2">
            <Button type="submit" disabled={!complete() || saving()}>
              {saving()
                ? t('customConnections.saving')
                : t('customConnections.save')}
            </Button>
            <Show when={replacing()}>
              <Button
                onClick={() => {
                  setValues({});
                  setReplacing(false);
                }}
              >
                {t('customConnections.cancel')}
              </Button>
            </Show>
          </div>
        </Show>
        <RemoveConnection
          name={props.connection.name}
          state={removal()}
          onStart={() => setRemoval('confirming')}
          onCancel={() => setRemoval('idle')}
          onConfirm={() => fireAndForget(remove(), 'connect-custom-remove')}
        />
      </form>
    </div>
  );
}

/**
 * What the connection may be used for, in the words the AI wrote: before a
 * person confirms, each suggestion with a box to untick (one that contacts
 * people is shown off and cannot be turned on); after, the plain list.
 */
function AccessReview(props: {
  connection: ConnectionSummary;
  onSaved: (connection: ConnectionSummary) => void;
}) {
  const reads = () => props.connection.readPaths;
  const changes = () => props.connection.operations;
  const [droppedReads, setDroppedReads] = createSignal<ReadPath[]>([]);
  const [droppedChanges, setDroppedChanges] = createSignal<WriteOperation[]>(
    []
  );
  const [confirming, setConfirming] = createSignal(false);
  const [failed, setFailed] = createSignal<'no' | 'retry' | 'not_allowed'>(
    'no'
  );
  const confirmed = () => props.connection.accessConfirmed;
  const toggle = <T,>(list: T[], item: T, keep: boolean): T[] =>
    keep ? list.filter((each) => each !== item) : [...list, item];

  const confirm = async () => {
    setConfirming(true);
    setFailed('no');
    const result = await customConnectionsClient.confirmAccess({
      id: props.connection.id,
      access: {
        readPaths: reads().filter((read) => !droppedReads().includes(read)),
        operations: changes().filter(
          (change) =>
            !change.reachesPeople && !droppedChanges().includes(change)
        ),
        // The sign-in host the person was shown; the server refuses a
        // confirmation once it has changed.
        tokenHost: props.connection.tokenHost ?? null,
      },
    });
    setConfirming(false);
    if (result.isErr()) {
      // A member who made the connection fills in its login; only an owner
      // or admin confirms what it may do.
      setFailed(
        result.error[0]?.code === 'FORBIDDEN' ? 'not_allowed' : 'retry'
      );
      return;
    }
    props.onSaved(result.value);
  };

  return (
    <section class="flex flex-col gap-3" data-testid="connection-access">
      <h2 class="text-sm font-medium text-ink">
        {t('customConnections.accessTitle', { name: props.connection.name })}
      </h2>
      <Show
        when={reads().length > 0 || changes().length > 0}
        fallback={
          <p class="text-sm text-ink-muted">
            {t('customConnections.accessNothing')}
          </p>
        }
      >
        <Show when={!confirmed()}>
          <p class="text-sm text-ink-muted">
            {t('customConnections.accessIntro')}
          </p>
        </Show>
        <Show when={reads().length > 0}>
          <p class="text-sm text-ink">{t('customConnections.accessReads')}</p>
          <ul class="flex flex-col gap-1 text-sm text-ink">
            <For each={reads()}>
              {(read) => (
                <li>
                  <Show when={!confirmed()} fallback={read.description}>
                    <label class="flex items-center gap-2">
                      <input
                        type="checkbox"
                        checked={!droppedReads().includes(read)}
                        onChange={(event) =>
                          setDroppedReads((list) =>
                            toggle(list, read, event.currentTarget.checked)
                          )
                        }
                      />
                      {read.description}
                    </label>
                  </Show>
                </li>
              )}
            </For>
          </ul>
        </Show>
        <Show when={changes().length > 0}>
          <p class="text-sm text-ink">{t('customConnections.accessChanges')}</p>
          <ul class="flex flex-col gap-1 text-sm text-ink">
            <For each={changes()}>
              {(change) => (
                <li>
                  <Show when={!confirmed()} fallback={change.description}>
                    <label class="flex items-center gap-2">
                      <input
                        type="checkbox"
                        disabled={change.reachesPeople}
                        checked={
                          !change.reachesPeople &&
                          !droppedChanges().includes(change)
                        }
                        onChange={(event) =>
                          setDroppedChanges((list) =>
                            toggle(list, change, event.currentTarget.checked)
                          )
                        }
                      />
                      {change.description}
                    </label>
                    <Show when={change.reachesPeople}>
                      <span class="block pl-6 text-xs text-ink-muted">
                        {t('customConnections.accessReachesPeople')}
                      </span>
                    </Show>
                  </Show>
                </li>
              )}
            </For>
          </ul>
        </Show>
        <Show
          when={!confirmed()}
          fallback={
            <p class="text-sm text-ink-muted">
              {t('customConnections.accessConfirmed')}
            </p>
          }
        >
          <Show when={failed() === 'retry'}>
            <p class="text-sm text-failure">
              {t('customConnections.accessConfirmFailed')}
            </p>
          </Show>
          <Show when={failed() === 'not_allowed'}>
            <p class="text-sm text-failure">
              {t('customConnections.accessConfirmNotAllowed')}
            </p>
          </Show>
          <div>
            <Button
              disabled={confirming()}
              onClick={() => fireAndForget(confirm(), 'connect-custom-access')}
            >
              {confirming()
                ? t('customConnections.accessConfirming')
                : t('customConnections.accessConfirm')}
            </Button>
          </div>
        </Show>
      </Show>
    </section>
  );
}

function RemoveConnection(props: {
  name: string;
  state: 'idle' | 'confirming' | 'removing' | 'removed' | 'failed';
  onStart: () => void;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  return (
    <div class="flex flex-col gap-2 border-t border-edge-muted pt-4">
      <Switch>
        <Match when={props.state === 'removed'}>
          <p role="status" class="text-sm text-ink">
            {t('customConnections.removed')}
          </p>
        </Match>
        <Match when={props.state === 'idle'}>
          <Button onClick={props.onStart}>
            {t('customConnections.remove')}
          </Button>
        </Match>
        <Match when={true}>
          <p class="text-sm text-ink-muted">
            {t('customConnections.removeConfirm', { name: props.name })}
          </p>
          <Show when={props.state === 'failed'}>
            <p class="text-sm text-failure">
              {t('customConnections.removeFailed')}
            </p>
          </Show>
          <div class="flex gap-2">
            <Button
              disabled={props.state === 'removing'}
              onClick={props.onConfirm}
            >
              {props.state === 'removing'
                ? t('customConnections.removing')
                : t('customConnections.removeConfirmButton')}
            </Button>
            <Button onClick={props.onCancel}>
              {t('customConnections.cancel')}
            </Button>
          </div>
        </Match>
      </Switch>
    </div>
  );
}

function Notice(props: { title: string; body: string }) {
  return (
    <div class="size-full flex items-center justify-center p-8">
      <div class="flex max-w-sm flex-col items-center gap-3 text-center">
        <h1 class="text-lg font-medium text-ink">{props.title}</h1>
        <Show when={props.body}>
          <p class="text-sm text-ink-muted">{props.body}</p>
        </Show>
      </div>
    </div>
  );
}
