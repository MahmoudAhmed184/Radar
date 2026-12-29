import type { PrivacySafeLogEvent, PrivacySafeLogger } from "./types.ts";

/**
 * Emits structured JSON operational logs containing ONLY allowlisted non-identifying fields.
 *
 * Explicitly guarantees zero user-identifying telemetry: never reads or emits client IP
 * addresses (`CF-Connecting-IP`, `X-Forwarded-For`, `X-Real-IP`), `User-Agent`, `Cookie`,
 * `Authorization`, or device identifiers (#107).
 */
export function sanitizeLogEvent(entry: PrivacySafeLogEvent): PrivacySafeLogEvent {
  const clean: PrivacySafeLogEvent = {
    event: entry.event,
    route: entry.route,
    status: entry.status,
  };
  if (entry.channel !== undefined) clean.channel = entry.channel;
  if (entry.target !== undefined) clean.target = entry.target;
  if (entry.arch !== undefined) clean.arch = entry.arch;
  if (entry.cache !== undefined) clean.cache = entry.cache;
  if (entry.error_code !== undefined) clean.error_code = entry.error_code;
  return clean;
}

export function createPrivacySafeLogger(
  sink: (line: string) => void = (line) => console.log(line),
): PrivacySafeLogger {
  return {
    log(entry: PrivacySafeLogEvent): void {
      sink(JSON.stringify(sanitizeLogEvent(entry)));
    },
  };
}
