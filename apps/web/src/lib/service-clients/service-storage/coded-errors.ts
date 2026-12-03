/**
 * Errors from routes that answer `{ code, message }` with a closed set of
 * codes, such as app publications and customer domains.
 */
import type { FetchWithTokenErrorCode } from '@core/util/fetchWithToken';
import type { ResultError } from '@core/util/result';
import { statusError } from '@core/util/safeFetch';
import { z } from 'zod';

export type CodedError<Code extends string> = ResultError<
  Code | FetchWithTokenErrorCode
>;

/**
 * An error response handler that keeps the route's code and wording when it
 * is one of `codes`; any other failure keeps the status error.
 */
export function codedErrorResponse<const Code extends string>(
  codes: readonly [Code, ...Code[]]
): (response: Response) => Promise<CodedError<Code>> {
  const body = z.object({ code: z.enum(codes), message: z.string() });
  return async function handleCodedError(response) {
    try {
      const parsed = body.safeParse(await response.json());
      if (parsed.success) return parsed.data;
    } catch {
      // Not a coded error body, such as a gateway timeout page.
    }
    return statusError(response.status);
  };
}
