import { fetchDashboard } from '@queries/storage/dashboards';

/**
 * Load a dashboard for its block, through the detail cache: the viewer's
 * dashboard access is the block's access level, and the view reads the same
 * cache entry instead of asking again.
 */
export async function loadDashboard(id: string) {
  const result = await fetchDashboard(id);
  return result.map((dashboard) => ({
    ...dashboard,
    userAccessLevel: dashboard.access,
  }));
}
