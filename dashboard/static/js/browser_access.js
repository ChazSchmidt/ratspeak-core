// All administration travels over the local IPC connection. No browser grant
// or private certificate key is exposed here or saved in WebView storage.
(function() {
    'use strict';
    var panel = document.getElementById('panel-settings-browser');
    // Hidden for now: its section and entries carry `hidden`.
    if (!panel || panel.hidden) return;
    var current = null;
    var dirty = false;
    var pending = false;
    var requestsKey = '';
    var sessionsKey = '';
    var sessionNotes = Object.create(null);
    function el(name) { return document.getElementById('browser-access-' + name); }
    function selected() {
        return !document.hidden && typeof currentView !== 'undefined' && currentView === 'settings' && panel.classList.contains('settings-panel-selected');
    }
    function message(text) { el('status').textContent = text; }
    function modes() {
        var transport = el('transport').value;
        el('https-fields').hidden = transport !== 'https';
        el('proxy-help').hidden = transport !== 'https_proxy';
        el('http-warning').hidden = transport !== 'http';
        el('provided').hidden = el('certificate').value !== 'provided';
        el('local-help').hidden = el('certificate').value !== 'local';
        el('address-label').textContent = transport === 'https_proxy' ? 'External HTTPS origin' : 'Browser hostname or IP';
        el('public').placeholder = transport === 'https_proxy' ? 'https://messenger.example.org' : '192.168.1.10';
        el('address-help').textContent = transport === 'https_proxy'
            ? 'The exact HTTPS origin, without a path. The backend must listen on loopback.'
            : 'Choose the address visitors will use. Set a stable LAN IP or hostname. Leave blank to use Listen IP.';
    }
    function fill(settings) {
        el('enabled').checked = settings.enabled;
        el('ip').value = settings.listen_ip;
        el('port').value = settings.port;
        el('transport').value = settings.transport;
        el('public').value = settings.public_address;
        el('certificate').value = settings.certificate.kind;
        el('cert-path').value = settings.certificate.certificate_path || '';
        el('key-path').value = settings.certificate.private_key_path || '';
        el('assets').value = settings.assets_directory || '';
        el('http-ack').checked = settings.insecure_http_acknowledged;
        modes();
    }
    function settings() {
        return {
            enabled:el('enabled').checked, listen_ip:el('ip').value.trim(), port:Number(el('port').value),
            transport:el('transport').value, public_address:el('public').value.trim(),
            certificate:el('certificate').value === 'provided'
                ? {kind:'provided', certificate_path:el('cert-path').value.trim(), private_key_path:el('key-path').value.trim()}
                : {kind:'local'},
            local_certificate_generation:current ? current.settings.local_certificate_generation : 0,
            assets_directory:el('assets').value.trim() || null, insecure_http_acknowledged:el('http-ack').checked,
        };
    }
    function button(text, run, danger) {
        var control = document.createElement('button'); control.type = 'button';
        control.className = 'ui-btn ui-btn--sm' + (danger ? ' ui-btn--danger' : ''); control.textContent = text;
        control.addEventListener('click', function() { control.disabled = true; Promise.resolve(run()).finally(function() { control.disabled = false; }).catch(function() {}); });
        return control;
    }
    // One browser or request: a group with its label, a note, and its actions.
    function card(label, note) {
        var element = document.createElement('div'); element.className = 'ui-group browser-access-card';
        var name = document.createElement('strong'); name.className = 'browser-access-card-name'; name.textContent = label; element.appendChild(name);
        var text = document.createElement('p'); text.className = 'ui-help'; text.textContent = note; element.appendChild(text);
        return element;
    }
    function render(status) {
        current = status;
        el('fields').disabled = !status.available;
        if (!dirty) fill(status.settings);
        if (!status.available) { message('Browser hosting is unavailable in this build.'); return; }
        message(status.error || ({disabled:'Web access is off.', starting:'Starting web access…', ready:'Web access is ready.', failed:'Web access could not start.'}[status.listener] || status.listener));
        el('running').hidden = status.listener !== 'ready';
        el('url').value = status.address || '';
        el('show-qr').disabled = !status.address_qr_svg;
        el('fingerprint').value = status.certificate_sha256 || '';
        el('trust').hidden = !status.certificate_pem;
        var open = status.pairing_remaining_seconds > 0;
        el('pairing-status').textContent = open ? 'Pairing is open for ' + status.pairing_remaining_seconds + ' seconds.' : 'Pairing is closed.';
        el('open').hidden = open;
        el('close').hidden = !open;
        el('revoke-all').disabled = !status.browsers.length && !status.pending.length && !open;
        // Keep focused buttons stable while countdowns update.
        var requestKey = JSON.stringify(status.pending.map(function(item) { return [item.request_id, item.label, item.comparison_code, item.transport]; }));
        if (requestKey !== requestsKey) {
            requestsKey = requestKey; el('pending').replaceChildren();
            status.pending.forEach(function(item) {
                var request = card(item.label, item.transport === 'http' ? 'Unencrypted HTTP request. Compare this code with the requesting browser.' : 'Compare this code with the requesting browser.');
                var code = document.createElement('div'); code.className = 'pair-code'; code.textContent = item.comparison_code; request.appendChild(code);
                var actions = document.createElement('div'); actions.className = 'settings-field-actions';
                actions.appendChild(button('Codes match — approve', function() {
                    return rsConfirm({title:'Approve browser?', message:'Approve “' + item.label + '” only if its six-digit code is ' + item.comparison_code + '. Anyone using that browser can read and send messages as this identity during this session.', confirmText:'Approve'}).then(function(ok) {
                        if (ok) return command('approve_browser', {requestId:item.request_id});
                    });
                }));
                actions.appendChild(button('Deny', function() { return command('deny_browser', {requestId:item.request_id}); }, true));
                request.appendChild(actions); el('pending').appendChild(request);
            });
        }
        var sessionKey = JSON.stringify(status.browsers.map(function(item) { return [item.session_id, item.label, item.transport]; }));
        if (sessionKey !== sessionsKey) {
            sessionsKey = sessionKey; sessionNotes = Object.create(null); el('sessions').replaceChildren();
            if (!status.browsers.length) { var none = document.createElement('p'); none.className = 'ui-group-foot'; none.textContent = 'No paired browsers.'; el('sessions').appendChild(none); }
            status.browsers.forEach(function(item) {
                var session = card(item.label, item.transport === 'http' ? 'Temporary session · unencrypted HTTP' : 'Temporary HTTPS session');
                var note = document.createElement('p'); note.className = 'ui-help'; sessionNotes[item.session_id] = note; session.appendChild(note);
                var sessionActions = document.createElement('div'); sessionActions.className = 'settings-field-actions'; session.appendChild(sessionActions);
                sessionActions.appendChild(button('Rename', function() {
                    return rsPrompt({title:'Browser name', message:'Choose a label for this browser.', defaultValue:item.label, maxLength:64}).then(function(label) {
                        if (label !== null) return command('rename_browser', {sessionId:item.session_id, label:label});
                    });
                }));
                sessionActions.appendChild(button('Revoke', function() { return command('revoke_browser', {sessionId:item.session_id}); }, true));
                el('sessions').appendChild(session);
            });
        }
        status.browsers.forEach(function(item) {
            var note = sessionNotes[item.session_id];
            if (note) note.textContent = Math.floor(item.idle_seconds / 60) + ' minutes idle · expires in ' + Math.ceil(item.expires_in_seconds / 60) + ' minutes at most';
        });
    }
    async function command(name, args) {
        try { var status = await RS.invoke(name, args || {}); render(status); return status; }
        catch (error) { message(error.message || 'Web access could not be updated.'); throw error; }
    }
    async function refresh() {
        if (!selected() || pending) return;
        pending = true;
        try { await command('api_browser_access'); } catch (_) {}
        finally { pending = false; }
    }
    el('form').addEventListener('input', function() { dirty = true; el('save-note').textContent = 'Unsaved changes'; modes(); });
    el('form').addEventListener('change', modes);
    el('form').addEventListener('submit', async function(event) {
        event.preventDefault(); el('save').disabled = true;
        try {
            await command('set_browser_access', {settings:settings()}); dirty = false; fill(current.settings);
            el('save-note').textContent = 'Saved. Existing browser sessions ended.';
        } catch (_) {} finally { el('save').disabled = false; }
    });
    el('open').addEventListener('click', function() { command('open_browser_pairing').catch(function() {}); });
    el('close').addEventListener('click', function() { command('close_browser_pairing').catch(function() {}); });
    el('copy').addEventListener('click', function() { RS.copyText(current.address).then(function(ok) { if (ok) showToast('Address copied'); }); });
    el('copy-cert').addEventListener('click', function() { RS.copyText(current.certificate_pem).then(function(ok) { if (ok) showToast('Public certificate copied'); }); });
    el('show-qr').addEventListener('click', function() {
        var holder = el('qr'); holder.replaceChildren(); holder.hidden = !holder.hidden;
        if (!holder.hidden && current.address_qr_svg) { var image = document.createElement('img'); image.alt = 'QR code for the browser address'; image.src = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(current.address_qr_svg); holder.appendChild(image); }
    });
    el('new-trust').addEventListener('click', function() {
        rsConfirm({title:'Replace local HTTPS trust?', message:'Existing browser access will end. Trust the new public certificate on each browser device. Earlier certificate files stay on this computer.', confirmText:'Replace trust', danger:true}).then(function(ok) {
            if (!ok) return;
            if (current.settings.local_certificate_generation === 4294967295) { message('Choose a new hostname to create new local trust.'); return; }
            var next = Object.assign({}, current.settings, {local_certificate_generation:current.settings.local_certificate_generation + 1});
            return command('set_browser_access', {settings:next});
        }).catch(function() {});
    });
    el('revoke-all').addEventListener('click', function() { command('revoke_all_browsers').catch(function() {}); });
    setInterval(refresh, 1500);
    document.addEventListener('visibilitychange', refresh);
    document.querySelectorAll('[data-settings-panel="panel-settings-browser"]').forEach(function(item) {
        item.addEventListener('click', function() { setTimeout(refresh, 0); });
    });
})();
