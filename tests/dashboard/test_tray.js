#!/usr/bin/env node
// The menu-bar or tray menu opens the window at a view or a new interface
// (the page takes the route from the shell once). Settings › Network service:
// Stop on close decides whether closing the window stops the network. The tray
// is always there, with no switch. Turn off names the apps that go offline,
// then stops the network and closes the app (Android stops its service).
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

function varSource(source, name) {
    const match = source.match(new RegExp('^var ' + name + ' = [\\s\\S]*?;\\n', 'm'));
    assert(match, name + ' must exist');
    return match[0];
}

const settle = () => new Promise(resolve => setImmediate(resolve));

function element() {
    return {
        listeners: {},
        hidden: false,
        checked: false,
        disabled: false,
        clicks: 0,
        attributes: {},
        click() { this.clicks++; },
        setAttribute(name, value) { this.attributes[name] = String(value); },
        closest() { return null; },
        addEventListener(type, fn) { (this.listeners[type] = this.listeners[type] || []).push(fn); },
        fire(type) { (this.listeners[type] || []).forEach(fn => fn({ target: this })); }
    };
}

function invoker(replies, seen) {
    return function(name, args) {
        seen.push(args === undefined ? [name] : [name, JSON.parse(JSON.stringify(args))]);
        const reply = (replies[name] || []).shift();
        return reply instanceof Error ? Promise.reject(reply) : Promise.resolve(reply);
    };
}

function fakeDialog(seen) {
    return function(opts) {
        const button = element();
        button.textContent = 'Turn off';
        const built = {
            opts,
            button,
            closed: undefined,
            q: selector => (selector === '[data-turn-off]' ? button : null),
            close(value) { built.closed = value; }
        };
        seen.dialogs.push(built);
        return built;
    };
}

function loadRoutes(replies, needsSetup, options = {}) {
    const nav = read('static/js/nav.js');
    const host = read('static/js/host.js');
    const seen = { invoked: [], views: [], listeners: {}, dialogs: [], adds: [], toasts: [] };
    const context = {
        needsSetup,
        hostClients: options.clients || [],
        window: { __RATSPEAK_DESKTOP__: options.desktop !== false },
        document: { getElementById: () => null },
        switchView(view) { seen.views.push(view); },
        escapeHtml: value => String(value).replace(/&/g, '&amp;').replace(/</g, '&lt;'),
        showToast(...args) { seen.toasts.push(args); },
        toastErrorCopy: (error, fallback) => (error && error.message) || fallback,
        RS: {
            invoke: invoker(replies, seen.invoked),
            listen(name, fn) { seen.listeners[name] = fn; },
            kit: { dialog: fakeDialog(seen) },
            networkView: { openAdd(kind) { seen.adds.push(kind); } }
        }
    };
    // Every view's screen exists here.
    context.document.getElementById = id => (/^view-/.test(id) ? {} : null);
    vm.runInNewContext([
        varSource(nav, 'VIEWS'),
        varSource(nav, 'VIEW_ALIASES'),
        functionSource(nav, '_normalizeViewId'),
        varSource(nav, 'APP_ROUTE_ADD_KINDS'),
        functionSource(nav, 'applyAppRoute'),
        varSource(host, 'HOST_CLIENT_KINDS'),
        varSource(host, 'HOST_CLIENT_NAMES'),
        functionSource(host, 'hostClientName'),
        functionSource(host, 'hostOfflineAppNames'),
        functionSource(host, 'hostTurnOffMessage'),
        functionSource(nav, 'confirmTurnOff'),
        functionSource(nav, 'takeAppRoute'),
        "RS.listen('app_route', takeAppRoute);"
    ].join('\n'), context, { filename: 'nav.js' });
    return { context, seen };
}

function loadClose(replies) {
    const settings = read('static/js/settings.js');
    const seen = { invoked: [], toasts: [] };
    const nodes = { row: element(), toggle: element() };
    nodes.row.hidden = true;
    const context = {
        document: {
            getElementById: id => ({
                'settings-row-close-behavior': nodes.row,
                'settings-close-behavior-toggle': nodes.toggle
            })[id] || null
        },
        showToast(...args) { seen.toasts.push(args); },
        RS: { invoke: invoker(replies, seen.invoked) }
    };
    vm.runInNewContext([
        functionSource(settings, '_settingsSyncSwitch'),
        functionSource(settings, 'syncSettingsStartupBlock'),
        varSource(settings, '_settingsCloseStopsNetwork'),
        varSource(settings, '_settingsCloseBehaviorBusy'),
        varSource(settings, '_settingsCloseBehaviorBound'),
        functionSource(settings, 'syncCloseBehaviorToggle'),
        functionSource(settings, 'adoptCloseBehavior'),
        functionSource(settings, 'saveCloseBehavior'),
        functionSource(settings, 'initCloseBehaviorToggle')
    ].join('\n'), context, { filename: 'settings.js' });
    return { context, seen, nodes };
}

function loadTurnOff(desktop, android, host = 'ready') {
    const settings = read('static/js/settings.js');
    const seen = { turnOffs: 0 };
    const group = element();
    const button = element();
    const nav = element();
    const label = element();
    const desc = element();
    button.closest = selector => (selector === '.settings-turn-off-group' ? group : null);
    button.querySelector = () => null;
    nav.querySelector = selector => ({ '[data-turn-off-label]': label, '[data-turn-off-desc]': desc })[selector] || null;
    const context = {
        hostState: { state: host },
        window: { __RATSPEAK_DESKTOP__: desktop },
        isAndroid: () => android,
        document: { querySelectorAll: selector => (selector === '[data-settings-action="turn-off"]' ? [button, nav] : []) },
        confirmTurnOff() { seen.turnOffs++; }
    };
    vm.runInNewContext([
        functionSource(settings, 'turnOffStopped'),
        functionSource(settings, 'syncTurnOffAction'),
        functionSource(settings, 'initTurnOffAction')
    ].join('\n'), context, { filename: 'settings.js' });
    return { context, seen, group, button, nav, label, desc };
}

(async () => {
    const nav = read('static/js/nav.js');
    assert.match(nav, /_navInitialLoad = false;\n    takeAppRoute\(\);\n/,
        'a window the tray opened takes its route once the first view is up');
    assert.match(nav, /settings: function\(\) \{[^}]*initCloseBehaviorToggle\(\);/);
    const html = read('index.html');
    assert.match(html, /id="settings-row-close-behavior" data-shell-setting hidden>/, 'the row starts hidden');
    assert(!html.includes('settings-row-tray-icon'), 'Ratspeak Core always has its tray');
    assert(!/tray_icon_state|set_tray_icon|initTrayIconToggle/.test(read('static/js/state.js') + read('static/js/settings.js') + nav),
        'the page never asks for the tray switch');
    assert.match(html, /<span class="lbl"><span data-turn-off-label>Turn off Ratspeak Core<\/span><small data-turn-off-desc>Stops the network for every app<\/small><\/span>/);
    assert(!/Quit Ratspeak Core|data-settings-action="quit"/.test(html), 'Turn off replaces Quit');
    const view = read('static/js/network_view.js');
    for (const kind of ['tcp', 'ble', 'local', 'lora', 'host']) {
        assert.match(nav, new RegExp("APP_ROUTE_ADD_KINDS = \\[[^\\]]*'" + kind + "'"), kind + ' is a tray kind');
        assert(view.includes(kind + ': function'), kind + ' opens in the Network view');
    }

    // Settings: the view, nothing clicked.
    let h = loadRoutes({ take_app_route: [{ view: 'settings' }] }, false);
    h.seen.listeners.app_route();
    await settle();
    assert.deepEqual(h.seen.invoked, [['take_app_route']]);
    assert.deepEqual(h.seen.views, ['settings']);
    assert.deepEqual(h.seen.adds, []);

    // A new interface: the Network view opens that kind's own way.
    h = loadRoutes({ take_app_route: [{ view: 'network', add: 'lora' }] }, false);
    await h.context.takeAppRoute();
    assert.deepEqual(h.seen.views, ['network']);
    assert.deepEqual(h.seen.adds, ['lora']);

    // Turn off from the Linux tray: the window asks, even during onboarding, and
    // names the apps that go offline (never this app or the command line).
    const clients = [{ kind: 'cli' }, { kind: 'browser' }, { kind: 'network_app' }, { kind: 'messenger' }, { kind: 'messenger' },
        { kind: 'third_party', attached: false, name: 'Sideband' }];
    h = loadRoutes({ take_app_route: [{ confirm: 'turn_off' }], quit_app: [{ ok: true }] }, true, { clients });
    await h.context.takeAppRoute();
    assert.equal(h.seen.dialogs.length, 1);
    let d = h.seen.dialogs[0];
    assert.equal(d.opts.title, 'Turn off Ratspeak Core?');
    assert.equal(d.opts.body, '<p>Ratspeak and Ratspeak Browser go offline. Messages wait until you turn it on again.</p>');
    assert.match(d.opts.foot, /data-ui-close>Cancel<\/button><button type="button" class="ui-btn ui-btn--danger ui-btn--primary" data-turn-off>Turn off<\/button>$/);
    assert.equal(d.opts.focus, '.ui-dialog-foot [data-ui-close]', 'focus starts on Cancel, never the danger action');
    assert.equal(d.opts.closeButton, false, 'no close button, as in frame 28');
    assert.deepEqual(h.seen.invoked, [['take_app_route']], 'nothing turns off before a yes');
    assert.deepEqual(h.seen.views, []);
    d.button.fire('click');
    assert.equal(d.button.textContent, 'Turning off…');
    assert.equal(d.button.disabled, true);
    assert.equal(d.opts.canClose(), false, 'the dialog stays while the network stops');
    d.button.fire('click');
    await settle();
    assert.deepEqual(h.seen.invoked, [['take_app_route'], ['quit_app']], 'the desktop app closes with the network, once');
    assert.equal(d.closed, true);

    // Android stops its network service and finishes this window; a refusal keeps the dialog, with the reason.
    h = loadRoutes({ host_stop: [new Error('A call is still active'), { ok: true }] }, false, { desktop: false, clients: [{ kind: 'messenger' }] });
    let finished = 0;
    h.context.window.RatspeakAndroid = { returnToRatspeak() { finished++; } };
    d = h.context.confirmTurnOff();
    assert.equal(d.opts.body, '<p>Ratspeak goes offline. Messages wait until you turn it on again.</p>');
    d.button.fire('click');
    await settle();
    assert.deepEqual(h.seen.invoked, [['host_stop']]);
    assert.equal(d.closed, undefined);
    assert.equal(d.button.textContent, 'Turn off');
    assert.equal(d.button.disabled, false);
    assert.deepEqual(h.seen.toasts.at(-1), ['A call is still active', 'toast-error', 5000]);
    assert.equal(finished, 0, 'a refusal keeps the window');
    d.button.fire('click');
    await settle();
    assert.equal(d.closed, true);
    assert.equal(finished, 1, 'then the window goes, to what was underneath');

    // No other app: only the wait. The old Quit route opens nothing.
    h = loadRoutes({ take_app_route: [{ confirm: 'quit', name: 'Ratspeak Core' }] }, false, { clients: [{ kind: 'network_app' }] });
    assert.equal(h.context.confirmTurnOff().opts.body, '<p>Messages wait until you turn it on again.</p>');
    await h.context.takeAppRoute();
    assert.equal(h.seen.dialogs.length, 1);

    // Nothing waiting, an unknown view or kind, or onboarding: nothing moves.
    h = loadRoutes({ take_app_route: [null, { view: 'elsewhere' }, { view: 'network', add: 'toString' }] }, false);
    await h.context.takeAppRoute();
    await h.context.takeAppRoute();
    await h.context.takeAppRoute();
    assert.deepEqual(h.seen.views, ['network']);
    assert.deepEqual(h.seen.adds, [], 'an unknown kind opens nothing');
    h = loadRoutes({ take_app_route: [{ view: 'settings' }] }, true);
    await h.context.takeAppRoute();
    assert.deepEqual(h.seen.views, [], 'onboarding keeps the window');

    // Stop on close: hidden until the desktop shell answers, then set through it.
    let c = loadClose({ close_behavior: [new Error('unknown command')] });
    c.context.initCloseBehaviorToggle();
    await settle();
    assert.equal(c.nodes.row.hidden, true, 'no shell answer, no row');

    c = loadClose({
        close_behavior: [{ stops_network: false }],
        set_close_behavior: [{ stops_network: true }, new Error('Could not save the preference: denied')]
    });
    c.context.initCloseBehaviorToggle();
    await settle();
    assert.equal(c.nodes.row.hidden, false);
    assert.equal(c.nodes.toggle.checked, false, 'off by default');

    c.nodes.toggle.checked = true;
    c.nodes.toggle.fire('change');
    assert.equal(c.nodes.toggle.disabled, true, 'one change at a time');
    await settle();
    assert.deepEqual(c.seen.invoked.at(-1), ['set_close_behavior', { stopsNetwork: true }]);
    assert.equal(c.nodes.toggle.checked, true);
    assert.equal(c.nodes.toggle.disabled, false);

    // A refused change goes back, with the reason.
    c.nodes.toggle.checked = false;
    c.nodes.toggle.fire('change');
    await settle();
    assert.equal(c.nodes.toggle.checked, true);
    assert.deepEqual(c.seen.toasts.at(-1), ['Could not save the preference: denied', 'toast-error', 4000]);

    // Turn off: on the desktop and Android, and only after the window asks.
    for (const [desktop, android] of [[true, false], [false, true], [false, false]]) {
        const q = loadTurnOff(desktop, android);
        const available = desktop || android;
        q.context.initTurnOffAction();
        assert.equal(q.nav.hidden, !available);
        assert.equal(q.group.hidden, !available);
        if (!available) {
            assert.equal(q.button.listeners.click, undefined, 'nothing to turn off binds nothing');
            continue;
        }
        q.button.fire('click');
        q.nav.fire('click');
        assert.equal(q.seen.turnOffs, 2, 'both entries ask through confirmTurnOff');
        q.context.initTurnOffAction();
        q.button.fire('click');
        assert.equal(q.seen.turnOffs, 3, 'bound once');
        assert.equal(q.label.textContent, 'Turn off Ratspeak Core');
        assert.equal(q.desc.textContent, 'Stops the network for every app');
    }
    // With the network off, the desktop row closes the app; Android has nothing to turn off.
    let q = loadTurnOff(true, false, 'absent');
    q.context.initTurnOffAction();
    assert.equal(q.group.hidden, false);
    assert.equal(q.label.textContent, 'Close Ratspeak Core');
    assert.equal(q.desc.textContent, 'The network is already off');
    q.context.hostState.state = 'ready';
    q.context.syncTurnOffAction();
    assert.equal(q.label.textContent, 'Turn off Ratspeak Core', 'the row follows the network');
    q = loadTurnOff(false, true, 'absent');
    q.context.initTurnOffAction();
    assert.equal(q.group.hidden, true);
    q.context.hostState.state = 'ready';
    q.context.syncTurnOffAction();
    assert.equal(q.group.hidden, false, 'a network that comes back can be turned off again');
    q.button.fire('click');
    assert.equal(q.seen.turnOffs, 1, 'bound while it was hidden');
    h = loadRoutes({ quit_app: [{ ok: true }] }, false);
    h.context.hostState = { state: 'absent' };
    assert.equal(h.context.confirmTurnOff(), null, 'closing asks nothing');
    await settle();
    assert.deepEqual(h.seen.invoked, [['quit_app']]);
    assert.equal(h.seen.dialogs.length, 0);

    console.log('tray: ok');
})().catch(error => {
    console.error(error);
    process.exit(1);
});
