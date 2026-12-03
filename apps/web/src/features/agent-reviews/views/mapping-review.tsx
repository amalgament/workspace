import { fireAndForget } from '@core/util/fireAndForget';
import {
  useMappedImportQuery,
  useRetryUnconfirmedMutation,
} from '@queries/import';
import { MappingPlanCard } from '../components/mapping-plan-card';
import type { Review, ReviewActions } from '../core/review';
import { createReviewController } from '../primitives/review-controller';

/**
 * A mapping review: the proposal the person approves, then its copy. Only
 * the person approves it, here, signed in as themselves; the server refuses
 * the agent, chat, API keys and tokens.
 */
export function MappingReview(props: {
  review: Extract<Review, { kind: 'mapping' }>;
  canAct: boolean;
  actions: ReviewActions;
}) {
  const controller = createReviewController(
    () => props.review,
    props.actions
  );
  const item = () => controller.record().items[0];
  // The proposal is fixed when the review is presented.
  const planId = () => props.review.items[0].draft.planId;
  const report = useMappedImportQuery(planId);
  const retry = useRetryUnconfirmedMutation();
  const alert = () =>
    controller.error() ??
    controller.validation() ??
    item()?.error ??
    (controller.stale()
      ? 'This review changed elsewhere. Reload it to see the saved mapping.'
      : undefined);
  return (
    <section aria-label={controller.record().title} class="min-w-0">
      <MappingPlanCard
        title={controller.record().title}
        report={report.data}
        status={item()?.status ?? 'pending'}
        canAct={props.canAct}
        busy={controller.busy()}
        alert={alert()}
        onReload={
          controller.error() || controller.stale()
            ? () => fireAndForget(controller.reload(), 'agent-reviews')
            : undefined
        }
        onApprove={() =>
          fireAndForget(
            controller.decide('submit', []).then(() => report.refetch()),
            'agent-reviews'
          )
        }
        onDismiss={() =>
          fireAndForget(controller.decide('dismiss', []), 'agent-reviews')
        }
        onRetryUnconfirmed={() =>
          fireAndForget(retry.mutateAsync(planId()), 'agent-reviews')
        }
      />
    </section>
  );
}
