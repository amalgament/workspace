import { brand } from '@core/constant/brand';
import { createEffect, on } from 'solid-js';
import { DEFAULT_DARK_THEME, DEFAULT_LIGHT_THEME } from '../constants';
import { currentThemeId } from '../signals/themeSignals';
import { DEFAULT_THEMES } from '../themes';
import { applyTheme } from './themeUtils';

const BRAND_THEME_IDS: ReadonlySet<string> = new Set([
  DEFAULT_LIGHT_THEME,
  DEFAULT_DARK_THEME,
]);

/** The built-in accents, kept so clearing an override restores them. */
const ORIGINAL_ACCENTS = new Map(
  DEFAULT_THEMES.filter((theme) => BRAND_THEME_IDS.has(theme.id)).map(
    (theme) => [theme.id, theme.colorTokens.accent] as const
  )
);

/**
 * Sets the accent of the built-in brand themes (the default light and dark
 * themes) to an organization's accent color, or restores the built-in accent
 * when `color` is undefined. Custom user themes keep their own accent.
 */
export function applyBrandAccent(color: string | undefined): void {
  for (const theme of DEFAULT_THEMES) {
    const original = ORIGINAL_ACCENTS.get(theme.id);
    if (original === undefined) continue;
    (theme.colorTokens as { accent: string }).accent = color ?? original;
  }
  if (BRAND_THEME_IDS.has(currentThemeId())) applyTheme(currentThemeId());
}

/** Applies the brand's accent whenever `applyBrandOverride` changes it. Call
 *  once from a reactive root (see Root.tsx). The brand module cannot do this
 *  itself: web workers import it, and theme code pulls in UI. */
export function brandAccentEffect(): void {
  createEffect(
    on(() => brand().accentColor, applyBrandAccent, { defer: true })
  );
}
