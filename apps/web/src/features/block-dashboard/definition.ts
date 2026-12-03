import { defineBlock, LoadErrors, loadResult } from '@core/block';
import { lazy } from 'solid-js';

/** A dashboard: widgets whose answers the server computes as the viewer. */
export const definition = defineBlock({
  name: 'dashboard',
  description: 'View a dashboard of live workspace questions',
  component: lazy(() => import('./dashboard-block')),
  liveTrackingEnabled: false,
  async load(source, _intent) {
    if (source.type !== 'dss') return LoadErrors.MISSING;
    const { loadDashboard } = await import('./load-dashboard');
    return await loadResult(loadDashboard(source.id));
  },
  accepted: {},
  defaultFilename: 'Untitled dashboard',
});
