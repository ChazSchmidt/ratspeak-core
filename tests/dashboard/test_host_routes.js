#!/usr/bin/env node
'use strict';

// Ratspeak hands places to Ratspeak Core with request_app_route. Every route
// and arg the messenger sends opens the right place, on the desktop (the tray
// forwards { host }) and on Android (the host's app_route arrives directly).

var assert = require('assert');
var fs = require('fs');
var path = require('path');
var vm = require('vm');

var nav = fs.readFileSync(path.join(__dirname, '..', '..', 'dashboard', 'static', 'js', 'nav.js'), 'utf8');
function block(source, start, end) {
    var from = source.indexOf(start);
    assert.notStrictEqual(from, -1, start + ' must exist');
    return source.slice(from, source.indexOf(end, from));
}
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

function harness() {
    var log = [];
    var context = {
        needsSetup: false,
        RS: {
            connectTour: { open: function() { log.push('tour'); } },
            networkView: { openAdd: function(kind) { log.push('add:' + kind); } }
        },
        isCompactLayout: function() { return false; },
        _normalizeViewId: function(view) {
            return ['network', 'hosting', 'activity', 'identity', 'settings'].indexOf(view) !== -1 ? view : null;
        },
        switchView: function(view) { log.push('view:' + view); },
        selectSettingsSection: function(id) { log.push('section:' + id); },
        showMessageInActivity: function(id, opts) { log.push('message:' + id + (opts.retryable ? '/retryable' : '')); },
        showSetupRestore: function() { log.push('restore'); },
        revealActiveRecoveryPhraseWhenLoaded: function() { log.push('phrase'); },
        confirmQuit: function() { log.push('quit'); }
    };
    vm.runInNewContext(block(nav, 'var APP_ROUTE_ADD_KINDS', '\n\n') + '\n' + functionSource(nav, 'applyAppRoute') + '\n' +
        block(nav, 'var HOST_ROUTE_SETTINGS', "RS.listen('app_route'"), context);
    return { context: context, log: log };
}

function routed(route, arg, via) {
    var h = harness();
    var payload = { app: 'network_app', route: route, arg: arg === undefined ? null : arg };
    var handled = via === 'tray' ? (h.context.applyAppRoute({ host: payload }), true) : h.context.applyHostRoute(payload);
    return { handled: handled, log: h.log };
}

var ID = 'ab'.repeat(32);
var cases = [
    ['setup', 'restore', ['restore']],
    ['setup', 'create', []],
    ['identity', null, ['view:identity']],
    ['identity', 'backup', ['view:identity', 'phrase']],
    ['hosting', null, ['view:hosting']],
    ['connection', null, ['view:network']],
    ['connections', null, ['view:network']],
    ['overview', null, ['view:network']],
    ['connections_new', 'tcp', ['view:network', 'add:tcp']],
    ['connections_new', 'ble', ['view:network', 'add:ble']],
    ['connections_new', 'local', ['view:network', 'add:local']],
    ['connections_new', 'lora', ['view:network', 'add:lora']],
    ['connections_new', 'host', ['view:network', 'add:host']],
    ['connections_new', 'telegraph', ['view:network']],
    ['message_activity', ID, ['view:activity', 'message:' + ID]],
    ['message_activity', ID + '/retryable', ['view:activity', 'message:' + ID + '/retryable']],
    ['path', null, ['view:activity']],
    ['tour_connect', null, ['tour']],
    ['settings', 'network', ['view:settings', 'section:panel-settings-network']],
    ['settings', 'privacy', ['view:settings', 'section:panel-settings-privacy']],
    ['settings', 'storage', ['view:settings', 'section:panel-settings-storage']],
    ['settings', 'developer', ['view:settings', 'section:panel-settings-developer']],
    ['settings', 'about', ['view:settings', 'section:panel-settings-about']],
    ['settings', 'offline_inbox', ['view:hosting']],
    ['settings', 'toString', ['view:settings']],
    ['settings', null, ['view:settings']]
];
['tray', 'android'].forEach(function(via) {
    cases.forEach(function(c) {
        assert.deepStrictEqual(routed(c[0], c[1], via).log, c[2], via + ': ' + c[0] + ' ' + c[1]);
    });
});

// Unknown routes, other apps, and onboarding open nothing.
assert.strictEqual(routed('elsewhere', null, 'android').handled, false);
var other = harness();
assert.strictEqual(other.context.applyHostRoute({ app: 'messenger', route: 'identity', arg: null }), false);
assert.deepStrictEqual(other.log, []);
var onboarding = harness();
onboarding.context.needsSetup = true;
onboarding.context.applyAppRoute({ host: { app: 'network_app', route: 'settings', arg: 'privacy' } });
onboarding.context.applyAppRoute({ host: { app: 'network_app', route: 'setup', arg: 'restore' } });
assert.deepStrictEqual(onboarding.log, ['restore'], 'during onboarding only restore reaches setup');

// Every section a handoff names is a panel this window has.
var html = fs.readFileSync(path.join(__dirname, '..', '..', 'dashboard', 'index.html'), 'utf8');
cases.filter(function(c) { return c[0] === 'settings'; }).forEach(function(c) {
    var section = c[2].filter(function(step) { return step.indexOf('section:') === 0; })[0];
    if (section) assert(html.includes('<div class="settings-panel" id="' + section.slice(8) + '"'), section);
});

console.log('test_host_routes: ok');
