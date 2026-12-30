import type { BridgeAiProvider } from '../entities/ai/chat-url';

export const BRIDGE_DEFAULT_PORT = 8788;
export const BRIDGE_PROTOCOL_VERSION = 2;
export const BRIDGE_CLOSE_DISPLACED = 4001;
export const BRIDGE_CLOSE_AUTH_FAILED = 4002;
export const BRIDGE_KEEPALIVE_MS = 20_000;
export const BRIDGE_PROMPT_MAX_CHARS = 20_000;
export const COMPLETED_RESULT_TTL_MS = 5 * 60 * 1000;
export const AUTH_FETCH_MAX_BYTES = 2 * 1024 * 1024;
export const AUTH_FETCH_TIMEOUT_MS = 15_000;
export const AUTOFILL_TTL_MS = 5 * 60 * 1000;

export type MarketplacePlatform = 'mostaql' | 'khamsat' | 'nafezly' | 'kafiil';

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

export type AutofillStatus =
  | 'applied'
  | 'partial'
  | 'submitted'
  | 'submit_blocked'
  | 'login_required'
  | 'already_bid'
  | 'form_not_found'
  | 'permission_required'
  | 'unsupported'
  | 'expired';

export type SubmitBlockReason =
  | 'captcha_detected'
  | 'missing_required_field'
  | 'invalid_field_value'
  | 'field_skipped_non_empty'
  | 'submit_button_not_found'
  | 'submit_button_disabled'
  | 'submit_selectors_unverified'
  | 'form_validation_failed'
  | 'partial_fill';

export type AutofillFieldOutcome =
  | 'filled'
  | 'skipped_non_empty'
  | 'missing'
  | 'unsupported';

export type AuthFetchStatus =
  | 'ok'
  | 'login_required'
  | 'redirect_blocked'
  | 'challenge_required'
  | 'permission_required'
  | 'rate_limited'
  | 'too_large'
  | 'timeout'
  | 'forbidden_url'
  | 'error';

export interface AiGeneratePayload {
  provider: BridgeAiProvider;
  chat_url: string;
  prompt: string;
  auto_click: boolean;
  launched_tab?: boolean;
}

export interface AuthFetchPayload {
  platform: MarketplacePlatform;
  url: string;
  method?: string;
}

export interface AutofillProposalPayload {
  platform: MarketplacePlatform;
  project_url: string;
  body: string;
  bid_usd?: number;
  delivery_days?: number;
  force_overwrite: boolean;
  submit: boolean;
}

export interface AutofillFieldResult {
  field: string;
  outcome: AutofillFieldOutcome;
}

export interface PrefillFormLimits {
  bid_min?: number;
  bid_max?: number;
  bid_step?: number;
  days_min?: number;
  days_max?: number;
  days_step?: number;
  body_max_length?: number;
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
      auth_fetch?: AuthFetchPayload;
      autofill_proposal?: AutofillProposalPayload;
    }
  | { kind: 'cancel'; id: string; protocol_version: number }
  | { kind: 'close_launched_tab'; protocol_version: number; url: string }
  | {
      kind: 'ai_generate_result';
      id: string;
      protocol_version: number;
      status: AiGenerateStatus;
      output?: string;
      tab_url?: string;
      error?: string;
    }
  | {
      kind: 'auth_fetch_result';
      id: string;
      protocol_version: number;
      status: AuthFetchStatus;
      http_status?: number;
      content_type?: string;
      final_url?: string;
      body?: string;
      login_detected: boolean;
      challenge_detected: boolean;
      retry_after_ms?: number;
      error?: string;
    }
  | {
      kind: 'autofill_proposal_result';
      id: string;
      protocol_version: number;
      status: AutofillStatus;
      fields?: AutofillFieldResult[];
      form_limits?: PrefillFormLimits;
      submit_block_reason?: SubmitBlockReason;
      tab_url?: string;
      error?: string;
    };

export type BridgeResultMessage = Extract<
  BridgeMessage,
  {
    kind:
      | 'ai_generate_result'
      | 'auth_fetch_result'
      | 'autofill_proposal_result';
  }
>;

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
