#!/usr/bin/env node
// Ratspeak Core has no haptics plugin: on a phone the page's feedback goes to
// Android's window or iOS's shell, as one kind each, and never to a plugin.
'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const js = path.join(__dirname, '..', '..', 'dashboard', 'static', 'js');
const stateSource = fs.readFileSync(path.join(js, 'state.js'), 'utf8');
const navSource = fs.readFileSync(path.join(js, 'nav.js'), 'utf8');

function functionSource(source, name) {
    const start = source.indexOf('function ' + name + '(');
    assert.notEqual(start, -1, name + ' must exist');
    let depth = 0;
    for (let index = source.indexOf('{', start); index < source.length; index++) {
        if (source[index] === '{') depth++;
        if (source[index] === '}' && --depth === 0) return source.slice(start, index + 1);
    }
    throw new Error('unterminated ' + name);
}

function load({ android = false } = {}) {
    const played = [];
    const invoked = [];
    const window = {
        __TAURI_INTERNALS__: { invoke(name) { throw new Error('plugin call ' + name); } }
    };
    if (android) window.RatspeakAndroid = { haptic(kind) { played.push(kind); } };
    const context = {
        window,
        RS: { invoke(name, args) { invoked.push([name, JSON.parse(JSON.stringify(args))]); return Promise.resolve(); } },
        setTimeout(fn) { fn(); },
        getHapticsEnabled: () => true,
        isTauriMobile: () => true
    };
    vm.runInNewContext([
        functionSource(stateSource, '_rsHapticsInvoke'),
        functionSource(navSource, 'haptic'),
        functionSource(navSource, '_dispatchHaptic'),
        functionSource(navSource, '_nameToHapticStep'),
        functionSource(navSource, '_patternToHaptic'),
        functionSource(navSource, '_fireHapticStep')
    ].join('\n'), context, { filename: 'haptics.js' });
    return { context, played, invoked };
}

const names = ['selection', 'light', 'medium', 'heavy', 'success', 'warning', 'error'];

const android = load({ android: true });
names.forEach(name => android.context.haptic(name));
android.context.haptic(40);
assert.deepEqual(android.played, [...names, 'error']);
assert.deepEqual(android.invoked, [], 'Android plays in its window');

const ios = load();
names.forEach(name => ios.context.haptic(name));
assert.deepEqual(ios.invoked, names.map(kind => ['haptic', { kind }]));

console.log('native haptics: ok');
