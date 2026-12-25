import { browser } from 'wxt/browser';
import { AI_HOST_PATTERNS } from '../../src/entities/ai/chat-url';
import {
  ALL_MARKETPLACE_PLATFORMS,
  MARKETPLACE_HOSTS,
  MARKETPLACE_HOST_PATTERNS,
} from '../../src/entities/marketplace/hosts';

const AI_SITES = [
  { label: 'claude.ai', pattern: AI_HOST_PATTERNS.claude[0] },
  { label: 'chatgpt.com', pattern: AI_HOST_PATTERNS.chatgpt[0] },
  { label: 'chat.openai.com', pattern: AI_HOST_PATTERNS.chatgpt[1] },
  { label: 'gemini.google.com', pattern: AI_HOST_PATTERNS.gemini[0] },
] as const;

const MARKETPLACE_SITES = ALL_MARKETPLACE_PLATFORMS.map((platform) => ({
  label: MARKETPLACE_HOSTS[platform],
  pattern: MARKETPLACE_HOST_PATTERNS[platform][0],
}));

const ALL_SITES = [...AI_SITES, ...MARKETPLACE_SITES];

function byId<T extends HTMLElement>(id: string): T {
  const el = document.getElementById(id);
  if (!el) throw new Error(`Missing element #${id}`);
  return el as T;
}

function renderStatus(state: string, lastError: string, pendingTasks: number) {
  const dot = byId('status-dot');
  const label = byId('status-label');
  const pending = byId('pending-count');
  const errCard = byId('error-card');
  const errText = byId('error-text');

  dot.className = 'status-dot';
  if (state === 'connected') {
    dot.classList.add('connected');
    label.textContent = 'Connected';
  } else if (state === 'connecting') {
    dot.classList.add('connecting');
    label.textContent = 'Connecting';
  } else if (state === 'auth_failed') {
    dot.classList.add('error');
    label.textContent = 'Pair required';
  } else if (state === 'displaced') {
    dot.classList.add('error');
    label.textContent = 'Displaced';
  } else {
    label.textContent = 'Disconnected';
  }

  pending.textContent = String(pendingTasks);
  if (lastError && state !== 'connected') {
    errCard.hidden = false;
    errText.textContent = lastError;
  } else {
    errCard.hidden = true;
    errText.textContent = '';
  }
}

async function renderPermissions() {
  const list = byId('perm-list');
  list.innerHTML = '';
  for (const site of ALL_SITES) {
    const granted = await browser.permissions.contains({ origins: [site.pattern] });
    const li = document.createElement('li');
    li.className = 'perm-item';
    const name = document.createElement('span');
    name.textContent = site.label;
    const badge = document.createElement('span');
    badge.className = granted ? 'perm-badge ok' : 'perm-badge';
    badge.textContent = granted ? 'Granted' : 'Not granted';
    li.append(name, badge);
    list.append(li);
  }
}

async function refresh() {
  const status = await browser.runtime.sendMessage({ type: 'radar:popup_status' });
  if (status) {
    byId<HTMLInputElement>('port-input').value = String(status.port ?? 8788);
    const tokenInput = byId<HTMLInputElement>('token-input');
    if (!tokenInput.value && status.token) {
      tokenInput.value = status.token;
    }
    renderStatus(status.state ?? 'disconnected', status.lastError ?? '', status.pendingTasks ?? 0);
  }
  await renderPermissions();
}

byId('save-btn').addEventListener('click', async () => {
  const port = Number(byId<HTMLInputElement>('port-input').value) || 8788;
  const token = byId<HTMLInputElement>('token-input').value.trim();
  await browser.runtime.sendMessage({ type: 'radar:popup_save_config', port, token });
  setTimeout(() => void refresh(), 250);
});

byId('retry-btn').addEventListener('click', async () => {
  await browser.runtime.sendMessage({ type: 'radar:popup_retry' });
  setTimeout(() => void refresh(), 250);
});

byId('grant-chats-btn').addEventListener('click', async () => {
  await browser.permissions.request({ origins: AI_SITES.map((s) => s.pattern) });
  await renderPermissions();
});

byId('grant-marketplaces-btn').addEventListener('click', async () => {
  await browser.permissions.request({
    origins: MARKETPLACE_SITES.map((s) => s.pattern),
  });
  await renderPermissions();
});

byId('grant-all-btn').addEventListener('click', async () => {
  await browser.permissions.request({ origins: ALL_SITES.map((s) => s.pattern) });
  await renderPermissions();
});

byId('copy-error-btn').addEventListener('click', async () => {
  const text = byId('error-text').textContent ?? '';
  if (text) {
    await navigator.clipboard.writeText(text);
  }
});

void refresh();
