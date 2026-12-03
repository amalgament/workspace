/** A token bucket: `capacity` calls at once, refilled at `perSecond`. */
export type RateLimiter = { take: () => boolean };

export function createRateLimiter(options: {
  capacity: number;
  perSecond: number;
  now?: () => number;
}): RateLimiter {
  const now = options.now ?? (() => performance.now());
  let tokens = options.capacity;
  let last = now();
  return {
    take() {
      const current = now();
      tokens = Math.min(
        options.capacity,
        tokens + ((current - last) / 1000) * options.perSecond
      );
      last = current;
      if (tokens < 1) return false;
      tokens -= 1;
      return true;
    },
  };
}
