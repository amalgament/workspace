import { FullCalendar, useFullCalendar } from '@app/lib/fullcalendar-solid';
import { fireAndForget } from '@core/util/fireAndForget';
import type { EventDropArg } from '@fullcalendar/core';
import dayGridPlugin from '@fullcalendar/daygrid';
import interactionPlugin, {
  type DateClickArg,
} from '@fullcalendar/interaction';
import timeGridPlugin from '@fullcalendar/timegrid';
import CaretLeftIcon from '@icon/system/regular/caret-left.svg';
import CaretRightIcon from '@icon/system/regular/caret-right.svg';
import { type TabOption, Tabs } from '@ui';
import { Button } from '@ui/components/Button';
import { createMemo, For, Show, untrack } from 'solid-js';
import {
  type CalendarEntry,
  type CalendarLayout,
  calendarDateColumns,
  calendarEntries,
  cellForDay,
  movedCell,
} from '../core/calendar';
import type {
  DatabaseCellValue,
  DatabaseViewColumn,
} from '../core/database-view';
import { cellTitle, type DatabaseRow, rowValue } from '../core/table';
import type { DatabaseViewState, ViewChange } from '../core/view-state';
import { calendarLayout } from '../core/views';
import type { RecordCreation } from '../primitives/record-actions';

type CalendarPeriod = NonNullable<CalendarLayout['period']>;

/** The period a calendar opens on: a month unless its layout says a week. */
function periodOf(layout: CalendarLayout): CalendarPeriod {
  return layout.period ?? 'month';
}

type DatabaseCalendarViewProps = {
  view: DatabaseViewState;
  rows: DatabaseRow[];
  columns: DatabaseViewColumn[];
  canEdit: boolean;
  onViewChange?: (change: ViewChange) => void;
  rowPending: (rowId: string) => boolean;
  onOpen: (rowId: string) => void;
  onCreate: (creation: RecordCreation) => Promise<boolean>;
  /** Writes one cell of a saved record; resolves whether it was saved. */
  onWrite: (
    rowId: string,
    columnId: string,
    value: DatabaseCellValue
  ) => Promise<boolean>;
};

const PERIOD_OPTIONS: readonly TabOption<CalendarPeriod>[] = [
  { value: 'month', label: 'Month' },
  { value: 'week', label: 'Week' },
];

const FULLCALENDAR_VIEW = {
  month: 'dayGridMonth',
  week: 'timeGridWeek',
} as const;

/** A month or week calendar of the table's rows, placed by a date or date-range column, or a way to choose one. */
export function DatabaseCalendarView(props: DatabaseCalendarViewProps) {
  const layout = () => {
    const current = props.view.layout;
    return current.kind === 'calendar' ? current : undefined;
  };
  const placed = () => {
    const current = layout();
    const dateColumn = calendarDateColumns(props.columns).find(
      (column) => column.id === current?.date
    );
    return current && dateColumn ? { layout: current, dateColumn } : undefined;
  };
  return (
    <Show
      when={placed()}
      fallback={
        <ChooseDateColumn
          columns={props.columns}
          onViewChange={props.onViewChange}
        />
      }
    >
      {(shown) => (
        <CalendarBody
          {...props}
          layout={shown().layout}
          dateColumn={shown().dateColumn}
        />
      )}
    </Show>
  );
}

function ChooseDateColumn(props: {
  columns: DatabaseViewColumn[];
  onViewChange?: (change: ViewChange) => void;
}) {
  const choices = () => calendarDateColumns(props.columns);
  return (
    <div class="flex flex-1 flex-col items-start gap-3 px-5 py-8">
      <p class="text-sm text-ink-muted">
        <Show
          when={choices().length}
          fallback="Add a date column to lay records out on a calendar."
        >
          Choose the date column that places each record on the calendar.
        </Show>
      </p>
      <Show when={props.onViewChange}>
        {(changeView) => (
          <div class="flex flex-wrap gap-2">
            <For each={choices()}>
              {(column) => (
                <Button
                  size="sm"
                  variant="secondary"
                  onClick={() =>
                    changeView()({
                      layout: calendarLayout(column.id, props.columns),
                    })
                  }
                >
                  {column.name}
                </Button>
              )}
            </For>
          </div>
        )}
      </Show>
    </div>
  );
}

type CalendarBodyProps = DatabaseCalendarViewProps & {
  layout: CalendarLayout;
  dateColumn: DatabaseViewColumn;
};

function CalendarBody(props: CalendarBodyProps) {
  const placed = createMemo(() =>
    calendarEntries(props.rows, props.layout, props.columns)
  );
  const byRow = createMemo(
    () => new Map(placed().entries.map((entry) => [entry.rowId, entry]))
  );
  const canMove = () => props.canEdit && props.dateColumn.writable;
  const events = () =>
    placed().entries.map((entry) => ({
      id: entry.rowId,
      title: entry.title,
      start: entry.start,
      end: entry.allDay || entry.end > entry.start ? entry.end : undefined,
      allDay: entry.allDay,
      backgroundColor: entry.tint,
      borderColor: entry.tint,
      editable: canMove() && !props.rowPending(entry.rowId),
    }));
  // FullCalendar reads its first view once, on mount.
  const initialView = untrack(() => FULLCALENDAR_VIEW[periodOf(props.layout)]);

  async function moveEntry(drop: EventDropArg) {
    const row = props.rows.find((entry) => entry.rowId === drop.event.id);
    const start = drop.event.start;
    if (!row || !start) return drop.revert();
    const value = movedCell(
      props.dateColumn,
      rowValue(row, props.dateColumn.id),
      start,
      drop.event.end,
      drop.event.allDay
    );
    const saved = await props.onWrite(row.rowId, props.dateColumn.id, value);
    if (!saved) drop.revert();
  }

  function createOn(click: DateClickArg) {
    if (!canMove()) return;
    fireAndForget(
      props.onCreate({
        values: {
          [props.dateColumn.id]: cellForDay(props.dateColumn, click.date),
        },
        open: true,
      }),
      'database'
    );
  }

  return (
    <FullCalendar.Root
      plugins={[dayGridPlugin, timeGridPlugin, interactionPlugin]}
      initialView={initialView}
      headerToolbar={false}
      height="100%"
      expandRows
      fixedWeekCount={false}
      handleWindowResize={false}
      dayMaxEvents
      events={events()}
      eventStartEditable={canMove()}
      eventDurationEditable={false}
      eventDrop={(drop) => fireAndForget(moveEntry(drop), 'database')}
      eventClick={({ event, jsEvent }) => {
        jsEvent.preventDefault();
        props.onOpen(event.id);
      }}
      dateClick={createOn}
    >
      <div class="flex min-h-0 flex-1 flex-col">
        <CalendarControls
          layout={props.layout}
          onViewChange={props.onViewChange}
        />
        <div class="min-h-0 flex-1 px-3 pb-3">
          <FullCalendar.Host class="size-full min-h-0 min-w-0 overflow-hidden" />
        </div>
        <Undated
          rows={placed().undated}
          columns={props.columns}
          layout={props.layout}
          onOpen={props.onOpen}
        />
      </div>
      <FullCalendar.EventContent>
        {(renderProps) => (
          <EntryContent
            entry={byRow().get(renderProps.event.id)}
            timeText={renderProps.timeText}
          />
        )}
      </FullCalendar.EventContent>
    </FullCalendar.Root>
  );
}

function EntryContent(props: {
  entry: CalendarEntry | undefined;
  timeText: string;
}) {
  return (
    <Show when={props.entry}>
      {(entry) => (
        <div class="flex min-w-0 items-baseline gap-1 overflow-hidden px-1 text-xs leading-tight">
          <Show when={!entry().allDay && props.timeText}>
            <span class="shrink-0 text-ink-muted">{props.timeText}</span>
          </Show>
          <span class="truncate font-medium">{entry().title}</span>
          <Show when={entry().fields.length}>
            <span class="truncate text-ink-muted">
              {entry().fields.join(' · ')}
            </span>
          </Show>
        </div>
      )}
    </Show>
  );
}

/** Previous, today, next, the period's title, and month or week, which the view saves. */
function CalendarControls(props: {
  layout: CalendarLayout;
  onViewChange?: (change: ViewChange) => void;
}) {
  const calendar = useFullCalendar();
  const showPeriod = (period: CalendarPeriod) => {
    calendar.api()?.changeView(FULLCALENDAR_VIEW[period]);
    if (period !== periodOf(props.layout))
      props.onViewChange?.({ layout: { ...props.layout, period } });
  };
  return (
    <div class="flex items-center gap-2 px-3 py-2">
      <Button
        size="sm"
        variant="secondary"
        onClick={() => calendar.api()?.today()}
      >
        Today
      </Button>
      <Button
        size="icon-sm"
        variant="ghost"
        aria-label="Previous"
        onClick={() => calendar.api()?.prev()}
      >
        <CaretLeftIcon class="size-4" />
      </Button>
      <Button
        size="icon-sm"
        variant="ghost"
        aria-label="Next"
        onClick={() => calendar.api()?.next()}
      >
        <CaretRightIcon class="size-4" />
      </Button>
      <span class="text-sm font-medium">{calendar.dateInfo()?.view.title}</span>
      <Tabs
        class="ml-auto"
        size="sm"
        aria-label="Calendar period"
        options={PERIOD_OPTIONS}
        value={periodOf(props.layout)}
        onChange={showPeriod}
      />
    </div>
  );
}

/** Records with no date yet, listed under the calendar so they can be opened and dated. */
function Undated(props: {
  rows: DatabaseRow[];
  columns: DatabaseViewColumn[];
  layout: CalendarLayout;
  onOpen: (rowId: string) => void;
}) {
  const titleColumn = () =>
    props.columns.find((column) => column.id === props.layout.title);
  return (
    <Show when={props.rows.length}>
      <details class="border-t border-edge px-3 py-2 text-sm">
        <summary class="cursor-pointer text-ink-muted">
          {props.rows.length === 1
            ? '1 record without a date'
            : `${props.rows.length} records without a date`}
        </summary>
        <ul class="mt-2 flex flex-wrap gap-2">
          <For each={props.rows}>
            {(row) => (
              <li>
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() => props.onOpen(row.rowId)}
                >
                  {cellTitle(row, titleColumn())}
                </Button>
              </li>
            )}
          </For>
        </ul>
      </details>
    </Show>
  );
}
