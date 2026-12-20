import type { ContentfulStatusCode } from 'hono/utils/http-status';

/**
 * A refusal the client is meant to read: an HTTP status, a stable machine code and a sentence
 * for people. Anything else that escapes a route is a bug and is answered with a bare 500.
 */
export class AppError extends Error {
  override name = 'AppError';
  constructor(
    readonly status: ContentfulStatusCode,
    readonly code: string,
    message: string,
    readonly fields?: Record<string, string>,
  ) {
    super(message);
  }
}

/** Hidden and missing look the same from outside: a job you may not see does not exist for you. */
export const notFound = (what = 'Not found'): AppError => new AppError(404, 'not_found', what);
export const forbidden = (message: string): AppError => new AppError(403, 'forbidden', message);
export const conflict = (code: string, message: string): AppError => new AppError(409, code, message);
export const badRequest = (code: string, message: string): AppError => new AppError(400, code, message);
