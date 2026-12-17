#!/usr/bin/env node
// Settings › Network service › Start at login: shown where the shell offers it, set
// through the shell (a refusal reads the real state back), and explained when
// System Settings or a disk image keeps the switch from changing it.
'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const dashboard = path.join(__dirname, '..', '..', 'dashboard');
const read = file => fs.readFileSync(path.join(dashboard, file), 'utf8');
const settings = read('static/js/settings.js');

function functionSource(name) {
    const start = settings.indexOf('function ' + name + '(');
    assert.notEqual(start, -1, name + ' must exist');
    let depth = 0;
    for (let index = settings.indexOf('{', start); index < settings.length; index++) {
        if (settings[index] === '{') depth++;
        if (settings[index] === '}' && --depth === 0) return settings.slice(start, index + 1);
    }
    throw new Error('unterminated ' + name);
}

function varSource(name) {
    const match = settings.match(new RegExp('^var ' + name + ' = [^;]+;', 'm'));
    assert(match, name + ' must exist');
    return match[0];
}

const settle = () => new Promise(resolve => setImmediate(resolve));

function load(replies) {
    const seen = { invoked: [], toasts: [] };
    const windowListeners = {};
    function element() {
        return {
            listeners: {},
            hidden: false,
            checked: false,
            disabled: false,
            textContent: '',
            attributes: {},
            setAttribute(name, value) { this.attributes[name] = String(value); },
            closest() { return null; },
            addEventListener(type, fn) { (this.listeners[type] = this.listeners[type] || []).push(fn); },
            fire(type) { (this.listeners[type] || []).forEach(fn => fn({ target: this })); }
        };
    }
    const nodes = { row: element(), label: element(), toggle: element(), desc: element(), open: element() };
    nodes.row.hidden = true;
    nodes.open.hidden = true;
    const ids = {
        'settings-row-login-item': 'row',
        'settings-login-item-label': 'label',
        'settings-login-item-toggle': 'toggle',
        'settings-login-item-desc': 'desc',
        'settings-login-item-open': 'open'
    };
    const context = {
        document: { getElementById: id => nodes[ids[id]] || null },
        window: {
            addEventListener(type, fn) { (windowListeners[type] = windowListeners[type] || []).push(fn); }
        },
        showToast(...args) { seen.toasts.push(args); },
        RS: {
            invoke(name, args) {
                seen.invoked.push(args === undefined ? [name] : [name, JSON.parse(JSON.stringify(args))]);
                const queue = replies[name] || [];
                const reply = queue.shift();
                if (reply && typeof reply.then === 'function') return reply;
                return reply instanceof Error ? Promise.reject(reply) : Promise.resolve(reply);
            }
        }
    };
    vm.runInNewContext([
        functionSource('_settingsSyncSwitch'),
        functionSource('syncSettingsStartupBlock'),
        varSource('LOGIN_ITEM_STATES'),
        varSource('_settingsLoginItem'),
        varSource('_settingsLoginItemStart'),
        varSource('_settingsLoginItemBusy'),
        varSource('_settingsLoginItemBound'),
        functionSource('loginItemModel'),
        functionSource('renderLoginItem'),
        functionSource('adoptLoginItem'),
        functionSource('refreshLoginItem'),
        functionSource('saveLoginItem'),
        functionSource('initLoginItemToggle')
    ].join('\n'), context, { filename: 'settings.js' });
    const focus = () => (windowListeners.focus || []).forEach(fn => fn());
    return { context, seen, nodes, focus };
}

function deferred() {
    let resolve;
    const promise = new Promise(done => { resolve = done; });
    return { promise, resolve };
}

(async () => {
    const html = read('index.html');
    assert.match(html, /id="settings-row-login-item" data-shell-setting hidden>/, 'the row starts hidden');
    assert.match(html, /id="settings-login-item-open" hidden>Open Login Items</);
    assert.match(read('static/css/10-network-settings.css'), /#view-settings \[hidden\][^{]*\{ display: none !important; \}/,
        'a hidden button must not be shown by its own display rule');
    assert.match(read('static/js/nav.js'), /settings: function\(\) \{[^}]*initLoginItemToggle\(\);/,
        'opening Settings reads the state');

    // Unbundled builds, other platforms and test profiles: no row.
    let h = load({ login_item_state: [{ state: 'unsupported' }] });
    h.context.initLoginItemToggle();
    await settle();
    assert.equal(h.nodes.row.hidden, true);
    h = load({ login_item_state: [{ state: 'surprise' }] });
    h.context.initLoginItemToggle();
    await settle();
    assert.equal(h.nodes.row.hidden, true, 'an unknown state hides the row');

    // On, then off through the shell, one change at a time.
    const pending = deferred();
    h = load({
        login_item_state: [{ state: 'on' }],
        set_login_item: [pending.promise]
    });
    h.context.initLoginItemToggle();
    await settle();
    assert.equal(h.nodes.row.hidden, false);
    assert.equal(h.nodes.toggle.checked, true);
    assert.equal(h.nodes.toggle.disabled, false);
    assert.equal(h.nodes.open.hidden, true);
    assert.match(h.nodes.desc.textContent, /when you sign in/);

    h.nodes.toggle.checked = false;
    h.nodes.toggle.fire('change');
    assert.deepEqual(h.seen.invoked.at(-1), ['set_login_item', { enabled: false }]);
    assert.equal(h.nodes.toggle.disabled, true, 'one change at a time');
    assert.equal(h.nodes.toggle.checked, false, 'the switch keeps the requested position meanwhile');
    h.focus();
    assert.equal(h.seen.invoked.filter(call => call[0] === 'login_item_state').length, 1,
        'no re-read while a change is in flight');
    pending.resolve({ state: 'off' });
    await settle();
    assert.equal(h.nodes.toggle.checked, false);
    assert.equal(h.nodes.toggle.disabled, false);

    // A refusal says why and shows what launchd has.
    h = load({
        login_item_state: [{ state: 'off' }, { state: 'off' }],
        set_login_item: [new Error('Operation not permitted')]
    });
    h.context.initLoginItemToggle();
    await settle();
    h.nodes.toggle.checked = true;
    h.nodes.toggle.fire('change');
    await settle();
    assert.deepEqual(h.seen.toasts.at(-1), ['Operation not permitted', 'toast-error', 4000]);
    assert.deepEqual(h.seen.invoked.at(-1), ['login_item_state']);
    assert.equal(h.nodes.toggle.checked, false);
    assert.equal(h.nodes.toggle.disabled, false);

    // Turned off in System Settings: only Login Items can allow it again.
    h = load({ login_item_state: [{ state: 'approval' }, { state: 'on' }], open_login_items: [{ ok: true }] });
    h.context.initLoginItemToggle();
    await settle();
    assert.equal(h.nodes.toggle.checked, false);
    assert.equal(h.nodes.toggle.disabled, true);
    assert.equal(h.nodes.open.hidden, false);
    assert.match(h.nodes.desc.textContent, /System Settings/);
    h.nodes.open.fire('click');
    assert.deepEqual(h.seen.invoked.at(-1), ['open_login_items']);
    // Back from System Settings, the switch follows.
    h.focus();
    await settle();
    assert.equal(h.nodes.toggle.checked, true);
    assert.equal(h.nodes.toggle.disabled, false);
    assert.equal(h.nodes.open.hidden, true);

    // Run from a disk image: say where it must live first.
    h = load({ login_item_state: [{ state: 'move' }] });
    h.context.initLoginItemToggle();
    await settle();
    assert.equal(h.nodes.row.hidden, false);
    assert.equal(h.nodes.toggle.disabled, true);
    assert.equal(h.nodes.open.hidden, true);
    assert.match(h.nodes.desc.textContent, /Applications folder/);

    // Android: the same switch is the network service's start at boot.
    assert.match(html, /aria-labelledby="settings-login-item-label"/, 'the switch is named by the row label');
    h = load({
        login_item_state: [{ state: 'on', start: 'boot' }],
        set_login_item: [{ state: 'off', start: 'boot' }]
    });
    h.context.initLoginItemToggle();
    await settle();
    assert.equal(h.nodes.row.hidden, false, 'Android shows the row');
    assert.equal(h.nodes.toggle.checked, true, 'on by default');
    assert.equal(h.nodes.label.textContent, 'Start when the phone starts');
    assert.match(h.nodes.desc.textContent, /phone starts and is unlocked/);
    assert.match(h.nodes.desc.textContent, /If you stop it, it stays stopped\./);
    assert.doesNotMatch(h.nodes.desc.textContent, /sign in/);
    h.nodes.toggle.checked = false;
    h.nodes.toggle.fire('change');
    assert.deepEqual(h.seen.invoked.at(-1), ['set_login_item', { enabled: false }]);
    await settle();
    assert.equal(h.nodes.toggle.checked, false);
    assert.equal(h.nodes.label.textContent, 'Start when the phone starts', 'the reply keeps the form');
    h = load({ login_item_state: [{ state: 'off' }] });
    h.context.initLoginItemToggle();
    await settle();
    assert.equal(h.nodes.label.textContent, 'Start at login', 'desktop keeps its label');

    console.log('login item: ok');
})().catch(error => {
    console.error(error);
    process.exit(1);
});
