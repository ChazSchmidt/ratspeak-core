#!/usr/bin/env node
// Network › a server's Discovery: the "find this host" toast shows only for a server Reticulum lists.
// A hand-written config Core doesn't manage can leave it held (`discovery_held` names it); then the
// restart's own words show and Activity says why. Runs network_view.js's saveHost and discoveryHeld.
'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const src = fs.readFileSync(path.join(__dirname, '..', '..', 'dashboard', 'static', 'js', 'network_view.js'), 'utf8');
const fn = name => {
    const start = src.indexOf('function ' + name + '(');
    assert(start >= 0, name);
    let depth = 0;
    for (let i = src.indexOf('{', start); i < src.length; i++) {
        if (src[i] === '{') depth++;
        if (src[i] === '}' && --depth === 0) return src.slice(start, i + 1);
    }
    throw new Error('unterminated ' + name);
};

async function save(opts) {
    const toasts = [], calls = [];
    const context = {
        Promise, console,
        NV: { hostDrafts: { Home: {} } },
        refresh() {}, render() {},
        toast: msg => toasts.push(msg),
        fail: (err, fallback) => toasts.push('error: ' + fallback),
        RS: {
            hostDiscovery: { state: () => ({ disc: !!opts.wasListed }) },
            invoke: async (command, args) => {
                calls.push(command);
                if (command === 'api_hub_interfaces') {
                    return Object.assign({ tcp_server: [{ name: 'Home', discoverable: 'yes' }] }, opts.held ? { discovery_held: ['Home'] } : {});
                }
                return { restarted: true };
            },
            networkSettings: {
                commitRestart: o => Promise.resolve().then(o.run).then(r => { toasts.push(o.done || 'Network restarted'); return r; })
            }
        }
    };
    vm.createContext(context);
    vm.runInContext(fn('saveHost') + fn('discoveryHeld'), context);
    context.saveHost({ id: 'Home', ifaceType: 'tcp_server', iface: { listen_port: 4242 } },
        { disc: opts.disc !== false, reachable: 'rns.example.org', priv: !!opts.priv });
    for (let i = 0; i < 5; i++) await new Promise(resolve => setImmediate(resolve));
    return { toasts, calls };
}

(async () => {
    const listed = await save({});
    assert.deepEqual(listed.toasts, ['Anyone with discovery on can find this host now.']);

    const held = await save({ held: true });
    assert.deepEqual(held.toasts, ['Network restarted'], 'a held server is not said to be findable');

    const priv = await save({ held: true, priv: true });
    assert.deepEqual(priv.toasts, ['Network restarted']);

    const off = await save({ disc: false, wasListed: true });
    assert.deepEqual(off.toasts, ['This host no longer shows in discovery.']);
    assert(!off.calls.includes('api_hub_interfaces'), 'turning discovery off needs no check');

    console.log('host discovery toast checks passed');
})().catch(error => { console.error(error); process.exitCode = 1; });
