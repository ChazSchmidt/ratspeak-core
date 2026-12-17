#!/usr/bin/env node
// You, in the sidebar foot: the ring takes your connection's
// colour and the word under your name is RS.kit.netStatus's, from the host's
// network_status; "Network is off" once the service is gone.
'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const dashboard = path.join(__dirname, '..', '..', 'dashboard');
const read = file => fs.readFileSync(path.join(dashboard, file), 'utf8');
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

const nav = read('static/js/nav.js');
const host = read('static/js/host.js');
const html = read('index.html');

function classList() {
    const set = new Set();
    return { set, toggle(name, on) { if (on) set.add(name); else set.delete(name); } };
}
const me = { classList: classList(), attributes: {}, setAttribute(k, v) { this.attributes[k] = v; } };
const word = { className: '', textContent: '' };
const tip = { textContent: '' };
const icon = { innerHTML: '' };
const name = { textContent: '' };
const elements = { 'sidebar-identity': me, 'sidebar-reach-word': word, 'sidebar-identity-tip': tip,
    'sidebar-identity-icon': icon, 'sidebar-identity-name': name };
const listeners = {};
const context = {
    window: { matchMedia: () => ({ matches: false }), innerWidth: 1280, innerHeight: 800, addEventListener() {} },
    document: { readyState: 'loading', addEventListener() {}, body: null, querySelectorAll: () => [],
        getElementById: id => elements[id] || null },
    MutationObserver: function() { this.observe = () => {}; },
    setInterval() {},
    Intl, Date, Math, console
};
context.window.window = context.window;
vm.createContext(context);
vm.runInContext(read('static/js/ui_kit.js') + '\nthis.RS = window.RS;', context);
context.RS.listen = (event, fn) => { listeners[event] = fn; };
context.RS.invoke = () => Promise.resolve({ ways: [{ kind: 'tcp', items: [{ name: 'Ruby', state: 'up' }] }], reach_count: 3 });
context.hostState = { state: 'connecting' };
const start = nav.indexOf('// You, in the sidebar foot');
const end = nav.indexOf('window.RS = window.RS || {};\nRS.shell = { setIdentity: renderShellIdentity };');
vm.runInContext(nav.slice(start, end), context, { filename: 'nav.js' });

const tones = () => [...me.classList.set].filter(c => c.startsWith('is-reach-'));
context.renderShellIdentity('ab'.repeat(16), 'Sam Rivera');
assert.deepEqual(tones(), ['is-reach-muted'], 'grey until the network says');
assert.equal(word.textContent, '');
assert.equal(name.textContent, 'Sam Rivera');
assert.equal(me.attributes['aria-label'], 'Sam Rivera, open Identity');
assert.match(icon.innerHTML, /svg|span/);

const online = { ways: [{ kind: 'tcp', items: [{ name: 'Ruby', state: 'up' }] }], reach_count: 3, ble: {}, local: { available: false } };
context.hostState.state = 'ready';
listeners.network_status(online);
assert.deepEqual(tones(), ['is-reach-online']);
assert.equal(word.textContent, 'Online');
assert.equal(word.className, 'ui-netstatus-word ui-netstatus-word--online');
assert.equal(tip.textContent, 'Sam Rivera · Online', 'the collapsed sidebar says it too');

listeners.network_status({ ways: [{ kind: 'tcp', items: [{ name: 'Ruby', state: 'pending' }] }], ble: {}, local: { available: false } });
assert.deepEqual(tones(), ['is-reach-warning']);
assert.equal(word.textContent, 'Connecting…');

context.hostState.state = 'connecting';
context.renderShellReach();
assert.equal(word.textContent, 'Reconnecting…', 'a lost service after a status reconnects');
context.hostState.state = 'absent';
context.renderShellReach();
assert.deepEqual(tones(), ['is-reach-error']);
assert.equal(word.textContent, 'Network is off');
assert.equal(word.className, 'ui-netstatus-word ui-netstatus-word--error');

(async () => {
    context.hostState.state = 'ready';
    await context.refreshShellReach();
    assert.equal(word.textContent, 'Online', 'a ready service is read at once');

    assert(html.includes('<a class="ui-nav-item shell-me shell-me--reach is-reach-muted" id="sidebar-identity" data-view="identity" href="#identity" title="Open Identity">' +
        '<span class="ui-avatar ui-avatar--32 shell-reach-ring" id="sidebar-identity-icon" aria-hidden="true"></span><span class="lbl"><span class="shell-me-name" id="sidebar-identity-name"></span>' +
        '<span class="ui-netstatus-word" id="sidebar-reach-word" role="status"></span></span>'), 'frame 28\'s foot');
    assert(!html.includes('sidebar-identity-hash'), 'the word takes the address\'s place');
    assert(/function renderHost\(\) \{[\s\S]*?renderShellReach\(\);[\s\S]*?\n\}/.test(host), 'every host render redraws the foot');
    assert(/_hostWasReady = true;\n\s*if \(typeof refreshShellReach === 'function'\) refreshShellReach\(\);/.test(host),
        'a ready service is asked for its status');
    assert(nav.includes("RS.listen('network_status', adoptShellNetworkStatus);"));
    assert.equal(functionSource(nav, 'shellReachSummary').includes('ns.summary(ns.model('), true, 'the kit words it');
    console.log('sidebar reach: ok');
})().catch(error => { console.error(error); process.exit(1); });
