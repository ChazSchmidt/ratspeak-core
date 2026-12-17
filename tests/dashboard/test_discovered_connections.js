// Settings › Network › Discovery, Settings › Privacy's shared block lists and reachability
// checks, and Network's Discover servers switch, run against stub elements and a fake bridge.
'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const root = path.join(__dirname, '../..');
const read = file => fs.readFileSync(path.join(root, file), 'utf8');
const html = read('dashboard/index.html');
const source = read('dashboard/static/js/network_settings.js');

// ---------------------------------------------------------------- markup

const network = html.split('id="panel-settings-network"')[1].split('<div class="settings-panel"')[0];
assert(network.includes('id="discovery-settings-body"'));
assert(network.includes('Changes below restart the network for a moment.'));
assert(network.includes('id="ns-discover-open"') && network.includes('Turn it on or off in Network.'),
    'Discover servers switches only in Network; Settings shows it and opens Network');
for (const id of ['ns-autojoin-row', 'ns-unknown-impl-row', 'ns-accept-row', 'ns-trusted-btn']) {
    assert(new RegExp('id="' + id + '"[^>]*hidden').test(network), id + ' waits for discovery');
}
assert(!html.includes('ns-stamp-toggle'), 'stamping is always on: no stamp switch');
const privacy = html.split('id="panel-settings-privacy"')[1].split('<div class="settings-panel"')[0];
assert(privacy.includes('id="ns-blocklists-btn"') && privacy.includes('id="ns-blocklists-value"'));
assert(/id="ns-probes-row" hidden/.test(privacy), 'reachability checks start hidden');
assert(html.indexOf('/static/js/health.js') < html.indexOf('/static/js/network_settings.js'));
assert(html.indexOf('/static/js/network_settings.js') < html.indexOf('/static/js/network_view.js'));

// ------------------------------------------------------------------- stubs

function el(id, opts) {
    opts = opts || {};
    const classes = new Set();
    const node = {
        id, hidden: !!opts.hidden, checked: !!opts.checked, disabled: false, textContent: opts.text || '', innerHTML: '',
        attrs: {}, events: {},
        classList: {
            add: c => classes.add(c), remove: c => classes.delete(c), contains: c => classes.has(c),
            toggle: (c, on) => { if (on === undefined ? !classes.has(c) : on) classes.add(c); else classes.delete(c); },
        },
        getAttribute(name) { return Object.hasOwn(this.attrs, name) ? this.attrs[name] : null; },
        setAttribute(name, value) { this.attrs[name] = String(value); },
        hasAttribute(name) { return Object.hasOwn(this.attrs, name); },
        removeAttribute(name) { delete this.attrs[name]; },
        addEventListener(type, fn) { this.events[type] = fn; },
        querySelector(selector) { return (opts.children || {})[selector] || null; },
    };
    return node;
}

function harness(opts) {
    opts = opts || {};
    const byId = {};
    const add = (id, o) => { byId[id] = el(id, o); return byId[id]; };
    ['discovery-settings-body', 'link-settings-body', 'ns-blocklists-row', 'ns-discover-open',
        'ns-autojoin-row', 'ns-unknown-impl-row', 'ns-accept-row', 'ns-unknown-impl-toggle',
        'ns-mtu-toggle', 'ns-discover-value', 'ns-trusted-value', 'ns-blocklists-value', 'ns-probes-toggle']
        .forEach(id => add(id));
    add('ns-trusted-btn', { hidden: true });
    add('ns-blocklists-btn');
    add('ns-probes-row', { hidden: true });
    ['ns-autojoin-select', 'ns-accept-select'].forEach(id => add(id, { children: { '.v': el(id + '-v') } }));
    let settings = Object.assign({ discover: false, autojoin: 0, autoconnect_unknown_implementations: false,
        link_mtu_discovery_off: false, trusted_only: false, trusted_publishers: [],
        block_list_sources: [], answer_probes: false }, opts.settings || {});
    const calls = [], toasts = [], confirms = [], windowEvents = {}, lists = [];
    let developer = !!opts.developer;
    const context = {
        console, Object, Array, JSON, Promise, String, Number,
        setInterval: () => 1, setTimeout: fn => { fn(); return 1; },
        document: { readyState: 'complete', hidden: false, body: { classList: { contains: () => false } },
            getElementById: id => byId[id] || null, addEventListener() {} },
        showToast: (text, tone) => toasts.push([text, tone]),
        rsConfirm: o => { confirms.push(o); return Promise.resolve(opts.confirm !== false); },
        isViewActive: () => false,
        RS: {
            listen() {},
            kit: { menu() {} },
            invoke(name, args) {
                calls.push([name, args === undefined ? null : JSON.parse(JSON.stringify(args))]);
                if (name === 'api_network_settings') return Promise.resolve(settings);
                if (name === 'set_network_settings') { settings = args.args; return Promise.resolve(settings); }
                if (name === 'api_restart_impact') return Promise.resolve(opts.impact || { clients: 0, call: false });
                if (name === 'api_discovered_interfaces') return Promise.resolve({ enabled: settings.discover, entries: [] });
                return Promise.resolve(null);
            },
        },
    };
    context.window = context;
    context.addEventListener = (type, fn) => { windowEvents[type] = fn; };
    context.ratspeakDeveloperModeEnabled = () => developer;
    vm.runInNewContext(source, context, { filename: 'network_settings.js' });
    context.RS.networkSettings.openHashList = o => lists.push(o);
    return {
        context, byId, calls, toasts, confirms, lists,
        setDeveloper(on) { developer = on; windowEvents['ratspeak-developer-mode-changed'](); },
        settingsArgs: () => calls.filter(c => c[0] === 'set_network_settings').map(c => c[1].args),
    };
}

const flush = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };
const tests = [];
const test = (name, fn) => tests.push({ name, fn });

test('discovery off hides its rows; Settings shows the state Network sets', async () => {
    const h = harness();
    await flush();
    assert.equal(h.byId['ns-discover-value'].textContent, 'Off');
    for (const id of ['ns-autojoin-row', 'ns-accept-row', 'ns-unknown-impl-row', 'ns-trusted-btn']) {
        assert.equal(h.byId[id].hidden, true, id);
    }
    const on = harness({ settings: { discover: true, autojoin: 3, trusted_only: true, trusted_publishers: ['a'.repeat(32)] } });
    await flush();
    assert.equal(on.byId['ns-discover-value'].textContent, 'On');
    assert.equal(on.byId['ns-autojoin-row'].hidden, false);
    assert.equal(on.byId['ns-unknown-impl-row'].hidden, false);
    assert.equal(on.byId['ns-trusted-btn'].hidden, false);
    assert.equal(on.byId['ns-trusted-value'].textContent, '1');
});

test('Network switches discovery through one restart, and never sends a stamp switch', async () => {
    const h = harness();
    await flush();
    await h.context.RS.discovery.setEnabled(true);
    await flush();
    const sent = h.settingsArgs();
    assert.equal(sent.length, 1);
    assert.equal(sent[0].discover, true);
    assert(!('stamp_outgoing' in sent[0]), 'the stamp switch and its stored setting are gone');
    assert(h.calls.some(c => c[0] === 'api_discovered_interfaces'), 'the Discovered list refreshes');
    assert.equal(h.confirms.length, 0, 'no confirm when nothing live would drop');
});

test('a restart that would drop live connections asks first, and a no changes nothing', async () => {
    const h = harness({ impact: { clients: 2 }, confirm: false });
    await flush();
    await h.context.RS.discovery.setEnabled(true);
    await flush();
    assert.equal(h.confirms.length, 1);
    assert.equal(h.confirms[0].title, 'Restart the network?');
    assert.equal(h.settingsArgs().length, 0);
});

test('shared block lists open as an address list and save as one change', async () => {
    const h = harness({ settings: { block_list_sources: ['b'.repeat(32)] } });
    await flush();
    assert.equal(h.byId['ns-blocklists-value'].textContent, '1 list');
    h.byId['ns-blocklists-btn'].events.click();
    assert.equal(h.lists.length, 1);
    assert.equal(h.lists[0].title, 'Shared block lists');
    assert.deepEqual(h.lists[0].items, ['b'.repeat(32)]);
    await h.lists[0].onSave(['b'.repeat(32), 'c'.repeat(32)]);
    await flush();
    assert.deepEqual(h.settingsArgs()[0].block_list_sources, ['b'.repeat(32), 'c'.repeat(32)]);
    assert.equal(h.byId['ns-blocklists-value'].textContent, '2 lists');
});

test('reachability checks show in developer mode, or while on, and save from their switch', async () => {
    const h = harness();
    await flush();
    assert.equal(h.byId['ns-probes-row'].hidden, true);
    h.setDeveloper(true);
    assert.equal(h.byId['ns-probes-row'].hidden, false);
    h.byId['ns-probes-toggle'].checked = true;
    h.byId['ns-probes-toggle'].events.change();
    await flush();
    assert.equal(h.settingsArgs()[0].answer_probes, true);
    h.setDeveloper(false);
    assert.equal(h.byId['ns-probes-row'].hidden, false, 'one already on stays visible');
});

test('discovered entries: Join, Keep, and Trust reach the host', async () => {
    const h = harness({ settings: { discover: true } });
    await flush();
    const entry = { id: 'd'.repeat(32), name: 'Lakeside', publisher: 'e'.repeat(32), own_network: false };
    h.context.RS.discovery.connect(entry);
    h.context.RS.discovery.keep('Lakeside joined');
    await flush();
    assert(h.calls.some(c => c[0] === 'connect_discovered_interface' && c[1].id === entry.id));
    assert(h.calls.some(c => c[0] === 'keep_joined_interface' && c[1].name === 'Lakeside joined'));
    h.context.RS.discovery.trust(entry);
    await flush();
    assert.deepEqual(h.settingsArgs().at(-1).trusted_publishers, ['e'.repeat(32)]);
});

(async () => {
    let failures = 0;
    for (const { name, fn } of tests) {
        try {
            await fn();
            console.log('  ok  ' + name);
        } catch (error) {
            failures++;
            console.error('FAIL  ' + name);
            console.error(error && error.stack ? error.stack : error);
        }
    }
    if (failures) {
        console.error(failures + ' failure(s)');
        process.exit(1);
    }
    console.log('all ' + tests.length + ' discovery checks passed');
})();
