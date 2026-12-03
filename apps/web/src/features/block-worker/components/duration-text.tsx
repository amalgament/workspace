import { t } from '@app/lib/i18n';
import { match } from 'ts-pattern';
import { splitDuration } from '../core/runs';

/** A duration as people read it: 812 ms, 4.3 s, 2 min 5 s. */
export function durationLabel(ms: number): string {
  return match(splitDuration(ms))
    .with({ unit: 'ms' }, ({ ms }) => t('workers.durationMs', { ms }))
    .with({ unit: 'seconds' }, ({ seconds }) =>
      t('workers.durationSeconds', { seconds })
    )
    .with({ unit: 'minutes' }, ({ minutes, seconds }) =>
      t('workers.durationMinutes', { minutes, seconds })
    )
    .exhaustive();
}

/** A duration, alone or in the "Finished in" line. */
export function DurationText(props: { ms: number; template?: 'finishedIn' }) {
  return (
    <>
      {props.template === 'finishedIn'
        ? t('workers.finishedIn', { duration: durationLabel(props.ms) })
        : durationLabel(props.ms)}
    </>
  );
}
