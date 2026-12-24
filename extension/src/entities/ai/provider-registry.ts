import type { BridgeAiProvider } from './chat-url';
import {
  extractTextExcludingNodes,
  isEditableInput,
  isElementVisible,
  type AiProviderDomAdapter,
} from './provider-adapter';

function createBaseAdapter(config: {
  id: BridgeAiProvider;
  hosts: readonly string[];
  inputSelectors: readonly string[];
  sendButtonSelectors: readonly string[];
  stopButtonSelectors: readonly string[];
  assistantMessageSelectors: readonly string[];
  thinkingNodeSelectors: readonly string[];
}): AiProviderDomAdapter {
  const queryFirstVisible = (
    doc: Document,
    selectors: readonly string[],
    editable = false
  ): HTMLElement | null => {
    for (const selector of selectors) {
      const nodes = doc.querySelectorAll(selector);
      for (const node of nodes) {
        if (!isElementVisible(node)) continue;
        if (editable && !isEditableInput(node)) continue;
        return node;
      }
    }
    return null;
  };

  return {
    ...config,
    detectLogin(doc) {
      const loginForm = doc.querySelector(
        'input[type="password"], form[action*="login"], form[action*="signin"]'
      );
      if (loginForm && isElementVisible(loginForm)) {
        return true;
      }
      // Only check page text for login copy when no editable prompt input is present,
      // so chat sidebar titles (e.g. Arabic "تسجيل الدخول") never cause false positives.
      if (queryFirstVisible(doc, config.inputSelectors, true)) {
        return false;
      }
      const text = (doc.body?.textContent ?? '').toLowerCase();
      return /sign in to continue|log in to continue|تسجيل الدخول/.test(text);
    },
    detectCaptcha(doc) {
      const text = (doc.body?.textContent ?? '').toLowerCase();
      return Boolean(
        doc.querySelector(
          'iframe[src*="challenges.cloudflare.com"], iframe[src*="recaptcha"], iframe[src*="hcaptcha"], .cf-turnstile'
        ) || /verify you are human|checking your browser/.test(text)
      );
    },
    detectRateLimit(doc) {
      const text = (doc.body?.textContent ?? '').toLowerCase();
      return /usage limit reached|too many requests|you(?:'|’)ve reached your limit|rate limit exceeded/.test(
        text
      );
    },
    findInput(doc) {
      return queryFirstVisible(doc, config.inputSelectors, true);
    },
    findSendButton(doc) {
      for (const selector of config.sendButtonSelectors) {
        const nodes = doc.querySelectorAll(selector);
        for (const node of nodes) {
          if (!isElementVisible(node)) continue;
          if (
            node.hasAttribute('disabled') ||
            node.getAttribute('aria-disabled') === 'true'
          ) {
            continue;
          }
          return node;
        }
      }
      return null;
    },
    findStopButton(doc) {
      return queryFirstVisible(doc, config.stopButtonSelectors, false);
    },
    extractLatestReply(doc) {
      for (const selector of config.assistantMessageSelectors) {
        const nodes = doc.querySelectorAll(selector);
        if (nodes.length === 0) continue;
        for (let i = nodes.length - 1; i >= 0; i--) {
          const candidate = nodes[i];
          // Never accidentally extract the user's own prompt turn on generic turn fallbacks.
          const role = candidate.getAttribute?.('data-message-author-role');
          const turn = candidate.getAttribute?.('data-turn');
          if (role === 'user' || turn === 'user') continue;
          if (
            selector === 'article[data-testid^="conversation-turn-"]' &&
            candidate.querySelector?.(
              '[data-message-author-role="user"], [data-turn="user"]'
            ) &&
            !candidate.querySelector?.(
              '[data-message-author-role="assistant"], [data-turn="assistant"]'
            )
          ) {
            continue;
          }
          const insideExcluded = config.thinkingNodeSelectors.some((excl) => {
            try {
              return Boolean(candidate.closest?.(excl));
            } catch {
              return false;
            }
          });
          if (insideExcluded) continue;
          const text = extractTextExcludingNodes(
            candidate,
            config.thinkingNodeSelectors
          );
          if (text) return text;
        }
      }
      return '';
    },
  };
}

const claudeAdapter = createBaseAdapter({
  id: 'claude',
  hosts: ['claude.ai'],
  inputSelectors: [
    'div.ProseMirror[contenteditable="true"]',
    '[data-testid="chat-input"][contenteditable="true"]',
    'fieldset [contenteditable="true"]',
    '[contenteditable="true"][role="textbox"]',
  ],
  sendButtonSelectors: [
    'button[aria-label="Send message"]',
    'button[aria-label*="Send"]',
    'button[data-testid="send-button"]',
    'fieldset button[type="submit"]',
  ],
  stopButtonSelectors: [
    'button[aria-label="Stop response"]',
    'button[aria-label*="Stop"]',
    'button[data-testid="stop-button"]',
  ],
  assistantMessageSelectors: [
    '[data-testid="assistant-message"] .standard-markdown',
    '.font-claude-response .standard-markdown',
    '.font-claude-response-body',
    '.standard-markdown',
    '[data-testid="assistant-message"]',
    '.font-claude-response',
    '.font-claude-message',
  ],
  thinkingNodeSelectors: [
    '[data-testid*="thinking"]',
    '[data-testid*="thought"]',
    '[data-testid*="skill"]',
    '[data-testid*="artifact"]',
    '[data-testid*="tool"]',
    '[data-testid*="action"]',
    '[data-testid*="timestamp"]',
    'details',
    '.thinking-block',
    '[class*="thinking"]',
    '[class*="thought"]',
    '[class*="reasoning"]',
    '[class*="sr-only"]',
    '.sr-only',
    'button',
    'time',
  ],
});

const chatgptAdapter = createBaseAdapter({
  id: 'chatgpt',
  hosts: ['chatgpt.com', 'chat.openai.com'],
  inputSelectors: [
    '#prompt-textarea[contenteditable="true"]',
    'div.ProseMirror#prompt-textarea',
    '#prompt-textarea textarea',
    'textarea#prompt-textarea',
    'div.ProseMirror[contenteditable="true"]',
  ],
  sendButtonSelectors: [
    'button[data-testid="send-button"]',
    'button[data-testid="composer-submit-button"]',
    'button#composer-submit-button',
    'button[aria-label*="Send prompt"]',
    'button[aria-label*="Send message"]',
    'button[aria-label*="Send"]:not([aria-label*="voice" i]):not([aria-label*="dictat" i])',
    'button[aria-label*="إرسال"]',
    'form button[type="submit"]:not([aria-label*="voice" i]):not([aria-label*="dictat" i])',
  ],
  stopButtonSelectors: [
    'button[data-testid="stop-button"]',
    'button[aria-label*="Stop streaming"]',
    'button[aria-label*="Stop"]',
  ],
  assistantMessageSelectors: [
    '[data-testid*="writing"] .markdown',
    '[data-testid*="writing"] [class*="markdown"]',
    '[data-testid*="writing"] .ProseMirror',
    '[data-writing-block] .markdown',
    '[data-writing-block]',
    '[data-message-author-role="assistant"] .markdown',
    '[data-message-author-role="assistant"] [class*="markdown"]',
    '[data-message-author-role="assistant"] .prose',
    '[data-message-author-role="assistant"]',
    'article[data-testid^="conversation-turn-"] [data-message-author-role="assistant"]',
    'article[data-testid^="conversation-turn-"] .markdown',
    'article[data-testid^="conversation-turn-"] [class*="markdown"]',
    '[data-turn="assistant"] .markdown',
    '[data-turn="assistant"] [class*="markdown"]',
    '[data-turn="assistant"]',
    'article[data-testid^="conversation-turn-"]',
  ],
  thinkingNodeSelectors: [
    '[data-testid*="thought"]',
    '[data-testid*="reasoning"]',
    '.thought-container',
    'details.thinking',
  ],
});

const geminiAdapter = createBaseAdapter({
  id: 'gemini',
  hosts: ['gemini.google.com'],
  inputSelectors: [
    'rich-textarea [contenteditable="true"]',
    '.ql-editor[contenteditable="true"]',
    '[contenteditable="true"][role="textbox"]',
    'textarea',
  ],
  sendButtonSelectors: [
    'button.send-button',
    '.send-button-container button',
    'button[aria-label="Send message"]',
    'button[aria-label*="Send message"]',
    'button[aria-label*="Submit"]',
    'button[aria-label*="Send"]:not([aria-label*="voice" i]):not([aria-label*="mic" i])',
    'button[aria-label*="إرسال"]',
    'button[mattooltip*="Send" i]',
    'rich-textarea ~ div button.send-button',
    'div.input-area-container button[aria-label*="Send" i]',
  ],
  stopButtonSelectors: [
    'button[aria-label*="Stop response"]',
    'button[aria-label*="Stop"]',
  ],
  assistantMessageSelectors: [
    'model-response .markdown',
    'message-content .markdown',
    'model-response',
  ],
  thinkingNodeSelectors: [
    'model-thoughts',
    '.thoughts-container',
    '[data-test-id*="thought"]',
    '.reasoning-panel',
  ],
});

const AI_PROVIDER_ADAPTERS: Record<BridgeAiProvider, AiProviderDomAdapter> = {
  claude: claudeAdapter,
  chatgpt: chatgptAdapter,
  gemini: geminiAdapter,
};

export function getAiProviderAdapter(provider: BridgeAiProvider): AiProviderDomAdapter {
  return AI_PROVIDER_ADAPTERS[provider];
}
