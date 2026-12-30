import { browser } from 'wxt/browser';
import type {
  AutofillFieldOutcome,
  AutofillFieldResult,
  AutofillProposalPayload,
  AutofillStatus,
  PrefillFormLimits,
  SubmitBlockReason,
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
  formLimits?: PrefillFormLimits;
  submitBlockReason?: SubmitBlockReason;
  tabUrl?: string;
  error?: string;
}

interface FieldSnapshot {
  element: HTMLElement;
  initialValue: string;
  initialSelectedIndex?: number;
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
  if (
    'value' in element &&
    typeof (element as HTMLInputElement).value === 'string'
  ) {
    return (element as HTMLInputElement).value;
  }
  return element.textContent ?? '';
}

function captureFieldSnapshot(element: HTMLElement): FieldSnapshot {
  const snapshot: FieldSnapshot = {
    element,
    initialValue: readFieldValue(element),
  };
  if (
    typeof HTMLSelectElement !== 'undefined' &&
    element instanceof HTMLSelectElement &&
    typeof element.selectedIndex === 'number'
  ) {
    snapshot.initialSelectedIndex = element.selectedIndex;
  }
  return snapshot;
}

function assignRawFieldValue(element: HTMLElement, value: string): void {
  if (
    typeof HTMLSelectElement !== 'undefined' &&
    element instanceof HTMLSelectElement
  ) {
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
}

function writeFieldValue(element: HTMLElement, value: string): boolean {
  if (
    typeof HTMLSelectElement !== 'undefined' &&
    element instanceof HTMLSelectElement
  ) {
    const hasOption = Array.from(element.options ?? []).some(
      (opt) => !opt.disabled && opt.value === value
    );
    if (!hasOption) {
      return false;
    }
  }

  assignRawFieldValue(element, value);
  element.dispatchEvent(new Event('input', { bubbles: true }));
  element.dispatchEvent(new Event('change', { bubbles: true }));
  // Nafezly `#cost` updates net earnings (`#gain_value`) via an inline `onkeyup` handler.
  if (
    element.tagName?.toUpperCase() === 'INPUT' ||
    element.hasAttribute?.('onkeyup')
  ) {
    element.dispatchEvent(new Event('keyup', { bubbles: true }));
  }
  return true;
}

function restoreFieldSnapshot(snapshot: FieldSnapshot): void {
  const { element, initialValue, initialSelectedIndex } = snapshot;
  if (
    typeof HTMLSelectElement !== 'undefined' &&
    element instanceof HTMLSelectElement &&
    typeof initialSelectedIndex === 'number'
  ) {
    try {
      element.selectedIndex = initialSelectedIndex;
    } catch {
      // Ignore read-only mock selectedIndex setters.
    }
  }
  assignRawFieldValue(element, initialValue);
  element.dispatchEvent(new Event('input', { bubbles: true }));
  element.dispatchEvent(new Event('change', { bubbles: true }));
}

function rollbackFieldWrites(written: FieldSnapshot[]): void {
  for (let i = written.length - 1; i >= 0; i -= 1) {
    restoreFieldSnapshot(written[i]);
  }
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

function parsePositiveStepAttr(element: HTMLElement): number | null {
  const raw = element.getAttribute?.('step');
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  if (trimmed.length === 0 || trimmed.toLowerCase() === 'any') return null;
  const n = Number(trimmed);
  return Number.isFinite(n) && n > 0 ? n : null;
}

function readMaxLength(element: HTMLElement): number | null {
  const fromAttr = parseFiniteAttr(element, 'maxlength', 'maxLength', 'data-maxlength');
  if (fromAttr !== null && Number.isInteger(fromAttr) && fromAttr > 0) {
    return fromAttr;
  }
  if (
    (typeof HTMLTextAreaElement !== 'undefined' &&
      element instanceof HTMLTextAreaElement) ||
    (typeof HTMLInputElement !== 'undefined' &&
      element instanceof HTMLInputElement)
  ) {
    const prop = (element as HTMLTextAreaElement).maxLength;
    if (typeof prop === 'number' && Number.isInteger(prop) && prop > 0) {
      return prop;
    }
  }
  return null;
}

function readNumericBounds(element: HTMLElement): {
  min: number | null;
  max: number | null;
  step: number | null;
} {
  return {
    min: parseFiniteAttr(element, 'min', 'data-min'),
    max: parseFiniteAttr(element, 'max', 'data-max'),
    step: parsePositiveStepAttr(element),
  };
}

function readSelectIntegerOptions(element: HTMLSelectElement): number[] {
  return Array.from(element.options ?? [])
    .filter((opt) => !opt.disabled)
    .map((opt) => {
      const trimmed = opt.value.trim();
      if (!/^-?\d+$/.test(trimmed)) return null;
      const parsed = Number(trimmed);
      return Number.isSafeInteger(parsed) ? parsed : null;
    })
    .filter((n): n is number => n !== null);
}

function extractLiveFormLimits(
  form: {
    body: HTMLElement | null;
    bid: HTMLElement | null;
    days: HTMLElement | null;
  },
  isRecurringForm: boolean
): PrefillFormLimits | undefined {
  const limits: PrefillFormLimits = {};

  if (form.body) {
    const maxLen = readMaxLength(form.body);
    if (maxLen !== null) {
      limits.body_max_length = maxLen;
    }
  }

  if (form.bid) {
    const { min, max, step } = readNumericBounds(form.bid);
    if (min !== null) limits.bid_min = min;
    if (max !== null) limits.bid_max = max;
    if (step !== null) limits.bid_step = step;
  }

  if (form.days && !isRecurringForm) {
    if (
      typeof HTMLSelectElement !== 'undefined' &&
      form.days instanceof HTMLSelectElement
    ) {
      const options = [...new Set(readSelectIntegerOptions(form.days))].sort(
        (a, b) => a - b
      );
      if (options.length > 0) {
        limits.days_min = options[0];
        limits.days_max = options[options.length - 1];
        if (options.length >= 2) {
          const diff = options[1] - options[0];
          if (
            diff > 0 &&
            options.every((val, idx) => idx === 0 || val - options[idx - 1] === diff)
          ) {
            limits.days_step = diff;
          }
        }
      }
    } else {
      const { min, max, step } = readNumericBounds(form.days);
      if (min !== null && min >= 0) limits.days_min = Math.ceil(min);
      if (max !== null && max >= 0) limits.days_max = Math.floor(max);
      if (step !== null && step >= 1) limits.days_step = Math.round(step);
    }
  }

  return Object.keys(limits).length > 0 ? limits : undefined;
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

function normalizeDecimal(value: number): number {
  return Number(value.toFixed(6));
}

function snapValueToStep(
  clamped: number,
  min: number | null,
  max: number | null,
  step: number,
  requireInteger: boolean
): number | null {
  const base = min ?? 0;
  const eps = 1e-7;
  const kDown = Math.floor((clamped - base) / step + eps);
  const kUp = Math.ceil((clamped - base) / step - eps);

  const candidates = [kDown, kUp]
    .map((k) => normalizeDecimal(base + k * step))
    .filter((val) => {
      if (min !== null && val < min - eps) return false;
      if (max !== null && val > max + eps) return false;
      if (requireInteger && !Number.isInteger(val)) return false;
      return true;
    });

  if (candidates.length === 0) {
    return null;
  }

  let best = candidates[0];
  let bestDist = Math.abs(best - clamped);
  for (const cand of candidates.slice(1)) {
    const dist = Math.abs(cand - clamped);
    if (dist < bestDist - eps || (Math.abs(dist - bestDist) <= eps && cand > best)) {
      best = cand;
      bestDist = dist;
    }
  }
  return best;
}

type NumericResolution =
  | { kind: 'ok'; value: number }
  | { kind: 'unmappable' }
  | { kind: 'invalid_step'; reason: string };

function resolveBidForForm(
  rawBid: number,
  element: HTMLElement | null
): NumericResolution {
  const rounded = Math.round(rawBid);
  if (!element) return { kind: 'ok', value: rounded };
  const { min, max, step } = readNumericBounds(element);
  if (min !== null && max !== null && min > max) {
    return { kind: 'unmappable' };
  }
  if (step !== null) {
    let clamped = rawBid;
    if (min !== null && clamped < min) clamped = min;
    if (max !== null && clamped > max) clamped = max;
    const snapped = snapValueToStep(clamped, min, max, step, false);
    if (snapped === null) {
      return {
        kind: 'invalid_step',
        reason: `Bid value cannot satisfy step=${step} within form bounds`,
      };
    }
    return { kind: 'ok', value: snapped };
  }
  const clamped = clampIntegerToBounds(rounded, min, max);
  return clamped === null ? { kind: 'unmappable' } : { kind: 'ok', value: clamped };
}

function resolveDeliveryDaysForForm(
  rawDays: number,
  element: HTMLElement | null
): NumericResolution {
  const rounded = Math.round(rawDays);
  if (!element) return { kind: 'ok', value: rounded };
  const { min, max, step } = readNumericBounds(element);
  if (min !== null && max !== null && min > max) {
    return { kind: 'unmappable' };
  }

  if (
    typeof HTMLSelectElement !== 'undefined' &&
    element instanceof HTMLSelectElement
  ) {
    const clamped = clampIntegerToBounds(rounded, min, max);
    if (clamped === null) {
      return { kind: 'unmappable' };
    }
    const validOptions = readSelectIntegerOptions(element);
    if (validOptions.length === 0) {
      return { kind: 'unmappable' };
    }
    if (validOptions.includes(clamped)) {
      return { kind: 'ok', value: clamped };
    }
    let best = validOptions[0];
    let bestDist = Math.abs(best - clamped);
    for (const candidate of validOptions.slice(1)) {
      const dist = Math.abs(candidate - clamped);
      if (dist < bestDist || (dist === bestDist && candidate > best)) {
        best = candidate;
        bestDist = dist;
      }
    }
    return { kind: 'ok', value: best };
  }

  const clamped = clampIntegerToBounds(rounded, min, max);
  if (clamped === null) {
    return { kind: 'unmappable' };
  }
  if (step !== null) {
    const snapped = snapValueToStep(clamped, min, max, step, true);
    if (snapped === null) {
      return {
        kind: 'invalid_step',
        reason: `Delivery days cannot satisfy step=${step} within form bounds`,
      };
    }
    return { kind: 'ok', value: snapped };
  }
  return { kind: 'ok', value: clamped };
}

function verifyWrittenElement(
  element: HTMLElement,
  expectedValue: string,
  fieldName: string,
  numeric: boolean
): string | null {
  const actual = readFieldValue(element);
  if (numeric) {
    const actualNum = Number(actual.trim());
    const expectedNum = Number(expectedValue);
    if (
      actual.trim().length === 0 ||
      !Number.isFinite(actualNum) ||
      Math.abs(actualNum - expectedNum) > 1e-6
    ) {
      return `Form field "${fieldName}" rejected written value "${expectedValue}"`;
    }
  } else if (actual !== expectedValue) {
    return `Form field "${fieldName}" rejected or truncated written text`;
  }

  const validatable = element as HTMLInputElement;
  if (typeof validatable.checkValidity === 'function') {
    try {
      if (!validatable.checkValidity()) {
        const msg = validatable.validationMessage?.trim();
        return msg
          ? `Form field "${fieldName}" failed validation: ${msg}`
          : `Form field "${fieldName}" failed browser constraint validation`;
      }
    } catch {
      return `Form field "${fieldName}" failed browser constraint validation`;
    }
  }
  return null;
}

type FieldAttemptResult =
  | { kind: 'outcome'; outcome: AutofillFieldOutcome }
  | { kind: 'validation_error'; reason: string };

function attemptFillTextField(
  element: HTMLElement | null,
  fieldName: string,
  value: string,
  forceOverwrite: boolean,
  written: FieldSnapshot[]
): FieldAttemptResult {
  if (!element) {
    return { kind: 'outcome', outcome: 'missing' };
  }
  const existing = readFieldValue(element).trim();
  if (existing.length > 0 && !forceOverwrite) {
    return { kind: 'outcome', outcome: 'skipped_non_empty' };
  }
  const maxLength = readMaxLength(element);
  if (maxLength !== null && value.length > maxLength) {
    return {
      kind: 'validation_error',
      reason: `Proposal text (${value.length} chars) exceeds form maxlength (${maxLength})`,
    };
  }
  const snapshot = captureFieldSnapshot(element);
  if (!writeFieldValue(element, value)) {
    return {
      kind: 'validation_error',
      reason: `Form field "${fieldName}" rejected value write`,
    };
  }
  written.push(snapshot);
  const invalidErr = verifyWrittenElement(element, value, fieldName, false);
  if (invalidErr) {
    return { kind: 'validation_error', reason: invalidErr };
  }
  return { kind: 'outcome', outcome: 'filled' };
}

function attemptFillNumericField(
  element: HTMLElement | null,
  fieldName: string,
  rawValue: number,
  forceOverwrite: boolean,
  resolveValue: (raw: number, el: HTMLElement | null) => NumericResolution,
  written: FieldSnapshot[]
): FieldAttemptResult {
  if (!element) {
    return { kind: 'outcome', outcome: 'missing' };
  }
  const existing = readFieldValue(element).trim();
  if (existing.length > 0 && !forceOverwrite) {
    return { kind: 'outcome', outcome: 'skipped_non_empty' };
  }
  const resolved = resolveValue(rawValue, element);
  if (resolved.kind === 'unmappable') {
    return { kind: 'outcome', outcome: 'missing' };
  }
  if (resolved.kind === 'invalid_step') {
    return { kind: 'validation_error', reason: resolved.reason };
  }
  const strVal = String(resolved.value);
  const snapshot = captureFieldSnapshot(element);
  if (!writeFieldValue(element, strVal)) {
    return {
      kind: 'validation_error',
      reason: `Form field "${fieldName}" rejected value "${strVal}"`,
    };
  }
  written.push(snapshot);
  const invalidErr = verifyWrittenElement(element, strVal, fieldName, true);
  if (invalidErr) {
    return { kind: 'validation_error', reason: invalidErr };
  }
  return { kind: 'outcome', outcome: 'filled' };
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

function isButtonDisabled(btn: HTMLElement): boolean {
  const b = btn as HTMLButtonElement;
  return Boolean(
    b.disabled ||
      btn.hasAttribute?.('disabled') ||
      btn.getAttribute?.('aria-disabled') === 'true'
  );
}

/**
 * Pure document-level autofill runner.
 * NEVER submits any marketplace form unless `task.payload.submit === true` AND every
 * live DOM safety check passes (verified submit selector, no CAPTCHA/challenge, all
 * required fields filled & valid, form valid, visible enabled submit button).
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
  const recurringForm = adapter.isRecurringForm?.(doc) ?? false;
  const formLimits = extractLiveFormLimits(form, recurringForm);
  const fields: AutofillFieldResult[] = [];
  const written: FieldSnapshot[] = [];

  const failAndRollback = (reason: string): AutofillTaskOutcome => {
    rollbackFieldWrites(written);
    return {
      id: task.id,
      status: 'form_not_found',
      fields: [],
      ...(formLimits ? { formLimits } : {}),
      tabUrl,
      error: reason,
    };
  };

  const bodyAttempt = attemptFillTextField(
    form.body,
    'body',
    task.payload.body,
    task.payload.force_overwrite,
    written
  );
  if (bodyAttempt.kind === 'validation_error') {
    return failAndRollback(bodyAttempt.reason);
  }
  fields.push({ field: 'body', outcome: bodyAttempt.outcome });

  if (
    typeof task.payload.bid_usd === 'number' &&
    Number.isFinite(task.payload.bid_usd)
  ) {
    const bidAttempt = attemptFillNumericField(
      form.bid,
      'bid_usd',
      task.payload.bid_usd,
      task.payload.force_overwrite,
      resolveBidForForm,
      written
    );
    if (bidAttempt.kind === 'validation_error') {
      return failAndRollback(bidAttempt.reason);
    }
    fields.push({ field: 'bid_usd', outcome: bidAttempt.outcome });
  }

  if (
    !recurringForm &&
    typeof task.payload.delivery_days === 'number' &&
    Number.isFinite(task.payload.delivery_days)
  ) {
    const daysAttempt = attemptFillNumericField(
      form.days,
      'delivery_days',
      task.payload.delivery_days,
      task.payload.force_overwrite,
      resolveDeliveryDaysForForm,
      written
    );
    if (daysAttempt.kind === 'validation_error') {
      return failAndRollback(daysAttempt.reason);
    }
    fields.push({ field: 'delivery_days', outcome: daysAttempt.outcome });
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
      ...(formLimits ? { formLimits } : {}),
      tabUrl,
      error: `Could not locate proposal form fields on ${adapter.id}`,
    };
  }

  if (filledCount > 0) {
    highlightTarget(form.container ?? form.body);
  }

  const baseStatus: AutofillStatus =
    filledCount === fields.length ? 'applied' : 'partial';

  if (!task.payload.submit) {
    return {
      id: task.id,
      status: baseStatus,
      fields,
      ...(formLimits ? { formLimits } : {}),
      tabUrl,
    };
  }

  const blockSubmit = (
    submitBlockReason: SubmitBlockReason,
    error: string
  ): AutofillTaskOutcome => ({
    id: task.id,
    status: 'submit_blocked',
    fields,
    ...(formLimits ? { formLimits } : {}),
    submitBlockReason,
    tabUrl,
    error,
  });

  if (!adapter.submitSelectorsVerified) {
    return blockSubmit(
      'submit_selectors_unverified',
      `${adapter.id} submit button selector is not verified yet (#48) — left form prefilled`
    );
  }

  if (adapter.detectCaptcha(doc, form.container)) {
    return blockSubmit(
      'captcha_detected',
      `CAPTCHA or anti-bot challenge detected on ${adapter.id} — left form prefilled`
    );
  }

  if (fields.some((f) => f.outcome === 'skipped_non_empty')) {
    return blockSubmit(
      'field_skipped_non_empty',
      'Existing value was kept in one or more fields — stopped before clicking Submit'
    );
  }

  if (fields.some((f) => f.outcome === 'missing')) {
    return blockSubmit(
      'missing_required_field',
      'One or more required form fields could not be found — stopped before clicking Submit'
    );
  }

  if (!form.body || readFieldValue(form.body).trim().length === 0) {
    return blockSubmit(
      'missing_required_field',
      'Proposal body field is empty — stopped before clicking Submit'
    );
  }

  if (
    typeof task.payload.bid_usd !== 'number' ||
    !Number.isFinite(task.payload.bid_usd) ||
    task.payload.bid_usd <= 0 ||
    !form.bid
  ) {
    return blockSubmit(
      'missing_required_field',
      'Valid bid amount is required before auto-submit'
    );
  }
  const bidVal = Number(readFieldValue(form.bid).trim());
  if (!Number.isFinite(bidVal) || bidVal <= 0) {
    return blockSubmit(
      'invalid_field_value',
      'Bid field value is invalid — stopped before clicking Submit'
    );
  }
  const bidCheck = verifyWrittenElement(form.bid, readFieldValue(form.bid), 'bid_usd', true);
  if (bidCheck) {
    return blockSubmit('invalid_field_value', bidCheck);
  }

  if (!recurringForm) {
    if (
      typeof task.payload.delivery_days !== 'number' ||
      !Number.isFinite(task.payload.delivery_days) ||
      task.payload.delivery_days < 1 ||
      !form.days
    ) {
      return blockSubmit(
        'missing_required_field',
        'Valid delivery duration is required before auto-submit'
      );
    }
    const daysVal = Number(readFieldValue(form.days).trim());
    if (!Number.isInteger(daysVal) || daysVal < 1) {
      return blockSubmit(
        'invalid_field_value',
        'Delivery days field value is invalid — stopped before clicking Submit'
      );
    }
    const daysCheck = verifyWrittenElement(
      form.days,
      readFieldValue(form.days),
      'delivery_days',
      true
    );
    if (daysCheck) {
      return blockSubmit('invalid_field_value', daysCheck);
    }
  }

  if (baseStatus !== 'applied') {
    return blockSubmit(
      'partial_fill',
      'Form was only partially filled — stopped before clicking Submit'
    );
  }

  if (
    form.container &&
    typeof (form.container as HTMLFormElement).checkValidity === 'function'
  ) {
    try {
      if (!(form.container as HTMLFormElement).checkValidity()) {
        return blockSubmit(
          'form_validation_failed',
          'Browser form validation failed — stopped before clicking Submit'
        );
      }
    } catch {
      return blockSubmit(
        'form_validation_failed',
        'Browser form validation threw an error — stopped before clicking Submit'
      );
    }
  }

  const submitButton = adapter.findSubmitButton(doc, form.container);
  if (!submitButton) {
    return blockSubmit(
      'submit_button_not_found',
      `Could not locate verified submit button on ${adapter.id} — left form prefilled`
    );
  }

  if (isButtonDisabled(submitButton)) {
    return blockSubmit(
      'submit_button_disabled',
      `Submit button on ${adapter.id} is disabled — left form prefilled`
    );
  }

  submitButton.click();

  return {
    id: task.id,
    status: 'submitted',
    fields,
    ...(formLimits ? { formLimits } : {}),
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
