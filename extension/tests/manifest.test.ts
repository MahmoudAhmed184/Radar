import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import {
  AI_OPTIONAL_HOST_PERMISSIONS,
  MARKETPLACE_OPTIONAL_HOST_PERMISSIONS,
  createRadarManifest,
} from '../wxt.config';
import { BRIDGE_PROTOCOL_VERSION } from '../src/bridge/protocol';

describe('store compliance manifest checks', () => {
  it('keeps minimal permissions and single-purpose loopback host permissions', () => {
    for (const browser of ['chrome', 'firefox'] as const) {
      const manifest = createRadarManifest(browser);
      expect(manifest.name).toBe('Radar Companion');
      expect(manifest.permissions).toEqual(['storage', 'scripting', 'alarms']);
      expect(manifest.host_permissions).toEqual(['http://127.0.0.1/*']);
      expect(manifest.optional_host_permissions).toEqual([
        ...AI_OPTIONAL_HOST_PERMISSIONS,
        ...MARKETPLACE_OPTIONAL_HOST_PERMISSIONS,
      ]);
      // Never request broad wildcard host permissions.
      expect(manifest.host_permissions).not.toContain('<all_urls>');
      expect(manifest.host_permissions).not.toContain('https://*/*');
      expect(manifest.optional_host_permissions).not.toContain('<all_urls>');
    }
  });

  it('sets Chrome minimum_chrome_version and omits gecko settings on Chrome', () => {
    const chrome = createRadarManifest('chrome');
    expect(chrome.minimum_chrome_version).toBe('116');
    expect(chrome.browser_specific_settings).toBeUndefined();
  });

  it('sets Firefox gecko id, strict_min_version, and zero data collection permissions', () => {
    const firefox = createRadarManifest('firefox');
    expect(firefox.minimum_chrome_version).toBeUndefined();
    expect(firefox.browser_specific_settings).toEqual({
      gecko: {
        id: 'radar-companion@dev.radar.desktop',
        strict_min_version: '140.0',
        data_collection_permissions: {
          required: ['none'],
        },
      },
    });
  });

  it('keeps extension package.json version in sync with workspace Cargo.toml', () => {
    const pkg = JSON.parse(
      readFileSync(resolve(__dirname, '../package.json'), 'utf8')
    ) as { version: string };
    const cargoToml = readFileSync(
      resolve(__dirname, '../../Cargo.toml'),
      'utf8'
    );
    const match = cargoToml.match(
      /\[workspace\.package\][\s\S]*?^version\s*=\s*"([^"]+)"/m
    );
    expect(match?.[1]).toBeTruthy();
    expect(pkg.version).toBe(match?.[1]);
    // Store manifests only accept dot-separated numeric versions (e.g. 0.6.1).
    expect(pkg.version).toMatch(/^\d+\.\d+\.\d+$/);
  });

  it('keeps BRIDGE_PROTOCOL_VERSION in sync with radar-core', () => {
    const bridgeProtocolRs = readFileSync(
      resolve(__dirname, '../../crates/radar-core/src/bridge_protocol.rs'),
      'utf8'
    );
    const match = bridgeProtocolRs.match(
      /pub\s+const\s+BRIDGE_PROTOCOL_VERSION:\s*u32\s*=\s*(\d+);/
    );
    expect(Number(match?.[1])).toBe(BRIDGE_PROTOCOL_VERSION);
  });

  it('references Settings → Connections in the popup pairing token placeholder', () => {
    const popupHtml = readFileSync(
      resolve(__dirname, '../entrypoints/popup/index.html'),
      'utf8'
    );
    expect(popupHtml).toContain('Paste from Settings → Connections');
    expect(popupHtml).not.toContain('Settings → Drafting');
  });
});
