import {
  AUTOFILL_TTL_MS,
  type AutofillProposalPayload,
  type AutofillStatus,
} from '../../bridge/protocol';

export interface PendingAutofillDraft {
  id: string;
  payload: AutofillProposalPayload;
  tabId?: number;
  createdAt: number;
  expiresAt: number;
}

export function normalizeProjectMatchUrl(rawUrl: string): string | null {
  try {
    const parsed = new URL(rawUrl.trim());
    if (parsed.protocol !== 'https:') return null;
    const path = parsed.pathname.replace(/\/+$/, '') || '/';
    return `${parsed.origin.toLowerCase()}${path}`;
  } catch {
    return null;
  }
}

export function isSameProjectPage(
  candidateUrl: string | undefined,
  targetProjectUrl: string
): boolean {
  if (!candidateUrl) return false;
  const a = normalizeProjectMatchUrl(candidateUrl);
  const b = normalizeProjectMatchUrl(targetProjectUrl);
  return a !== null && a === b;
}

export function pruneExpiredAutofill(
  items: readonly PendingAutofillDraft[],
  nowMs: number
): { active: PendingAutofillDraft[]; expired: PendingAutofillDraft[] } {
  const active: PendingAutofillDraft[] = [];
  const expired: PendingAutofillDraft[] = [];
  for (const item of items) {
    if (nowMs >= item.expiresAt) {
      expired.push(item);
    } else {
      active.push(item);
    }
  }
  return { active, expired };
}

export function upsertPendingAutofill(
  items: readonly PendingAutofillDraft[],
  id: string,
  payload: AutofillProposalPayload,
  nowMs: number,
  ttlMs = AUTOFILL_TTL_MS
): {
  active: PendingAutofillDraft[];
  expired: PendingAutofillDraft[];
  entry: PendingAutofillDraft;
  duplicate: boolean;
} {
  const { active, expired } = pruneExpiredAutofill(items, nowMs);
  const existing = active.find((item) => item.id === id);
  if (existing) {
    return { active, expired, entry: existing, duplicate: true };
  }
  const entry: PendingAutofillDraft = {
    id,
    payload,
    createdAt: nowMs,
    expiresAt: nowMs + ttlMs,
  };
  return { active: [...active, entry], expired, entry, duplicate: false };
}

/**
 * Per `#14` and `#166`:
 * - When `isSubmit` is `true`, ALWAYS clear on any outcome so a submit action is never replayed.
 * - For prefill-only requests, keep pending draft stored after `login_required` (and transient
 *   non-terminal states), clearing on `applied`, `already_bid`, `submitted`, `submit_blocked`,
 *   `cancel`, or TTL expiry.
 */
export function shouldClearPendingAutofill(
  status: AutofillStatus,
  isSubmit = false
): boolean {
  if (isSubmit) return true;
  return (
    status === 'applied' ||
    status === 'already_bid' ||
    status === 'submitted' ||
    status === 'submit_blocked'
  );
}
