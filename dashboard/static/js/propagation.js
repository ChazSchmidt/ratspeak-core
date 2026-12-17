// Hosting › Offline Inbox: the inbox node this device runs for other people, its
// storage, and the inboxes it syncs with. The identity's own inbox choice and
// inbound stamp cost belong to the messenger's Offline Inbox settings.

var propagationStatus = {
    hosting_enabled: false,
    local_node_hash: null,
    local_node_message_count: 0,
    local_node_stamp_cost: 23,
    local_node_stamp_cost_exact: 22.5,
    local_node_stamp_flex: 3,
    enforce_stamps: false,
    required_stamp_cost: 0,
};

function propSwitch(id, label, desc, checked) {
    return '<div class="ui-prop"><span class="ui-prop-text"><span class="ui-prop-label" id="' + id + '-label">' + escapeHtml(label) + '</span>' +
        (desc ? '<span class="ui-prop-desc" id="' + id + '-desc">' + escapeHtml(desc) + '</span>' : '') + '</span>' +
        '<label class="ui-switch"><input type="checkbox" role="switch" id="' + id + '"' + (checked ? ' checked' : '') +
        ' aria-labelledby="' + id + '-label"' + (desc ? ' aria-describedby="' + id + '-desc"' : '') + '><span class="track"></span></label></div>';
}

function propTitle(text) {
    return '<h3 class="ui-section-title">' + escapeHtml(text) + '</h3>';
}

function propKitIcon(name) {
    return RS.kit ? RS.kit.icon(name) : '';
}

// The hosted inbox's stamp cost and tolerance (LXMF's range 13 up to our 26, on the 1/256 grid).
var PROP_COST = { min: 13, max: 26, def: 22.5 };
var PROP_FLEX = { min: 0, max: 6, def: 3 };
// A value being moved or saved; the status shows once the save settles.
var propCostDraft = null;
var propFlexDraft = null;
// While focus is in the tolerance row it stays, so Use default can't remove it from under the person.
var propFlexHeld = false;

function propQuantize(v) {
    return Math.round(Number(v) * 256) / 256;
}

function propSavedCost() {
    var exact = propagationStatus.local_node_stamp_cost_exact;
    if (typeof exact === 'number' && isFinite(exact)) return exact;
    var whole = propagationStatus.local_node_stamp_cost;
    return typeof whole === 'number' && isFinite(whole) ? whole : PROP_COST.def;
}

function propSavedFlex() {
    var flex = propagationStatus.local_node_stamp_flex;
    return typeof flex === 'number' && isFinite(flex) ? flex : PROP_FLEX.def;
}

function propShownCost() {
    var v = propCostDraft !== null ? propCostDraft : propSavedCost();
    return Math.min(PROP_COST.max, Math.max(PROP_COST.min, v));
}

function propShownFlex() {
    var v = propFlexDraft !== null ? propFlexDraft : propSavedFlex();
    return Math.min(PROP_FLEX.max, Math.max(PROP_FLEX.min, Math.round(v)));
}

function propFlexHelp(cost, flex) {
    return 'Accepts stamps of ' + RS.kit.stampCost(Math.max(0, propQuantize(cost) - flex)) + ' and up.';
}

function propDeveloperMode() {
    return typeof window.ratspeakDeveloperModeEnabled === 'function' && window.ratspeakDeveloperModeEnabled();
}

function propFlexShown() {
    return propFlexHeld || propDeveloperMode() || propSavedFlex() !== PROP_FLEX.def;
}

function propStampSliders(enabled) {
    var cost = propShownCost();
    var html = RS.kit.slider({
        id: 'prop-host-cost', label: 'Stamp cost', desc: 'Higher keeps out more spam; lower lets slower devices send sooner.',
        value: cost, min: PROP_COST.min, max: PROP_COST.max, step: 0.1, def: PROP_COST.def, disabled: !enabled
    });
    // Tolerance is a developer's tool; one already changed stays visible.
    var flex = propShownFlex();
    if (propFlexShown()) {
        html += RS.kit.slider({
            id: 'prop-host-flex', label: 'Stamp tolerance', help: propFlexHelp(cost, flex),
            value: flex, min: PROP_FLEX.min, max: PROP_FLEX.max, step: 1, def: PROP_FLEX.def, ticks: true, format: 'int', disabled: !enabled
        });
    }
    return html;
}

// The Hosting view: each service's panel (hosting.js switches them and keeps their status lines).
function renderHostingView() {
    if (typeof initChannelHostingToggle === 'function') initChannelHostingToggle();
    if (RS.networkView && typeof RS.networkView.renderServers === 'function') RS.networkView.renderServers();
    renderPropagationHosting();
    if (RS.hosting) RS.hosting.refresh();
}

function renderPropagationHosting() {
    var container = document.getElementById('hosting-inbox-body');
    if (!container) return;
    RS.kit.morph(container, renderHostingSettings() + renderHostingOptions());
    wireUpHandlers();
    if (RS.hosting) RS.hosting.refresh();
}

// Controls outlive a refresh, so each is bound once.
function bindOnce(id, type, handler) {
    var el = document.getElementById(id);
    if (!el || el['_rsBound_' + type]) return el;
    el['_rsBound_' + type] = true;
    el.addEventListener(type, handler);
    return el;
}

function renderHostingSettings() {
    // Inbox hosting needs an always-available key; a hardware (PIV) identity can
    // be unplugged or its session can lock, so hosting isn't offered for it.
    var ai = (typeof activeIdentity === 'function') ? activeIdentity() : null;
    if (ai && ai.is_hardware) {
        return '<div class="ui-group"><div class="ui-prop"><span class="ui-prop-text">' +
            '<span class="ui-prop-label">Host an Offline Inbox</span>' +
            '<span class="ui-prop-desc">Not available for hardware-key identities: a hosted inbox would stop whenever the key is removed or its session locks.</span>' +
        '</span></div></div>';
    }
    var enabled = !!propagationStatus.hosting_requested;
    var effective = !!propagationStatus.hosting_enabled;
    var host = propagationStatus.hosting_status || {};
    var readiness = host.readiness || 'disabled';
    var nodeHash = propagationStatus.local_node_hash || '';
    var count = propagationStatus.local_node_message_count || 0;

    var rows = [propSwitch('prop-host-toggle', 'Host an Offline Inbox', 'Holds messages for people while they’re offline.', enabled)];

    if (enabled && !effective) {
        rows.push('<div class="ui-prop"><span class="ui-prop-text"><span class="ui-prop-label">Hosting unavailable</span>' +
            '<span class="ui-prop-desc">' + escapeHtml(host.reason || (readiness === 'opening' || readiness === 'recovering' ? 'Preparing inbox storage…' : 'Inbox storage is not ready.')) + '</span>' +
            '<span class="ui-prop-desc">Identity: ' + escapeHtml(host.identity || 'Current identity') + '</span></span>' +
            (readiness !== 'opening' && readiness !== 'recovering'
                ? '<button type="button" class="ui-btn ui-btn--sm" id="prop-host-retry-btn">Retry storage recovery</button>' : '') +
        '</div>');
    }
    if (effective) {
        rows.push('<div class="ui-prop"><span class="ui-prop-text"><span class="ui-prop-label">Your inbox</span>' +
            (nodeHash && RS.kit ? RS.kit.hash.copy(nodeHash, { form: 'full', noun: 'Inbox address' }) : '') +
            '<span class="ui-prop-desc">' + count + ' stored message' + (count === 1 ? '' : 's') + '</span></span>' +
            '<button type="button" class="ui-btn ui-btn--sm" id="prop-host-announce-btn">Announce</button></div>');
    }
    rows.push(propStampSliders(enabled));
    if (effective) {
        rows.push('<button type="button" class="ui-prop" id="prop-host-import-btn"><span class="ui-prop-text"><span class="ui-prop-label">Recover archived messages</span></span>' +
            propKitIcon('chevron-right') + '</button>');
    }

    var html = '<div class="ui-group">' + rows.join('') + '</div>';
    if (host.quarantined_files > 0) {
        html += '<p class="ui-group-foot">' + Number(host.quarantined_files) + ' archived file' + (host.quarantined_files === 1 ? '' : 's') +
            ' preserved (' + Number(host.quarantined_bytes || 0).toLocaleString() + ' bytes). These files are not shared because their original encrypted form could not be confirmed.</p>';
    }
    return html;
}

// Storage and peering apply to a running inbox only.
function renderHostingOptions() {
    if (!propagationStatus.hosting_enabled || !RS.hostingOptions) return '';
    var o = RS.hostingOptions.current();
    var bytes = Number(propagationStatus.local_node_storage_bytes || 0);
    var used = bytes >= 1e9 ? (Math.round(bytes / 1e8) / 10) + ' GB' : Math.round(bytes / 1e6) + ' MB';
    var peers = (o.chosen_peers || []).length;
    var peersLabel = peers ? (peers === 1 ? '1 inbox' : peers + ' inboxes') : 'None';
    var storageLabel = RS.hostingOptions.storageLabel(o.storage_mb);
    return propTitle('Inbox storage and peering') + '<div class="ui-group">' +
        '<div class="ui-prop"><span class="ui-prop-text"><span class="ui-prop-label">Storage</span>' +
            '<span class="ui-prop-desc">' + escapeHtml(used) + ' used. When full, the oldest messages are removed first.</span></span>' +
            '<button type="button" class="ui-select ui-select--inline" id="prop-storage-btn" aria-haspopup="menu" aria-expanded="false" aria-label="Storage: ' + escapeHtml(storageLabel) + '">' +
                '<span class="v">' + escapeHtml(storageLabel) + '</span>' + propKitIcon('chevron-down') + '</button></div>' +
        propSwitch('prop-autopeer-toggle', 'Peer with other inboxes', 'Sync stored messages with up to 20 nearby inboxes.', !!o.autopeer) +
        '<button type="button" class="ui-prop" id="prop-chosen-btn"><span class="ui-prop-text"><span class="ui-prop-label">Chosen peers</span>' +
            '<span class="ui-prop-desc">Always sync with these inboxes' + (o.chosen_only && peers ? ', and only these.' : '.') + '</span></span>' +
            '<span class="ui-prop-value">' + escapeHtml(peersLabel) + '</span>' + propKitIcon('chevron-right') + '</button>' +
    '</div>';
}

function wireUpHandlers() {
    bindOnce('prop-host-toggle', 'change', function() { setPropagationHosting(!!this.checked); });
    bindOnce('prop-host-retry-btn', 'click', function() { recoverHostedInbox(false); });
    bindOnce('prop-host-import-btn', 'click', function() { recoverHostedInbox(true); });
    wirePropStampSliders();
    // All manual announce surfaces share the pre-IPC pending guard.
    bindOnce('prop-host-announce-btn', 'click', function() { if (typeof tryTriggerAnnounce === 'function') tryTriggerAnnounce(); });
    bindOnce('prop-storage-btn', 'click', function() { RS.hostingOptions.chooseStorage(this); });
    bindOnce('prop-autopeer-toggle', 'change', function() { RS.hostingOptions.setAutopeer(!!this.checked); });
    bindOnce('prop-chosen-btn', 'click', function() { RS.hostingOptions.openChosen(); });
}

// The host keeps its exact cost and tolerance; the switch sends neither.
function setPropagationHosting(enabled) {
    RS.invoke('set_propagation_hosting', { args: { enabled: !!enabled } }).catch(function(err) {
        showToast('Could not update hosted inbox: ' + ((err && err.message) || 'Unknown'),
            'toast-error', 4000);
    });
}

function wirePropStampSliders() {
    if (!RS.kit || typeof RS.kit.wireSlider !== 'function') return;
    var costRow = document.getElementById('prop-host-cost-row');
    var flexRow = document.getElementById('prop-host-flex-row');
    bindOnce('prop-host-flex-row', 'focusin', function() { propFlexHeld = true; });
    bindOnce('prop-host-flex-row', 'focusout', function() {
        var row = this;
        // A window losing focus keeps it in the row; only a move elsewhere lets the row go.
        setTimeout(function() {
            if (row.contains(document.activeElement)) return;
            propFlexHeld = false;
            if (!propFlexShown()) renderPropagationHosting();
        }, 0);
    });
    var flex = flexRow && RS.kit.wireSlider(flexRow, {
        onInput: function(v) { propFlexDraft = v; flex.setHelp(propFlexHelp(propShownCost(), v)); },
        onCommit: function(v) { saveStampCosts({ stamp_flex: Math.round(v) }); }
    });
    if (costRow) RS.kit.wireSlider(costRow, {
        onInput: function(v) {
            propCostDraft = v;
            if (flex) flex.setHelp(propFlexHelp(v, propShownFlex()));
        },
        onCommit: function(v) { saveStampCosts({ stamp_cost_exact: propQuantize(v) }); }
    });
}

// A refusal puts back what was saved.
function saveStampCosts(patch) {
    var unchanged = patch.stamp_cost_exact !== undefined ? patch.stamp_cost_exact === propSavedCost() : patch.stamp_flex === propSavedFlex();
    var settle = function() {
        if (patch.stamp_cost_exact !== undefined) propCostDraft = null;
        else propFlexDraft = null;
        renderPropagationHosting();
    };
    if (unchanged) { settle(); return Promise.resolve(); }
    var args = Object.assign({ enabled: !!propagationStatus.hosting_requested }, patch);
    return RS.invoke('set_propagation_hosting', { args: args }).then(function(reply) {
        if (reply) propagationStatus = reply;
        settle();
    }, function(err) {
        settle();
        showToast('Could not update hosted inbox: ' + ((err && err.message) || 'Unknown'), 'toast-error', 4000);
    });
}

window.addEventListener('ratspeak-developer-mode-changed', function() { renderPropagationHosting(); });

async function recoverHostedInbox(importManifest) {
    if (typeof rsConfirm !== 'function') return;
    var host = propagationStatus.hosting_status || {};
    var identity = host.identity;
    if (!identity) return;
    var manifest = null;
    var digest = null;
    if (importManifest) {
        if (typeof rsPrompt !== 'function') return;
        manifest = await rsPrompt({ title: 'Recover archived messages', message: 'Enter the full local path to a trusted recovery manifest. It must identify the original encrypted messages; retrying storage alone never releases archived files.', placeholder: 'Recovery manifest path' });
        if (!manifest) return;
        digest = await rsPrompt({ title: 'Verify recovery manifest', message: 'Enter the SHA-256 digest approved when this manifest was independently verified.', placeholder: '64 hexadecimal characters' });
        if (!digest) return;
    }
    var confirmed = await rsConfirm({
        title: 'Recover hosted inbox storage',
        message: 'Stop every other Ratspeak or LXMF app hosting an Offline Inbox from this storage and disable its automatic restart. The network restarts messaging briefly. Existing files are preserved; uncertain old messages remain archived. Confirm that the other writers will stay stopped.',
        confirmText: 'Writers stopped — continue'
    });
    if (!confirmed) return;
    try {
        var report = await RS.invoke('recover_propagation_host', { args: {
            identity: identity, supervisor_writers_stopped: true,
            manifest_path: manifest, approved_manifest_sha256: digest
        }});
        showToast('Storage recovered. ' + report.quarantined_files + ' original files preserved; ' + report.imported + ' verified messages imported.', 'toast-success', 6000);
    } catch (error) {
        showToast('Storage recovery could not finish: ' + ((error && error.message) || String(error)), 'toast-error', 6000);
    }
}

// Storage and peering for the hosted inbox (`propagation_hosting_options.v1` in the host).
(function() {
    var STORAGE = [
        { label: '100 MB', value: 100 },
        { label: '500 MB', value: 500 },
        { label: '1 GB', value: 1000 },
        { label: '5 GB', value: 5000 },
    ];
    function storageLabel(mb) {
        var hit = STORAGE.filter(function(s) { return s.value === mb; })[0];
        if (hit) return hit.label;
        return mb >= 1000 ? (Math.round(mb / 100) / 10) + ' GB' : mb + ' MB';
    }

    function hostingOptions() {
        return Object.assign({ storage_mb: 500, autopeer: true, chosen_peers: [], chosen_only: false }, propagationStatus.hosting_options || {});
    }

    function setHostingOptions(patch, restarts) {
        var next = Object.assign(hostingOptions(), patch);
        function run() {
            return RS.invoke('set_propagation_hosting_options', { args: next }).then(function(reply) {
                if (reply) {
                    propagationStatus = reply;
                    renderPropagationHosting();
                }
            });
        }
        var NS = RS.networkSettings;
        if (restarts && NS && typeof NS.commitRestart === 'function') return NS.commitRestart({ run: run });
        return run().catch(function(err) {
            if (typeof showToast === 'function') showToast((err && err.message) || 'Could not update the inbox', 'toast-error', 6000);
            renderPropagationHosting();
        });
    }

    RS.hostingOptions = {
        storageLabel: storageLabel,
        current: hostingOptions,
        // Changing storage restarts the network for a moment.
        chooseStorage: function(anchor) {
            if (!anchor || !RS.kit || typeof RS.kit.menu !== 'function') return;
            var o = hostingOptions();
            RS.kit.menu(anchor, {
                title: 'Storage',
                caption: 'Changing it restarts the network for a moment.',
                items: STORAGE.map(function(s) {
                    return {
                        label: s.label,
                        hint: s.value === 500 ? 'Default.' : '',
                        checked: s.value === o.storage_mb,
                        onSelect: function() {
                            if (s.value !== o.storage_mb) setHostingOptions({ storage_mb: s.value }, true);
                        }
                    };
                })
            });
        },
        setAutopeer: function(on) { setHostingOptions({ autopeer: !!on }, false); },
        openChosen: function() {
            var NS = RS.networkSettings;
            if (!NS || typeof NS.openHashList !== 'function') return;
            var o = hostingOptions();
            NS.openHashList({
                title: 'Chosen peers',
                message: 'Inboxes this one always syncs with.',
                items: o.chosen_peers,
                emptyText: 'No inboxes yet. Paste an inbox address.',
                placeholder: 'Paste an address',
                noun: 'An inbox address',
                toggle: {
                    label: 'Sync only with these',
                    desc: 'Accept and share stored messages with these inboxes and no others.',
                    checked: o.chosen_only,
                },
                // A list sheet without the toggle leaves "only these" as it was.
                onSave: function(items, only) {
                    var chosenOnly = only === undefined ? !!o.chosen_only : !!only;
                    return setHostingOptions({ chosen_peers: items, chosen_only: chosenOnly && items.length > 0 }, false);
                },
            });
        },
    };
})();

RS.listen('propagation_update', function(data) {
    propagationStatus = data || propagationStatus;
    renderPropagationHosting();
});

RS.invoke('api_propagation').then(function(data) {
    propagationStatus = data || propagationStatus;
    renderPropagationHosting();
}).catch(function() {
    renderPropagationHosting();
});
