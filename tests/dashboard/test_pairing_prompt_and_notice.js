#!/usr/bin/env node
// Linux RNode passkey prompt: named for the device, a typo asks again instead
// of cancelling the pairing. The RATSPEAK_RNS_CONFIG_DIR notice shows once and
// stays until dismissed.
'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const events = fs.readFileSync(
    path.join(__dirname, '..', '..', 'dashboard', 'static', 'js', 'tauri_events.js'), 'utf8');

function functionSource(name) {
    const start = events.indexOf('function ' + name + '(');
    assert.notEqual(start, -1, name + ' must exist');
    let depth = 0;
    for (let index = events.indexOf('{', start); index < events.length; index++) {
        if (events[index] === '{') depth++;
        if (events[index] === '}' && --depth === 0) return events.slice(start, index + 1);
    }
    throw new Error('unterminated ' + name);
}

const settle = () => new Promise(resolve => setImmediate(resolve));

function page() {
    const prompts = [];
    const calls = [];
    const toasts = [];
    const alerts = [];
    const storage = {};
    const sheets = [];
    const context = {
        window: { _bleRnodeLatestAttempt: 0, _bleRnodePromptOpen: null },
        String, parseInt, isNaN,
        RS: { invoke(name, args) { calls.push({ name, args }); return Promise.resolve({}); } },
        rsPrompt(options) {
            let resolve;
            const done = new Promise(r => { resolve = r; });
            const input = { attrs: {}, maxLength: 0, setAttribute(k, v) { this.attrs[k] = v; } };
            const sheet = { input, attrs: {}, dismissals: 0, setAttribute(k, v) { this.attrs[k] = v; },
                querySelector: sel => (sel === '.ui-input' ? input : null) };
            sheet._ratspeakDismiss = () => { sheet.dismissals++; return true; };
            sheets.push(sheet);
            prompts.push({ options, resolve, sheet });
            return done;
        },
        rsAlert(options) {
            let resolve;
            const done = new Promise(r => { resolve = r; });
            alerts.push({ options, resolve });
            return done;
        },
        showToast(text, kind) { toasts.push({ text, kind }); },
        localStorage: {
            getItem: key => (Object.hasOwn(storage, key) ? storage[key] : null),
            setItem(key, value) { storage[key] = String(value); }
        },
        document: { querySelectorAll: sel => (sel === '.ui-modal.open .ui-dialog' ? sheets.slice() : []) },
    };
    context.window.window = context.window;
    vm.runInNewContext([
        'var window = this.window;',
        "var RNS_CONFIG_NOTICE_KEY = 'ratspeak_rns_config_notice_seen';",
        functionSource('_lastPromptSheet'),
        functionSource('_numericPinInput'),
        functionSource('_bleRnodeDismissModal'),
        functionSource('_promptBleRnodePasskey'),
        functionSource('_showRnsConfigNoticeOnce'),
    ].join('\n'), context, { filename: 'tauri_events.js' });
    return { context, prompts, calls, toasts, alerts, storage };
}

(async () => {
    // The device is named, and the input is a 6-digit code.
    {
        const p = page();
        p.context._promptBleRnodePasskey({ device: 'RNode 3F2A', attempt_id: 1 });
        assert.equal(p.prompts.length, 1);
        assert.equal(p.prompts[0].options.title, 'Pair with RNode 3F2A');
        assert.equal(p.prompts[0].options.message,
            'Enter the 6-digit PIN shown on RNode 3F2A. No PIN showing? Cancel, put the RNode in pairing mode, and add it again.');
        assert.equal(p.prompts[0].sheet.input.attrs.inputmode, 'numeric');
        assert.equal(p.prompts[0].sheet.input.maxLength, 6);
    }

    // A typo asks again and never cancels the pairing.
    {
        const p = page();
        p.context._promptBleRnodePasskey({ device: 'RNode 3F2A', attempt_id: 2 });
        p.prompts[0].resolve('12a');
        await settle();
        assert(!p.calls.some(call => call.name === 'cancel_ble_rnode_pairing'), 'a typo keeps the pairing');
        assert.equal(p.prompts.length, 2, 'the prompt opens again');
        assert.equal(p.toasts[0].text, 'Enter the 6-digit PIN shown on RNode 3F2A.');
        p.prompts[1].resolve('123456');
        await settle();
        assert.deepEqual(JSON.parse(JSON.stringify(p.calls)),
            [{ name: 'submit_ble_rnode_passkey', args: { passkey: 123456 } }]);
    }

    // A newer attempt dismisses the older prompt silently; pairing_finished does the same.
    {
        const p = page();
        p.context._promptBleRnodePasskey({ device: 'RNode 3F2A', attempt_id: 4 });
        p.context._promptBleRnodePasskey({ device: 'RNode 3F2A', attempt_id: 5 });
        assert.equal(p.prompts[0].sheet.dismissals, 1, 'the kit dialog of the older attempt closes');
        p.prompts[0].resolve(null);
        await settle();
        assert(!p.calls.some(call => call.name === 'cancel_ble_rnode_pairing'), 'a silent dismissal cancels nothing');
    }

    // Cancel still cancels.
    {
        const p = page();
        p.context._promptBleRnodePasskey({ attempt_id: 3 });
        assert.equal(p.prompts[0].options.title, 'Pair with RNode');
        p.prompts[0].resolve(null);
        await settle();
        assert(p.calls.some(call => call.name === 'cancel_ble_rnode_pairing'));
    }

    // The notice shows once, waits to be dismissed, and is remembered after that.
    {
        const p = page();
        const text = 'Copied the shared instance settings from RATSPEAK_RNS_CONFIG_DIR into each identity.';
        assert.equal(p.context._showRnsConfigNoticeOnce(text), true);
        assert.equal(p.alerts.length, 1);
        assert.equal(p.context._showRnsConfigNoticeOnce(text) && p.alerts.length, 2,
            'until it is dismissed, a reload shows it again');
        p.alerts[0].resolve();
        await settle();
        assert.equal(p.context._showRnsConfigNoticeOnce(text), false, 'dismissed: never again');
        assert.equal(p.alerts.length, 2);
    }

    assert(events.includes('if (data && data.rns_config_notice) _showRnsConfigNoticeOnce(data.rns_config_notice);'));
    console.log('test_pairing_prompt_and_notice: ok');
})().catch(error => {
    console.error(error);
    process.exit(1);
});
