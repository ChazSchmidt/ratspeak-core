'use strict';
const assert = require('assert');
const fs = require('fs');
const path = require('path');
const vm = require('vm');
const source = fs.readFileSync(path.join(__dirname, '../../dashboard/static/js/propagation.js'), 'utf8');
const calls = [], toasts = [], handlers = {};
const panel = { innerHTML: '' };
let confirm = false;
const asks = [];
const sliderStub = o => '<div id="' + o.id + '-row" data-value="' + o.value + '"' + (o.disabled ? ' data-disabled' : '') + '></div>';
const ctx = {
    window: { addEventListener: () => {} },
    document: { getElementById: id => {
        if (id === 'hosting-inbox-body') return panel;
        if (id === 'prop-host-retry-btn' || id === 'prop-host-import-btn') {
            return { addEventListener: (event, fn) => { handlers[id] = fn; } };
        }
        return null;
    } },
    escapeHtml: value => String(value).replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c])),
    activeIdentity: () => ({ is_hardware: false }),
    rsConfirm: async opts => { asks.push(opts); return confirm; },
    rsPrompt: async args => args.placeholder.includes('64') ? 'a'.repeat(64) : '/tmp/approved.json',
    showToast: (...args) => toasts.push(args),
    RS: { kit: { morph: (el, html) => { el.innerHTML = html; }, slider: sliderStub }, invoke: async (command, args) => {
        calls.push({command,args});
        // The host answers an options change with the whole status.
        if (command === 'set_propagation_hosting_options') return Object.assign({}, ctx.propagationStatus, {hosting_options: args.args});
        return {quarantined_files:2,quarantined_bytes:24,imported:1};
    } },
    setTimeout: () => 0,
};
vm.createContext(ctx);
vm.runInContext(source.slice(0, source.indexOf("RS.listen(")), ctx);
const settle = () => new Promise(resolve => setImmediate(resolve));
(async () => {
    ctx.propagationStatus = {hosting_requested:true,hosting_enabled:false,hosting_status:{identity:'<profile>',readiness:'migration_required',reason:'<unverified>',quarantined_files:2,quarantined_bytes:24}};
    const blocked = ctx.renderHostingSettings();
    assert(blocked.includes('id="prop-host-toggle" checked'));
    assert(blocked.includes('Hosting unavailable'));
    assert(blocked.includes('&lt;unverified&gt;') && !blocked.includes('<profile>'));
    assert(blocked.includes('2 archived files preserved (24 bytes)'));
    assert(blocked.includes('id="prop-host-retry-btn"'));
    assert(!blocked.includes('id="prop-host-announce-btn"'));

    ctx.renderPropagationHosting();
    assert(panel.innerHTML.startsWith(blocked), 'the Hosting panel must lead with inbox hosting');
    assert(!panel.innerHTML.includes('id="stamp-enforce-toggle"'), 'the identity\'s stamp cost belongs to the messenger');
    assert(!panel.innerHTML.includes('id="prop-storage-btn"'), 'storage and peering wait for a running inbox');
    assert.strictEqual(typeof handlers['prop-host-retry-btn'], 'function');

    await ctx.recoverHostedInbox(false);
    assert.equal(calls.length, 0, 'declining writer exclusion must not start migration');
    confirm = true;
    handlers['prop-host-retry-btn']();
    await settle();
    const retry = calls.find(c => c.command === 'recover_propagation_host');
    assert(retry, 'Retry must start storage recovery');
    assert.equal(retry.args.args.identity, '<profile>');
    assert.equal(retry.args.args.manifest_path, null, 'retrying storage alone must never import archived files');
    assert.equal(retry.args.args.supervisor_writers_stopped, true);
    assert(/every other Ratspeak or LXMF app hosting an Offline Inbox from this storage/.test(asks[asks.length - 1].message), 'the dialog names the Offline Inbox, not a relay');

    calls.length = 0;
    await ctx.recoverHostedInbox(true);
    const recovery = calls.find(c => c.command === 'recover_propagation_host');
    assert(recovery);
    assert.equal(recovery.args.args.manifest_path, '/tmp/approved.json');
    assert.equal(recovery.args.args.approved_manifest_sha256, 'a'.repeat(64));
    assert(toasts.some(toast => toast[1] === 'toast-success'));

    // A running inbox: its address as the kit's copyable hash, then storage and peering.
    ctx.RS.kit = {
        morph: (el, html) => { el.innerHTML = html; },
        slider: sliderStub,
        hash: { copy: (hash, opts) => '<span data-copy="' + hash + '" data-noun="' + opts.noun + '"></span>' },
        icon: () => ''
    };
    const hashList = [];
    ctx.RS.networkSettings = { openHashList: opts => hashList.push(opts), commitRestart: opts => opts.run() };
    ctx.propagationStatus = {hosting_requested:true,hosting_enabled:true,hosting_status:{identity:'<profile>',readiness:'ready'},
        local_node_hash:'ab'.repeat(16),local_node_message_count:3,local_node_storage_bytes:12000000,
        hosting_options:{storage_mb:1000,autopeer:true,chosen_peers:['cd'.repeat(16)],chosen_only:true}};
    const running = ctx.renderHostingSettings() + ctx.renderHostingOptions();
    assert(running.includes('data-copy="' + 'ab'.repeat(16) + '" data-noun="Inbox address"'), 'the inbox address is copyable');
    assert(running.includes('3 stored messages') && running.includes('id="prop-host-announce-btn"'));
    assert(running.includes('id="prop-storage-btn"') && running.includes('1 GB'), 'storage shows the saved size');
    assert(running.includes('id="prop-autopeer-toggle" checked'));
    assert(running.includes('1 inbox') && running.includes(', and only these.'));

    calls.length = 0;
    ctx.RS.hostingOptions.setAutopeer(false);
    await settle();
    const peering = calls.find(c => c.command === 'set_propagation_hosting_options');
    assert(peering, 'peering saves through the host');
    assert.deepStrictEqual(JSON.parse(JSON.stringify(peering.args.args)),
        {storage_mb:1000,autopeer:false,chosen_peers:['cd'.repeat(16)],chosen_only:true});

    calls.length = 0;
    ctx.RS.hostingOptions.openChosen();
    assert.equal(hashList.length, 1);
    hashList[0].onSave(['ef'.repeat(16)]);
    await settle();
    const chosen = calls.find(c => c.command === 'set_propagation_hosting_options').args.args;
    assert.deepStrictEqual(JSON.parse(JSON.stringify(chosen.chosen_peers)), ['ef'.repeat(16)]);
    assert.equal(chosen.chosen_only, true, 'a list sheet without the toggle keeps "only these"');
    calls.length = 0;
    hashList[0].onSave([], true);
    await settle();
    assert.equal(calls.find(c => c.command === 'set_propagation_hosting_options').args.args.chosen_only, false,
        'no chosen peers means none to sync with exclusively');

    // Switching hosting keeps the host's exact cost and tolerance.
    calls.length = 0;
    ctx.setPropagationHosting(false);
    ctx.setPropagationHosting(true);
    await settle();
    assert.deepStrictEqual(JSON.parse(JSON.stringify(calls.map(c => c.args.args))),
        [{enabled:false},{enabled:true}]);

    // A phone hosts at once; why a computer is steadier is in the docs.
    const asked = [];
    ctx.isMobile = () => true;
    ctx.rsConfirm = async opts => { asked.push(opts); return false; };
    calls.length = 0;
    ctx.setPropagationHosting(true);
    await settle();
    assert.equal(asked.length, 0, 'no phone confirm');
    assert.deepStrictEqual(JSON.parse(JSON.stringify(calls.map(c => c.args.args))), [{enabled:true}]);

    ctx.activeIdentity = () => ({is_hardware:true});
    assert(!ctx.renderHostingSettings().includes('id="prop-host-toggle"'));
    assert(ctx.renderHostingSettings().includes('Not available for hardware-key identities'));
    console.log('propagation hosting recovery tests passed');
})().catch(error => {console.error(error);process.exitCode=1;});
