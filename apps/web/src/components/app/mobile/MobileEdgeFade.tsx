import { Layer } from '@ui';

/**
 * Edge scrim for full-frame mobile: content dissolves into the page surface
 * as it scrolls beneath the floating chrome at the bottom
 */

/** Extra distance the gradient bleeds past the chrome it covers. */
const BOTTOM_FALLOFF = '32px';

/** Spans the bottom-chrome host plus a falloff above it. */
export function MobileBottomEdgeFade() {
  return (
    <Layer depth={0}>
      <div
        class="pointer-events-none absolute inset-x-0 bottom-0 -z-10"
        style={{
          top: `calc(${BOTTOM_FALLOFF} * -1)`,
          background:
            'linear-gradient(to top, var(--color-surface), 60%, transparent)',
        }}
      />
    </Layer>
  );
}
