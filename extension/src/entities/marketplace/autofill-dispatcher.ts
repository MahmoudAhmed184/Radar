import type {
  ActiveAutofillTask,
  AutofillTaskOutcome,
} from '../../autofill-bridge';
import {
  MARKETPLACE_HOST_PATTERNS,
  isKnownLoginRedirectUrl,
} from './hosts';
import {
  shouldClearPendingAutofill,
  type PendingAutofillDraft,
} from './autofill-store';

export const DEFAULT_AUTOFILL_LOCK_TIMEOUT_MS = 15_000;

export interface AutofillDispatcherDeps {
  loadPendingAutofill: () => Promise<PendingAutofillDraft[]>;
  savePendingAutofill: (items: PendingAutofillDraft[]) => Promise<void>;
  pruneAndExpireAutofill: () => Promise<PendingAutofillDraft[]>;
  getTab: (tabId: number) => Promise<{ url?: string; pendingUrl?: string }>;
  hasPermission: (origins: string[]) => Promise<boolean>;
  injectScript: (tabId: number) => Promise<void>;
  sendAutofillTask: (tabId: number, task: ActiveAutofillTask) => Promise<void>;
  sendBridgeResult: (outcome: AutofillTaskOutcome) => Promise<void>;
  now?: () => number;
  lockTimeoutMs?: number;
}

/**
 * Coordinates single-flight autofill dispatch per request ID.
 * Holds `entry.id` in `injectingAutofillIds` across script injection, content-script
 * execution, and async `sendAutofillResult` storage cleanup so concurrent
 * `waitForTabComplete` and `tabs.onUpdated` events never double-fill a form.
 * Releases the lock on result completion (including `login_required`), timeout,
 * cancellation, or tab close so post-login resumption keeps working.
 */
export function createAutofillDispatcher(deps: AutofillDispatcherDeps) {
  const now = deps.now ?? (() => Date.now());
  const lockTimeoutMs = deps.lockTimeoutMs ?? DEFAULT_AUTOFILL_LOCK_TIMEOUT_MS;

  const injectingAutofillIds = new Set<string>();
  const lockTabs = new Map<string, number>();
  const lockTimers = new Map<string, ReturnType<typeof setTimeout>>();

  function releaseLock(id: string): void {
    const timer = lockTimers.get(id);
    if (timer !== undefined) {
      clearTimeout(timer);
      lockTimers.delete(id);
    }
    lockTabs.delete(id);
    injectingAutofillIds.delete(id);
  }

  function armLock(id: string, tabId: number): void {
    injectingAutofillIds.add(id);
    lockTabs.set(id, tabId);
    const existing = lockTimers.get(id);
    if (existing !== undefined) {
      clearTimeout(existing);
    }
    const timer = setTimeout(() => {
      releaseLock(id);
    }, lockTimeoutMs);
    lockTimers.set(id, timer);
  }

  async function sendAutofillResult(
    outcome: AutofillTaskOutcome
  ): Promise<void> {
    try {
      await deps.sendBridgeResult(outcome);
      if (shouldClearPendingAutofill(outcome.status)) {
        const remaining = (await deps.loadPendingAutofill()).filter(
          (item) => item.id !== outcome.id
        );
        await deps.savePendingAutofill(remaining);
      }
    } finally {
      releaseLock(outcome.id);
    }
  }

  async function injectAndDispatchAutofill(
    entry: PendingAutofillDraft,
    tabId: number
  ): Promise<void> {
    if (injectingAutofillIds.has(entry.id)) return;
    armLock(entry.id, tabId);
    let delegatedToContentScript = false;

    try {
      const livePending = await deps.loadPendingAutofill();
      if (!livePending.some((item) => item.id === entry.id)) {
        return;
      }

      let tabUrl: string | undefined;
      try {
        const tab = await deps.getTab(tabId);
        tabUrl = tab.url || tab.pendingUrl;
      } catch {
        return;
      }

      // Check cross-host login redirects (e.g. accounts.hsoub.com) BEFORE executeScript
      // so login redirects return `login_required` without throwing a host-permission error.
      // Keep the pending draft stored so signing in triggers autofill on return.
      if (isKnownLoginRedirectUrl(tabUrl)) {
        await sendAutofillResult({
          id: entry.id,
          status: 'login_required',
          fields: [],
          tabUrl,
          error: `Please sign in to ${entry.payload.platform}`,
        });
        return;
      }

      if (now() >= entry.expiresAt) {
        await deps.pruneAndExpireAutofill();
        return;
      }

      const origins = [...MARKETPLACE_HOST_PATTERNS[entry.payload.platform]];
      const hasPermission = await deps.hasPermission(origins);
      if (!hasPermission) {
        await sendAutofillResult({
          id: entry.id,
          status: 'permission_required',
          fields: [],
          tabUrl,
          error: `Grant ${entry.payload.platform} host permission in the Radar Companion popup`,
        });
        return;
      }

      await deps.injectScript(tabId);
      await deps.sendAutofillTask(tabId, {
        id: entry.id,
        payload: entry.payload,
      });
      delegatedToContentScript = true;
    } catch (err) {
      await sendAutofillResult({
        id: entry.id,
        status: 'form_not_found',
        fields: [],
        tabUrl: entry.payload.project_url,
        error: err instanceof Error ? err.message : String(err),
      });
    } finally {
      if (!delegatedToContentScript) {
        releaseLock(entry.id);
      }
    }
  }

  function onTabRemoved(removedTabId: number): void {
    for (const [entryId, tabId] of [...lockTabs.entries()]) {
      if (tabId === removedTabId) {
        releaseLock(entryId);
      }
    }
  }

  function isLocked(id: string): boolean {
    return injectingAutofillIds.has(id);
  }

  return {
    injectAndDispatchAutofill,
    sendAutofillResult,
    releaseLock,
    onTabRemoved,
    isLocked,
  };
}
