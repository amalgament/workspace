import { isIgnorableError } from '@core/util/ignorableErrors';

/** PostHog's `$exception_list`: the thrown error first, then its causes. */
type ExceptionList = {
  value?: string;
  stacktrace?: { frames?: { filename?: string }[] };
}[];

/** Frames run outermost first, so the last one is where the error was thrown. */
export function isIgnorableException(
  exceptionList: ExceptionList | undefined
): boolean {
  const thrown = exceptionList?.[0];
  if (!thrown) return false;
  return isIgnorableError({
    message: thrown.value,
    source: thrown.stacktrace?.frames?.at(-1)?.filename,
  });
}
