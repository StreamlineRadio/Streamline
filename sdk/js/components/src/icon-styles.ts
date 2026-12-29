import { config } from '@fortawesome/fontawesome-svg-core';

// The release CSP (style-src 'self') refuses the <style> element FontAwesome injects at runtime,
// so its CSS is in styles.css.
config.autoAddCss = false;
