// Your devices (iPhone and iPad: open a paired computer's page in Safari) and
// Hosting › Phone access (a computer: the page switch, pairing a phone,
// the paired phones). Both read one host status, `api_bridge`, kept fresh by
// `bridge_changed`; each part shows only where the host's gate allows it.
(function() {
    'use strict';

    var D = RS.devices = { status: null, opening: null };
    var CAMERA_DENIED = 'Ratspeak Core needs camera access to scan. You can still choose an image.';
    var NOT_A_CODE = 'That isn’t a Ratspeak Core device code.';
    var VPN_TEXT = 'The VPN icon means Ratspeak Core is connected to the mesh. Through it, apps on this iPhone can reach the devices you add here, and nothing else. Your browsing and other apps go as usual, and Ratspeak Core doesn’t see them.';

    function K() { return RS.kit; }
    function icon(name, cls) { return K() ? K().icon(name, cls) : ''; }
    function esc(v) { return escapeHtml(v == null ? '' : String(v)); }
    function dot(tone, pulse) { return '<span class="ui-dot' + (tone ? ' ui-dot--' + tone : '') + (pulse ? ' ui-dot--pulse' : '') + '" aria-hidden="true"></span>'; }
    function toast(text, tone, ms) { if (typeof showToast === 'function') showToast(text, tone || 'toast-success', ms || 3000); }
    function failText(err, fallback) { return (err && err.message) || fallback; }
    function possessive(name) { return name + '’s'; }

    function apply(status) {
        if (!status || typeof status !== 'object') return;
        D.status = status;
        if (RS.networkView && typeof RS.networkView.render === 'function') RS.networkView.render();
        renderShare();
        phonePairingChanged();
        computerPairingChanged();
    }
    function load() {
        return RS.invoke('api_bridge').then(apply).catch(function() {});
    }
    // A command's reply is the new status.
    function run(name, args, fallback) {
        return RS.invoke(name, args || {}).then(function(status) { apply(status); return status; }, function(err) {
            toast(failText(err, fallback), 'toast-error', 5000);
            throw err;
        });
    }

    // ------------------------------------------------------------------ the phone: Your devices
    function devices() { return (D.status && D.status.devices) || []; }
    function device(id) { return devices().filter(function(d) { return d.device_id === id; })[0] || null; }
    D.shown = function() { return !!(D.status && D.status.client_available); };

    // Each row's dot and line: "Connected", unless something needs the user.
    function deviceLine(d) {
        if (D.opening === d.device_id) return { spin: true, text: 'Opening…' };
        if (d.state === 'removed') return { tone: 'error', text: 'Removed this phone' };
        if (d.state === 'radio_path') return { tone: 'warning', text: 'Only reachable over radio' };
        return { tone: 'online', pulse: d.state === 'connected', text: 'Connected' };
    }
    D.lineFor = deviceLine;
    function deviceRow(d) {
        var line = deviceLine(d);
        var lead = line.spin ? '<span class="ui-spin" aria-hidden="true"></span>' : dot(line.tone, line.pulse);
        return '<div class="net-crow"><button type="button" class="ui-row" data-act="yd-open" data-id="' + esc(d.device_id) + '" aria-label="' + esc(d.name + ', ' + line.text) + '">' +
                '<span class="net-mark" aria-hidden="true">' + icon('monitor') + '</span>' +
                '<span class="ui-row-main"><span class="ui-row-top"><span class="ui-row-title">' + esc(d.name) + '</span></span>' +
                '<span class="ui-row-sub">' + lead + '<span class="t">' + esc(line.text) + '</span></span></span></button>' +
            '<button type="button" class="ui-icon-btn ui-icon-btn--sm" data-act="yd-menu" data-id="' + esc(d.device_id) + '" aria-haspopup="menu" aria-expanded="false" aria-label="More for ' + esc(d.name) + '" title="More for ' + esc(d.name) + '">' + icon('more') + '</button>' +
        '</div>';
    }
    // Network draws the card with its own way(); this gives what goes in it.
    D.way = function() {
        var list = devices(), n = list.length;
        var connected = list.some(function(d) { return d.state === 'connected'; });
        return {
            title: 'Computers',
            on: connected,
            status: n ? (connected ? dot('online') : '') + esc(n + (n === 1 ? ' computer' : ' computers')) : 'None yet',
            body: n ? '<div class="net-crows">' + list.map(deviceRow).join('') + '</div>'
                : '<p class="ui-help">On your computer, open Ratspeak Core › Hosting › Phone access, then scan its code.</p>',
            foot: '<button type="button" class="ui-link" data-act="yd-add">' + icon('plus') + 'Add a device</button>'
        };
    };
    D.signature = function() {
        return JSON.stringify([D.shown(), D.opening, devices().map(function(d) { return [d.device_id, d.name, d.state]; })]);
    };
    // Network's click handler hands over its `yd-` actions.
    D.act = function(act, id, trigger) {
        var d = id ? device(id) : null;
        if (act === 'yd-add') return D.openAdd();
        if (!d) return;
        if (act === 'yd-open' && d.state !== 'removed' && d.state !== 'radio_path') return D.openPage(d.device_id);
        if (act === 'yd-open' || act === 'yd-menu') return deviceMenu(d, trigger);
    };
    function deviceMenu(d, trigger) {
        var items = [];
        if (d.state !== 'removed') {
            var radio = d.state === 'radio_path';
            items.push({ label: 'Open page', icon: 'external', disabled: radio, hint: radio ? 'Your devices never uses radio' : '',
                onSelect: function() { D.openPage(d.device_id); } });
            items.push({ label: 'Rename', icon: 'edit', onSelect: function() { rename(d); } });
            items.push({ separator: true });
        }
        items.push({ label: 'Remove', icon: 'trash', danger: true, onSelect: function() { removeDevice(d); } });
        if (K()) K().menu(trigger, { title: d.name, items: items, hints: true });
    }

    // Open page: the computer's one-time code, then Safari at its address.
    D.openPage = function(id) {
        var d = device(id);
        if (!d || D.opening) return Promise.resolve(false);
        D.opening = id;
        apply(D.status);
        return RS.invoke('bridge_page_login', { deviceId: id }).then(function(reply) {
            return RS.openExternalUrl(reply && reply.url);
        }).then(function(opened) {
            if (!opened) throw new Error('');
            return true;
        }).catch(function(err) {
            toast('Couldn’t open ' + possessive(d.name) + ' page' + (err && err.message ? '. ' + err.message : ''), 'toast-error', 6000);
            return false;
        }).then(function(opened) {
            D.opening = null;
            apply(D.status);
            return opened;
        });
    };
    function rename(d) {
        if (typeof rsPrompt !== 'function') return;
        rsPrompt({ title: 'Rename device', message: 'Only you see this name.', defaultValue: d.name, maxLength: 64, confirmText: 'Save' }).then(function(name) {
            name = name == null ? '' : String(name).trim();
            if (!name || name === d.name) return;
            return run('rename_bridge_device', { deviceId: d.device_id, name: name }, 'Couldn’t rename it');
        }).catch(function() {});
    }
    function removeDevice(d) {
        if (typeof rsConfirm !== 'function') return;
        rsConfirm({
            title: 'Remove ' + d.name + '?',
            message: d.state === 'removed' ? d.name + ' already removed this phone. This takes it off your list.'
                : 'This phone can’t open its page anymore. To add it again, scan a new code on the computer.',
            confirmText: 'Remove',
            danger: true
        }).then(function(ok) {
            if (!ok) return;
            return run('remove_bridge_device', { deviceId: d.device_id }, 'Couldn’t remove it').then(function() { toast(d.name + ' removed'); });
        }).catch(function() {});
    }

    // Add a device: the shared scanner, then the computer's approval inside it.
    var adding = null;
    function phoneName() {
        var ua = (typeof navigator !== 'undefined' && navigator.userAgent) || '';
        return /iPad/.test(ua) || (typeof navigator !== 'undefined' && navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1) ? 'iPad' : 'iPhone';
    }
    D.openAdd = function() {
        if (!RS.qr || typeof RS.qr.openScanner !== 'function') return;
        RS.qr.openScanner({
            title: 'Add a device',
            scanningText: 'Point the camera at the code on your computer.',
            invalidText: NOT_A_CODE,
            invalidImageText: NOT_A_CODE,
            invalidPasteText: NOT_A_CODE,
            cameraDeniedText: CAMERA_DENIED,
            preview: function(payload) {
                var text = String(payload || '').trim();
                return /^rsbridge1:/i.test(text) ? text : Promise.reject(new Error(NOT_A_CODE));
            },
            onPreview: startPairing,
            onClose: function() {
                var current = adding;
                adding = null;
                if (current && current.requestId && current.state === 'pending') {
                    RS.invoke('cancel_bridge_pairing', { requestId: current.requestId }).then(apply).catch(function() {});
                }
            }
        });
    };
    function startPairing(body, qr, _preview, closeAll, built) {
        var job = adding = { body: body, built: built, closeAll: closeAll, requestId: null, code: '', name: '', state: 'reaching', error: '' };
        paintPairing(job);
        RS.invoke('pair_bridge_device', { qr: qr, phoneName: phoneName() }).then(function(started) {
            if (adding !== job) {
                if (started && started.request_id) RS.invoke('cancel_bridge_pairing', { requestId: started.request_id }).catch(function() {});
                return;
            }
            job.requestId = started.request_id;
            job.code = started.comparison_code;
            job.state = 'pending';
            phonePairingChanged();
            paintPairing(job);
        }, function(err) {
            if (adding !== job) return;
            job.state = 'failed';
            job.error = failText(err, 'The computer didn’t answer.');
            paintPairing(job);
        });
    }
    function phonePairingChanged() {
        var job = adding, p = D.status && D.status.device_pairing;
        if (!job || !job.requestId || !p || p.request_id !== job.requestId) return;
        var changed = p.state !== job.state || (p.name || '') !== job.name;
        job.name = p.name || job.name;
        job.state = p.state;
        job.error = p.error || '';
        if (changed) paintPairing(job);
    }
    function codeHtml(code) {
        var digits = String(code || '').replace(/\s+/g, '');
        return '<div class="pair-code" aria-label="' + esc(digits.split('').join(' ')) + '">' + esc(code) + '</div>';
    }
    function result(tile, ic, title, text) {
        return '<div class="ui-empty"><span class="ui-tile ui-tile--lg ui-tile--' + tile + '" aria-hidden="true">' + icon(ic) + '</span>' +
            '<h3 class="ui-empty-title">' + esc(title) + '</h3>' + (text ? '<p class="ui-empty-body">' + esc(text) + '</p>' : '') + '</div>';
    }
    function quiet(label, act) { return '<button type="button" class="ui-btn ui-btn--quiet" data-scan-keep data-pair="' + act + '">' + esc(label) + '</button>'; }
    function primary(label, act) { return '<button type="button" class="ui-btn ui-btn--primary" data-scan-keep data-pair="' + act + '">' + esc(label) + '</button>'; }
    function paintPairing(job) {
        var name = job.name || 'your computer';
        var html, foot;
        if (job.state === 'reaching') {
            html = '<div class="ui-empty" role="status"><span class="ui-tile ui-tile--lg ui-tile--neutral" aria-hidden="true">' + icon('monitor') + '</span>' +
                '<p class="ui-status"><span class="ui-spin" aria-hidden="true"></span>Reaching your computer…</p></div>';
            foot = quiet('Cancel', 'cancel');
        } else if (job.state === 'pending') {
            html = '<div class="ui-empty" role="status"><span class="ui-tile ui-tile--lg ui-tile--neutral" aria-hidden="true">' + icon('monitor') + '</span>' +
                '<h3 class="ui-empty-title">Check that ' + esc(name) + ' shows</h3>' + codeHtml(job.code) +
                '<p class="ui-status"><span class="ui-spin" aria-hidden="true"></span>Waiting for ' + esc(name) + ' to approve…</p></div>';
            foot = quiet('Cancel', 'cancel');
        } else if (job.state === 'approved') {
            html = result('online', 'check', name + ' is added', 'Find it in Your devices.');
            foot = quiet('Done', 'done') + primary('Open page', 'open');
        } else if (job.state === 'refused') {
            html = result('error', 'x', name + ' refused this phone', 'Nothing was added.');
            foot = primary('Close', 'done');
        } else if (job.state === 'expired') {
            html = result('warning', 'clock', 'The code expired', 'Show a new code on ' + name + ', then scan again.');
            foot = quiet('Close', 'done') + primary('Scan again', 'again');
        } else {
            html = result('error', 'alert', 'Couldn’t add ' + name, job.error || 'The computer didn’t answer.');
            foot = quiet('Close', 'done') + primary('Scan again', 'again');
        }
        job.body.innerHTML = html;
        var holder = job.built && job.built.foot;
        if (!holder) return;
        holder.hidden = false;
        holder.innerHTML = foot;
        if (!holder._pairWired) {
            holder._pairWired = true;
            holder.addEventListener('click', function(e) {
                var b = e.target.closest && e.target.closest('[data-pair]');
                if (b && adding) pairAction(adding, b.getAttribute('data-pair'));
            });
        }
    }
    function pairAction(job, act) {
        if (act === 'cancel' || act === 'done') { job.closeAll(); return; }
        if (act === 'again') { job.closeAll(); D.openAdd(); return; }
        if (act === 'open') {
            var list = devices(), added = list[list.length - 1];
            job.closeAll();
            if (added) D.openPage(added.device_id);
        }
    }

    // ------------------------------------------------------------------ the computer: Share this device
    var pairing = null;
    function shareShown() { return !!(D.status && D.status.serve_available); }
    function longDate(seconds) {
        var date = new Date((Number(seconds) || 0) * 1000);
        var iso = date.getFullYear() + '-' + String(date.getMonth() + 1).padStart(2, '0') + '-' + String(date.getDate()).padStart(2, '0');
        return K() && K().longDate ? K().longDate(iso) : iso;
    }
    function phoneDesc(phone) {
        var n = Number(phone.sessions) || 0;
        return 'Added ' + longDate(phone.paired_at) + (n ? ' · ' + n + (n === 1 ? ' page open' : ' pages open') : '');
    }
    // What the phone last did from its page: "Paused Diamond, 4 minutes ago".
    function lastAction(phone) {
        var last = phone.last_action;
        if (!last || !last.text) return '';
        var when = K() && K().time ? K().time.sentence(last.at) : '';
        return last.text + (when ? ', ' + when : '');
    }
    D.shareHtml = function(status) {
        if (!status || !status.serve_available) return '';
        var on = !!status.sharing;
        var html = '<div class="ui-group">' +
            '<div class="ui-prop"><span class="ui-prop-text"><span class="ui-prop-label" id="share-device-toggle-label">Phone access</span>' +
                '<span class="ui-prop-desc" id="share-device-toggle-desc">They change settings only if you allow it for each phone.</span></span>' +
                '<label class="ui-switch"><input type="checkbox" role="switch" id="share-device-toggle"' + (on ? ' checked' : '') + ' aria-labelledby="share-device-toggle-label" aria-describedby="share-device-toggle-desc"><span class="track"></span></label></div>' +
            (on ? '<button type="button" class="ui-prop" data-share="add">' + icon('qr', 'lead') + '<span class="ui-prop-text"><span class="ui-prop-label">Add a phone</span></span>' + icon('chevron-right') + '</button>' : '') +
            '</div>';
        if (!on) return html;
        var phones = status.phones || [];
        if (!phones.length) return html + '<p class="ui-group-foot">No phones added yet.</p>';
        return html + '<h3 class="ui-section-title">Your phones</h3>' + phones.map(function(phone) {
            var id = esc(phone.phone_id), last = lastAction(phone);
            return '<div class="ui-group"><div class="ui-prop"><span class="ui-tile ui-tile--neutral" aria-hidden="true">' + icon('phone') + '</span>' +
                '<span class="ui-prop-text"><span class="ui-prop-label">' + esc(phone.name) + '</span><span class="ui-prop-desc">' + esc(phoneDesc(phone)) + '</span>' +
                (last ? '<span class="ui-prop-desc" data-phone-last="' + id + '">' + esc(last) + '</span>' : '') + '</span>' +
                '<button type="button" class="ui-btn ui-btn--sm ui-btn--danger" data-share="remove" data-id="' + id + '" aria-label="Remove ' + esc(phone.name) + '">Remove</button></div>' +
                '<div class="ui-prop"><span class="ui-prop-text"><span class="ui-prop-label" id="phone-access-' + id + '">Can change settings</span>' +
                    '<span class="ui-prop-desc">Announce, pause and resume connections, turn Local Network and Bluetooth Peer on or off, and restart the network from its page.</span></span>' +
                    '<label class="ui-switch"><input type="checkbox" role="switch" data-phone-access="' + id + '"' + (phone.can_change ? ' checked' : '') +
                    ' aria-labelledby="phone-access-' + id + '"><span class="track"></span></label></div></div>';
        }).join('');
    };
    var shareKey = '';
    function renderShare() {
        var holder = document.getElementById('hosting-share-body');
        if (!holder) return;
        var html = D.shareHtml(D.status);
        if (html === shareKey) return;
        shareKey = html;
        // A focused control keeps its place across a redraw.
        var focused = document.activeElement && holder.contains(document.activeElement)
            ? (document.activeElement.id || document.activeElement.getAttribute('data-share')) : null;
        holder.innerHTML = html;
        holder.hidden = !html;
        if (RS.hosting) RS.hosting.refresh();
        if (focused) {
            var again = document.getElementById(focused) || holder.querySelector('[data-share="' + focused + '"]');
            if (again && again.focus) try { again.focus({ preventScroll: true }); } catch (_) {}
        }
    }
    D.renderShare = renderShare;
    function wireShare() {
        var holder = document.getElementById('hosting-share-body');
        if (!holder || holder._shareWired) return;
        holder._shareWired = true;
        holder.addEventListener('change', function(e) {
            var access = e.target && e.target.getAttribute && e.target.getAttribute('data-phone-access');
            if (access) {
                var box = e.target, allow = !!box.checked;
                box.disabled = true;
                run('set_bridge_phone_access', { phoneId: access, canChange: allow }, 'Couldn’t change that').catch(function() {
                    box.checked = !allow;
                }).then(function() { box.disabled = false; });
                return;
            }
            if (!e.target || e.target.id !== 'share-device-toggle') return;
            var input = e.target, enabled = !!input.checked;
            input.disabled = true;
            run('set_bridge_share', { enabled: enabled }, enabled ? 'Couldn’t share this device' : 'Couldn’t stop sharing').catch(function() {
                input.checked = !enabled;
            }).then(function() { input.disabled = false; });
        });
        holder.addEventListener('click', function(e) {
            var b = e.target.closest && e.target.closest('[data-share]');
            if (!b) return;
            if (b.getAttribute('data-share') === 'add') D.openPairing();
            else if (b.getAttribute('data-share') === 'remove') removePhone(b.getAttribute('data-id'));
        });
    }
    function removePhone(id) {
        var phone = ((D.status && D.status.phones) || []).filter(function(p) { return p.phone_id === id; })[0];
        if (!phone || typeof rsConfirm !== 'function') return;
        rsConfirm({
            title: 'Remove ' + phone.name + '?',
            message: 'It can’t open this computer’s Ratspeak Core page anymore. Its open pages close now.',
            confirmText: 'Remove',
            danger: true
        }).then(function(ok) {
            if (!ok) return;
            return run('remove_bridge_phone', { phoneId: id }, 'Couldn’t remove it').then(function() { toast(phone.name + ' removed'); });
        }).catch(function() {});
    }

    // Add a phone: the window's QR and its countdown; a phone's request takes its place.
    function pendingRequest() {
        var w = D.status && D.status.pairing;
        return (w && w.pending) || null;
    }
    function clock(seconds) {
        seconds = Math.max(0, Math.floor(seconds));
        return Math.floor(seconds / 60) + ':' + String(seconds % 60).padStart(2, '0');
    }
    D.openPairing = function() {
        if (pairing) return Promise.resolve(pairing);
        var job = pairing = { built: null, code: null, until: 0, request: null, answered: {}, timer: null, mode: 'loading' };
        job.built = K().dialog({
            title: 'Add a phone',
            className: 'share-pair-dialog',
            body: '<p class="ui-status"><span class="ui-spin" aria-hidden="true"></span>Making a code…</p>',
            // A foot from the start, for Approve and Refuse; hidden until then.
            foot: ' ',
            onClose: function() {
                if (pairing === job) pairing = null;
                clearInterval(job.timer);
                // Nobody can scan a code that isn't on screen.
                if (job.mode !== 'approved') RS.invoke('close_bridge_pairing').then(apply).catch(function() {});
            }
        });
        if (job.built.foot) job.built.foot.hidden = true;
        wirePairing(job);
        return newCode(job).then(function() { return job; });
    };
    // From the alert or a request that arrived with no window open: the request first.
    D.showRequest = function() {
        var request = pendingRequest();
        if (!request || !shareShown()) return null;
        if (pairing) { computerPairingChanged(); return pairing; }
        var job = pairing = { built: null, code: null, until: Date.now() + request.expires_in_seconds * 1000, request: null, answered: {}, timer: null, mode: 'request' };
        job.built = K().dialog({
            title: 'Add a phone',
            className: 'share-pair-dialog',
            body: '',
            // A foot from the start, for Approve and Refuse; hidden until then.
            foot: ' ',
            onClose: function() {
                if (pairing === job) pairing = null;
                clearInterval(job.timer);
                if (job.mode !== 'approved') RS.invoke('close_bridge_pairing').then(apply).catch(function() {});
            }
        });
        wirePairing(job);
        computerPairingChanged();
        return job;
    };
    function newCode(job) {
        job.mode = 'loading';
        return RS.invoke('open_bridge_pairing', {}).then(function(code) {
            if (pairing !== job) return;
            job.code = code;
            job.until = Date.now() + (Number(code.expires_in_seconds) || 0) * 1000;
            job.mode = 'qr';
            paintComputer(job);
            load();
        }, function(err) {
            if (pairing !== job) return;
            job.mode = 'failed';
            job.error = failText(err, 'Couldn’t make a code.');
            paintComputer(job);
        });
    }
    function wirePairing(job) {
        clearInterval(job.timer);
        job.timer = setInterval(function() {
            if (pairing !== job) { clearInterval(job.timer); return; }
            var left = (job.until - Date.now()) / 1000;
            if (left <= 0 && (job.mode === 'qr' || job.mode === 'request')) { job.mode = 'expired'; paintComputer(job); return; }
            var t = job.built.q('[data-pair-left]');
            if (t) t.textContent = 'Expires in ' + clock(left);
        }, 1000);
        job.built.dialog.addEventListener('click', function(e) {
            var b = e.target.closest && e.target.closest('[data-pair]');
            if (!b || pairing !== job) return;
            var act = b.getAttribute('data-pair');
            if (act === 'close') job.built.close(null);
            else if (act === 'new') newCode(job).catch(function() {});
            else if (act === 'approve' || act === 'refuse') answer(job, act === 'approve', b);
        });
    }
    function answer(job, approve, button) {
        var request = job.request;
        if (!request) return;
        job.answered[request.request_id] = true;
        button.disabled = true;
        RS.invoke('answer_bridge_pairing', { requestId: request.request_id, approve: approve }).then(function(status) {
            apply(status);
            if (pairing !== job) return;
            job.request = null;
            if (approve) {
                job.mode = 'approved';
                job.built.close(true);
                toast(request.name + ' added');
                return;
            }
            job.mode = job.code && Date.now() < job.until ? 'qr' : 'expired';
            paintComputer(job);
        }, function(err) {
            delete job.answered[request.request_id];
            button.disabled = false;
            toast(failText(err, 'Couldn’t answer the phone'), 'toast-error', 5000);
        });
    }
    // A request in the status (or its event) shows in the dialog, opening it if need be.
    function computerPairingChanged() {
        if (!shareShown()) return;
        var request = pendingRequest();
        if (!request) {
            if (pairing && pairing.mode === 'request' && pairing.request) {
                pairing.request = null;
                pairing.mode = pairing.code && Date.now() < pairing.until ? 'qr' : 'expired';
                paintComputer(pairing);
            }
            return;
        }
        if (!pairing) { D.showRequest(); return; }
        if (pairing.answered[request.request_id] || (pairing.request && pairing.request.request_id === request.request_id)) return;
        pairing.request = request;
        pairing.mode = 'request';
        paintComputer(pairing);
    }
    function paintComputer(job) {
        var built = job.built, body = built.body, foot = built.foot;
        var html = '', buttons = '';
        if (job.mode === 'qr') {
            var text = job.code.text;
            html = '<p>On your iPhone or iPad, open Ratspeak Core › Network › Add a device, and scan this code.</p>' +
                '<div class="ui-qr"><canvas role="img" aria-label="Code for adding a phone"></canvas></div>' +
                '<div class="ui-field"><span class="ui-label">Code as text</span>' + K().hash.copy(text, { form: 'fit', noun: 'Code' }) + '</div>' +
                '<p class="ui-status" data-pair-left>Expires in ' + clock((job.until - Date.now()) / 1000) + '</p>';
        } else if (job.mode === 'request' && job.request) {
            var name = job.request.name || 'A phone';
            html = '<div class="ui-empty" role="status"><span class="ui-tile ui-tile--lg ui-tile--neutral" aria-hidden="true">' + icon('phone') + '</span>' +
                '<h3 class="ui-empty-title">' + esc(name) + ' wants to pair</h3>' +
                '<p class="ui-empty-body">Approve only if your phone shows this code.</p>' + codeHtml(job.request.comparison_code) + '</div>';
            buttons = '<button type="button" class="ui-btn" data-pair="refuse">Refuse</button><button type="button" class="ui-btn ui-btn--primary" data-pair="approve">Approve</button>';
        } else if (job.mode === 'expired') {
            html = result('warning', 'clock', 'This code expired', 'Codes last 5 minutes.');
            buttons = '<button type="button" class="ui-btn ui-btn--quiet" data-pair="close">Close</button><button type="button" class="ui-btn ui-btn--primary" data-pair="new">New code</button>';
        } else if (job.mode === 'failed') {
            html = result('error', 'alert', 'Couldn’t make a code', job.error);
            buttons = '<button type="button" class="ui-btn ui-btn--quiet" data-pair="close">Close</button><button type="button" class="ui-btn ui-btn--primary" data-pair="new">Try again</button>';
        } else {
            html = '<p class="ui-status"><span class="ui-spin" aria-hidden="true"></span>Making a code…</p>';
        }
        body.innerHTML = html;
        if (foot) { foot.innerHTML = buttons; foot.hidden = !buttons; }
        var canvas = job.mode === 'qr' && body.querySelector('canvas');
        // The smallest symbol that holds the code, square modules: quick to scan from a screen.
        if (canvas && RS.qr && typeof RS.qr.renderPaperCanvas === 'function') RS.qr.renderPaperCanvas(canvas, job.code.text, { cssWidth: 240 });
    }

    // ------------------------------------------------------------------ iOS: what the VPN does
    function wireVpn() {
        var group = document.getElementById('settings-vpn-explainer');
        var button = document.getElementById('settings-vpn-explainer-btn');
        if (!group || !button) return;
        group.hidden = !(typeof isIOS === 'function' && isIOS());
        button.addEventListener('click', function() {
            if (typeof rsAlert === 'function') rsAlert({ title: 'What’s the VPN?', message: VPN_TEXT, closeText: 'Done' });
        });
    }

    function init() {
        wireShare();
        wireVpn();
        if (typeof RS.listen === 'function') {
            RS.listen('bridge_changed', apply);
            RS.listen('bridge_pair_request', function() { load(); });
            // The window can open before the host serves (on iOS, before the tunnel does): read
            // the status again once it is ready, or Your devices would stay hidden.
            RS.listen('host_state', function(state) { if (state && state.state === 'ready') load(); });
        }
        load();
    }
    if (typeof VIEW_LIFECYCLE !== 'undefined') {
        ['hosting', 'network'].forEach(function(view) {
            var previous = VIEW_LIFECYCLE[view];
            VIEW_LIFECYCLE[view] = function(dirty) {
                if (typeof previous === 'function') previous(dirty);
                load();
            };
        });
    }
    D.load = load;
    if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', init);
    else init();
})();
