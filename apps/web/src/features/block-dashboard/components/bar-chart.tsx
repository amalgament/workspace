import { For } from 'solid-js';
import { type Bin, barShare } from '../core/widget';

const ROW_HEIGHT = 28;
const BAR_HEIGHT = 16;
const LABEL_WIDTH = 38;
const COUNT_WIDTH = 12;

/**
 * Horizontal bars, one per bin, scaled to the largest. Widths are percents
 * of the card so the chart fills any column width without measuring it.
 */
export function BarChart(props: {
  bins: Bin[];
  label: (bin: Bin) => string;
  count: (bin: Bin) => string;
  ariaLabel: string;
}) {
  const barSpace = 100 - LABEL_WIDTH - COUNT_WIDTH;
  return (
    <svg
      role="img"
      aria-label={props.ariaLabel}
      class="w-full text-ink"
      height={props.bins.length * ROW_HEIGHT}
    >
      <For each={props.bins}>
        {(bin, index) => {
          const y = () => index() * ROW_HEIGHT;
          const width = () => barShare(bin.count, props.bins) * barSpace;
          return (
            <g data-bin>
              <title>{`${props.label(bin)}: ${props.count(bin)}`}</title>
              <text
                x="0"
                y={y() + ROW_HEIGHT / 2}
                dominant-baseline="middle"
                class="fill-ink-muted text-xs"
              >
                {props.label(bin)}
              </text>
              <rect
                x={`${LABEL_WIDTH}%`}
                y={y() + (ROW_HEIGHT - BAR_HEIGHT) / 2}
                width={`${width()}%`}
                height={BAR_HEIGHT}
                rx="3"
                class="fill-accent"
              />
              <text
                x={`${LABEL_WIDTH + width() + 1}%`}
                y={y() + ROW_HEIGHT / 2}
                dominant-baseline="middle"
                class="fill-ink text-xs tabular-nums"
              >
                {props.count(bin)}
              </text>
            </g>
          );
        }}
      </For>
    </svg>
  );
}
