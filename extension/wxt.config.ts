import { defineConfig } from 'wxt';
import packageJson from './package.json';
import { AI_HOST_PATTERNS } from './src/entities/ai/chat-url';
import { MARKETPLACE_HOST_PATTERNS } from './src/entities/marketplace/hosts';

const icons = {
  16: 'icons/icon16.png',
  48: 'icons/icon48.png',
  128: 'icons/icon128.png',
} as const;

export const AI_OPTIONAL_HOST_PERMISSIONS = [
  ...AI_HOST_PATTERNS.claude,
  ...AI_HOST_PATTERNS.chatgpt,
  ...AI_HOST_PATTERNS.gemini,
] as const;

export const MARKETPLACE_OPTIONAL_HOST_PERMISSIONS = [
  ...MARKETPLACE_HOST_PATTERNS.mostaql,
  ...MARKETPLACE_HOST_PATTERNS.khamsat,
  ...MARKETPLACE_HOST_PATTERNS.nafezly,
  ...MARKETPLACE_HOST_PATTERNS.kafiil,
] as const;

export function createRadarManifest(browser: string) {
  const isChrome = browser === 'chrome';

  return {
    name: 'Radar Companion',
    short_name: 'Radar',
    version: packageJson.version,
    description:
      'Local loopback bridge companion for drafting proposals with Radar desktop.',
    action: {
      default_title: 'Radar Companion',
      default_popup: 'popup/index.html',
      default_icon: icons,
    },
    icons,
    permissions: ['storage', 'scripting', 'alarms'],
    host_permissions: ['http://127.0.0.1/*'],
    optional_host_permissions: [
      ...AI_OPTIONAL_HOST_PERMISSIONS,
      ...MARKETPLACE_OPTIONAL_HOST_PERMISSIONS,
    ],
    minimum_chrome_version: isChrome ? '116' : undefined,
    browser_specific_settings: isChrome
      ? undefined
      : {
          gecko: {
            id: 'radar-companion@dev.radar.desktop',
            strict_min_version: '140.0',
            data_collection_permissions: {
              required: ['none'],
            },
          },
        },
  };
}

export default defineConfig({
  srcDir: '.',
  entrypointsDir: 'entrypoints',
  publicDir: 'public',
  outDir: 'dist',
  outDirTemplate: '{{browser}}-mv{{manifestVersion}}',
  manifestVersion: 3,
  zip: {
    name: 'radar-extension',
    artifactTemplate: '{{name}}-{{version}}-{{browser}}-{{manifestVersion}}.zip',
    sourcesTemplate: '{{name}}-{{version}}-sources.zip',
    excludeSources: ['store/**', 'out/**'],
  },
  manifest: ({ browser }) => createRadarManifest(browser),
});
