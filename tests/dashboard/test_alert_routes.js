#!/usr/bin/env node
'use strict';

// A tapped Ratspeak Core alert opens its view; a Pair with RNode alert
// reopens the PIN prompt the closed window never showed.

var assert = require('assert');
var fs = require('fs');
var path = require('path');
var vm = require('vm');

var root = path.join(__dirname, '..', '..', 'dashboard', 'static', 'js');
var nav = fs.readFileSync(path.join(root, 'nav.js'), 'utf8');
var events = fs.readFileSync(path.join(root, 'tauri_events.js'), 'utf8');
function functionSource(source, name) {
    var start = source.indexOf('function ' + name + '(');
    assert.notStrictEqual(start, -1, name + ' must exist');
    var depth = 0;
    for (var index = source.indexOf('{', start); index < source.length; index++) {
        if (source[index] === '{') depth++;
        if (source[index] === '}' && --depth === 0) return source.slice(start, index + 1);
    }
    throw new Error('unterminated function ' + name);
}

var views = [];
var prompts = [];
var context = {
    APP_ROUTE_ADD_KINDS: ['tcp', 'ble', 'local', 'lora', 'host'],
    RS: {},
    isCompactLayout: function() { return false; },
    needsSetup: false,
    document: { getElementById: function() { return null; } },
    _normalizeViewId: function(view) { return view === 'network' || view === 'settings' ? view : null; },
    switchView: function(view) { views.push(view); },
    confirmQuit: function() {},
    _promptBleRnodePasskey: function(data) { prompts.push(data); }
};
vm.runInNewContext(functionSource(nav, 'applyAppRoute'), context);

context.applyAppRoute({ view: 'network', passkey: { device: 'RNode A1B2', attempt_id: 4 } });
assert.deepStrictEqual(views, ['network']);
assert.strictEqual(prompts.length, 1);
assert.strictEqual(prompts[0].device, 'RNode A1B2');
assert.strictEqual(prompts[0].attempt_id, 4);

context.applyAppRoute({ view: 'network' });
assert.strictEqual(prompts.length, 1, 'a plain route opens no prompt');

context.needsSetup = true;
context.applyAppRoute({ view: 'network', passkey: { device: 'X', attempt_id: 5 } });
assert.strictEqual(prompts.length, 1, 'onboarding holds every route');

// The live event and the alert's route share one prompt.
assert(events.includes("RS.listen('ble_rnode_passkey_prompt', _promptBleRnodePasskey);"));
assert(/function _promptBleRnodePasskey\(data\) \{[\s\S]*?rsPrompt\(\{[\s\S]*?title: 'Pair with RNode'/.test(events));

console.log('test_alert_routes: ok');
