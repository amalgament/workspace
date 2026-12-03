import { Show } from 'solid-js';

/** A labelled text field in the settings input style. */
export function Field(props: {
  label: string;
  value: string;
  placeholder?: string;
  hint?: string;
  error?: string;
  inputMode?: 'numeric' | 'text';
  ref?: (element: HTMLInputElement) => void;
  onInput: (value: string) => void;
  onEnter?: () => void;
}) {
  return (
    <label class="flex min-w-0 flex-col gap-1.5">
      <span class="text-xs font-medium text-ink">{props.label}</span>
      <input
        ref={props.ref}
        value={props.value}
        placeholder={props.placeholder}
        inputMode={props.inputMode}
        class="settings-input w-full"
        aria-invalid={props.error ? true : undefined}
        onInput={(event) => props.onInput(event.currentTarget.value)}
        onKeyDown={(event) => {
          if (event.key === 'Enter') props.onEnter?.();
        }}
      />
      <Show
        when={props.error}
        fallback={
          <Show when={props.hint}>
            <span class="text-xs text-ink-muted">{props.hint}</span>
          </Show>
        }
      >
        {(error) => <span class="text-xs text-failure">{error()}</span>}
      </Show>
    </label>
  );
}
