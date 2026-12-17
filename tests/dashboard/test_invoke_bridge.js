#!/usr/bin/env node
// The WebView bridge: the shell answers its own commands, the host the rest,
// and a failure keeps its code and the app an update would fix. Secrets are
// copied by the shell.
'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const stateSource = fs.readFileSync(
    path.join(__dirname, '..', '..', 'dashboard', 'static', 'js', 'state.js'),
    'utf8'
);

function between(startMarker, endMarker) {
    const start = stateSource.indexOf(startMarker);
    const end = stateSource.indexOf(endMarker, start);
    assert(start >= 0 && end > start, `missing ${startMarker}`);
    return stateSource.slice(start, end + endMarker.length);
}

function loadBridge(reply, { mobile = false } = {}) {
    const calls = [];
    const copied = [];
    const window = {
        RS: { copyText(text) { copied.push(text); return Promise.resolve(true); } },
        __RATSPEAK_MOBILE__: mobile,
        __TAURI_INTERNALS__: {
            invoke(name, args) {
                calls.push([name, args]);
                return reply(name, args);
            }
        }
    };
    const context = { window, RS: window.RS, setInterval, clearInterval };
    vm.runInNewContext(
        between('function _rsInvokeAvailable()', '\n}\n') + '\n' +
            between('function _rsWaitForInvoke()', '\n}\n') + '\n' +
            between('var _RS_SHELL_COMMANDS = {', '\n};\n') + '\n' +
            between('window.RS.invoke = function(name, args) {', '\n};\n') + '\n' +
            between('window.RS.copySecret = function(value) {', '\n};\n'),
        context,
        { filename: 'state.js' }
    );
    return { RS: window.RS, calls, copied };
}

(async () => {
    const routed = loadBridge(() => Promise.resolve('ok'));
    await routed.RS.invoke('host_state');
    await routed.RS.invoke('api_identity', { id: 'a' });
    // Sandbox objects come from another realm; compare their JSON.
    assert.deepEqual(JSON.parse(JSON.stringify(routed.calls)), [
        ['host_state', {}],
        ['host_call', { name: 'api_identity', args: { id: 'a' } }]
    ]);

    const failures = [
        { code: 'unknown_command', message: 'unknown command `api_x`', update: 'network' },
        { code: 'not_found', message: 'gone' },
        'Invalid URL'
    ];
    const failing = loadBridge(() => Promise.reject(failures.shift()));
    await assert.rejects(failing.RS.invoke('api_x'), error =>
        error.code === 'unknown_command' && error.update === 'network',
        'the app an update fixes reaches the UI');
    await assert.rejects(failing.RS.invoke('api_y'), error =>
        error.code === 'not_found' && error.message === 'gone' && error.update === undefined);
    await assert.rejects(failing.RS.invoke('open_external_url'), error =>
        error.code === 'error' && error.message === 'Invalid URL');

    // A secret goes to the shell, which clears it later; never through the WebView.
    const secret = loadBridge(() => Promise.resolve(null));
    assert.equal(await secret.RS.copySecret('twelve words'), true);
    assert.deepEqual(JSON.parse(JSON.stringify(secret.calls)), [['copy_secret', { text: 'twelve words' }]]);
    assert.deepEqual(secret.copied, []);
    const refused = loadBridge(() => Promise.reject({ code: 'unavailable', message: 'no clipboard' }));
    assert.equal(await refused.RS.copySecret('twelve words'), false, 'a failed copy says so');
    assert.deepEqual(refused.copied, [], 'and never falls back to a copy that is not cleared');
    // Mobile copies inside the gesture.
    const mobile = loadBridge(() => Promise.resolve(null), { mobile: true });
    assert.equal(await mobile.RS.copySecret('twelve words'), true);
    assert.deepEqual(mobile.calls, []);
    assert.deepEqual(mobile.copied, ['twelve words']);

    console.log('Invoke bridge tests passed');
})().catch(error => {
    console.error(error);
    process.exit(1);
});
