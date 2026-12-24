import type { BridgeAiProvider } from './chat-url';

export interface AiProviderDomAdapter {
  readonly id: BridgeAiProvider;
  readonly hosts: readonly string[];
  readonly inputSelectors: readonly string[];
  readonly sendButtonSelectors: readonly string[];
  readonly stopButtonSelectors: readonly string[];
  readonly assistantMessageSelectors: readonly string[];
  readonly thinkingNodeSelectors: readonly string[];
  detectLogin(doc: Document): boolean;
  detectCaptcha(doc: Document): boolean;
  detectRateLimit(doc: Document): boolean;
  findInput(doc: Document): HTMLElement | null;
  findSendButton(doc: Document): HTMLElement | null;
  findStopButton(doc: Document): HTMLElement | null;
  extractLatestReply(doc: Document): string;
}

export function isElementVisible(element: Element | null): element is HTMLElement {
  if (!element || typeof HTMLElement === 'undefined') {
    return false;
  }
  if (!(element instanceof HTMLElement)) {
    return false;
  }
  if (element.hidden || element.getAttribute('aria-hidden') === 'true') {
    return false;
  }
  if (element.style?.display === 'none' || element.style?.visibility === 'hidden') {
    return false;
  }
  return element.isConnected ?? true;
}

export function isEditableInput(element: Element | null): element is HTMLElement {
  if (!element || typeof HTMLElement === 'undefined') {
    return false;
  }
  if (!(element instanceof HTMLElement)) {
    return false;
  }
  if (
    element.hasAttribute('disabled') ||
    element.getAttribute('aria-disabled') === 'true' ||
    element.getAttribute('contenteditable') === 'false'
  ) {
    return false;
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
      element.getAttribute('contenteditable') === 'true' ||
      element.classList.contains('ProseMirror') ||
      element.getAttribute('role') === 'textbox'
  );
}

const UNIVERSAL_EXCLUDED_SELECTORS = [
  'button',
  'time',
  'summary',
  'details',
  'svg',
  'script',
  'style',
  'noscript',
  '.sr-only',
  '[class*="sr-only"]',
  '[class*="visually-hidden"]',
  '[data-testid*="timestamp"]',
  '[data-testid*="thinking"]',
  '[data-testid*="thought"]',
  '[data-testid*="reasoning"]',
  '[data-testid*="skill"]',
] as const;

const BLOCK_TAGS = new Set([
  'P',
  'DIV',
  'SECTION',
  'ARTICLE',
  'H1',
  'H2',
  'H3',
  'H4',
  'H5',
  'H6',
  'PRE',
  'BLOCKQUOTE',
  'TR',
  'UL',
  'OL',
]);

function renderNodeText(node: Node): string {
  if (node.nodeType === 3) {
    // TEXT_NODE
    return node.nodeValue ?? '';
  }
  if (node.nodeType !== 1) {
    return '';
  }
  const el = node as Element;
  const tag = el.tagName.toUpperCase();
  if (tag === 'BR') {
    return '\n';
  }
  if (tag === 'LI') {
    const parentTag = el.parentElement?.tagName.toUpperCase();
    const inner = Array.from(el.childNodes).map(renderNodeText).join('').trim();
    if (!inner) return '';
    if (parentTag === 'OL') {
      const idx =
        Array.from(el.parentElement?.children ?? []).indexOf(el) + 1;
      return `\n${idx}. ${inner}\n`;
    }
    return `\n- ${inner}\n`;
  }
  const inner = Array.from(el.childNodes).map(renderNodeText).join('');
  if (BLOCK_TAGS.has(tag)) {
    return `\n${inner}\n`;
  }
  return inner;
}

function cleanExtractedText(raw: string): string {
  return raw
    // Strip icon-font private-use glyphs that render as tofu boxes.
    .replace(/[\uE000-\uF8FF]/g, '')
    .replace(/\r\n?/g, '\n')
    .split('\n')
    .map((line) => line.replace(/[ \t\u00A0]+/g, ' ').trim())
    .join('\n')
    .replace(/\n{3,}/g, '\n\n')
    // Strip accidental provider speaker or thinking-card header lines if not marked sr-only.
    .replace(/^(?:Claude responded|ChatGPT said|Gemini said)\s*:\s*\n?/i, '')
    .replace(
      /^(?:Worked|Thought)\s+for\s+\d+(?:\.\d+)?\s*(?:ms|s|m|h|sec(?:onds?)?|min(?:utes?)?)\s*\n+/i,
      ''
    )
    .replace(/^Writing\s*\n+/i, '')
    .trim();
}

export function extractTextExcludingNodes(
  container: Element,
  excludedSelectors: readonly string[]
): string {
  const clone = container.cloneNode(true) as Element;
  const allSelectors = [...excludedSelectors, ...UNIVERSAL_EXCLUDED_SELECTORS];
  for (const selector of allSelectors) {
    for (const node of clone.querySelectorAll(selector)) {
      node.remove();
    }
  }
  return cleanExtractedText(renderNodeText(clone));
}
