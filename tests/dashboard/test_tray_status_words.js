#!/usr/bin/env node
// The tray words the network itself (src-tauri/src/tray_status.rs), since the
// window may never be built. These cases hold it to RS.kit.netStatus's
// summary word; the Rust test reads the same file.
'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const root = path.join(__dirname, '..', '..');
const source = fs.readFileSync(path.join(root, 'dashboard', 'static', 'js', 'ui_kit.js'), 'utf8');
const cases = JSON.parse(fs.readFileSync(path.join(__dirname, 'fixtures', 'net-status-words.json'), 'utf8'));
const context = {
    window: { matchMedia: () => ({ matches: false }), innerWidth: 1280, innerHeight: 800 },
    document: { readyState: 'loading', addEventListener() {}, body: null, querySelectorAll: () => [] },
    MutationObserver: function() { this.observe = () => {}; },
    Intl, Date, Math, console
};
context.window.window = context.window;
vm.createContext(context);
vm.runInContext(source + '\nthis.RS = window.RS;', context);
const NS = context.RS.kit.netStatus;

assert(cases.length >= 10);
const words = new Set();
for (const c of cases) {
    const model = NS.model(c.status, { now: c.now_ms, absent: !!c.absent });
    assert.equal(NS.summary(model).word, c.word, c.name);
    words.add(c.word);
}
for (const word of ['Online', 'Bluetooth only', 'Connecting…', 'Looking nearby…', 'Needs permission', 'Paused', 'Offline', 'Not connected', 'Network is off']) {
    assert(words.has(word), 'the cases cover ' + word);
}
console.log('tray status words: ok');
