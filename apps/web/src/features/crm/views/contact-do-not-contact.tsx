import { Button } from '@ui';
import { For, Show } from 'solid-js';
import { useCrmContext } from '../context/crm-context';

/**
 * Do-not-contact for an imported contact's email: blocked and unknown are
 * never emailed by anyone on the team, agents included. Only a person,
 * here, marks it OK to email or do not email; the change is recorded with
 * who and when.
 */
export function ContactDoNotContact(props: { email: string | undefined }) {
  const context = useCrmContext();
  const source = context.createDoNotContactSource?.(() => props.email);
  const setter = context.setDoNotContact?.();
  const entries = () => (source?.isSuccess ? (source.data ?? []) : []);
  const label = (state: string) =>
    state === 'allowed'
      ? 'OK to email'
      : state === 'blocked'
        ? 'Do not email'
        : 'Not known, so not emailed';
  return (
    <Show when={setter && entries().length > 0}>
      <section class="flex flex-col gap-2" aria-label="Do not contact">
        <h3 class="text-sm font-medium text-ink">Do not contact</h3>
        <For each={entries()}>
          {(entry) => (
            <div class="flex flex-wrap items-center justify-between gap-2 text-sm">
              <span class="text-ink-muted">Email: {label(entry.state)}</span>
              <Show
                when={entry.state === 'allowed'}
                fallback={
                  <Button
                    variant="secondary"
                    size="sm"
                    disabled={setter?.isPending}
                    onClick={() =>
                      props.email &&
                      setter?.mutate({
                        teamId: entry.teamId,
                        email: props.email,
                        state: 'allowed',
                      })
                    }
                  >
                    Mark OK to email
                  </Button>
                }
              >
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={setter?.isPending}
                  onClick={() =>
                    props.email &&
                    setter?.mutate({
                      teamId: entry.teamId,
                      email: props.email,
                      state: 'blocked',
                    })
                  }
                >
                  Mark do not email
                </Button>
              </Show>
            </div>
          )}
        </For>
        <p class="text-xs text-ink-muted">
          Applies to every send and invitation from the team, including agents.
          Only a team owner or admin can lift a do-not-contact block.
        </p>
      </section>
    </Show>
  );
}
