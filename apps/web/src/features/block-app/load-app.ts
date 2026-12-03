import { fetchApp } from '@queries/storage/apps';

/**
 * Load an app for its block, through the detail cache: the viewer's app
 * access is the block's access level, and the view reads the same entry.
 */
export async function loadApp(id: string) {
  const result = await fetchApp(id);
  return result.map((app) => ({ ...app, userAccessLevel: app.access }));
}
