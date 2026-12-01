/** An HTTP error of the mock server (same body as desk-api: code, message, correlation_id, retry_class). */
import { uuid } from './seed';

export class Failure {
  status: number;
  body: object;
  constructor(status: number, code: string, message: string, extra: object = {}) {
    this.status = status;
    this.body = { code, message, correlation_id: uuid(9), retry_class: 'none', ...extra };
  }
}

/**
 * desk-api's `ReasonRequest` (pause, resume): exactly `{reason}` with a non-empty string; a missing body, a missing or
 * empty reason, or any other field is a 422 (serde `deny_unknown_fields` and the contract's minLength 1).
 */
export function requireReason(body: unknown): string {
  const b = body as Record<string, unknown> | undefined;
  const extra = b && typeof b === 'object' ? Object.keys(b).filter((k) => k !== 'reason') : [];
  if (!b || typeof b !== 'object' || typeof b.reason !== 'string' || !b.reason.trim() || extra.length)
    throw new Failure(422, 'VALIDATION', 'A reason is required.', { violations: [{ field: 'reason', message: 'required' }] });
  return b.reason;
}
