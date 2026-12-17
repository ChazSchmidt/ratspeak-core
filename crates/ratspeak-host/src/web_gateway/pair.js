(function() {
    'use strict';
    var form = document.getElementById('pair-form');
    var label = document.getElementById('browser-label');
    var button = document.getElementById('request-access');
    var pending = document.getElementById('pending');
    var code = document.getElementById('comparison-code');
    var status = document.getElementById('status');
    var warning = document.getElementById('http-warning');
    var timer = null;
    var token = '';
    var stopped = false;
    var waiting = false;
    var controllers = new Set();
    warning.hidden = location.protocol !== 'http:';

    async function request(path, options) {
        var controller = new AbortController(); controllers.add(controller);
        var deadline = setTimeout(function() { controller.abort(); }, 15000);
        try {
            var response = await fetch('/_gateway/' + path, Object.assign({credentials:'same-origin', cache:'no-store', signal:controller.signal}, options));
            var data = response.status === 204 ? {} : await response.json();
            if (stopped) throw new Error('Pairing page is closed');
            if (!response.ok) {
                var error = new Error(data.message || 'The host could not complete this request.');
                error.status = response.status;
                throw error;
            }
            return data;
        } finally { clearTimeout(deadline); controllers.delete(controller); }
    }

    function schedule(work, delay) {
        clearTimeout(timer);
        if (!stopped) timer = setTimeout(work, delay);
    }

    function reset(message) {
        token = ''; waiting = false;
        pending.hidden = true; form.hidden = false;
        code.textContent = ''; button.disabled = false;
        status.textContent = message;
    }

    async function poll() {
        if (stopped || !waiting) return;
        try {
            var data = await request('pending');
            token = data.csrf;
            code.textContent = data.request.comparison_code.slice(0,3) + ' ' + data.request.comparison_code.slice(3);
            if (data.approved) {
                status.textContent = 'Approved. Opening Messenger…';
                await request('exchange', {method:'POST', headers:{'X-Ratspeak-CSRF':token}});
                token = '';
                location.replace('/');
                return;
            }
            status.textContent = 'Waiting for approval on the host computer.';
            schedule(poll, 1500);
        } catch (error) {
            if (error.status === 401) { reset('The request expired or was declined. You can request access again.'); schedule(info, 1500); }
            else { status.textContent = error.message || 'The host is unavailable. Reconnecting…'; schedule(poll, 3000); }
        }
    }

    async function info() {
        if (stopped || waiting) return;
        try {
            var data = await request('info');
            warning.hidden = !data.insecure_http;
            button.textContent = data.insecure_http ? 'Request access over HTTP' : 'Request access';
            button.disabled = !data.pairing_open || !data.identity_ready;
            status.textContent = !data.identity_ready ? 'Unlock the active identity in Ratspeak Core on the host computer.'
                : !data.pairing_open ? 'Open pairing in Browser access on the host computer.'
                : 'Pairing is open. Choose a name for this browser, then request access.';
        } catch (error) {
            button.disabled = true;
            status.textContent = error.message || 'The host is unavailable. Reconnecting…';
        }
        schedule(info, 5000);
    }

    form.addEventListener('submit', async function(event) {
        event.preventDefault();
        if (waiting || button.disabled) return;
        button.disabled = true;
        status.textContent = 'Requesting access…';
        try {
            var data = await request('pair', {method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({label:label.value.trim()})});
            token = data.csrf; waiting = true;
            form.hidden = true; pending.hidden = false;
            code.textContent = data.request.comparison_code.slice(0,3) + ' ' + data.request.comparison_code.slice(3);
            await poll();
        } catch (error) {
            reset(error.message || 'Could not request access. Try again.');
            schedule(info, 5000);
        }
    });

    window.addEventListener('pagehide', function() { stopped = true; token = ''; clearTimeout(timer); controllers.forEach(function(controller) { controller.abort(); }); controllers.clear(); });
    window.addEventListener('pageshow', function(event) {
        if (event.persisted) { stopped = false; reset('Checking browser access…'); start(); }
    });
    async function start() {
        try { await request('session'); location.replace('/'); return; }
        catch (error) { if (error.status === 401) { try { localStorage.removeItem('ratspeak_web_signout_pending'); } catch (_) {} } }
        try { var data = await request('pending'); token = data.csrf; waiting = true; form.hidden = true; pending.hidden = false; await poll(); return; } catch (_) {}
        await info();
    }
    start();
})();
