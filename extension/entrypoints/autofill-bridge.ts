import { defineUnlistedScript } from 'wxt/utils/define-unlisted-script';
import { initAutofillBridgeContentScript } from '../src/autofill-bridge';

export default defineUnlistedScript({
  main() {
    initAutofillBridgeContentScript();
  },
});
