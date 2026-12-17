#!/usr/bin/env node
// The edit sheet reads IFAC credentials and coordinates on demand: the shared
// interface list every attached app receives never carries them. A host's
// discovery switches and details learn whether it has them the same way.
'use strict';

var assert = require('assert');
var fs = require('fs');
var path = require('path');
var vm = require('vm');

var source = fs.readFileSync(
    path.join(__dirname, '..', '..', 'dashboard', 'static', 'js', 'health.js'),
    'utf8'
);
var start = source.indexOf('function openInterfaceEdit(');
var end = source.indexOf('\nfunction renderNetworkOverview(', start);
assert(start >= 0 && end > start, 'openInterfaceEdit must exist');

function harness(reply) {
    var context = {
        Object: Object,
        calls: [],
        opened: [],
        toasts: [],
        _cachedConfigByName: {
            'Field relay': {
                ifaceType: 'tcp_client',
                iface: { name: 'Field relay', type: 'TCPClientInterface', target_host: '10.0.0.8' }
            }
        },
        RS: {
            invoke: function(name, args) {
                context.calls.push(name + ' ' + JSON.stringify(args));
                return reply instanceof Error ? Promise.reject(reply) : Promise.resolve(reply);
            }
        },
        openInterfaceEditModal: function(type, name, iface) {
            context.opened.push({ type: type, name: name, iface: JSON.parse(JSON.stringify(iface)) });
        },
        showToast: function(text) { context.toasts.push(text); },
        toastErrorCopy: function(error, fallback) { return (error && error.message) || fallback; },
        refreshConfigInterfaces: function() {},
        renders: 0,
        _renderConnectionsFromCache: function() { context.renders++; }
    };
    vm.runInNewContext(source.slice(start, end), context, { filename: 'interface-edit.js' });
    return context;
}

function flush() {
    return new Promise(function(resolve) { setImmediate(resolve); });
}

(async function main() {
    var context = harness({ options: { network_name: 'mesh', passphrase: 'hunter22' } });
    context.openInterfaceEdit('tcp_client', 'Field relay');
    assert.strictEqual(context.opened.length, 0, 'the sheet waits for the private options');
    await flush();
    assert.deepStrictEqual(context.calls, ['api_interface_private_options {"name":"Field relay"}']);
    assert.deepStrictEqual(context.opened, [{
        type: 'tcp_client',
        name: 'Field relay',
        iface: {
            name: 'Field relay', type: 'TCPClientInterface', target_host: '10.0.0.8',
            network_name: 'mesh', passphrase: 'hunter22'
        }
    }]);
    assert.strictEqual(context._cachedConfigByName['Field relay'].iface.passphrase, undefined,
        'credentials never land in the shared cache');

    var failing = harness(new Error('No interface has that name.'));
    failing.openInterfaceEdit('tcp_client', 'Field relay');
    await flush();
    assert.strictEqual(failing.opened.length, 0, 'no half-filled sheet on failure');
    assert.deepStrictEqual(failing.toasts, ['No interface has that name.']);

    // A host's discovery switches ask whether it has a network name and passphrase.
    var host = harness({ options: { network_name: 'valley', passphrase: 'fiction' } });
    assert.strictEqual(host.interfacePrivateIfac('Home server'), null, 'unknown until read');
    assert.strictEqual(host.interfacePrivateIfac('Home server'), null);
    await flush();
    assert.deepStrictEqual(host.calls, ['api_interface_private_options {"name":"Home server"}'], 'read once');
    assert.strictEqual(host.renders, 1, 'the view redraws with the answer');
    var known = host.interfacePrivateIfac('Home server');
    assert.strictEqual(known.has, true);
    assert.strictEqual(known.networkName, 'valley');
    assert(!JSON.stringify(known).includes('fiction'), 'the passphrase is never kept');
    host._forgetPrivateIfac();
    assert.strictEqual(host.interfacePrivateIfac('Home server'), null, 'a new interface list reads again');
    await flush();
    assert.strictEqual(host.calls.length, 2);
    var passOnly = harness({ options: { passphrase: 'fiction' } });
    passOnly.interfacePrivateIfac('Quiet server');
    await flush();
    assert.strictEqual(passOnly.interfacePrivateIfac('Quiet server').has, true, 'a passphrase alone counts');
    var none = harness({ options: {} });
    none.interfacePrivateIfac('Open server');
    await flush();
    assert.strictEqual(none.interfacePrivateIfac('Open server').has, false);

    console.log('interface private options tests passed');
})().catch(function(error) {
    console.error(error);
    process.exit(1);
});
