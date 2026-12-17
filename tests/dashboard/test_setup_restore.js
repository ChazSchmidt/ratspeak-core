#!/usr/bin/env node
// Restore opened from Ratspeak: no Create, a way back, and
// the return goes through Android's activity finish where hide_window is absent.
'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const dashboard = path.join(__dirname, '..', '..', 'dashboard');
const setupSource = fs.readFileSync(path.join(dashboard, 'static', 'js', 'setup.js'), 'utf8');
const kitCss = fs.readFileSync(path.join(dashboard, 'static', 'css', '07-ui-components.css'), 'utf8');
const indexSource = fs.readFileSync(path.join(dashboard, 'index.html'), 'utf8');
const flush = async () => { for (let i = 0; i < 10; i++) await Promise.resolve(); };

function load({ android = false, ios = false } = {}) {
    const elements = {};
    const element = id => elements[id] || (elements[id] = {
        id,
        hidden: false,
        style: { display: '' },
        dataset: {},
        textContent: id === 'setup-import-identity-btn' ? 'Restore an identity'
            : id === 'setup-hardware-key-btn' ? 'Use a hardware key'
                : id === 'setup-welcome-lead' ? 'New networks, new freedoms.'
                    : id === 'setup-welcome-title' ? 'Welcome to Ratspeak Core' : '',
        classes: new Set(),
        listeners: {},
        get classList() {
            const set = this.classes;
            return {
                add(...names) { names.forEach(n => set.add(n)); },
                remove(...names) { names.forEach(n => set.delete(n)); },
                contains(n) { return set.has(n); },
                toggle(n, on) { if (on) set.add(n); else set.delete(n); }
            };
        },
        addEventListener(type, fn) { this.listeners[type] = fn; },
        setAttribute() {},
        removeAttribute() {},
        querySelector() { return null; },
        querySelectorAll() { return []; },
        focus() {},
        blur() {}
    });
    const calls = { invoke: [], android: 0 };
    const document = {
        body: element('body'),
        getElementById: element,
        querySelector(selector) {
            if (selector === '.setup-title') return element('setup-title');
            if (selector === '.setup-subtitle') return element('setup-subtitle');
            return null;
        },
        querySelectorAll() { return []; },
        addEventListener() {}
    };
    const RS = {
        invoke(name, args) {
            calls.invoke.push([name, args]);
            if (name === 'api_setup_status') return Promise.resolve({ needs_setup: true });
            return Promise.resolve({ delivered: true });
        },
        listen() { return Promise.resolve(() => {}); },
        diag() {}
    };
    const context = {
        RS,
        document,
        setTimeout,
        clearTimeout,
        setInterval,
        clearInterval,
        reloadToAppLanding() {},
        isMobile() { return false; },
        hasAndroidBridge: () => android,
        isTauriMobile: () => android || ios,
        RatspeakAndroid: { returnToRatspeak() { calls.android++; } }
    };
    context.window = context;
    vm.runInNewContext(setupSource, context, { filename: 'setup.js' });
    context.needsSetup = true;
    return { context, element, calls };
}

(async () => {
    // A hidden kit button stays hidden whatever display its class sets.
    assert(kitCss.includes('[class^="ui-"][hidden], [class*=" ui-"][hidden] { display: none !important; }'),
        'restore mode hides Create Identity through the kit\'s hidden rule');
    assert(indexSource.includes('id="setup-restore-back-btn" hidden>Back to Ratspeak</button>'),
        'it returns to the app that sent you, so no external glyph (§15.2-3)');
    assert(indexSource.includes('class="ui-btn ui-btn--primary ui-btn--lg ui-btn--block" id="setup-generate-btn"'));

    let h = load();
    assert.equal(h.context.showSetupRestore(), true);
    assert(h.element('body').classes.has('setup-restore'));
    assert.equal(h.element('setup-generate-btn').hidden, true);
    assert.equal(h.element('setup-welcome-title').textContent, 'Restore your identity');
    assert.equal(h.element('setup-welcome-lead').textContent, 'Choose how to bring your identity to this device.');
    assert.equal(h.element('setup-import-identity-btn').textContent, 'Use a backup or recovery phrase');
    assert(h.element('setup-import-identity-btn').classes.has('ui-btn--primary'), 'restore leads the step');
    assert.equal(h.element('setup-hardware-key-btn').textContent, 'Use a hardware key');
    assert.equal(h.element('setup-restore-back-btn').hidden, false, 'a way back to Ratspeak');

    // Back to Ratspeak: Ratspeak's welcome takes over again, and the window steps aside.
    h.context.leaveSetupRestore();
    await flush();
    assert(!h.element('body').classes.has('setup-restore'));
    assert.equal(h.element('setup-generate-btn').hidden, false);
    assert.equal(h.element('setup-welcome-title').textContent, 'Welcome to Ratspeak Core');
    assert.equal(h.element('setup-import-identity-btn').textContent, 'Restore an identity');
    assert(!h.element('setup-import-identity-btn').classes.has('ui-btn--primary'));
    assert.equal(h.element('setup-restore-back-btn').hidden, true);
    const route = h.calls.invoke.find(([name]) => name === 'request_app_route');
    assert.equal(JSON.stringify(route[1]), JSON.stringify({ args: { app: 'messenger', route: 'welcome', arg: 'back' } }));
    assert(h.calls.invoke.some(([name]) => name === 'hide_window'), 'desktop hides the window');

    // Android has no hide_window; the activity finishes back to Ratspeak.
    h = load({ android: true });
    await h.context.returnToRatspeak();
    assert.equal(h.calls.android, 1);
    assert(!h.calls.invoke.some(([name]) => name === 'hide_window'));

    // iOS has no hide_window either: Ratspeak is opened.
    h = load({ ios: true });
    await h.context.returnToRatspeak();
    assert(h.calls.invoke.some(([name]) => name === 'open_ratspeak'), 'iOS opens Ratspeak');
    assert(!h.calls.invoke.some(([name]) => name === 'hide_window'));
    assert(setupSource.includes('returnToRatspeak().then(reloadToAppLanding);'),
        'a routed restore returns through the same path');

    console.log('test_setup_restore: ok');
})().catch(error => {
    console.error(error);
    process.exit(1);
});
