import type { MarketplacePlatform } from '../../bridge/protocol';
import { MARKETPLACE_HOSTS, isKnownLoginRedirectUrl } from './hosts';
import {
  isVisibleFormElement,
  isWritableField,
  type PlatformAdapter,
} from './platform-adapter';

function createBasePlatformAdapter(config: {
  id: MarketplacePlatform;
  selectorsVerified: boolean;
  bodySelectors: readonly string[];
  bidSelectors: readonly string[];
  daysSelectors: readonly string[];
  alreadyBidSelectors: readonly string[];
  alreadyBidTextPattern?: RegExp;
  formContainerSelectors: readonly string[];
  isRecurringForm?: (
    doc: Document,
    queryFirst: (
      doc: Document,
      selectors: readonly string[],
      writable?: boolean
    ) => HTMLElement | null
  ) => boolean;
}): PlatformAdapter {
  const host = MARKETPLACE_HOSTS[config.id];

  const queryFirst = (
    doc: Document,
    selectors: readonly string[],
    writable = false
  ): HTMLElement | null => {
    for (const selector of selectors) {
      const nodes = doc.querySelectorAll(selector);
      for (const node of nodes) {
        if (writable) {
          if (!isWritableField(node)) continue;
          return node;
        }
        if (!isVisibleFormElement(node)) continue;
        return node;
      }
    }
    return null;
  };

  return {
    id: config.id,
    host,
    selectorsVerified: config.selectorsVerified,
    bodySelectors: config.bodySelectors,
    bidSelectors: config.bidSelectors,
    daysSelectors: config.daysSelectors,
    alreadyBidSelectors: config.alreadyBidSelectors,
    formContainerSelectors: config.formContainerSelectors,
    matchesPage(rawUrl: string): boolean {
      if (!rawUrl) return false;
      try {
        const parsed = new URL(rawUrl);
        return (
          parsed.protocol === 'https:' && parsed.hostname.toLowerCase() === host
        );
      } catch {
        return false;
      }
    },
    detectLogin(doc: Document): boolean {
      if (isKnownLoginRedirectUrl(doc.location?.href)) {
        return true;
      }
      const loginForm = doc.querySelector(
        'input[type="password"], form[action*="login"], form[action*="signin"], form[action*="accounts.hsoub.com"]'
      );
      if (loginForm && isVisibleFormElement(loginForm)) {
        return true;
      }
      if (queryFirst(doc, config.bodySelectors, true)) {
        return false;
      }
      const loginLink = doc.querySelector(
        'a[href="/login"], a[href$="/login"], a[href*="/login?"], a[href*="/signin"], a[href*="accounts.hsoub.com/login"]'
      );
      if (loginLink && isVisibleFormElement(loginLink)) {
        return true;
      }
      for (const selector of config.alreadyBidSelectors) {
        const node = doc.querySelector(selector);
        if (node && isVisibleFormElement(node)) {
          return false;
        }
      }
      const text = (doc.body?.textContent ?? '').toLowerCase();
      return /تسجيل\s+(?:ال)?دخول|sign in to continue|log in to continue/.test(text);
    },
    detectAlreadyBid(doc: Document): boolean {
      for (const selector of config.alreadyBidSelectors) {
        const node = doc.querySelector(selector);
        if (node && isVisibleFormElement(node)) {
          return true;
        }
      }
      if (
        config.alreadyBidTextPattern &&
        !queryFirst(doc, config.bodySelectors, true)
      ) {
        const text = doc.body?.textContent ?? '';
        if (config.alreadyBidTextPattern.test(text)) {
          return true;
        }
      }
      return false;
    },
    isRecurringForm(doc: Document): boolean {
      return config.isRecurringForm ? config.isRecurringForm(doc, queryFirst) : false;
    },
    findFormFields(doc: Document) {
      const body = queryFirst(doc, config.bodySelectors, true);
      const bid = queryFirst(doc, config.bidSelectors, true);
      const days = queryFirst(doc, config.daysSelectors, true);
      const container =
        queryFirst(doc, config.formContainerSelectors, false) ??
        body?.closest?.('form') ??
        null;
      return { body, bid, days, container };
    },
  };
}

/**
 * Mostaql bid form selectors (verified live on logged-in project 1300746:
 * `<form id="project__bid" action="https://mostaql.com/bid">` inside `#add-bid`,
 * with `#bid__details`, `#bid__cost`, and `#bid__period`).
 */
const mostaqlAdapter = createBasePlatformAdapter({
  id: 'mostaql',
  selectorsVerified: true,
  formContainerSelectors: [
    'form#project__bid',
    '#add-bid',
    '#add-bid-panel',
    'form[action*="/bid"]',
  ],
  bodySelectors: [
    '#bid__details',
    'form#project__bid textarea[name="details"]',
    '#add-bid textarea[name="details"]',
    'textarea[name="details"]',
    'textarea[name="description"]',
  ],
  bidSelectors: [
    '#bid__cost',
    'form#project__bid input[name="cost"]',
    '#add-bid input[name="cost"]',
    'input[name="cost"]',
  ],
  daysSelectors: [
    '#bid__period',
    'form#project__bid input[name="period"]',
    '#add-bid input[name="period"]',
    'input[name="period"]',
  ],
  alreadyBidSelectors: [
    '[data-already-bid="true"]',
    '.already-bid',
    '.bid-submitted',
    '#my-bid',
  ],
  alreadyBidTextPattern: /لقد\s+قدمت\s+عرض|عرضك\s+على\s+هذا\s+المشروع|you\s+have\s+already\s+(?:bid|submitted)/i,
  // Live Mostaql recurring contracts render `<input type="text" id="bid__period" value="شهر" readonly="">`
  // (no `name="period"`) with `<label for="bid__period">يتجدد تلقائيا كل</label>` and
  // `#project-meta-panel` containing `عقد متجدد` / `يتجدد كل` (verified on project 1301615).
  isRecurringForm(doc, queryFirst) {
    const period = doc.querySelector('#bid__period');
    if (
      period &&
      typeof HTMLElement !== 'undefined' &&
      period instanceof HTMLElement
    ) {
      const input = period as HTMLInputElement;
      const typeAttr = (period.getAttribute?.('type') ?? '').toLowerCase();
      const nameAttr = period.getAttribute?.('name');
      if (
        input.readOnly ||
        input.disabled ||
        period.hasAttribute?.('readonly') ||
        period.hasAttribute?.('disabled') ||
        (typeAttr === 'text' && nameAttr !== 'period')
      ) {
        return true;
      }
    }
    const label = doc.querySelector('label[for="bid__period"]');
    if (label && /يتجدد|renew/i.test(label.textContent ?? '')) {
      return true;
    }
    const hasBidForm = Boolean(
      doc.querySelector('form#project__bid, form[action*="/bid"]')
    );
    const hasWritableDays = Boolean(
      queryFirst(
        doc,
        [
          '#bid__period',
          'form#project__bid input[name="period"]',
          '#add-bid input[name="period"]',
          'input[name="period"]',
        ],
        true
      )
    );
    if (hasBidForm && !hasWritableDays) {
      const metaText =
        doc.querySelector('#project-meta-panel')?.textContent ??
        doc.body?.textContent ??
        '';
      if (/عقد\s+متجدد|يتجدد\s+كل/i.test(metaText)) {
        return true;
      }
    }
    return false;
  },
});

/**
 * Khamsat buyer request offer form baseline selectors.
 * Kept enabled (`selectorsVerified: true`) so baseline selectors run; live DOM verification
 * is tracked in #48 (blocked on passing the Khamsat basics exam:
 * https://khbra.com/exams/khamsat-basics).
 */
const khamsatAdapter = createBasePlatformAdapter({
  id: 'khamsat',
  selectorsVerified: true,
  formContainerSelectors: [
    '#proposal-form',
    'form#new_reply',
    'form[action*="/replies"]',
    'form[action*="/requests/"]',
  ],
  bodySelectors: [
    '#proposal-form textarea',
    'form#new_reply textarea',
    'textarea[name="reply[content]"]',
    'textarea[name="content"]',
    'textarea[name="body"]',
    'textarea[name="description"]',
  ],
  bidSelectors: ['input[name="price"]', 'input[name="cost"]'],
  daysSelectors: ['input[name="duration"]', 'input[name="period"]'],
  alreadyBidSelectors: ['[data-already-bid="true"]', '.already-bid'],
  alreadyBidTextPattern: /لقد\s+أضفت\s+رد|you\s+have\s+already\s+replied/i,
});

/**
 * Nafezly project proposal form selectors (verified live on logged-in project 60652:
 * `<form id="offer-form" action="https://nafezly.com/offer/create" method="POST">` with
 * `#offer_description` (`textarea[name="offer_description"]`), `#cost` (`input[name="cost"]`),
 * and `#period` (`input[name="period"]`)).
 */
const nafezlyAdapter = createBasePlatformAdapter({
  id: 'nafezly',
  selectorsVerified: true,
  formContainerSelectors: [
    'form#offer-form',
    'form[action*="/offer/create"]',
    '#add-offer',
    'form[action*="bid"]',
    'form[action*="offer"]',
    'form[action*="proposal"]',
  ],
  bodySelectors: [
    '#offer_description',
    'form#offer-form textarea[name="offer_description"]',
    'textarea[name="offer_description"]',
    '#add-offer textarea[name="description"]',
    '#add-offer textarea[name="details"]',
    'textarea[name="description"]',
    'textarea[name="details"]',
    'textarea[name="offer"]',
    'textarea[name="proposal"]',
  ],
  bidSelectors: [
    '#cost',
    'form#offer-form input[name="cost"]',
    'input[name="price"]',
    'input[name="cost"]',
    'input[name="amount"]',
  ],
  daysSelectors: [
    '#period',
    'form#offer-form input[name="period"]',
    'input[name="duration"]',
    'input[name="days"]',
    'input[name="period"]',
  ],
  alreadyBidSelectors: [
    '[data-already-bid="true"]',
    '.already-bid',
    '.offer-submitted',
  ],
  alreadyBidTextPattern: /لقد\s+قدمت\s+عرض|you\s+have\s+already\s+(?:bid|applied)/i,
});

/**
 * Kafiil bid form selectors (verified live on logged-in project 26974:
 * `<form action="https://kafiil.com/projectBid" method="post">` with
 * `textarea[name="description"]`, `input[type="number"][name="price"]`,
 * and `select[name="duration"]` with integer-day option values).
 */
const kafiilAdapter = createBasePlatformAdapter({
  id: 'kafiil',
  selectorsVerified: true,
  formContainerSelectors: ['form[action*="/projectBid"]'],
  bodySelectors: [
    'form[action*="/projectBid"] textarea[name="description"]',
    'textarea[name="description"]',
  ],
  bidSelectors: [
    'form[action*="/projectBid"] input[name="price"]',
    'input[name="price"]',
  ],
  daysSelectors: [
    'form[action*="/projectBid"] select[name="duration"]',
    'select[name="duration"]',
  ],
  alreadyBidSelectors: [
    '[data-already-bid="true"]',
    '.already-bid',
    '.bid-submitted',
  ],
  alreadyBidTextPattern: /لقد\s+قدمت\s+عرض|عرضك\s+على\s+هذا\s+المشروع|you\s+have\s+already\s+(?:bid|submitted)/i,
});

const PLATFORM_ADAPTERS: Record<MarketplacePlatform, PlatformAdapter> = {
  mostaql: mostaqlAdapter,
  khamsat: khamsatAdapter,
  nafezly: nafezlyAdapter,
  kafiil: kafiilAdapter,
};

export function getMarketplacePlatformAdapter(
  platform: MarketplacePlatform
): PlatformAdapter {
  return PLATFORM_ADAPTERS[platform];
}
