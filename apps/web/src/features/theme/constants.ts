import { brand } from '@core/constant/brand';
import { DEFAULT_THEMES } from './themes';

type DefaultTheme = (typeof DEFAULT_THEMES)[number]['id'];

export const DEFAULT_LIGHT_THEME: DefaultTheme = `${brand().name} Light`;
export const DEFAULT_DARK_THEME: DefaultTheme = `${brand().name} Dark`;

export { DEFAULT_THEMES };
