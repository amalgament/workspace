import { fetchWorker } from '@queries/workers/workers';

/**
 * Load a worker for its block, through the detail cache: the viewer's
 * access is the block's access level, and the view reads the same entry.
 */
export async function loadWorker(id: string) {
  const result = await fetchWorker(id);
  return result.map((worker) => ({
    ...worker,
    userAccessLevel: worker.access,
  }));
}
