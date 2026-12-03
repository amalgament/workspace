import { t } from '@app/lib/i18n';
import { pendingWebUpdate } from '@core/util/reloadForNewerBuild';
import { type Accessor, createMemo } from 'solid-js';

/** An update this app can apply now, as the rail's update button offers it. */
export type AppUpdate = {
  /** Stable per update, so dismissing one doesn't hide the next. */
  id: string;
  title: string;
  description: string;
  actionLabel: string;
  apply: () => void;
};

type UpdateCopy = Pick<AppUpdate, 'title' | 'description' | 'actionLabel'>;

/**
 * What the popover says for each kind of update. Getters, so the
 * copy follows the interface language; `useAppUpdate` spreads them inside its
 * memo, which re-runs when the language changes.
 */
const UPDATE_COPY = {
  web: {
    get title() {
      return t('nav.updateNewVersionTitle');
    },
    get description() {
      return t('nav.updateWebDescription');
    },
    get actionLabel() {
      return t('nav.updateReload');
    },
  },
  webFailedLoad: {
    get title() {
      return t('nav.updateNewVersionTitle');
    },
    get description() {
      return t('nav.updateWebFailedLoadDescription');
    },
    get actionLabel() {
      return t('nav.updateReload');
    },
  },
} satisfies Record<string, UpdateCopy>;

/** The bundle build this page booted, from index.html. */
function runningBuild(): string {
  return (
    document
      .querySelector<HTMLMetaElement>('meta[name="macro-bundle-build"]')
      ?.getAttribute('content') ?? ''
  );
}

/** The newer web build ready to reload into, if any. */
export function useAppUpdate(): Accessor<AppUpdate | undefined> {
  return createMemo(() => {
    const web = pendingWebUpdate();
    if (!web) return undefined;
    // Each failed load is a new id, so the popover opens again.
    const failed = web.failedLoads ? `:failed-${web.failedLoads}` : '';
    return {
      id: `web:${web.build ?? runningBuild()}${failed}`,
      ...(web.failedLoads ? UPDATE_COPY.webFailedLoad : UPDATE_COPY.web),
      apply: web.reload,
    };
  });
}
