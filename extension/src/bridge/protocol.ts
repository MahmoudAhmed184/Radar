import type { BridgeAiProvider } from '../entities/ai/chat-url';

export const BRIDGE_DEFAULT_PORT = 8788;
export const BRIDGE_PROTOCOL_VERSION = 1;
export const BRIDGE_CLOSE_DISPLACED = 4001;
export const BRIDGE_CLOSE_AUTH_FAILED = 4002;
export const BRIDGE_KEEPALIVE_MS = 20_000;
export const BRIDGE_PROMPT_MAX_CHARS = 20_000;
export const COMPLETED_RESULT_TTL_MS = 5 * 60 * 1000;

export type BridgeCommandKind =
  | 'ai_generate'
  | 'auth_fetch'
  | 'autofill_proposal';

export type AiGenerateStatus =
  | 'injected'
  | 'clicked'
  | 'completed'
  | 'login_required'
  | 'captcha_required'
  | 'rate_limited'
  | 'permission_required'
  | 'selector_failed'
  | 'timeout'
  | 'extraction_failed'
  | 'cancelled'
  | 'interrupted';

export interface AiGeneratePayload {
  provider: BridgeAiProvider;
  chat_url: string;
  prompt: string;
  auto_click: boolean;
  launched_tab?: boolean;
}

export type BridgeMessage =
  | { kind: 'auth'; protocol_version: number; token: string }
  | { kind: 'auth_ok'; protocol_version: number }
  | {
      kind: 'auth_error';
      protocol_version: number;
      code: number;
      message: string;
    }
  | { kind: 'ping'; protocol_version: number; ts_ms: number }
  | { kind: 'pong'; protocol_version: number; ts_ms: number }
  | {
      kind: 'command';
      id: string;
      protocol_version: number;
      command: BridgeCommandKind;
      timeout_ms: number;
      ai_generate?: AiGeneratePayload;
    }
  | { kind: 'cancel'; id: string; protocol_version: number }
  | {
      kind: 'ai_generate_result';
      id: string;
      protocol_version: number;
      status: AiGenerateStatus;
      output?: string;
      tab_url?: string;
      error?: string;
    };

export type BridgeConnectionState =
  | 'disconnected'
  | 'connecting'
  | 'connected'
  | 'auth_failed'
  | 'displaced';

export interface BridgeConfig {
  port: number;
  token: string;
}
