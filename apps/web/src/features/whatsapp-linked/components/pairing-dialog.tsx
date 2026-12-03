import { brand } from '@core/constant/brand';
import { ActionDialogShell, Button, Dialog } from '@ui';
import { For, type JSX, Match, Show, Switch } from 'solid-js';
import { match } from 'ts-pattern';
import type { PairingStep } from '../core/pairing';
import { ConnectionCode } from './connection-code';

const STEPS = [
  'Open WhatsApp on your phone',
  'Go to Settings → Linked devices',
  'Tap Link a device',
  'Point your phone at this code',
];

/** A square the size of the QR, so the dialog keeps its layout between codes. */
function CodeBox(props: { children: JSX.Element; role?: 'status' }) {
  return (
    <div
      role={props.role}
      class="flex size-56 flex-col items-center justify-center gap-3 rounded-xl border border-edge-muted text-sm text-ink-muted"
    >
      {props.children}
    </div>
  );
}

function CodeSlot(props: {
  qr: string | undefined;
  refreshing: boolean;
  expired: boolean;
  onRetry: () => void;
}) {
  return (
    <div class="flex flex-col items-center">
      <Switch
        fallback={
          <CodeBox role="status">
            {props.refreshing ? 'Refreshing code…' : 'Preparing code…'}
          </CodeBox>
        }
      >
        <Match when={props.qr}>
          {(qr) => (
            <ConnectionCode
              value={qr()}
              label="Scan this code with WhatsApp on your phone"
            />
          )}
        </Match>
        <Match when={props.expired}>
          <CodeBox>
            <p role="status">Code expired</p>
            <Button type="button" variant="primary" onClick={props.onRetry}>
              Show a new code
            </Button>
          </CodeBox>
        </Match>
      </Switch>
    </div>
  );
}

function Steps() {
  return (
    <ol class="flex flex-col gap-2 text-sm text-ink-muted">
      <For each={STEPS}>
        {(step, index) => (
          <li class="flex items-start gap-3">
            <span class="flex size-5 shrink-0 items-center justify-center rounded-full bg-hover text-xs font-medium text-ink">
              {index() + 1}
            </span>
            <span class="leading-5">{step}</span>
          </li>
        )}
      </For>
    </ol>
  );
}

/** How this device can answer WhatsApp's passkey challenge. */
export type PasskeyMode =
  | { kind: 'handoff'; desktopUrl: string }
  | { kind: 'unsupported' };

function PasskeyStep(props: { mode: PasskeyMode; onHandOff: () => void }) {
  const desktopUrl = () =>
    props.mode.kind === 'handoff' ? props.mode.desktopUrl : undefined;
  return (
    <div class="flex flex-col items-start gap-3" data-linked-passkey>
      <p class="text-sm font-medium text-ink">Confirm on your desktop</p>
      <Switch>
        <Match when={desktopUrl()}>
          {(url) => (
            <>
              <p class="text-sm text-ink-muted">
                WhatsApp asks for your phone's passkey, which only the{' '}
                {brand().name} desktop app can use. Finish this same request
                there.
              </p>
              <a
                href={url()}
                onClick={props.onHandOff}
                class="text-sm font-medium text-ink underline underline-offset-2"
              >
                Continue in {brand().name} desktop
              </a>
            </>
          )}
        </Match>
        <Match when={props.mode.kind === 'unsupported'}>
          <p role="alert" class="text-sm text-ink-muted">
            WhatsApp asks for your phone's passkey, which only the{' '}
            {brand().name} desktop app can use. Start linking again from{' '}
            {brand().name} on your computer.
          </p>
        </Match>
      </Switch>
    </div>
  );
}

function description(step: PairingStep): string {
  return match(step)
    .with(
      { kind: 'preparing' },
      { kind: 'scan' },
      { kind: 'expired' },
      () => 'Scan this code with the phone that has your WhatsApp account.'
    )
    .with(
      { kind: 'code' },
      () => 'Enter this code on the phone that has your WhatsApp account.'
    )
    .with(
      { kind: 'passkey' },
      () => 'WhatsApp wants to confirm it’s you before linking.'
    )
    .with(
      { kind: 'connected' },
      () => `Your phone linked WhatsApp to ${brand().name}.`
    )
    .with(
      { kind: 'failed' },
      { kind: 'cancelled' },
      () => 'Get a new code to try again.'
    )
    .exhaustive();
}

/**
 * Linking WhatsApp as a device. Pairing material stays inside this
 * `ph-no-capture` dialog, out of session replay.
 */
export function PairingDialog(props: {
  open: boolean;
  step: PairingStep;
  /** A code expired and its replacement is on its way. */
  refreshing: boolean;
  /** Asking for a new code failed; the last step stays up. */
  retryFailed: boolean;
  passkey: PasskeyMode;
  /** The person continued in Macro desktop; closing must not cancel. */
  onHandOff: () => void;
  onRetry: () => void;
  onCancel: () => void;
}) {
  const qr = () => (props.step.kind === 'scan' ? props.step.qr : undefined);
  const code = () => (props.step.kind === 'code' ? props.step.code : undefined);
  return (
    <Dialog
      open={props.open}
      onOpenChange={(open) => {
        if (!open) props.onCancel();
      }}
      position="center"
      class="ph-no-capture w-110"
    >
      <ActionDialogShell>
        <ActionDialogShell.Body>
          <ActionDialogShell.Header>
            <ActionDialogShell.Title>Link WhatsApp</ActionDialogShell.Title>
            <ActionDialogShell.Description>
              {description(props.step)}
            </ActionDialogShell.Description>
          </ActionDialogShell.Header>
          <Show when={props.retryFailed}>
            <p role="alert" class="text-sm text-failure-ink">
              Couldn't get a new code. Try again.
            </p>
          </Show>
          <Switch>
            <Match
              when={
                props.step.kind === 'scan' ||
                props.step.kind === 'preparing' ||
                props.step.kind === 'expired'
              }
            >
              <CodeSlot
                qr={qr()}
                refreshing={props.refreshing}
                expired={props.step.kind === 'expired'}
                onRetry={props.onRetry}
              />
              <Steps />
            </Match>
            <Match when={code()}>
              {(code) => (
                <div class="flex flex-col items-center gap-4">
                  <p class="text-sm text-ink-muted">
                    In WhatsApp, open Linked devices, tap Link with phone number
                    instead, and enter this code.
                  </p>
                  <strong class="text-2xl tracking-widest text-ink">
                    {code()}
                  </strong>
                </div>
              )}
            </Match>
            <Match when={props.step.kind === 'passkey'}>
              <PasskeyStep mode={props.passkey} onHandOff={props.onHandOff} />
            </Match>
            <Match when={props.step.kind === 'connected'}>
              <p role="status" class="text-sm text-ink-muted">
                Linked. Loading your chats…
              </p>
            </Match>
            <Match
              when={
                props.step.kind === 'failed' || props.step.kind === 'cancelled'
              }
            >
              <div class="flex flex-col items-start gap-3">
                <p role="alert" class="text-sm text-ink-muted">
                  {props.step.kind === 'cancelled'
                    ? 'Linking was cancelled.'
                    : "Linking didn't finish."}
                </p>
                <Button type="button" variant="primary" onClick={props.onRetry}>
                  Show a new code
                </Button>
              </div>
            </Match>
          </Switch>
        </ActionDialogShell.Body>
        <ActionDialogShell.Footer>
          <Button type="button" variant="ghost" onClick={props.onCancel}>
            Cancel
          </Button>
        </ActionDialogShell.Footer>
      </ActionDialogShell>
    </Dialog>
  );
}
