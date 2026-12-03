/**
 * Leaves for the launch route in the top window, so an embedded workspace
 * does not open the platform inside its own frame. Setting `href` is the one
 * navigation a cross-origin parent allows.
 */
export function goToBusiness(url: string, win: Window = window): void {
  try {
    (win.top ?? win).location.href = url;
  } catch {
    win.location.href = url;
  }
}
