import {
  BRIDGE_CLOSE_AUTH_FAILED,
  BRIDGE_CLOSE_DISPLACED,
  BRIDGE_KEEPALIVE_MS,
  BRIDGE_PROTOCOL_VERSION,
  COMPLETED_RESULT_TTL_MS,
  type BridgeConfig,
  type BridgeConnectionState,
  type BridgeMessage,
  type BridgeResultMessage,
} from './protocol';

export interface BufferedResult {
  message: BridgeResultMessage;
  storedAt: number;
}

export interface BridgeClientCallbacks {
  onStateChange?(state: BridgeConnectionState, lastError?: string): void;
  onCommand?(
    cmd: Extract<BridgeMessage, { kind: 'command' }>
  ): Promise<void> | void;
  onCancel?(id: string): Promise<void> | void;
  onCloseLaunchedTab?(url: string): Promise<void> | void;
  loadBufferedResults?(): Promise<BufferedResult[]>;
  saveBufferedResults?(items: BufferedResult[]): Promise<void>;
}

export type WebSocketFactory = (url: string) => WebSocket;

export class RadarBridgeClient {
  private ws: WebSocket | null = null;
  private keepaliveTimer: ReturnType<typeof setInterval> | null = null;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private reconnectAttempt = 0;
  private manualStop = false;
  private state: BridgeConnectionState = 'disconnected';
  private lastError = '';

  constructor(
    private config: BridgeConfig,
    private callbacks: BridgeClientCallbacks = {},
    private wsFactory: WebSocketFactory = (url) => new WebSocket(url)
  ) {}

  getState(): BridgeConnectionState {
    return this.state;
  }

  updateConfig(config: BridgeConfig): void {
    this.config = config;
    this.reconnectAttempt = 0;
  }

  ensureConnected(): void {
    if (this.manualStop) return;
    if (this.state === 'disconnected') {
      this.connect();
    }
  }

  connect(): void {
    this.manualStop = false;
    this.clearTimers();
    this.closeCurrentSocket('Reconnecting');
    if (!this.config.token.trim()) {
      this.setState('auth_failed', 'Enter pairing token from Radar desktop');
      return;
    }
    const url = `ws://127.0.0.1:${this.config.port}/`;
    this.setState('connecting', '');

    let socket: WebSocket;
    try {
      socket = this.wsFactory(url);
    } catch (err) {
      this.scheduleReconnect(err instanceof Error ? err.message : String(err));
      return;
    }
    this.ws = socket;

    socket.addEventListener('open', () => {
      if (this.ws !== socket) return;
      const auth: BridgeMessage = {
        kind: 'auth',
        protocol_version: BRIDGE_PROTOCOL_VERSION,
        token: this.config.token.trim(),
      };
      socket.send(JSON.stringify(auth));
    });

    socket.addEventListener('message', (event) => {
      if (this.ws !== socket) return;
      const raw = typeof event.data === 'string' ? event.data : '';
      if (!raw) return;
      let msg: BridgeMessage;
      try {
        msg = JSON.parse(raw) as BridgeMessage;
      } catch {
        return;
      }
      void this.handleMessage(msg);
    });

    socket.addEventListener('close', (event) => {
      if (this.ws !== socket) return;
      this.stopKeepalive();
      this.ws = null;
      if (this.manualStop) {
        this.setState('disconnected');
        return;
      }
      if (event.code === BRIDGE_CLOSE_DISPLACED) {
        // Terminal: stop auto-reconnecting when displaced by another connection.
        this.setState('displaced', 'Replaced by another extension connection');
        return;
      }
      if (event.code === BRIDGE_CLOSE_AUTH_FAILED) {
        // Terminal: token rejected/rotated or origin mismatch; prompt re-pairing.
        this.setState(
          'auth_failed',
          event.reason || 'Authentication failed. Copy a fresh token from Radar'
        );
        return;
      }
      this.scheduleReconnect(event.reason || 'Disconnected from Radar desktop');
    });

    socket.addEventListener('error', () => {
      if (this.ws !== socket) return;
      this.lastError = 'Unable to reach Radar desktop on 127.0.0.1';
    });
  }

  disconnect(): void {
    this.manualStop = true;
    this.clearTimers();
    this.closeCurrentSocket('Extension closing');
    this.setState('disconnected', '');
  }

  async sendResult(msg: BridgeResultMessage): Promise<boolean> {
    if (this.ws && this.state === 'connected') {
      try {
        this.ws.send(JSON.stringify(msg));
        return true;
      } catch {
        // Fall through to TTL buffer.
      }
    }
    if (this.callbacks.loadBufferedResults && this.callbacks.saveBufferedResults) {
      const now = Date.now();
      const existing = (await this.callbacks.loadBufferedResults()).filter(
        (item) => now - item.storedAt < COMPLETED_RESULT_TTL_MS
      );
      existing.push({ message: msg, storedAt: now });
      await this.callbacks.saveBufferedResults(existing);
    }
    return false;
  }

  private async handleMessage(msg: BridgeMessage): Promise<void> {
    switch (msg.kind) {
      case 'auth_ok':
        this.reconnectAttempt = 0;
        this.setState('connected', '');
        this.startKeepalive();
        await this.flushBufferedResults();
        break;
      case 'auth_error':
        this.setState('auth_failed', msg.message);
        break;
      case 'ping':
        this.sendRaw({
          kind: 'pong',
          protocol_version: BRIDGE_PROTOCOL_VERSION,
          ts_ms: msg.ts_ms,
        });
        break;
      case 'command':
        await this.callbacks.onCommand?.(msg);
        break;
      case 'cancel':
        await this.callbacks.onCancel?.(msg.id);
        break;
      case 'close_launched_tab':
        await this.callbacks.onCloseLaunchedTab?.(msg.url);
        break;
      default:
        break;
    }
  }

  private async flushBufferedResults(): Promise<void> {
    if (!this.callbacks.loadBufferedResults || !this.callbacks.saveBufferedResults) {
      return;
    }
    const now = Date.now();
    const items = await this.callbacks.loadBufferedResults();
    const valid = items.filter((item) => now - item.storedAt < COMPLETED_RESULT_TTL_MS);
    const remaining: BufferedResult[] = [];
    for (const item of valid) {
      if (this.ws && this.state === 'connected') {
        try {
          this.ws.send(JSON.stringify(item.message));
          continue;
        } catch {
          remaining.push(item);
        }
      } else {
        remaining.push(item);
      }
    }
    await this.callbacks.saveBufferedResults(remaining);
  }

  private sendRaw(msg: BridgeMessage): void {
    if (this.ws && this.ws.readyState === 1) {
      this.ws.send(JSON.stringify(msg));
    }
  }

  private startKeepalive(): void {
    this.stopKeepalive();
    this.keepaliveTimer = setInterval(() => {
      this.sendRaw({
        kind: 'ping',
        protocol_version: BRIDGE_PROTOCOL_VERSION,
        ts_ms: Date.now(),
      });
    }, BRIDGE_KEEPALIVE_MS);
  }

  private stopKeepalive(): void {
    if (this.keepaliveTimer) {
      clearInterval(this.keepaliveTimer);
      this.keepaliveTimer = null;
    }
  }

  private scheduleReconnect(reason: string): void {
    const delayMs = Math.min(150 * Math.pow(1.6, this.reconnectAttempt), 3_000);
    this.reconnectAttempt += 1;
    this.setState('disconnected', reason);
    this.reconnectTimer = setTimeout(() => {
      if (!this.manualStop) {
        this.connect();
      }
    }, delayMs);
  }

  private closeCurrentSocket(reason: string): void {
    const prev = this.ws;
    this.ws = null;
    if (!prev) return;
    try {
      prev.close(1000, reason);
    } catch {
      // Ignore close errors from sockets already closing or closed.
    }
  }

  private clearTimers(): void {
    this.stopKeepalive();
    if (this.reconnectTimer) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
  }

  private setState(state: BridgeConnectionState, error?: string): void {
    this.state = state;
    if (error !== undefined) {
      this.lastError = error;
    }
    this.callbacks.onStateChange?.(state, this.lastError || undefined);
  }
}
