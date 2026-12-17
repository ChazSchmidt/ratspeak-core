#!/usr/bin/env node
'use strict';

var assert = require('assert');
var fs = require('fs');
var path = require('path');
var vm = require('vm');

var source = fs.readFileSync(
    path.join(__dirname, '..', '..', 'dashboard', 'static', 'js', 'settings.js'),
    'utf8'
);
var setupSource = fs.readFileSync(
    path.join(__dirname, '..', '..', 'dashboard', 'static', 'js', 'setup.js'),
    'utf8'
);
var start = source.indexOf('function _settingsBatteryPresentation');
var end = source.indexOf('\n(function() {', start);
assert(start >= 0 && end > start, 'battery presentation reducer must exist');
var context = {};
vm.runInNewContext(source.slice(start, end), context, { filename: 'mobile-battery.js' });

assert.match(context._settingsBatteryPresentation('exempt').description, /can still stop Ratspeak Core/,
    'a battery exemption must not promise process survival');
assert.match(context._settingsBatteryPresentation('not_exempt').description, /Android may delay messages to save battery\./);
// The window's bridge answers with RatspeakMobilePolicy's closed set; every value must read as known.
var policy = fs.readFileSync(path.join(__dirname, '..', '..', 'android', 'network-host', 'src', 'main', 'java',
    'org', 'ratspeak', 'android', 'RatspeakMobilePolicy.kt'), 'utf8');
var stateLine = policy.split('\n').find(function(line) { return line.includes('fun batteryOptimizationState('); });
var states = (stateLine.match(/"([a-z_]+)"/g) || []).map(function(quoted) { return quoted.slice(1, -1); });
assert.strictEqual(states.length, 2, 'the battery policy names an exempt and a non-exempt state');
states.forEach(function(state) {
    assert.doesNotMatch(context._settingsBatteryPresentation(state).description, /could not be checked/,
        'the policy state ' + state + ' must read as known');
});
assert.match(context._settingsBatteryPresentation('unavailable').description, /could not be checked/,
    'unknown power status must not be reported as optimized or exempt');
assert.strictEqual(context._settingsBatteryPresentation('exempt').label, 'Review',
    'an existing exemption must keep system settings reachable');
assert(source.includes("window.addEventListener('focus', _refreshKeepConnected)"),
    'the row must refresh after returning from system settings');

// The network service posts pairing and message notifications, so its app owns the prompt.
// One ask per install (Ratspeak 1.1.0's requestNotificationPermissionOnce).
var ask = /function (requestNotificationPermissionOnce|requestSetupNotificationPermissionIfEnabled)\(/.exec(setupSource);
assert(ask, 'setup has the one-time permission ask');
var existingIdentityBranch = setupSource.indexOf("document.body.classList.remove('setup-active')");
assert(existingIdentityBranch >= 0 &&
    setupSource.indexOf(ask[1] + '();', existingIdentityBranch) >= 0,
    'an existing identity upgrading to native notifications must not silently stay unprompted');

console.log('Mobile notification settings tests passed');
