import { throwOnErr } from '@core/util/result';
import { queryOptions, useMutation, useQuery } from '@tanstack/solid-query';
import type { Accessor } from 'solid-js';
import type {
  CrmQueryDependencies,
  CrmRecordDependencies,
} from './dependencies';
import { crmKeys } from './keys';

function doNotContactQueryOptions(deps: CrmRecordDependencies, email: string) {
  return queryOptions({
    queryKey: crmKeys.doNotContact(email).queryKey,
    queryFn: () =>
      throwOnErr(() => deps.storage.readDoNotContact({ emails: [email] })),
    enabled: !!email,
  });
}

/** Where the contact's email stands for do-not-contact on the team. */
export function useDoNotContactQuery(
  deps: CrmRecordDependencies,
  email: Accessor<string | undefined>
) {
  return useQuery(
    () => doNotContactQueryOptions(deps, email() ?? ''),
    () => deps.client
  );
}

/** A person marks the contact's email OK to contact, or do not contact. */
export function useSetDoNotContactMutation(deps: CrmQueryDependencies) {
  return useMutation(
    () => ({
      mutationFn: (input: {
        teamId: string;
        email: string;
        state: 'allowed' | 'blocked';
      }) =>
        throwOnErr(() =>
          deps.storage.setDoNotContact({
            teamId: input.teamId,
            kind: 'email',
            address: input.email,
            channel: 'email',
            state: input.state,
          })
        ),
      onSuccess: (_, input) => {
        deps.feedback.success(
          input.state === 'allowed'
            ? 'Marked OK to email'
            : 'Marked do not email'
        );
        return deps.client.invalidateQueries({
          queryKey: crmKeys.doNotContact(input.email).queryKey,
        });
      },
      onError: (_, input) =>
        deps.feedback.failure(
          input.state === 'allowed'
            ? "Couldn't mark them OK to email. Only a team owner or admin can lift a do-not-contact block."
            : "Couldn't change do-not-contact"
        ),
    }),
    () => deps.client
  );
}
