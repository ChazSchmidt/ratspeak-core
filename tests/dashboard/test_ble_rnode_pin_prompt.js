#!/usr/bin/env node
// Android's RNode PIN request (`ble_rnode_pin_request`) is answered in the
// network window: six digits go back to the host with the request's ids, a
// cancel ends the connect, and a newer request replaces an older prompt.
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
// Objects from the page's realm compare by value.
const plain = value => JSON.parse(JSON.stringify(value));

function page(reply) {
    const prompts = [];
    const calls = [];
    const toasts = [];
    const progress = {
        bleRnode: true,
        updates: [],
        cancelled: false,
        closed: false,
        isOpen: () => true,
        update(text) { this.updates.push(text); },
        cancelBleConnect() { this.cancelled = true; },
        close() { this.closed = true; },
    };
    // The kit dialog: its field is a .ui-input, and its sheet dismisses itself.
    const makeSheet = () => {
        const input = { attrs: {}, maxLength: 0, setAttribute(k, v) { this.attrs[k] = v; } };
        const sheet = {
            input,
            dismissals: 0,
            querySelector: sel => (sel === '.ui-input' ? input : null),
        };
        sheet._ratspeakDismiss = () => { sheet.dismissals++; return true; };
        return sheet;
    };
    const sheets = [];
    const context = {
        window: { _activeProgressDialog: progress },
        String,
        RS: {
            invoke(name, args) {
                calls.push({ name, args });
                return Promise.resolve(reply);
            },
        },
        rsPrompt(options) {
            let resolve;
            const done = new Promise(r => { resolve = r; });
            const sheet = makeSheet();
            sheets.push(sheet);
            prompts.push({ options, resolve, sheet });
            return done;
        },
        showToast(text, kind) { toasts.push({ text, kind }); },
        document: { querySelectorAll: sel => (sel === '.ui-modal.open .ui-dialog' ? sheets.slice() : []) },
    };
    vm.runInNewContext([
        'window._bleRnodePinPrompt = null;',
        functionSource('_lastPromptSheet'),
        functionSource('_numericPinInput'),
        functionSource('_bleRnodeDismissModal'),
        functionSource('_dismissBleRnodePinPrompt'),
        functionSource('_promptBleRnodePin'),
    ].join('\n'), context, { filename: 'tauri_events.js' });
    return { context, prompts, calls, toasts, progress };
}

const REQUEST = { activity_operation: 'op-7', native_generation: 'gen-3' };

(async () => {
    assert.match(events, /RS\.listen\('ble_rnode_pin_request', function\(data\) \{ _promptBleRnodePin\(data\); \}\);/);

    // A request without both ids asks nothing.
    {
        const p = page({ ok: true });
        p.context._promptBleRnodePin({ activity_operation: 'op' });
        p.context._promptBleRnodePin(null);
        assert.equal(p.prompts.length, 0);
    }

    // Six digits, however typed, go back with the request's ids.
    {
        const p = page({ ok: true, noop: false });
        p.context._promptBleRnodePin(REQUEST);
        assert.equal(p.prompts.length, 1);
        const { sheet } = p.prompts[0];
        assert.equal(sheet.input.attrs.inputmode, 'numeric');
        assert.equal(sheet.input.maxLength, 6);
        p.prompts[0].resolve('12 34-56');
        await settle();
        await settle();
        assert.deepEqual(plain(p.calls), [{
            name: 'submit_ble_rnode_pin',
            args: { activityOperation: 'op-7', nativeGeneration: 'gen-3', pin: '123456' },
        }]);
        assert.deepEqual(plain(p.progress.updates), ['Checking the PIN...']);
        assert.equal(p.context.window._bleRnodePinPrompt, null);
    }

    // A PIN of the wrong length asks again and sends nothing.
    {
        const p = page({ ok: true });
        p.context._promptBleRnodePin(REQUEST);
        p.prompts[0].resolve('1234');
        await settle();
        assert.equal(p.calls.length, 0);
        assert.equal(p.prompts.length, 2);
        assert.equal(p.toasts[0].kind, 'toast-warning');
    }

    // Cancel ends the connect in progress.
    {
        const p = page({ ok: true });
        p.context._promptBleRnodePin(REQUEST);
        p.prompts[0].resolve(null);
        await settle();
        assert.equal(p.calls.length, 0);
        assert.ok(p.progress.cancelled && p.progress.closed);
        assert.equal(p.context.window._activeProgressDialog, null);
    }

    // A PIN Android did not take says so.
    {
        const p = page({ ok: false, noop: true });
        p.context._promptBleRnodePin(REQUEST);
        p.prompts[0].resolve('654321');
        await settle();
        await settle();
        assert.equal(p.toasts.length, 1);
        assert.equal(p.toasts[0].kind, 'toast-error');
        assert.deepEqual(plain(p.progress.updates), []);
    }

    // A newer request closes the older prompt, whose answer then does nothing.
    {
        const p = page({ ok: true });
        p.context._promptBleRnodePin(REQUEST);
        p.context._promptBleRnodePin({ activity_operation: 'op-8', native_generation: 'gen-4' });
        assert.equal(p.prompts.length, 2);
        assert.equal(p.prompts[0].sheet.dismissals, 1, 'the older prompt is dismissed');
        p.prompts[0].resolve(null);
        await settle();
        assert.ok(!p.progress.cancelled, 'the replaced prompt cancels nothing');
        p.prompts[1].resolve('111111');
        await settle();
        await settle();
        assert.equal(p.calls.length, 1);
        assert.equal(p.calls[0].args.activityOperation, 'op-8');
    }

    console.log('test_ble_rnode_pin_prompt: ok');
})().catch(error => {
    console.error(error);
    process.exit(1);
});
