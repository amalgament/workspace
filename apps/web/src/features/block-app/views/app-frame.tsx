import { fireAndForget } from '@core/util/fireAndForget';
import { createEffect, createSignal, on, onCleanup } from 'solid-js';
import type { Bridge } from '../core/bridge';
import { frameError, helloPort, isLeft, rawCall } from '../core/protocol';
import {
  APP_SANDBOX,
  type AppSource,
  type AppTheme,
  hostAppTheme,
  NO_FEATURES,
  wrapperDocument,
} from '../core/srcdoc';

export const LEFT_WORKSPACE =
  'The app tried to open another page and was stopped.';

/**
 * Runs one app version and answers its bridge calls.
 *
 * The host shows a wrapper frame whose content policy refuses every URL the
 * app frame inside it could navigate to. The app's prelude sends one hello,
 * before any app code runs, carrying a private port; the wrapper relays that
 * hello alone, and every call and answer then travels on the port, so a
 * document that replaced the app's never reaches the bridge. A second hello
 * is ignored. Answers meant for an earlier version are dropped.
 */
export function AppFrame(props: {
  title: string;
  source: AppSource;
  /** Sites the version declares images from; the only network it gets. */
  imageHosts?: readonly string[];
  bridge: Bridge;
  onError: (message: string) => void;
}) {
  let frame: HTMLIFrameElement | undefined;
  let port: MessagePort | undefined;
  let left = false;

  // The workspace look, read again when the person switches light or dark.
  const [theme, setTheme] = createSignal<AppTheme>(
    hostAppTheme(document.documentElement)
  );
  const themeObserver = new MutationObserver(() => {
    const next = hostAppTheme(document.documentElement);
    if (JSON.stringify(next) !== JSON.stringify(theme())) setTheme(next);
  });
  themeObserver.observe(document.documentElement, {
    attributes: true,
    attributeFilter: ['data-theme-light', 'class', 'style'],
  });
  onCleanup(() => themeObserver.disconnect());

  const frameDocument = () =>
    wrapperDocument(props.source, theme(), props.imageHosts ?? []);

  const closePort = () => {
    port?.close();
    port = undefined;
  };

  createEffect(
    on(frameDocument, () => {
      closePort();
      left = false;
    })
  );

  const leave = () => {
    if (left) return;
    left = true;
    closePort();
    props.onError(LEFT_WORKSPACE);
  };

  const answer = (channel: MessagePort, data: unknown) => {
    if (isLeft(data)) {
      leave();
      return;
    }
    const failure = frameError(data);
    if (failure !== null) {
      props.onError(failure);
      return;
    }
    const call = rawCall(data);
    if (!call) return;
    fireAndForget(
      props.bridge.answer(call).then((response) => {
        if (port === channel) channel.postMessage(response);
      }),
      'app-bridge-call'
    );
  };

  const onMessage = (event: MessageEvent) => {
    if (!frame?.contentWindow || event.source !== frame.contentWindow) return;
    if (isLeft(event.data)) {
      leave();
      return;
    }
    if (port || left) return;
    const channel = helloPort(event.data, event.ports);
    if (!channel) return;
    port = channel;
    channel.onmessage = (message) => answer(channel, message.data);
  };
  window.addEventListener('message', onMessage);
  onCleanup(() => {
    window.removeEventListener('message', onMessage);
    closePort();
  });

  return (
    <iframe
      ref={frame}
      title={props.title}
      class="size-full border-0 bg-surface"
      data-theme-light={String(theme().light)}
      sandbox={APP_SANDBOX}
      allow={NO_FEATURES}
      referrerPolicy="no-referrer"
      srcdoc={frameDocument()}
    />
  );
}
