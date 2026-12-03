import { defineBlock, LoadErrors, loadResult } from '@core/block';
import { lazy } from 'solid-js';

/** An app: a custom screen the AI wrote, running sandboxed over the viewer's data. */
export const definition = defineBlock({
  name: 'app',
  description: 'Use an app built for your workspace',
  component: lazy(() => import('./app-block')),
  liveTrackingEnabled: false,
  async load(source, _intent) {
    if (source.type !== 'dss') return LoadErrors.MISSING;
    const { loadApp } = await import('./load-app');
    return await loadResult(loadApp(source.id));
  },
  accepted: {},
  defaultFilename: 'Untitled app',
});
