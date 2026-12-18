import { config } from '@fortawesome/fontawesome-svg-core';
import './icon-styles.css';

// The release CSP (style-src 'self') refuses the <style> element FontAwesome injects at runtime,
// so its CSS ships as a file instead.
config.autoAddCss = false;
