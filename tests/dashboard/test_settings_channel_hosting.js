'use strict';

// Hosting › Channels: the Channel hosting switch is bound to the host's
// persisted setting, spins while a change is on its way, and reveals the hub row.

var assert = require('assert');
var fs = require('fs');
var path = require('path');
var vm = require('vm');

var hubSource = fs.readFileSync(
    path.join(__dirname, '..', '..', 'dashboard', 'static', 'js', 'channel_hub.js'),
    'utf8'
);
var html = fs.readFileSync(path.join(__dirname, '..', '..', 'dashboard', 'index.html'), 'utf8');
var start = hubSource.indexOf('// The hosting switch is the current UI authority.');
var end = hubSource.indexOf('\nfunction _channelHubStatusModel', start);
assert(start >= 0 && end > start, 'missing channel hosting source in channel_hub.js');
var settingsSource = fs.readFileSync(
    path.join(__dirname, '..', '..', 'dashboard', 'static', 'js', 'settings.js'),
    'utf8'
);
assert(settingsSource.indexOf('function initChannelHostingToggle') === -1,
    'Channel hosting lives in Hosting, not Settings');

// The switch and its row live in the Hosting view.
var hosting = html.slice(html.indexOf('<div class="view" id="view-hosting">'), html.indexOf('<div class="view" id="view-activity">'));
assert(hosting.indexOf('id="settings-channel-hosting-toggle"') !== -1, 'Hosting holds the Channel hosting switch');
assert(hosting.indexOf('id="channel-owned-hub"') !== -1 && hosting.indexOf('id="channel-owned-hub-open"') !== -1,
    'Hosting holds the hub row that opens the manager');
assert(/id="channel-owned-hub"[^>]*hidden/.test(hosting), 'the hub row starts hidden');

var handlers = {};
var busy = {};
var track = { classList: { toggle: function(name, on) { busy[name] = on; } } };
var toggle = {
    checked: false,
    disabled: false,
    attrs: {},
    setAttribute: function(name, value) { this.attrs[name] = value; },
    addEventListener: function(type, handler) { handlers[type] = handler; },
    closest: function() { return track; }
};
var desc = { textContent: '' };
var documentElement = { dataset: {} };
var calls = [];
var renders = 0;
var overview = {
    supported: true,
    hosting_enabled: true,
    created: false,
    settings: { enabled: false },
    status: { running: false }
};
var context = {
    window: {},
    document: {
        documentElement: documentElement,
        getElementById: function(id) {
            if (id === 'settings-channel-hosting-toggle') return toggle;
            if (id === 'settings-channel-hosting-desc') return desc;
            return null;
        }
    },
    RS: {
        invoke: function(command, args) {
            calls.push({ command: command, args: args });
            return Promise.resolve(overview);
        }
    },
    channelHubOverview: null,
    channelHubLoad: function() { return Promise.resolve(null); },
    channelHubRenderHome: function() { renders += 1; },
    _channelHubApplyOverview: function(next) {
        context.channelHubOverview = next;
        return next;
    }
};

vm.runInNewContext(
    'var _channelHostingBound = false, _channelHostingBusy = false, _channelHostingEnabled = false,' +
        ' _channelHostingRequested = null, _channelHostingSupported = null;\n' +
        hubSource.slice(start, end) +
        '\nthis.initHosting = initChannelHostingToggle;' +
        '\nthis.adopt = adoptChannelHostingFromBackend;' +
        '\nthis.hostingEnabled = window.ratspeakChannelHostingEnabled;',
    context,
    { filename: 'channel-hosting.js' }
);

(async function() {
    context.initHosting();
    assert.strictEqual(typeof handlers.change, 'function',
        'entering Hosting must bind the switch to backend state');
    assert.strictEqual(desc.textContent, 'Run a channel hub on this device.');
    assert.strictEqual(context.hostingEnabled(), false, 'hosting stays closed until the host says otherwise');

    toggle.checked = true;
    handlers.change();
    assert.strictEqual(busy['is-busy'], true, 'the switch spins while hosting turns on');
    assert.strictEqual(desc.textContent, 'Turning on channel hosting…');
    await new Promise(function(resolve) { setImmediate(resolve); });

    assert.strictEqual(calls.length, 1);
    assert.strictEqual(calls[0].command, 'set_channel_hosting_enabled');
    assert.strictEqual(JSON.stringify(calls[0].args), JSON.stringify({ enabled: true }));
    assert.strictEqual(context.hostingEnabled(), true);
    assert.strictEqual(documentElement.dataset.channelHosting, 'on');
    assert.strictEqual(toggle.checked, true);
    assert(renders > 0, 'persisted on state must rerender the hub row');
    assert.strictEqual(toggle.attrs['aria-busy'], 'false');
    assert.strictEqual(busy['is-busy'], false);
    assert.strictEqual(desc.textContent, 'Run a channel hub on this device.');

    // The saved setting from api_app_settings (settings.js) wins on its own.
    context.adopt(false);
    assert.strictEqual(context.hostingEnabled(), false);
    assert.strictEqual(documentElement.dataset.channelHosting, 'off');
    assert.strictEqual(toggle.checked, false);

    // A device without hosting keeps the switch off and says why.
    context.adopt(false, false);
    assert.strictEqual(toggle.disabled, true);
    assert.strictEqual(desc.textContent, 'Channel hosting is available in the desktop app.');

    console.log('settings channel hosting tests passed');
})().catch(function(error) {
    console.error(error);
    process.exitCode = 1;
});
