import { throwOnErr } from '@core/util/result';
import type { QueryAccount } from '@queries/auth/account-scope';
import { useQueryAccount } from '@queries/auth/use-query-account';
import { queryClient } from '@queries/client';
import { connectPipedreamApp } from '@queries/pipedream-connectors';
import {
  contentClient,
  type NewPost,
  type PostChange,
} from '@service-cognition/content';
import { queryOptions, useMutation, useQuery } from '@tanstack/solid-query';
import { contentKeys } from './keys';

export type {
  NewPost,
  PostChange,
  PostStatus,
  ScheduledPost,
  SocialAccount,
  SocialPlatform,
} from '@service-cognition/content';

function accountsQueryOptions(account: QueryAccount | undefined) {
  return queryOptions({
    queryKey: contentKeys.accounts(account?.userId, account?.session).queryKey,
    queryFn: () => throwOnErr(() => contentClient.accounts()),
    enabled: account !== undefined,
    throwOnError: false,
  });
}

/** A scheduled post changes on the server (approved, posted, failed). */
const POSTS_REFRESH_MS = 30_000;

function postsQueryOptions(account: QueryAccount | undefined) {
  return queryOptions({
    queryKey: contentKeys.posts(account?.userId, account?.session).queryKey,
    queryFn: () => throwOnErr(() => contentClient.posts({})),
    enabled: account !== undefined,
    throwOnError: false,
    refetchInterval: POSTS_REFRESH_MS,
    reconcile: 'id',
  });
}

/** Every platform and whether the viewer connected it. */
export function useSocialAccountsQuery() {
  const account = useQueryAccount();
  return useQuery(() => accountsQueryOptions(account()));
}

/** The viewer's posts, refreshed every half minute while open. */
export function useScheduledPostsQuery() {
  const account = useQueryAccount();
  return useQuery(() => postsQueryOptions(account()));
}

function invalidatePosts() {
  return queryClient.invalidateQueries({ queryKey: contentKeys.posts._def });
}

export function useCreatePostMutation() {
  return useMutation(() => ({
    gcTime: 0,
    mutationFn: (body: NewPost) => throwOnErr(() => contentClient.create(body)),
    onSettled: invalidatePosts,
  }));
}

export function useEditPostMutation() {
  return useMutation(() => ({
    gcTime: 0,
    mutationFn: (vars: { id: string; change: PostChange }) =>
      throwOnErr(() => contentClient.edit(vars.id, vars.change)),
    onSettled: invalidatePosts,
  }));
}

export function useCancelPostMutation() {
  return useMutation(() => ({
    gcTime: 0,
    mutationFn: (vars: { id: string }) =>
      throwOnErr(() => contentClient.cancel(vars.id)),
    onSettled: invalidatePosts,
  }));
}

export function useRetryPostMutation() {
  return useMutation(() => ({
    gcTime: 0,
    mutationFn: (vars: { id: string; checkedPlatform?: boolean }) =>
      throwOnErr(() => contentClient.retry(vars.id, vars.checkedPlatform)),
    onSettled: invalidatePosts,
  }));
}

/**
 * Connect a platform's app (the shared connect flow), then reread which
 * platforms are connected.
 */
export function useConnectSocialAccountMutation() {
  return useMutation(() => ({
    gcTime: 0,
    mutationFn: (vars: { app: string; label: string }) =>
      connectPipedreamApp({ appSlug: vars.app, serverName: vars.label }),
    onSettled: () =>
      queryClient.invalidateQueries({ queryKey: contentKeys.accounts._def }),
  }));
}
