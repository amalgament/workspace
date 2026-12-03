import { FullCalendar, useFullCalendar } from '@app/lib/fullcalendar-solid';
import { t } from '@app/lib/i18n';
import dayGridPlugin from '@fullcalendar/daygrid';
import interactionPlugin from '@fullcalendar/interaction';
import timeGridPlugin from '@fullcalendar/timegrid';
import CaretLeftIcon from '@icon/system/regular/caret-left.svg';
import CaretRightIcon from '@icon/system/regular/caret-right.svg';
import { Button, cn } from '@ui';
import { createEffect, on, Show, untrack } from 'solid-js';
import type { PostCalendarEntry } from '../core/posts';
import '@app/features/calendar/calendar.css';

/** FullCalendar's view for each calendar layout. */
const VIEW_FOR = {
  month: 'dayGridMonth',
  week: 'timeGridWeek',
} as const;

/**
 * Posts on a month or week grid, each a chip at its time; choosing one opens
 * it. Built on the app's FullCalendar wrapper and calendar styles.
 */
export function PostCalendar(props: {
  layout: 'month' | 'week';
  entries: readonly PostCalendarEntry[];
  selectedId: string | undefined;
  onOpen: (id: string) => void;
}) {
  // FullCalendar reads its initial view once; later layouts change it below.
  const initialView = untrack(() => VIEW_FOR[props.layout]);

  return (
    <FullCalendar.Root
      plugins={[dayGridPlugin, interactionPlugin, timeGridPlugin]}
      initialView={initialView}
      height="100%"
      expandRows
      fixedWeekCount={false}
      headerToolbar={false}
      nowIndicator
      dayMaxEvents
      events={props.entries.map((entry) => ({
        id: entry.id,
        title: entry.title,
        start: entry.start,
        allDay: false,
      }))}
      eventClick={({ event, jsEvent }) => {
        jsEvent.preventDefault();
        props.onOpen(event.id);
      }}
    >
      <FullCalendar.EventContent>
        {(renderProps) => {
          const entry = props.entries.find(
            (candidate) => candidate.id === renderProps.event.id
          );
          return (
            <div
              class={cn(
                'flex min-w-0 items-center gap-1 overflow-hidden px-1 text-xs leading-tight',
                props.selectedId === renderProps.event.id && 'font-semibold'
              )}
            >
              <Show when={renderProps.timeText}>
                <span class="shrink-0 text-ink-muted">
                  {renderProps.timeText}
                </span>
              </Show>
              <span
                class={cn(
                  'truncate text-ink',
                  entry?.status === 'failed' && 'text-failure',
                  entry?.status === 'canceled' && 'line-through'
                )}
              >
                {renderProps.event.title}
              </span>
            </div>
          );
        }}
      </FullCalendar.EventContent>
      <CalendarChrome layout={props.layout} />
    </FullCalendar.Root>
  );
}

/** The pager above the grid and the grid's host. */
function CalendarChrome(props: { layout: 'month' | 'week' }) {
  const calendar = useFullCalendar();

  // FullCalendar is an imperative system: switch its view with the layout.
  createEffect(
    on(
      () => props.layout,
      (layout) => calendar.api()?.changeView(VIEW_FOR[layout]),
      { defer: true }
    )
  );

  return (
    <div class="flex size-full min-h-0 flex-col">
      <div class="flex shrink-0 items-center gap-2 px-4 py-2">
        <Button
          variant="secondary"
          size="sm"
          onClick={() => calendar.api()?.today()}
        >
          {t('content.today')}
        </Button>
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={t('content.previous')}
          onClick={() => calendar.api()?.prev()}
        >
          <CaretLeftIcon class="size-4" />
        </Button>
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={t('content.next')}
          onClick={() => calendar.api()?.next()}
        >
          <CaretRightIcon class="size-4" />
        </Button>
        <span class="truncate text-sm font-semibold text-ink">
          {calendar.dateInfo()?.view.title ?? ''}
        </span>
      </div>
      <div class="calendar-view min-h-0 flex-1 overflow-hidden">
        <FullCalendar.Host class="calendar-view-host size-full min-h-0" />
      </div>
    </div>
  );
}
