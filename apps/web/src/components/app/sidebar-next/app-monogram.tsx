import { createUniqueId, type JSX } from 'solid-js';
import type { NavIcon } from './nav-glyph';

/**
 * The letter that marks a built app on the rail: the first letter or digit
 * of its name, upper-cased. Undefined when the name has none (empty, or only
 * symbols and emoji), so the caller keeps the generic app glyph.
 */
export function appMonogramLetter(name: string): string | undefined {
  const letter = name.match(/[\p{L}\p{N}]/u)?.[0];
  return letter?.toLocaleUpperCase();
}

type GlyphProps = JSX.SvgSVGAttributes<SVGSVGElement>;

/** The letter, centered in the 24-unit square. */
const Letter = (props: { letter: string; fill: string }) => (
  <text
    x="12"
    y="12.6"
    fill={props.fill}
    stroke="none"
    font-size="11"
    font-weight="600"
    text-anchor="middle"
    dominant-baseline="central"
  >
    {props.letter}
  </text>
);

/**
 * A rail glyph pair for one built app: the square outline of the Macro icon
 * family with the app's letter in it, and a filled square with the letter cut
 * out (transparent, never theme-colored) for the active state. Both use
 * `currentColor`, the regular square's geometry and the icon family's stroke
 * attributes, so they sit with the other rail glyphs in light and dark.
 */
export function appMonogramIcons(letter: string): {
  icon: NavIcon;
  iconActive: NavIcon;
} {
  const icon: NavIcon = (props: GlyphProps) => (
    <svg
      {...props}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      stroke-width="2"
      stroke-linecap="round"
      stroke-linejoin="round"
      aria-hidden="true"
      data-macro-icon="app-monogram"
    >
      <rect x="3.5" y="3.5" width="17" height="17" rx="2.5" />
      <Letter letter={letter} fill="currentColor" />
    </svg>
  );

  const iconActive: NavIcon = (props: GlyphProps) => {
    const maskId = createUniqueId();
    return (
      <svg
        {...props}
        viewBox="0 0 24 24"
        fill="currentColor"
        stroke="currentColor"
        stroke-width="2"
        stroke-linecap="round"
        stroke-linejoin="round"
        aria-hidden="true"
        data-macro-icon="app-monogram-fill"
      >
        <mask id={maskId}>
          <rect x="0" y="0" width="24" height="24" fill="white" stroke="none" />
          <Letter letter={letter} fill="black" />
        </mask>
        <rect
          x="3.5"
          y="3.5"
          width="17"
          height="17"
          rx="2.5"
          mask={`url(#${maskId})`}
        />
      </svg>
    );
  };

  return { icon, iconActive };
}
