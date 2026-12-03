import { type Accessor, type JSX, Show } from 'solid-js';
import { CallControlsDefaultAndPanelRow } from './CallControlsDefaultAndPanelRow';

export type CallControlsProps = {
  /** Leave / hang up — parent supplies tab switch, `leaveCall()`, etc. */
  onLeave: () => void | Promise<void>;
  onSettingsOpenChange?: (open: boolean) => void;
  compact?: boolean;
  when?: boolean | Accessor<boolean>;
  children?: JSX.Element;
};

function readWhen(when: boolean | Accessor<boolean> | undefined): boolean {
  if (when === undefined) return true;
  return typeof when === 'function' ? when() : when;
}

/** Mic / camera / screen / leave wired to `useCallContext()`. */
export function CallControls(props: CallControlsProps) {
  return (
    <Show when={readWhen(props.when)}>
      <CallControlsDefaultAndPanelRow
        compact={props.compact}
        onLeave={props.onLeave}
        onSettingsOpenChange={props.onSettingsOpenChange}
      >
        {props.children}
      </CallControlsDefaultAndPanelRow>
    </Show>
  );
}
