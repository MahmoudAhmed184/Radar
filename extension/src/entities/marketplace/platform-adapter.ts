import type { MarketplacePlatform } from '../../bridge/protocol';

export interface AutofillFormFields {
  body: HTMLElement | null;
  bid: HTMLElement | null;
  days: HTMLElement | null;
  container: HTMLElement | null;
}

export interface PlatformAdapter {
  readonly id: MarketplacePlatform;
  readonly host: string;
  /**
   * False when selectors have not been verified against a live logged-in session.
   * Unverified adapters immediately return `unsupported`.
   */
  readonly selectorsVerified: boolean;
  readonly bodySelectors: readonly string[];
  readonly bidSelectors: readonly string[];
  readonly daysSelectors: readonly string[];
  readonly alreadyBidSelectors: readonly string[];
  readonly formContainerSelectors: readonly string[];
  matchesPage(rawUrl: string): boolean;
  detectLogin(doc: Document): boolean;
  detectAlreadyBid(doc: Document): boolean;
  isRecurringForm?(doc: Document): boolean;
  findFormFields(doc: Document): AutofillFormFields;
}

export function isVisibleFormElement(
  element: Element | null
): element is HTMLElement {
  if (!element || typeof HTMLElement === 'undefined') {
    return false;
  }
  if (!(element instanceof HTMLElement)) {
    return false;
  }
  if (element.hidden || element.getAttribute('aria-hidden') === 'true') {
    return false;
  }
  if (
    element.style?.display === 'none' ||
    element.style?.visibility === 'hidden'
  ) {
    return false;
  }
  return element.isConnected ?? true;
}

export function isWritableField(
  element: Element | null
): element is HTMLElement {
  if (!isVisibleFormElement(element)) {
    return false;
  }
  if (
    element.hasAttribute('disabled') ||
    element.getAttribute('aria-disabled') === 'true'
  ) {
    return false;
  }
  if (
    typeof HTMLSelectElement !== 'undefined' &&
    element instanceof HTMLSelectElement
  ) {
    return !element.disabled;
  }
  if (
    (typeof HTMLTextAreaElement !== 'undefined' &&
      element instanceof HTMLTextAreaElement) ||
    (typeof HTMLInputElement !== 'undefined' &&
      element instanceof HTMLInputElement)
  ) {
    return !element.disabled && !element.readOnly;
  }
  return Boolean(
    element.isContentEditable ||
      element.getAttribute('contenteditable') === 'true'
  );
}
