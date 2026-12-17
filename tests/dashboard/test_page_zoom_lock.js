#!/usr/bin/env node
// The app never pinch- or double-tap-zooms.
'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const root = path.resolve(__dirname, '..', '..');
const html = fs.readFileSync(path.join(root, 'dashboard/index.html'), 'utf8');
const reset = fs.readFileSync(path.join(root, 'dashboard/static/css/01-reset.css'), 'utf8');

const viewport = /<meta name="viewport" content="([^"]+)">/.exec(html);
assert(viewport, 'viewport meta must exist');
assert.match(viewport[1], /maximum-scale=1\.0, user-scalable=no/);
assert.match(reset, /html:not\(\.page-zoom-allowed\),\s*html:not\(\.page-zoom-allowed\) body \{\s*touch-action: pan-x pan-y;/);
console.log('page zoom lock ok');
