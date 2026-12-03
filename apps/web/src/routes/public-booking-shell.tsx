import type { ParentProps } from 'solid-js';

/** The scrolling page frame for public booking pages. */
export function PublicBookingShell(props: ParentProps) {
  return (
    <div class="min-h-0 flex-1 overflow-y-auto bg-page text-ink">
      {props.children}
    </div>
  );
}
