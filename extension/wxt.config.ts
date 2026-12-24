import { defineConfig } from 'wxt';
import packageJson from './package.json';

const icons = {
  16: 'icons/icon16.png',
  48: 'icons/icon48.png',
  128: 'icons/icon128.png',
} as const;

export const AI_OPTIONAL_HOST_PERMISSIONS = [
  'https://claude.ai/*',
  'https://chatgpt.com/*',
  'https://chat.openai.com/*',
  'https://gemini.google.com/*',
] as const;

export const MARKETPLACE_OPTIONAL_HOST_PERMISSIONS = [
  'https://mostaql.com/*',
  'https://khamsat.com/*',
  'https://nafezly.com/*',
  'https://kafiil.com/*',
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
  manifest: ({ browser }) => createRadarManifest(browser),
});
