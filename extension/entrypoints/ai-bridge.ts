import { defineUnlistedScript } from 'wxt/utils/define-unlisted-script';
import { initAiBridgeContentScript } from '../src/ai-bridge';

export default defineUnlistedScript({
  main() {
    initAiBridgeContentScript();
  },
});
