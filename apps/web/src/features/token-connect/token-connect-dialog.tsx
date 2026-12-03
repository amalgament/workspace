import { fireAndForget } from '@core/util/fireAndForget';
import { ActionDialogShell, ApiKeyInput, Button, Dialog, Input } from '@ui';
import { createSignal, For, type JSX, Show } from 'solid-js';
import type { TokenInstructions } from './instructions';

/** What the person entered: the token, and the account when the tool needs one. */
export type TokenConnectInput = { token: string; account?: string };

/** `undefined` when connected, otherwise why not, in plain words. */
export type TokenConnectResult = string | undefined;

/**
 * Connect a tool that signs in with an API key or token: step-by-step
 * instructions for making one, the exact permissions to tick and why, and
 * the fields to paste it into. The token is handed to `onConnect` and
 * nothing else keeps it.
 */
export function TokenConnectDialog(props: {
  instructions: TokenInstructions;
  open: boolean;
  onOpenChange(open: boolean): void;
  onConnect(input: TokenConnectInput): Promise<TokenConnectResult>;
}): JSX.Element {
  return (
    <Dialog
      open={props.open}
      onOpenChange={props.onOpenChange}
      position="center"
      class="w-120"
      visibleScrim
    >
      <Show when={props.open}>
        <TokenConnectBody
          instructions={props.instructions}
          onClose={() => props.onOpenChange(false)}
          onConnect={props.onConnect}
        />
      </Show>
    </Dialog>
  );
}

function TokenConnectBody(props: {
  instructions: TokenInstructions;
  onClose(): void;
  onConnect(input: TokenConnectInput): Promise<TokenConnectResult>;
}): JSX.Element {
  const [token, setToken] = createSignal('');
  const [account, setAccount] = createSignal('');
  const [error, setError] = createSignal<string>();
  const [busy, setBusy] = createSignal(false);
  const accountValid = () => {
    const field = props.instructions.account;
    return !field || field.pattern.test(account().trim());
  };
  const ready = () => token().trim() !== '' && accountValid() && !busy();

  async function submit() {
    if (!ready()) return;
    setBusy(true);
    setError(undefined);
    try {
      const failed = await props.onConnect({
        token: token().trim(),
        account: props.instructions.account ? account().trim() : undefined,
      });
      if (failed) {
        setError(failed);
        return;
      }
      // Drop the token from memory as soon as it has been handed over.
      setToken('');
      props.onClose();
    } finally {
      setBusy(false);
    }
  }

  return (
    <div class="contents">
      <ActionDialogShell
        hideBorder
        class="max-h-[85dvh] rounded-[24px] bg-transparent"
      >
        <ActionDialogShell.Body class="space-y-4 overflow-y-auto">
          <ActionDialogShell.Header>
            <ActionDialogShell.Title>
              Connect {props.instructions.name}
            </ActionDialogShell.Title>
            <ActionDialogShell.Description>
              {props.instructions.name} connects with a{' '}
              {props.instructions.tokenLabel.toLowerCase()}, not a sign-in. Make
              one in {props.instructions.name}, then paste it here.
            </ActionDialogShell.Description>
          </ActionDialogShell.Header>

          <ol class="list-decimal space-y-1.5 pl-5 text-sm text-ink">
            <For each={props.instructions.steps}>
              {(step) => <li>{step}</li>}
            </For>
          </ol>

          <Show when={props.instructions.permissions.length > 0}>
            <section aria-labelledby="token-connect-permissions">
              <h3
                id="token-connect-permissions"
                class="mb-1.5 text-sm font-medium text-ink"
              >
                Scopes to tick, and why
              </h3>
              <ul class="space-y-1.5 rounded-2xl bg-ink/3 px-3 py-2.5">
                <For each={props.instructions.permissions}>
                  {(permission) => (
                    <li class="text-xs text-ink-muted">
                      <code class="font-mono text-ink">{permission.name}</code>
                      <span class="block">{permission.why}</span>
                    </li>
                  )}
                </For>
              </ul>
              <p class="mt-1.5 text-xs text-ink-muted">
                Read-only scopes are enough. Nothing is ever written back to{' '}
                {props.instructions.name}.
              </p>
            </section>
          </Show>

          <form
            class="space-y-3"
            onSubmit={(event) => {
              event.preventDefault();
              fireAndForget(submit(), 'token-connect.submit');
            }}
          >
            <label class="block space-y-1">
              <span class="text-sm font-medium text-ink">
                {props.instructions.tokenLabel}
              </span>
              <ApiKeyInput
                value={token()}
                onValueChange={setToken}
                aria-label={props.instructions.tokenLabel}
              />
            </label>
            <Show when={props.instructions.account}>
              {(field) => (
                <label class="block space-y-1">
                  <span class="text-sm font-medium text-ink">
                    {field().label}
                  </span>
                  <Input
                    value={account()}
                    onInput={(event) => setAccount(event.currentTarget.value)}
                    aria-label={field().label}
                    aria-invalid={account() !== '' && !accountValid()}
                    autocomplete="off"
                    spellcheck={false}
                  />
                  <span class="block text-xs text-ink-muted">
                    {field().help}
                  </span>
                </label>
              )}
            </Show>
            <p class="text-xs text-ink-muted">
              The token is sent once to our connections provider, which stores
              it encrypted to read your data. It is not saved in your workspace.
              Delete the integration in {props.instructions.name} to revoke it
              at any time.
              <Show when={props.instructions.docsUrl}>
                {(href) => (
                  <>
                    {' '}
                    <a
                      class="underline"
                      href={href()}
                      target="_blank"
                      rel="noreferrer"
                    >
                      {props.instructions.name}'s guide
                    </a>
                  </>
                )}
              </Show>
            </p>
            <Show when={error()}>
              {(message) => (
                <p role="alert" class="text-sm text-failure">
                  {message()}
                </p>
              )}
            </Show>
            <div class="flex justify-end gap-2">
              <Button
                type="button"
                variant="secondary"
                size="sm"
                onClick={() => props.onClose()}
              >
                Cancel
              </Button>
              <Button
                type="submit"
                variant="primary"
                size="sm"
                disabled={!ready()}
              >
                {busy() ? 'Connecting…' : 'Connect'}
              </Button>
            </div>
          </form>
        </ActionDialogShell.Body>
      </ActionDialogShell>
    </div>
  );
}
