import { formatLocale, t } from '@app/lib/i18n';
import { fireAndForget } from '@core/util/fireAndForget';
import type {
  ProspectingEstimate,
  ProspectingLimits,
} from '@queries/prospecting/prospecting';
import { Button, Tabs } from '@ui';
import { Match, Show, Switch } from 'solid-js';
import { creditsToDollars, formatUsd, microsToDollars } from '../core/display';
import type { DraftProblem, NewListDraft, SearchKind } from '../core/lists';
import { Field } from './field';

const money = (dollars: number) => formatUsd(dollars, formatLocale());

/** What the search may cost, and the limits it runs under. */
export type RunPanelPricing = {
  estimate: ProspectingEstimate | undefined;
  estimateFailed: boolean;
  limits: ProspectingLimits | undefined;
};

/**
 * A new search in plain words: what to look for, a name for the list, its
 * worst-case cost and the run and daily limits, and Run.
 */
export function RunPanel(props: {
  draft: NewListDraft;
  problem: DraftProblem | undefined;
  pricing: RunPanelPricing;
  pending: boolean;
  onChange: <K extends keyof NewListDraft>(
    field: K,
    value: NewListDraft[K]
  ) => void;
  onRun: () => Promise<void>;
}) {
  const kinds = (): { value: SearchKind; label: string }[] => [
    { value: 'people', label: t('prospecting.kindPeople') },
    { value: 'companies', label: t('prospecting.kindCompanies') },
    { value: 'local_businesses', label: t('prospecting.kindLocal') },
  ];
  const set = (field: Exclude<keyof NewListDraft, 'kind'>) => (value: string) =>
    props.onChange(field, value);
  const run = () => {
    if (props.pending) return;
    fireAndForget(props.onRun(), 'prospecting');
  };

  const estimateLine = () => {
    const estimate = props.pricing.estimate;
    if (props.pricing.estimateFailed) return t('prospecting.estimateFailed');
    if (!estimate) return t('prospecting.estimateWaiting');
    const amount = money(microsToDollars(estimate.maxMicros));
    return estimate.capped
      ? t('prospecting.estimateCapped', { amount })
      : t('prospecting.estimate', { amount });
  };

  return (
    <section
      aria-labelledby="prospecting-run-title"
      class="mx-auto flex w-full max-w-xl flex-col gap-5 px-6 py-8"
    >
      <div class="flex flex-col gap-1">
        <h2 id="prospecting-run-title" class="text-base font-semibold text-ink">
          {t('prospecting.runPanelTitle')}
        </h2>
        <p class="text-sm text-ink-muted">{t('prospecting.runPanelBody')}</p>
      </div>
      <Tabs
        aria-label={t('prospecting.searchKind')}
        size="md"
        class="self-start"
        options={kinds()}
        value={props.draft.kind}
        onChange={(kind) => props.onChange('kind', kind)}
      />
      <div class="@container flex flex-col gap-4">
        <Switch>
          <Match when={props.draft.kind === 'local_businesses'}>
            <Field
              label={t('prospecting.searchText')}
              value={props.draft.search}
              placeholder={t('prospecting.searchTextPlaceholder')}
              error={
                props.problem === 'search'
                  ? t('prospecting.searchRequired')
                  : undefined
              }
              onInput={set('search')}
              onEnter={run}
            />
            <Field
              label={t('prospecting.country')}
              value={props.draft.country}
              placeholder={t('prospecting.countryPlaceholder')}
              onInput={set('country')}
              onEnter={run}
            />
          </Match>
          <Match when={props.draft.kind === 'companies'}>
            <Field
              label={t('prospecting.industries')}
              value={props.draft.industries}
              placeholder={t('prospecting.industriesPlaceholder')}
              hint={t('prospecting.separateHint')}
              onInput={set('industries')}
              onEnter={run}
            />
            <Field
              label={t('prospecting.keywords')}
              value={props.draft.keywords}
              placeholder={t('prospecting.keywordsPlaceholder')}
              hint={t('prospecting.separateHint')}
              onInput={set('keywords')}
              onEnter={run}
            />
            <Field
              label={t('prospecting.locations')}
              value={props.draft.locations}
              placeholder={t('prospecting.locationsPlaceholder')}
              hint={t('prospecting.locationsHint')}
              onInput={set('locations')}
              onEnter={run}
            />
            <div class="grid grid-cols-1 gap-4 @min-[360px]:grid-cols-3">
              <Field
                label={t('prospecting.minEmployees')}
                value={props.draft.minEmployees}
                inputMode="numeric"
                onInput={set('minEmployees')}
                onEnter={run}
              />
              <Field
                label={t('prospecting.maxEmployees')}
                value={props.draft.maxEmployees}
                inputMode="numeric"
                onInput={set('maxEmployees')}
                onEnter={run}
              />
              <Field
                label={t('prospecting.rowsToFind')}
                value={props.draft.rows}
                inputMode="numeric"
                onInput={set('rows')}
                onEnter={run}
              />
            </div>
          </Match>
          <Match when={props.draft.kind === 'people'}>
            <Field
              label={t('prospecting.titles')}
              value={props.draft.titles}
              placeholder={t('prospecting.titlesPlaceholder')}
              hint={t('prospecting.separateHint')}
              onInput={set('titles')}
              onEnter={run}
            />
            <Field
              label={t('prospecting.companyWebsites')}
              value={props.draft.companyWebsites}
              placeholder={t('prospecting.companyWebsitesPlaceholder')}
              hint={t('prospecting.separateHint')}
              onInput={set('companyWebsites')}
              onEnter={run}
            />
            <Field
              label={t('prospecting.locations')}
              value={props.draft.locations}
              placeholder={t('prospecting.locationsPlaceholder')}
              hint={t('prospecting.locationsHint')}
              onInput={set('locations')}
              onEnter={run}
            />
            <Field
              label={t('prospecting.rowsToFind')}
              value={props.draft.rows}
              inputMode="numeric"
              onInput={set('rows')}
              onEnter={run}
            />
          </Match>
        </Switch>
        <Field
          label={t('prospecting.name')}
          value={props.draft.name}
          placeholder={t('prospecting.namePlaceholder')}
          error={
            props.problem === 'name' ? t('prospecting.nameRequired') : undefined
          }
          onInput={set('name')}
          onEnter={run}
        />
      </div>
      <div class="flex flex-col gap-1 border-t border-edge-muted pt-4 text-sm">
        <span
          class="font-medium text-ink"
          aria-live="polite"
          data-testid="prospecting-estimate"
        >
          {estimateLine()}
        </span>
        <Show when={props.pricing.limits}>
          {(limits) => (
            <span class="text-ink-muted" data-testid="prospecting-limits">
              {t('prospecting.limitsLine', {
                run: money(microsToDollars(limits().runMicros)),
                day: money(microsToDollars(limits().dayMicros)),
                today: money(creditsToDollars(limits().chargedTodayMinor)),
              })}
            </span>
          )}
        </Show>
      </div>
      <div class="flex justify-end">
        <Button
          variant="primary"
          size="md"
          disabled={props.pending}
          onClick={run}
        >
          {props.pending ? t('prospecting.running') : t('prospecting.run')}
        </Button>
      </div>
    </section>
  );
}
