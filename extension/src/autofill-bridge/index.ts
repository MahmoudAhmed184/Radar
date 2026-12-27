import { browser } from 'wxt/browser';
import type {
  AutofillFieldOutcome,
  AutofillFieldResult,
  AutofillProposalPayload,
  AutofillStatus,
} from '../bridge/protocol';
import { resolveMarketplaceFromHostname } from '../entities/marketplace/hosts';
import { getMarketplacePlatformAdapter } from '../entities/marketplace/platform-registry';

export interface ActiveAutofillTask {
  id: string;
  payload: AutofillProposalPayload;
}

export interface AutofillTaskOutcome {
  id: string;
  status: AutofillStatus;
  fields: AutofillFieldResult[];
  tabUrl?: string;
  error?: string;
}

function readFieldValue(element: HTMLElement): string {
  if (
    typeof HTMLSelectElement !== 'undefined' &&
    element instanceof HTMLSelectElement
  ) {
    return element.value;
  }
  if (
    (typeof HTMLTextAreaElement !== 'undefined' &&
      element instanceof HTMLTextAreaElement) ||
    (typeof HTMLInputElement !== 'undefined' &&
      element instanceof HTMLInputElement)
  ) {
    return element.value;
  }
  if ('value' in element && typeof (element as HTMLInputElement).value === 'string') {
    return (element as HTMLInputElement).value;
  }
  return element.textContent ?? '';
}

function writeFieldValue(element: HTMLElement, value: string): boolean {
  if (
    typeof HTMLSelectElement !== 'undefined' &&
    element instanceof HTMLSelectElement
  ) {
    const hasOption = Array.from(element.options ?? []).some(
      (opt) => opt.value === value
    );
    if (!hasOption) {
      return false;
    }
    const setter = Object.getOwnPropertyDescriptor(
      HTMLSelectElement.prototype,
      'value'
    )?.set;
    if (setter) {
      setter.call(element, value);
    } else {
      element.value = value;
    }
  } else if (
    typeof HTMLTextAreaElement !== 'undefined' &&
    element instanceof HTMLTextAreaElement
  ) {
    const setter = Object.getOwnPropertyDescriptor(
      HTMLTextAreaElement.prototype,
      'value'
    )?.set;
    if (setter) {
      setter.call(element, value);
    } else {
      element.value = value;
    }
  } else if (
    typeof HTMLInputElement !== 'undefined' &&
    element instanceof HTMLInputElement
  ) {
    const setter = Object.getOwnPropertyDescriptor(
      HTMLInputElement.prototype,
      'value'
    )?.set;
    if (setter) {
      setter.call(element, value);
    } else {
      element.value = value;
    }
  } else if ('value' in element) {
    (element as HTMLInputElement).value = value;
  } else {
    element.textContent = value;
  }

  element.dispatchEvent(new Event('input', { bubbles: true }));
  element.dispatchEvent(new Event('change', { bubbles: true }));
  return true;
}

function parseFiniteAttr(
  element: HTMLElement,
  ...names: string[]
): number | null {
  for (const name of names) {
    const raw = element.getAttribute?.(name);
    if (typeof raw !== 'string') continue;
    const trimmed = raw.trim();
    if (trimmed.length === 0) continue;
    const n = Number(trimmed);
    if (Number.isFinite(n)) {
      return n;
    }
  }
  return null;
}

function readNumericBounds(element: HTMLElement): {
  min: number | null;
  max: number | null;
} {
  return {
    min: parseFiniteAttr(element, 'min', 'data-min'),
    max: parseFiniteAttr(element, 'max', 'data-max'),
  };
}

function clampIntegerToBounds(
  raw: number,
  min: number | null,
  max: number | null
): number | null {
  if (min !== null && max !== null && min > max) {
    return null;
  }
  const minInt = min !== null ? Math.ceil(min) : null;
  const maxInt = max !== null ? Math.floor(max) : null;
  if (minInt !== null && maxInt !== null && minInt > maxInt) {
    return null;
  }
  let value = raw;
  if (minInt !== null && value < minInt) {
    value = minInt;
  }
  if (maxInt !== null && value > maxInt) {
    value = maxInt;
  }
  return value;
}

function clampBidForForm(
  rawBid: number,
  element: HTMLElement | null
): number | null {
  if (!element) return rawBid;
  const { min, max } = readNumericBounds(element);
  return clampIntegerToBounds(Math.round(rawBid), min, max);
}

function resolveDeliveryDaysForForm(
  rawDays: number,
  element: HTMLElement | null
): number | null {
  const rounded = Math.round(rawDays);
  if (!element) return rounded;
  const { min, max } = readNumericBounds(element);
  const clamped = clampIntegerToBounds(rounded, min, max);
  if (clamped === null) {
    return null;
  }

  if (
    typeof HTMLSelectElement !== 'undefined' &&
    element instanceof HTMLSelectElement
  ) {
    const validOptions = Array.from(element.options ?? [])
      .filter((opt) => !opt.disabled)
      .map((opt) => {
        const trimmed = opt.value.trim();
        if (!/^-?\d+$/.test(trimmed)) return null;
        const parsed = Number(trimmed);
        return Number.isSafeInteger(parsed) ? parsed : null;
      })
      .filter((n): n is number => n !== null);
    if (validOptions.length === 0) {
      return null;
    }
    if (validOptions.includes(clamped)) {
      return clamped;
    }
    // Clamp to the select's actual integer options (e.g. Kafiil 1..90).
    let best = validOptions[0];
    let bestDist = Math.abs(best - clamped);
    for (const candidate of validOptions.slice(1)) {
      const dist = Math.abs(candidate - clamped);
      if (dist < bestDist || (dist === bestDist && candidate > best)) {
        best = candidate;
        bestDist = dist;
      }
    }
    return best;
  }

  return clamped;
}

function fillNumericField(
  element: HTMLElement | null,
  rawValue: number,
  forceOverwrite: boolean,
  resolveValue: (raw: number, el: HTMLElement | null) => number | null
): AutofillFieldOutcome {
  if (!element) {
    return 'missing';
  }
  const existing = readFieldValue(element).trim();
  if (existing.length > 0 && !forceOverwrite) {
    return 'skipped_non_empty';
  }
  const resolved = resolveValue(rawValue, element);
  if (resolved === null) {
    return 'missing';
  }
  return writeFieldValue(element, String(resolved)) ? 'filled' : 'missing';
}

function fillField(
  element: HTMLElement | null,
  value: string,
  forceOverwrite: boolean
): AutofillFieldOutcome {
  if (!element) {
    return 'missing';
  }
  const existing = readFieldValue(element).trim();
  if (existing.length > 0 && !forceOverwrite) {
    return 'skipped_non_empty';
  }
  return writeFieldValue(element, value) ? 'filled' : 'missing';
}

function highlightTarget(element: HTMLElement | null): void {
  if (!element) return;
  try {
    element.scrollIntoView?.({ behavior: 'instant', block: 'center' });
    if (element.style) {
      element.style.outline = '2px solid #2563eb';
      element.style.outlineOffset = '3px';
    }
  } catch {
    // Ignore visual highlight errors in headless/mock DOMs.
  }
}

/**
 * Pure document-level autofill runner (NEVER submits any marketplace form).
 */
export function runAutofillInDocument(
  task: ActiveAutofillTask,
  doc: Document
): AutofillTaskOutcome {
  const detectedPlatform =
    resolveMarketplaceFromHostname(doc.location?.hostname ?? '') ??
    task.payload.platform;
  const adapter = getMarketplacePlatformAdapter(detectedPlatform);
  const tabUrl = doc.location?.href;

  if (!adapter.selectorsVerified) {
    return {
      id: task.id,
      status: 'unsupported',
      fields: [{ field: 'body', outcome: 'unsupported' }],
      tabUrl,
      error: `${adapter.id} selectors are not yet verified against a live logged-in session`,
    };
  }

  if (adapter.detectLogin(doc)) {
    return {
      id: task.id,
      status: 'login_required',
      fields: [],
      tabUrl,
      error: `Please sign in to ${adapter.id}`,
    };
  }

  if (adapter.detectAlreadyBid(doc)) {
    return {
      id: task.id,
      status: 'already_bid',
      fields: [],
      tabUrl,
      error: `A proposal has already been submitted on ${adapter.id}`,
    };
  }

  const form = adapter.findFormFields(doc);
  const fields: AutofillFieldResult[] = [];

  fields.push({
    field: 'body',
    outcome: fillField(form.body, task.payload.body, task.payload.force_overwrite),
  });

  if (
    typeof task.payload.bid_usd === 'number' &&
    Number.isFinite(task.payload.bid_usd)
  ) {
    fields.push({
      field: 'bid_usd',
      outcome: fillNumericField(
        form.bid,
        task.payload.bid_usd,
        task.payload.force_overwrite,
        clampBidForForm
      ),
    });
  }

  if (
    typeof task.payload.delivery_days === 'number' &&
    Number.isFinite(task.payload.delivery_days)
  ) {
    fields.push({
      field: 'delivery_days',
      outcome: fillNumericField(
        form.days,
        task.payload.delivery_days,
        task.payload.force_overwrite,
        resolveDeliveryDaysForForm
      ),
    });
  }

  const filledCount = fields.filter((f) => f.outcome === 'filled').length;
  const skippedCount = fields.filter(
    (f) => f.outcome === 'skipped_non_empty'
  ).length;

  if (filledCount === 0 && skippedCount === 0) {
    return {
      id: task.id,
      status: 'form_not_found',
      fields,
      tabUrl,
      error: `Could not locate proposal form fields on ${adapter.id}`,
    };
  }

  if (filledCount > 0) {
    highlightTarget(form.container ?? form.body);
  }

  const status: AutofillStatus =
    filledCount === fields.length ? 'applied' : 'partial';

  return {
    id: task.id,
    status,
    fields,
    tabUrl,
  };
}

const INIT_FLAG = '__radarAutofillBridgeInitialized';

export function initAutofillBridgeContentScript(): void {
  if (typeof browser === 'undefined' || !browser.runtime?.onMessage) {
    return;
  }
  const g = globalThis as Record<string, unknown>;
  if (g[INIT_FLAG]) {
    return;
  }
  g[INIT_FLAG] = true;

  browser.runtime.onMessage.addListener((message, _sender, sendResponse) => {
    if (message?.type === 'radar:run_autofill_task' && message.task) {
      const outcome = runAutofillInDocument(
        message.task as ActiveAutofillTask,
        document
      );
      void browser.runtime.sendMessage({
        type: 'radar:autofill_task_result',
        outcome,
      });
      sendResponse({ ok: true, outcome });
      return false;
    }
    return false;
  });
}
