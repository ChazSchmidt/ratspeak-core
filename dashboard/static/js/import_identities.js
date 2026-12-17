// Ratspeak's identities added beside this app's own (iOS, when Ratspeak moves its profile here). Ratspeak
// stages its profile in this host's data root and opens this app. A host with identities shows one
// confirmation at the next foreground that adds every staged identity (one already here merges what it
// lacks), then progress, done or failure in the same sheet; a failure leaves the rest staged, and the sheet
// returns at the next foreground. A host with none takes the stage whole when it starts, so one serving
// without an identity is restarted, once.

var IMPORT_RESTART_KEY = 'ratspeak_handover_restarted';
var IMPORT_REASONS = {
    // Android's hand-over stages here too (its a-import).
    no_space: 'There isn’t enough free space on this ' + (typeof isIOS === 'function' && !isIOS() ? 'phone.' : 'iPhone.'),
    newer: 'A newer Ratspeak saved it. Get the latest Ratspeak Core to add it.',
    other: 'Something unexpected stopped it.'
};

var _import = { checking: false, sheet: null, rows: [], progress: {}, running: false, announced: {} };

function importName(identity) {
    return (identity && identity.display_name) || 'Unnamed';
}

function importNames(identities) {
    var names = identities.map(importName);
    return typeof setupNameList === 'function' ? setupNameList(names) : names.join(', ');
}

function importNumber(value) {
    value = Math.max(0, Math.floor(Number(value) || 0));
    return typeof Intl !== 'undefined' ? new Intl.NumberFormat().format(value) : String(value);
}

// A count never breaks inside itself.
function importCount(value, one, many) {
    return importNumber(value) + ' ' + (Number(value) === 1 ? one : many);
}

// Ratspeak's identity in use first; otherwise as the host lists them.
function importOrder(identities) {
    return identities.slice().sort(function(a, b) { return (b.in_use === true) - (a.in_use === true); });
}

function importTitle(identities) {
    if (identities.length >= 4) return 'Add ' + identities.length + ' identities from Ratspeak';
    return 'Add ' + importNames(identities) + ' from Ratspeak';
}

function importAdds(identity) {
    if (!Number(identity.adds_messages) && !Number(identity.adds_contacts)) return 'nothing new';
    return 'adds ' + importCount(identity.adds_messages, 'message', 'messages') + ' and ' +
        importCount(identity.adds_contacts, 'contact', 'contacts');
}

function importRowHtml(identity) {
    var name = importName(identity);
    var address = identity.lxmf_address || identity.identity_hash || '';
    var short = RS.kit.hash && typeof RS.kit.hash.short === 'function' ? RS.kit.hash.short(address) : address;
    var messages = importCount(identity.messages, 'message', 'messages');
    var contacts = importCount(identity.contacts, 'contact', 'contacts');
    var tag = identity.in_use ? '<span class="ui-tag ui-tag--accent">In use in Ratspeak</span>' : '';
    var line, spoken;
    if (identity.here) {
        line = 'Already here · ' + escapeHtml(importAdds(identity));
        spoken = name + (identity.in_use ? ', in use in Ratspeak' : '') + ', already here, ' + importAdds(identity);
    } else {
        line = '<span class="ui-hash" dir="ltr">' + escapeHtml(short) + '</span> · ' + escapeHtml(messages) + ' · ' + escapeHtml(contacts);
        spoken = name + (identity.in_use ? ', in use in Ratspeak' : '') + ', ' + messages + ', ' + contacts +
            ', address ending ' + address.slice(-4);
    }
    return '<div class="ui-menu-item" role="listitem" aria-label="' + escapeHtml(spoken.replace(/ /g, ' ')) + '"' +
        ' data-import-identity="' + escapeHtml(identity.identity_hash) + '">' +
        RS.kit.avatar(address, 40) +
        '<span class="lbl" aria-hidden="true"><span>' + escapeHtml(name) + tag + '</span><small>' + line + '</small></span></div>';
}

// The switch shows only for the identity Ratspeak was using, and only when it is not in use here already.
function importSwitchTarget(identities) {
    var current = typeof activeIdentityHash !== 'undefined' ? activeIdentityHash : null;
    return identities.filter(function(identity) {
        return identity.in_use === true && identity.identity_hash !== current;
    })[0] || null;
}

function importConfirmBody(identities, target) {
    var html = '<p>Each keeps its messages, contacts, and delivery settings.</p>' +
        '<div class="ui-choices ui-import" role="list" aria-label="Identities from Ratspeak">' +
        identities.map(importRowHtml).join('') + '</div>';
    if (target) {
        var name = escapeHtml(importName(target));
        html += '<label class="ui-check-row"><input type="checkbox" data-import-switch checked aria-describedby="import-switch-help">' +
            '<span class="ui-check">' + RS.kit.icon('check') + '</span><span>Switch to ' + name + ' now</span></label>' +
            '<p class="ui-help" id="import-switch-help">' + name + ' is the identity Ratspeak was using.</p>';
    }
    return html;
}

function importTitleEl() {
    return _import.sheet ? _import.sheet.q('.ui-dialog-title') : null;
}

// The same sheet's next state: a new title, focused, a new body and foot.
function importShow(title, body, foot) {
    var sheet = _import.sheet;
    if (!sheet || !sheet.isOpen()) return;
    var heading = importTitleEl();
    if (heading) {
        heading.textContent = title;
        heading.setAttribute('tabindex', '-1');
    }
    sheet.body.innerHTML = body;
    if (sheet.foot) {
        sheet.foot.innerHTML = foot || '';
        sheet.foot.hidden = !foot;
    }
    if (heading && typeof heading.focus === 'function') heading.focus({ preventScroll: true });
}

function importProgressFraction() {
    var rows = _import.rows;
    if (!rows.length) return 0;
    var sum = rows.reduce(function(total, identity) {
        var step = _import.progress[identity.identity_hash];
        if (!step) return total;
        if (step.result) return total + 1;
        return total + (Number(step.total) > 0 ? Math.min(1, Number(step.done) / Number(step.total)) : 0);
    }, 0);
    return sum / rows.length;
}

// stateOf(identity, step): pending, active, done or failed.
function importStepsHtml(stateOf, running) {
    return '<ol class="progress-steps' + (running ? ' is-running' : '') + '">' + _import.rows.map(function(identity) {
        var step = _import.progress[identity.identity_hash] || {};
        var state = stateOf(identity, step);
        var meta = state === 'done' ? 'Done' : state === 'failed' ? 'Stopped'
            : state === 'active' && Number(step.total) > 0 ? importNumber(step.done) + ' of ' + importNumber(step.total) : '';
        return '<li class="progress-step' + (state !== 'pending' ? ' is-' + state : '') + '">' +
            '<span class="progress-step-dot" aria-hidden="true"></span><span class="progress-step-label">' + escapeHtml(importName(identity)) +
            '</span><span class="progress-step-meta">' + meta + '</span></li>';
    }).join('') + '</ol>';
}

function importRunningState(identity, step) {
    if (step.result) return step.result === 'added' || step.result === 'merged' ? 'done' : 'failed';
    return step.total !== undefined ? 'active' : 'pending';
}

// The bar never moves back.
function renderImportProgress() {
    if (!_import.running) return;
    var fraction = _import.shown = Math.max(_import.shown || 0, importProgressFraction());
    var pct = Math.min(99, Math.floor(fraction * 100));
    var current = _import.rows.filter(function(identity) {
        var step = _import.progress[identity.identity_hash];
        return step && !step.result;
    })[0];
    var valueText = pct + ' percent' + (current ? '. ' + importName(current) : '');
    var body = '<p>This takes a moment. It keeps going if you close this.</p>' +
        '<div class="progress-meter is-running"><div class="progress-meter-bar" role="progressbar" aria-label="Import progress" aria-valuemin="0" aria-valuemax="100" aria-valuenow="' + pct + '" aria-valuetext="' + escapeHtml(valueText) + '">' +
        '<span class="progress-meter-fill" style="width:' + pct + '%"></span></div><span class="progress-meter-pct" aria-hidden="true">' + pct + '%</span></div>' +
        importStepsHtml(importRunningState, true) +
        '<p class="ui-help">Your identities here aren’t changed.</p>' +
        '<div class="ui-sr" role="status" data-import-live></div>';
    var sheet = _import.sheet;
    if (!sheet || !sheet.isOpen()) return;
    var live = sheet.q('[data-import-live]');
    var said = live ? live.textContent : '';
    if (!sheet.q('.progress-meter')) {
        importShow('Adding identities', body, '');
    } else {
        sheet.body.innerHTML = body;
    }
    var next = sheet.q('[data-import-live]');
    if (next) next.textContent = said;
}

function onHandoverProgress(payload) {
    if (!payload || !payload.identity_hash) return;
    var known = _import.rows.some(function(identity) { return identity.identity_hash === payload.identity_hash; });
    if (!known) return;
    _import.progress[payload.identity_hash] = { done: payload.done, total: payload.total, result: payload.result || null };
    renderImportProgress();
    if (payload.result && !_import.announced[payload.identity_hash] && _import.sheet && _import.sheet.isOpen()) {
        _import.announced[payload.identity_hash] = true;
        var finished = _import.rows.filter(function(identity) {
            var step = _import.progress[identity.identity_hash];
            return step && step.result;
        }).length;
        var identity = _import.rows.filter(function(row) { return row.identity_hash === payload.identity_hash; })[0];
        var live = _import.sheet.q('[data-import-live]');
        var ok = payload.result === 'added' || payload.result === 'merged';
        if (live) live.textContent = importName(identity) + (ok ? ' added. ' : ' wasn’t added. ') + finished + ' of ' + _import.rows.length + '.';
    }
}

function importReason(code, failed) {
    if (code === 'unreadable') return 'Some of ' + importNames(failed) + '’s data couldn’t be read.';
    return IMPORT_REASONS[code] || IMPORT_REASONS.other;
}

function importDone(reply, previousName) {
    _import.running = false;
    var results = (reply && Array.isArray(reply.results)) ? reply.results : [];
    results.forEach(function(row) {
        _import.progress[row.identity_hash] = Object.assign({}, _import.progress[row.identity_hash], { result: row.result });
    });
    var ok = function(identity) {
        var result = (_import.progress[identity.identity_hash] || {}).result;
        return result === 'added' || result === 'merged';
    };
    var failed = _import.rows.filter(function(identity) { return !ok(identity); });
    var added = _import.rows.filter(ok);
    if (typeof loadIdentities === 'function') loadIdentities();
    var switched = reply && reply.switched ? _import.rows.filter(function(identity) { return identity.identity_hash === reply.switched; })[0] : null;
    _import.switched = switched ? switched.identity_hash : null;
    var open = _import.sheet && _import.sheet.isOpen();
    if (!failed.length) {
        if (!open) {
            if (typeof showToast === 'function') showToast(importNames(added) + ' added', 'toast-success', 4000);
            return;
        }
        var title = added.length === 1 ? importName(added[0]) + ' added' : 'Identities added';
        var line = importNames(added) + (added.length === 1 ? ' is' : ' are') + ' in Identities. ' +
            (switched ? 'Ratspeak is using ' + importName(switched) + ' now.' : 'Ratspeak is still using ' + (previousName || 'the same identity') + '.');
        var body = importStepsHtml(function() { return 'done'; }) + '<p>' + escapeHtml(line) + '</p>' +
            '<div class="ui-notice">' + RS.kit.icon('key') + '<div class="ui-notice-body"><b>Back them up.</b> Save a recovery phrase for each one here in Identities.</div></div>';
        var foot = switched
            ? '<button type="button" class="ui-btn ui-btn--quiet" data-ui-close>Done</button>' +
              '<button type="button" class="ui-btn ui-btn--primary" data-import-phrase>Save ' + escapeHtml(importName(switched)) + '’s recovery phrase</button>'
            : '<button type="button" class="ui-btn ui-btn--primary" data-ui-close>Done</button>';
        importShow(title, body, foot);
        return;
    }
    var detail = results.filter(function(row) { return row.detail; }).map(function(row) { return row.identity_hash + ': ' + row.detail; }).join('\n');
    _import.detail = detail || 'The import stopped before it finished.';
    var code = (results.filter(function(row) { return row.result !== 'added' && row.result !== 'merged'; })[0] || {}).result;
    var who = importNames(failed);
    var failTitle = failed.length === _import.rows.length && failed.length > 1 ? 'Identities weren’t added'
        : who + (failed.length === 1 ? ' wasn’t added' : ' weren’t added');
    if (!open) {
        if (typeof showToast === 'function') showToast(failTitle, 'toast-error', 5000);
        return;
    }
    var failBody = importStepsHtml(function(identity) { return ok(identity) ? 'done' : 'failed'; }) +
        '<p>' + escapeHtml(importReason(code, failed) + ' ' + who + (failed.length === 1 ? ' is' : ' are') + ' safe and still waiting to be added.') + '</p>' +
        '<p><button type="button" class="ui-link" data-import-details>Copy details</button></p>' +
        '<div class="ui-sr" role="alert">' + escapeHtml(failTitle) + '</div>';
    _import.rows = failed;
    importShow(failTitle, failBody,
        '<button type="button" class="ui-btn ui-btn--quiet" data-ui-close>Close</button>' +
        '<button type="button" class="ui-btn ui-btn--primary" data-import-retry>Try again</button>');
}

function startImport(switchTo) {
    if (_import.running) return;
    _import.running = true;
    _import.shown = 0;
    _import.announced = {};
    _import.switchTo = switchTo;
    _import.rows.forEach(function(identity) {
        var step = _import.progress[identity.identity_hash];
        if (step && step.result !== 'added' && step.result !== 'merged') delete _import.progress[identity.identity_hash];
    });
    var active = typeof activeIdentity === 'function' ? activeIdentity() : null;
    var previousName = active ? (active.display_name || active.nickname || '') : '';
    renderImportProgress();
    return RS.invoke('import_handover', { switchTo: !!switchTo }).then(function(reply) {
        importDone(reply, previousName);
    }, function(error) {
        importDone({ results: _import.rows.map(function(identity) {
            return { identity_hash: identity.identity_hash, result: 'failed', detail: error && error.message };
        }) }, previousName);
    });
}

// Phrases show only for the identity in use: wait for the switch to land, then ask.
function revealSwitchedPhrase(hash) {
    if (typeof applyAppRoute === 'function') applyAppRoute({ view: 'identity' });
    var started = Date.now();
    (function attempt() {
        var active = typeof activeIdentity === 'function' ? activeIdentity() : null;
        if (active && active.hash === hash && typeof viewActiveRecoveryPhrase === 'function') return viewActiveRecoveryPhrase();
        if (Date.now() - started < 5000) setTimeout(attempt, 100);
    })();
}

function openImportSheet(offer) {
    var waiting = importOrder(offer.identities.filter(function(identity) { return identity.imported !== true; }));
    if (!waiting.length) return null;
    var retry = offer.identities.some(function(identity) { return identity.imported === true; });
    var target = importSwitchTarget(waiting);
    _import.rows = waiting;
    _import.progress = {};
    _import.running = false;
    var built = RS.kit.dialog({
        title: importTitle(waiting),
        className: 'import-identities',
        body: importConfirmBody(waiting, target),
        foot: '<button type="button" class="ui-btn ui-btn--primary" data-import-add>' + (retry ? 'Try again' : 'Add') + '</button>',
        onClose: function() { if (_import.sheet === built) _import.sheet = null; }
    });
    _import.sheet = built;
    var choice = built.q('[data-import-switch]');
    if (choice) choice.checked = true;
    built.dialog.addEventListener('click', function(e) {
        var button = e.target && e.target.closest ? e.target.closest('button') : null;
        if (!button) return;
        if (button.hasAttribute('data-import-add')) {
            startImport(!!(choice && choice.checked));
        } else if (button.hasAttribute('data-import-retry')) {
            startImport(_import.switchTo);
        } else if (button.hasAttribute('data-import-phrase')) {
            var hash = _import.switched;
            built.close(null);
            revealSwitchedPhrase(hash);
        } else if (button.hasAttribute('data-import-details')) {
            Promise.resolve(RS.copyText(_import.detail || '')).then(function(copied) {
                if (copied) button.textContent = 'Copied';
            });
        }
    });
    return built;
}

// At each foreground, and whenever a host attaches, once the page knows whether it is set up: what
// Ratspeak staged here, if anything.
function checkRatspeakHandover() {
    var settled = typeof setupSettled !== 'undefined' ? setupSettled : Promise.resolve();
    return settled.then(checkOffer);
}

function checkOffer() {
    if (_import.checking || (_import.sheet && _import.sheet.isOpen())) return Promise.resolve(null);
    if (typeof setupAgreementHolds === 'function' && setupAgreementHolds()) return Promise.resolve(null);
    _import.checking = true;
    return RS.invoke('api_handover').then(function(offer) {
        if (!offer || offer.staged !== true) return null;
        if (offer.takes_whole) return restartToTakeHandover();
        if (typeof needsSetup !== 'undefined' && needsSetup) return null;
        var identities = Array.isArray(offer.identities) ? offer.identities : [];
        // Every identity is in, but the stage was not finished: finish it.
        if (identities.length && identities.every(function(identity) { return identity.imported === true; })) {
            return RS.invoke('import_handover', { switchTo: false }).catch(function() { return null; });
        }
        // Over Identities, where the added ones appear.
        if (typeof applyAppRoute === 'function') applyAppRoute({ view: 'identity' });
        return openImportSheet(offer);
    }, function() { return null; }).then(function(result) {
        _import.checking = false;
        return result;
    });
}

// A host serving with no identity takes the stage whole only as it starts. Once per session, so a stage it
// keeps refusing (one a newer Ratspeak wrote) never loops.
function restartToTakeHandover() {
    try {
        if (sessionStorage.getItem(IMPORT_RESTART_KEY) === '1') return null;
        sessionStorage.setItem(IMPORT_RESTART_KEY, '1');
        // The page that reloads on the new host says the identities arrived.
        sessionStorage.setItem('ratspeak_handover_arrival', '1');
    } catch (_) {}
    if (typeof hostReloadOnReturn === 'function') hostReloadOnReturn();
    return RS.invoke('host_restart').catch(function() { return null; });
}

(function() {
    var attached = false;
    RS.listen('handover_progress', onHandoverProgress);
    RS.listen('host_state', function(state) {
        var ready = !!state && state.state === 'ready';
        if (ready && !attached) checkRatspeakHandover();
        attached = ready;
    });
    document.addEventListener('visibilitychange', function() {
        if (!document.hidden) checkRatspeakHandover();
    });
    if (RS.invoke) {
        RS.invoke('host_state').then(function(state) {
            if (state && state.state === 'ready' && !attached) {
                attached = true;
                checkRatspeakHandover();
            }
        }, function() {});
    }
})();
