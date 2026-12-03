import { fireAndForget } from '@core/util/fireAndForget';
import { ThrownResultError, thrownResultErrorHasCode } from '@core/util/result';
import {
  type Cleanup,
  createMachine,
  type MachineDef,
} from '@macro-inc/machine';
import { Telemetry } from '@macro-inc/observability';
import type { CallTokenResponse } from '@service-call/client';
import type { DisconnectReason } from 'livekit-client';
import { match } from 'ts-pattern';
import {
  type ActiveCallLookup,
  AUTO_REJOIN_DELAY_MS,
  type AutoRejoinAttempt,
  checkAutoRejoinTarget,
  checkAutoRejoinTiming,
} from './auto-rejoin';
import type { CallSessionDisconnectOptions } from './CallSessionController';
import { LK_DISCONNECT_REASON } from './livekit-loader';
import { isMicrophoneAccessError } from './microphone-access';

export const JOIN_TIMEOUT_MS = 15_000;
export const LEAVE_TIMEOUT_MS = 10_000;
const ALREADY_IN_CALL_MESSAGE =
  "You're already in another call. Leave your current call before joining a new one.";
const MICROPHONE_BLOCKED_MESSAGE =
  'Microphone access is off. Allow it in Settings to join the call.';
export type CallIdentity = { channelId: string; callId: string | null };

/** Only an explicit Start action is allowed to create a session. */
export type CallJoinIntent =
  | { kind: 'start' }
  | { kind: 'join'; callId?: string };
/** What started a join, recorded with the joined event. */
export type JoinSource =
  /** A Join control the user pressed. */
  | 'user'
  /** A `join_call` deep link: an answered ring or a notification tap. */
  | 'deep_link'
  /** Recovery after the transport dropped. */
  | 'auto_rejoin';
/** Why a leave ran, recorded with the left event. */
export type LeaveReason =
  /** The user pressed Leave in the app. */
  'user_initiated';

function sameCall(first: CallIdentity | undefined, second: CallIdentity) {
  return (
    first?.channelId === second.channelId &&
    first.callId?.toLowerCase() === second.callId?.toLowerCase()
  );
}

function deferred<T = void>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}
type Join = ReturnType<typeof deferred<void>> & {
  channelId: string;
  source: JoinSource;
  intent: CallJoinIntent;
  /** A sent Start can still allocate a session after the client times out. */
  pendingStart?: Promise<CallTokenResponse>;
  onJoin?: () => void;
};
type LeaveResult = { callEnded: boolean } | void;
type Leave = ReturnType<typeof deferred<LeaveResult>> & {
  channelId: string;
  /** The call being left, captured when the leave was requested. */
  call: CallIdentity;
  reason: LeaveReason;
  startedAt: number;
};
export type CallLifecycleState =
  | { t: 'idle' }
  | { t: 'joining'; request: Join }
  | { t: 'active'; call: CallIdentity }
  | { t: 'retry-wait'; attempt: AutoRejoinAttempt }
  | { t: 'checking'; attempt: AutoRejoinAttempt }
  | { t: 'leaving'; request: Leave }
  | {
      t: 'failed';
      channelId: string;
      intent: CallJoinIntent;
      pendingStart?: Promise<CallTokenResponse>;
      error: unknown;
    };
type Event =
  | { t: 'join'; request: Join }
  | { t: 'leave'; request: Leave }
  | { t: 'connected'; call: CallIdentity }
  | { t: 'disconnected'; retry: boolean; at: number }
  | { t: 'fail'; error: unknown }
  | { t: 'retry' | 'finish' };

const definition: MachineDef<CallLifecycleState, Event> = {
  idle: { on: (_state, event) => changeIntent(event) },
  joining: {
    on: (state, event) =>
      match(event)
        .with({ t: 'connected' }, ({ call }) => ({
          state: { t: 'active', call } as const,
        }))
        .with({ t: 'fail' }, ({ error }) => ({
          state: {
            t: 'failed',
            channelId: state.request.channelId,
            intent: state.request.intent,
            pendingStart: state.request.pendingStart,
            error,
          } as const,
        }))
        .with({ t: 'leave' }, ({ request }) => ({
          state: { t: 'leaving', request } as const,
        }))
        .otherwise(() => undefined),
  },
  active: {
    on: (state, event) =>
      match(event)
        .with({ t: 'disconnected' }, ({ retry, at }) => ({
          state: retry
            ? ({
                t: 'retry-wait',
                attempt: { ...state.call, scheduledAt: at },
              } as const)
            : ({ t: 'idle' } as const),
        }))
        .otherwise(() => changeIntent(event)),
  },
  'retry-wait': {
    on: (state, event) =>
      event.t === 'retry'
        ? { state: { t: 'checking', attempt: state.attempt } }
        : changeIntent(event),
  },
  checking: { on: (_state, event) => changeIntent(event) },
  leaving: {
    on: (_state, event) =>
      event.t === 'finish' ? changeIntent(event) : undefined,
  },
  failed: { on: (_state, event) => changeIntent(event) },
};

function changeIntent(event: Event) {
  return match(event)
    .with({ t: 'join' }, ({ request }) => ({
      state: { t: 'joining', request } as const,
    }))
    .with({ t: 'leave' }, ({ request }) => ({
      state: { t: 'leaving', request } as const,
    }))
    .with({ t: 'finish' }, () => ({ state: { t: 'idle' } as const }))
    .otherwise(() => undefined);
}

function joinFailureMessage(error: unknown) {
  if (thrownResultErrorHasCode(error, 'CONFLICT'))
    return ALREADY_IN_CALL_MESSAGE;
  if (thrownResultErrorHasCode(error, 'GONE'))
    return 'This call has ended. Start a new call to continue.';
  if (isMicrophoneAccessError(error)) return MICROPHONE_BLOCKED_MESSAGE;
  return 'Unable to join the call. Please check your connection.';
}

function shouldRejoin(reason?: DisconnectReason) {
  return match(reason)
    .with(
      LK_DISCONNECT_REASON.CLIENT_INITIATED,
      LK_DISCONNECT_REASON.DUPLICATE_IDENTITY,
      LK_DISCONNECT_REASON.PARTICIPANT_REMOVED,
      LK_DISCONNECT_REASON.ROOM_DELETED,
      LK_DISCONNECT_REASON.ROOM_CLOSED,
      () => false
    )
    .otherwise(() => true);
}

/** One coordinator per call provider; views only submit intent and observe it. */
export function createCallLifecycle(options: {
  requestToken: (callId: string) => Promise<CallTokenResponse>;
  startCall: (channelId: string) => Promise<CallTokenResponse>;
  connect: (token: CallTokenResponse, source: JoinSource) => Promise<void>;
  disconnect: (options?: CallSessionDisconnectOptions) => Promise<void>;
  leave: (channelId: string) => Promise<LeaveResult>;
  lookup: (channelId: string) => Promise<ActiveCallLookup>;
  currentCall: () => CallIdentity | undefined;
  beginJoin: (channelId: string) => void;
  rollbackJoin: () => void;
  setError: (error: string | null) => void;
  /** The join failed because the microphone is denied. */
  microphoneBlocked: () => void;
  watch: (
    call: CallIdentity,
    disconnected: (reason?: DisconnectReason) => void
  ) => Cleanup;
  onJoined: (call: CallIdentity, source: JoinSource) => void;
  onLeft: (call: CallIdentity, reason: LeaveReason) => void;
  reportError: (error: unknown) => void;
}) {
  let disposed = false;
  const pendingServerLeaves = new Set<Promise<unknown>>();
  async function leaveServer(channelId: string) {
    const pending = options.leave(channelId);
    pendingServerLeaves.add(pending);
    try {
      return await pending;
    } finally {
      pendingServerLeaves.delete(pending);
    }
  }
  const leaveListeners = new Set<(channelId: string) => void>();
  const notifyLeft = (channelId: string) => {
    for (const listener of [...leaveListeners]) {
      try {
        listener(channelId);
      } catch (error) {
        options.reportError(error);
      }
    }
  };
  const machine = createMachine<CallLifecycleState, Event>({
    initial: { t: 'idle' },
    def: definition,
    scopes: {
      idle: () => {
        options.rollbackJoin();
        options.setError(null);
      },
      joining: ({ request }, dispatch) => {
        const span = Telemetry.span('call.join');
        span.setAttr('channel.id', request.channelId);
        span.setAttr('call.join.source', request.source);
        span.setAttr('call.join.intent', request.intent.kind);
        span.setAttr('call.join.outcome', 'cancelled');
        if (request.intent.kind === 'join' && request.intent.callId) {
          span.setAttr('call.id', request.intent.callId);
        }
        let active = true;
        let settled = false;
        const fail = (error: unknown) => {
          if (!active) return;
          span.setAttr('call.join.outcome', 'failed');
          span.error(error);
          settled = true;
          request.reject(error);
          dispatch({ t: 'fail', error });
        };
        const timeout = setTimeout(
          () => fail(new Error('Connection timed out')),
          JOIN_TIMEOUT_MS
        );
        let finishDelay!: () => void;
        const delay = new Promise<void>((resolve) => {
          finishDelay = resolve;
        });
        const delayTimer = setTimeout(finishDelay, 300);
        options.beginJoin(request.channelId);
        async function connect() {
          try {
            request.onJoin?.();
            // A sent leave cannot be cancelled. Register the retry only after
            // it settles, so the old request cannot remove the new membership.
            if (pendingServerLeaves.size > 0) {
              await Promise.allSettled(pendingServerLeaves);
              if (!active) return;
            }
            // Retry a sent Start by its eventual identity, never by sending
            // another creation-capable request while its outcome is unknown.
            if (request.pendingStart) {
              const pendingStart = request.pendingStart;
              request.intent = { kind: 'join' };
              let token: CallTokenResponse | undefined;
              try {
                token = await pendingStart;
              } catch (error) {
                // A lost response is not proof that Start did not allocate.
                // Recover through the non-creating lookup below.
                options.reportError(error);
              }
              request.pendingStart = undefined;
              if (!active) return;
              if (token) {
                if (token.channelId !== request.channelId) {
                  throw new Error(
                    'Call token does not belong to the requested channel'
                  );
                }
                request.intent = { kind: 'join', callId: token.callId };
              }
            }
            // Resolve a join once, before requesting its token.
            // Recovery and retries retain this id even if the channel starts a new call.
            if (request.intent.kind === 'join' && !request.intent.callId) {
              const current = options.currentCall();
              let callId =
                current?.channelId === request.channelId
                  ? current.callId
                  : null;
              if (!callId) {
                const activeCall = await span.span('call.lookup', () =>
                  options.lookup(request.channelId)
                );
                if (!active) return;
                if (activeCall === 'unavailable') {
                  throw new Error('Unable to verify the active call');
                }
                callId = activeCall?.callId ?? null;
              }
              if (!callId) {
                throw new ThrownResultError([
                  { code: 'GONE', message: 'The call has ended' },
                ]);
              }
              request.intent = { kind: 'join', callId };
              span.setAttr('call.id', callId);
            }
            const intent = request.intent;
            let tokenRequest: Promise<CallTokenResponse>;
            if (intent.kind === 'start') {
              tokenRequest = span.span('call.token', () =>
                options.startCall(request.channelId)
              );
              request.pendingStart = tokenRequest;
            } else if (intent.callId) {
              const callId = intent.callId;
              tokenRequest = span.span('call.token', () =>
                options.requestToken(callId)
              );
            } else {
              throw new Error('Missing call identity');
            }
            const [token] = await Promise.all([tokenRequest, delay]);
            if (!active) return;
            if (token.channelId !== request.channelId) {
              throw new Error(
                'Call token does not belong to the requested channel'
              );
            }
            if (
              request.intent.kind === 'join' &&
              !sameCall(
                {
                  channelId: request.channelId,
                  callId: request.intent.callId ?? null,
                },
                { channelId: token.channelId, callId: token.callId }
              )
            ) {
              throw new Error(
                'Call token does not belong to the requested call'
              );
            }
            // Once Start allocated a session, retries are joins to that session.
            request.intent = { kind: 'join', callId: token.callId };
            span.setAttr('call.id', token.callId);
            await span.run(() => options.connect(token, request.source));
            if (!active) return;
            const call = { channelId: token.channelId, callId: token.callId };
            options.rollbackJoin();
            options.setError(null);
            settled = true;
            request.resolve();
            span.setAttr('call.join.outcome', 'connected');
            dispatch({ t: 'connected', call });
            try {
              const current = machine.getState();
              if (current.t === 'active' && sameCall(current.call, call))
                options.onJoined(call, request.source);
            } catch (error) {
              options.reportError(error);
            }
          } catch (error) {
            fail(error);
          }
        }
        fireAndForget(span.run(connect), 'channel-call');
        return () => {
          active = false;
          clearTimeout(timeout);
          clearTimeout(delayTimer);
          finishDelay();
          span.end();
          if (!settled) request.reject(new Error('Call join cancelled'));
        };
      },
      active: ({ call }, dispatch) => {
        options.setError(null);
        let active = true;
        const unwatch = options.watch(call, (reason) => {
          if (!active) return;
          const retry = shouldRejoin(reason);
          dispatch({ t: 'disconnected', retry, at: Date.now() });
          if (!retry) notifyLeft(call.channelId);
        });
        return () => {
          active = false;
          unwatch();
        };
      },
      'retry-wait': ({ attempt }, dispatch) => {
        options.setError('Call disconnected. Reconnecting…');
        const timer = setTimeout(() => {
          // The session owns this channel even if the initiating view navigates.
          // A new join or leave exits the scope and cancels the recovery.
          const refusal = checkAutoRejoinTiming({
            attempt,
            now: Date.now(),
            currentChannelId: attempt.channelId,
          });
          if (refusal) {
            options.setError(null);
            dispatch({ t: 'finish' });
            notifyLeft(attempt.channelId);
          } else dispatch({ t: 'retry' });
        }, AUTO_REJOIN_DELAY_MS);
        return () => clearTimeout(timer);
      },
      checking: ({ attempt }, dispatch) => {
        let active = true;
        async function recover() {
          let activeCall: ActiveCallLookup;
          try {
            activeCall = await options.lookup(attempt.channelId);
          } catch (error) {
            if (!active) return;
            options.reportError(error);
            activeCall = 'unavailable';
          }
          if (!active) return;
          if (
            checkAutoRejoinTiming({
              attempt,
              now: Date.now(),
              currentChannelId: attempt.channelId,
            }) ||
            checkAutoRejoinTarget({ attempt, activeCall })
          ) {
            options.setError(null);
            dispatch({ t: 'finish' });
            notifyLeft(attempt.channelId);
            return;
          }
          try {
            await startJoin(
              attempt.channelId,
              'auto_rejoin',
              undefined,
              {
                kind: 'join',
                callId: attempt.callId ?? undefined,
              }
            );
          } catch (error) {
            options.reportError(error);
          }
        }
        fireAndForget(recover(), 'channel-call');
        return () => {
          active = false;
        };
      },
      failed: ({ channelId, error }) => {
        options.rollbackJoin();
        options.setError(joinFailureMessage(error));
        if (isMicrophoneAccessError(error)) options.microphoneBlocked();
        let active = true;
        // Recovery must not keep Try again pending, or tear down a newer join.
        async function cleanUpFailedJoin() {
          try {
            // Not the user's leave: the session skips its leaving sound.
            await options.disconnect({ endNativeCall: false });
          } catch (error) {
            options.reportError(error);
          }
          if (!active || thrownResultErrorHasCode(error, 'GONE')) return;
          try {
            await leaveServer(channelId);
          } catch (error) {
            options.reportError(error);
          }
        }
        fireAndForget(cleanUpFailedJoin(), 'channel-call');
        return () => {
          active = false;
        };
      },
      leaving: ({ request }, dispatch) => {
        let active = true;
        let settled = false;
        // Leave the call surface immediately; media teardown may be slow or fail.
        notifyLeft(request.channelId);
        options.rollbackJoin();
        options.setError(null);
        const finish = (error?: unknown, result?: LeaveResult) => {
          if (!active) return;
          settled = true;
          if (error) request.reject(error);
          else request.resolve(result);
          dispatch({ t: 'finish' });
        };
        let serverLeave: Promise<LeaveResult> | undefined;
        const leaveServerOnce = () =>
          (serverLeave ??= leaveServer(request.channelId));
        const timeout = setTimeout(() => {
          // Media teardown hung, but the user still left: release the
          // membership now, so the server stops holding them in the call and
          // a later join waits for this leave instead of racing it.
          fireAndForget(leaveServerOnce(), 'channel-call');
          finish(new Error('Leaving call timed out'));
        }, LEAVE_TIMEOUT_MS);
        async function disconnect() {
          // A hangup reaches the server before media teardown: the last
          // participant's RTC departure archives the call, and a later leave
          // could no longer report that it ended.
          const releasing = leaveServerOnce();
          let result: LeaveResult;
          try {
            try {
              await options.disconnect();
              if (!active) return;
              options.onLeft(request.call, request.reason);
            } finally {
              result = await releasing;
            }
            finish(undefined, result);
          } catch (error) {
            if (active) finish(error);
            else options.reportError(error);
          }
        }
        fireAndForget(disconnect(), 'channel-call');
        return () => {
          active = false;
          clearTimeout(timeout);
          if (!settled) request.reject(new Error('Call leave cancelled'));
        };
      },
    },
  });

  /** Joins at the user's request, which lets a call they left back in. */
  function join(
    channelId: string,
    onJoin?: () => void,
    source: JoinSource = 'user',
    intent?: CallJoinIntent
  ): Promise<void> {
    return startJoin(channelId, source, onJoin, intent);
  }

  function startJoin(
    channelId: string,
    source: JoinSource,
    onJoin?: () => void,
    intent?: CallJoinIntent
  ): Promise<void> {
    if (disposed) return Promise.reject(new Error('Call lifecycle disposed'));
    const state = machine.getState();
    if (state.t === 'joining') {
      const targetId = intent?.kind === 'join' ? intent.callId : undefined;
      const pendingId =
        state.request.intent.kind === 'join'
          ? state.request.intent.callId
          : undefined;
      const sameTarget =
        !targetId || targetId.toLowerCase() === pendingId?.toLowerCase();
      return state.request.channelId === channelId && sameTarget
        ? state.request.promise
        : Promise.reject(new Error('Already joining another call'));
    }
    if (state.t === 'leaving')
      return Promise.reject(new Error('Call is still leaving'));
    if (state.t === 'active') {
      if (
        state.call.channelId === channelId &&
        intent?.kind === 'join' &&
        intent.callId &&
        !sameCall(state.call, { channelId, callId: intent.callId })
      ) {
        return Promise.reject(
          new ThrownResultError([
            { code: 'GONE', message: 'The call has ended' },
          ])
        );
      }
      try {
        onJoin?.();
        if (state.call.channelId !== channelId) {
          options.setError(ALREADY_IN_CALL_MESSAGE);
          return Promise.reject(new Error(ALREADY_IN_CALL_MESSAGE));
        }
        options.setError(null);
        return Promise.resolve();
      } catch (error) {
        return Promise.reject(error);
      }
    }
    const request: Join = {
      ...deferred(),
      channelId,
      source,
      onJoin,
      intent:
        intent ??
        (state.t === 'failed' && state.channelId === channelId
          ? state.intent
          : { kind: 'join' }),
      pendingStart:
        !intent && state.t === 'failed' && state.channelId === channelId
          ? state.pendingStart
          : undefined,
    };
    machine.dispatch({ t: 'join', request });
    return request.promise;
  }

  /** The call a leave of this channel ends, as far as the lifecycle knows. */
  function callInChannel(channelId: string): CallIdentity {
    const call = match(machine.getState())
      .with({ t: 'active' }, ({ call }) => call)
      .with({ t: 'retry-wait' }, { t: 'checking' }, ({ attempt }) => attempt)
      .with({ t: 'leaving' }, ({ request }) => request.call)
      .otherwise(() => options.currentCall());
    return {
      channelId,
      callId: call?.channelId === channelId ? call.callId : null,
    };
  }

  /** Leaves at the user's request: the call is over for this user. */
  function leave(channelId: string): Promise<LeaveResult> {
    if (disposed) return Promise.reject(new Error('Call lifecycle disposed'));
    const call = callInChannel(channelId);
    const state = machine.getState();
    if (state.t === 'leaving') {
      // Timers can freeze in a suspended tab. A resumed tap must be able
      // to replace a stale leave even before its timeout callback runs.
      const elapsed = Date.now() - state.request.startedAt;
      if (elapsed >= 0 && elapsed < LEAVE_TIMEOUT_MS)
        return state.request.promise;
      machine.dispatch({ t: 'finish' });
    }
    const request: Leave = {
      ...deferred<LeaveResult>(),
      channelId: call.channelId,
      call,
      reason: 'user_initiated',
      startedAt: Date.now(),
    };
    machine.dispatch({ t: 'leave', request });
    return request.promise;
  }

  return {
    join,
    leave,
    getState: machine.getState,
    subscribe: machine.subscribe,
    onLeave: (listener: (channelId: string) => void) => {
      leaveListeners.add(listener);
      return () => {
        leaveListeners.delete(listener);
      };
    },
    dispose: () => {
      disposed = true;
      machine.dispose();
      leaveListeners.clear();
    },
  };
}
