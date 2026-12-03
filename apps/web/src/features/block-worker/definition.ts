import { defineBlock, LoadErrors, loadResult } from '@core/block';
import { lazy } from 'solid-js';

/** An app that runs on its own: server code the AI wrote (a worker). */
export const definition = defineBlock({
  name: 'worker',
  description: 'Run an app that works on its own',
  component: lazy(() => import('./worker-block')),
  liveTrackingEnabled: false,
  async load(source, _intent) {
    if (source.type !== 'dss') return LoadErrors.MISSING;
    const { loadWorker } = await import('./load-worker');
    return await loadResult(loadWorker(source.id));
  },
  accepted: {},
  defaultFilename: 'Untitled app',
});
