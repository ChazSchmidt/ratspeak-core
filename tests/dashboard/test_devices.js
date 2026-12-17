#!/usr/bin/env node
// Your devices (iPhone and iPad) and Hosting › Phone access (a computer),
// devices.js over the real index.html on fixtures/mini_dom.js: each part shows
// only where the host's gate allows it, Open page always asks the computer for
// its one-time code (`bridge_page_login`) before Safari, Add a device runs the
// shared scanner then the computer's approval, and Add a phone shows the code,
// then a phone's request with Approve and Refuse. No visible text says
// "bridge" or "overlay".
'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { createDocument, makeEvent, dispatch } = require('./fixtures/mini_dom');

const dashboard = path.join(__dirname, '..', '..', 'dashboard');
const read = file => fs.readFileSync(path.join(dashboard, file), 'utf8');
const settle = () => new Promise(resolve => setImmediate(resolve));
const html = read('index.html');
const source = read('static/js/devices.js');
const networkView = read('static/js/network_view.js');
const nav = read('static/js/nav.js');

// Loaded after the scanner and Network, before the events.
const at = file => html.indexOf('/static/js/' + file + '?');
assert(at('contact_card.js') < at('devices.js') && at('network_view.js') < at('devices.js') && at('devices.js') < at('tauri_events.js'));
// Network draws Your devices only where devices.js says so, and hands it its actions.
assert(/if \(RS\.devices && RS\.devices\.shown\(\)\) out \+= '<h3 class="ui-section-title">Your devices<\/h3>' \+ way\('devices', RS\.devices\.way\(\)\)/.test(networkView));
assert(/case 'yd-add': case 'yd-open': case 'yd-menu': if \(RS\.devices\) RS\.devices\.act\(a, id, el\); return;/.test(networkView));
assert(networkView.includes("RS.devices ? RS.devices.signature() : ''"), 'a device change redraws Network');
// The alert's route opens the request.
assert(nav.includes("if (route.share === 'pair' && RS.devices) RS.devices.showRequest();"));

const body = html.slice(html.indexOf('<body'), html.indexOf('<script src="/static/js/state.js'));

function computer(status) {
    return Object.assign({
        serve_available: true, client_available: false, sharing: false, serving: false, device_name: 'Studio Mac',
        pairing: null, phones: [], devices: [], device_pairing: null
    }, status || {});
}
function phone(status) {
    return Object.assign({
        serve_available: false, client_available: true, sharing: false, serving: false, device_name: 'iPhone',
        pairing: null, phones: [], devices: [], device_pairing: null
    }, status || {});
}

function load(opts) {
    opts = opts || {};
    const doc = createDocument(body.replace(/^<body[^>]*>/, ''));
    const seen = { invoked: [], opened: [], toasts: [], menus: [], dialogs: [], prompts: [], confirms: [], alerts: [], scanners: [], qr: [], renders: 0 };
    const listeners = {};
    let status = opts.status;
    const replies = Object.assign({
        api_bridge: () => status,
        bridge_page_login: args => ({ url: 'http://[fdce:b51e:968f:1::1]/login?c=' + args.deviceId }),
        pair_bridge_device: () => ({ request_id: 'req1', comparison_code: '482 913' }),
        open_bridge_pairing: () => ({ text: 'rsbridge1:aebagbafaydqqcikbmga2dqpcbnfuws2ljnfuws2li', svg: '<svg/>', expires_in_seconds: 300, approve_automatically: false }),
        set_bridge_share: args => (status = computer({ sharing: args.enabled })),
    }, opts.replies || {});
    function dialog(o) {
        const modal = doc.createElement('div');
        // As the kit: a foot only when one is given.
        modal.innerHTML = '<div class="ui-dialog"><div class="ui-dialog-head"><h2 class="ui-dialog-title"></h2></div><div class="ui-dialog-body">' + (o.body || '') + '</div>' + (o.foot ? '<div class="ui-dialog-foot">' + o.foot + '</div>' : '') + '</div>';
        modal.querySelector('.ui-dialog-title').textContent = o.title || '';
        doc.body.appendChild(modal);
        const box = modal.firstElementChild;
        const built = {
            opts: o, modal, dialog: box, body: box.querySelector('.ui-dialog-body'), foot: box.querySelector('.ui-dialog-foot'),
            closed: false,
            close(value) { if (built.closed) return; built.closed = true; modal.remove(); if (o.onClose) o.onClose(value); },
            isOpen: () => !built.closed,
            q: selector => box.querySelector(selector)
        };
        seen.dialogs.push(built);
        return built;
    }
    const RS = {
        invoke(name, args) {
            seen.invoked.push([name, JSON.parse(JSON.stringify(args || {}))]);
            const reply = replies[name];
            if (reply instanceof Error) return Promise.reject(reply);
            return Promise.resolve(typeof reply === 'function' ? reply(args || {}) : (reply === undefined ? status : reply));
        },
        listen(name, fn) { listeners[name] = fn; },
        openExternalUrl(url) { seen.opened.push(url); return Promise.resolve(true); },
        networkView: { render() { seen.renders++; } },
        qr: {
            openScanner(o) { seen.scanners.push(o); },
            renderPaperCanvas(canvas, text) { seen.qr.push(text); }
        },
        kit: {
            icon: name => '<i data-icon="' + name + '"></i>',
            menu(trigger, o) { seen.menus.push(o); },
            dialog,
            hash: { copy: (value, o) => '<span class="hash" data-noun="' + o.noun + '">' + value + '</span>' },
            longDate: iso => 'long:' + iso,
            time: { sentence: ts => Math.round((Date.now() / 1000 - ts) / 60) + ' minutes ago' }
        }
    };
    const context = {
        console, Promise, Date, Math, JSON, Object, Array, String, Number, RegExp, Error, setTimeout, clearTimeout,
        setInterval: () => 0, clearInterval() {},
        document: doc,
        navigator: { userAgent: opts.ua || 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)', platform: 'iPhone', maxTouchPoints: 5 },
        RS,
        isIOS: () => !!opts.ios,
        escapeHtml: value => String(value).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;').replace(/'/g, '&#39;'),
        showToast: (text, tone) => seen.toasts.push([text, tone]),
        rsPrompt: o => { seen.prompts.push(o); return Promise.resolve(opts.prompt === undefined ? 'Office Mac' : opts.prompt); },
        rsConfirm: o => { seen.confirms.push(o); return Promise.resolve(opts.confirm !== false); },
        rsAlert: o => { seen.alerts.push(o); return Promise.resolve(); },
        friendlyInterfaceName: name => name === 'TCP to ruby.ratspeak.org:4242' ? 'Ruby' : name,
        VIEW_LIFECYCLE: { hosting() {}, network() {} }
    };
    context.window = context;
    vm.createContext(context);
    vm.runInContext(source, context, { filename: 'devices.js' });
    return { doc, RS, seen, listeners, replies, context, D: RS.devices, setStatus(next) { status = next; } };
}
const textOf = el => el.textContent.replace(/\s+/g, ' ').trim();
const click = el => dispatch(el, makeEvent('click'));
// The pairing code's own text (`rsbridge1:…`) is a code, not copy.
function noHiddenWords(text, where) {
    assert(!/bridge|overlay/i.test(text.replace(/rsbridge1:[a-z2-7]*/gi, '')), where + ' shows: ' + text);
}

(async function main() {
    // ---------------------------------------------------------------- gates
    {
        const off = load({ status: computer() });
        await settle();
        assert.equal(off.D.shown(), false, 'a computer has no Your devices');
        const holder = off.doc.getElementById('hosting-share-body');
        assert.equal(holder.hidden, false);
        assert(off.doc.getElementById('share-device-toggle'), 'the switch');
        assert(!holder.querySelector('[data-share="add"]'), 'no Add a phone while off');
        noHiddenWords(textOf(holder), 'Phone access');
        assert(textOf(holder).includes('They change settings only if you allow it for each phone.'), 'the panel header says what Phone access is; the switch its limit');
        assert.equal(off.doc.getElementById('settings-vpn-explainer').hidden, true, 'no VPN explainer off iOS');

        const iphone = load({ status: phone(), ios: true });
        await settle();
        assert.equal(iphone.D.shown(), true);
        assert.equal(iphone.doc.getElementById('hosting-share-body').hidden, true, 'a phone shares nothing');
        assert.equal(iphone.doc.getElementById('hosting-share-body').innerHTML, '');
        const vpn = iphone.doc.getElementById('settings-vpn-explainer');
        assert.equal(vpn.hidden, false);
        click(iphone.doc.getElementById('settings-vpn-explainer-btn'));
        assert.equal(iphone.seen.alerts[0].title, 'What’s the VPN?');
        assert.equal(iphone.seen.alerts[0].message, 'The VPN icon means Ratspeak Core is connected to the mesh. Through it, apps on this iPhone can reach the devices you add here, and nothing else. Your browsing and other apps go as usual, and Ratspeak Core doesn’t see them.');

        // Android: neither side.
        const android = load({ status: phone({ client_available: false }) });
        await settle();
        assert.equal(android.D.shown(), false);
        assert.equal(android.doc.getElementById('hosting-share-body').hidden, true);
        // A refused read leaves both hidden.
        const down = load({ replies: { api_bridge: new Error('forbidden') } });
        await settle();
        assert.equal(down.D.shown(), false);
        assert.equal(down.doc.getElementById('hosting-share-body').hidden, true);
    }

    // ---------------------------------------------------------------- a host that serves late
    {
        // iOS can open the window before the tunnel's host answers: the first read fails, and Your
        // devices appears once the host is ready or the Network tab is shown again.
        let ready = false;
        const p = load({ replies: { api_bridge: () => ready ? phone({ devices: [] }) : Promise.reject(new Error('no host yet')) } });
        await settle();
        assert.equal(p.D.shown(), false);
        ready = true;
        p.listeners.host_state({ state: 'starting' });
        await settle();
        assert.equal(p.D.shown(), false, 'only a ready host is asked');
        p.listeners.host_state({ state: 'ready' });
        await settle();
        assert.equal(p.D.shown(), true, 'shown once the host is ready');
        const q = load({ replies: { api_bridge: () => ready ? phone({ devices: [] }) : Promise.reject(new Error('no host yet')) } });
        ready = false;
        await settle();
        ready = true;
        q.context.VIEW_LIFECYCLE.network(false);
        await settle();
        assert.equal(q.D.shown(), true, 'and whenever the Network tab is shown');
    }

    // ---------------------------------------------------------------- the phone's rows
    const devices = [
        { device_id: 'aa', name: 'Studio Mac', paired_at: 1, state: 'ready', route: { interface: 'Local', hops: 1, local_network: true } },
        { device_id: 'bb', name: 'Office PC', paired_at: 2, state: 'connected', route: { interface: 'TCP to ruby.ratspeak.org:4242', hops: 2, local_network: false } },
        { device_id: 'cc', name: 'Attic', paired_at: 3, state: 'radio_path', route: null },
        { device_id: 'dd', name: 'Old Mac', paired_at: 4, state: 'removed', route: null },
        { device_id: 'ee', name: 'New Mac', paired_at: 5, state: 'ready', route: null },
    ];
    {
        const p = load({ status: phone({ devices }) });
        await settle();
        const lines = devices.map(d => p.D.lineFor(d));
        // "Connected" unless something needs the user; the route is never shown.
        assert.deepEqual(lines.map(l => [l.tone, l.text]), [
            ['online', 'Connected'],
            ['online', 'Connected'],
            ['warning', 'Only reachable over radio'],
            ['error', 'Removed this phone'],
            ['online', 'Connected'],
        ]);
        assert.equal(lines[1].pulse, true, 'an open Link pulses');
        assert.ok(!lines[0].pulse);
        const way = p.D.way();
        assert.equal(way.title, 'Computers');
        assert.equal(way.on, true, 'a connected computer lights the card');
        assert(way.status.includes('5 computers'));
        assert(way.foot.includes('data-act="yd-add"') && way.foot.includes('Add a device'));
        const card = p.doc.createElement('div');
        card.innerHTML = way.body;
        assert.equal(card.querySelectorAll('[data-act="yd-open"]').length, 5);
        assert.equal(card.querySelectorAll('[data-act="yd-menu"]').length, 5);
        noHiddenWords(textOf(card), 'Your devices');
        const empty = load({ status: phone() });
        await settle();
        assert.equal(empty.D.way().status, 'None yet');
        assert(empty.D.way().body.includes('Hosting › Phone access'));

        // A change redraws Network.
        const before = p.seen.renders;
        p.listeners.bridge_changed(phone({ devices: devices.slice(0, 1) }));
        assert(p.seen.renders > before);
        assert.equal(p.D.way().status.includes('1 computer'), true);
    }

    // ---------------------------------------------------------------- Open page
    {
        const p = load({ status: phone({ devices }) });
        await settle();
        p.D.act('yd-open', 'aa', null);
        assert.equal(p.D.lineFor(devices[0]).text, 'Opening…', 'the row says it is opening');
        await settle(); await settle();
        const login = p.seen.invoked.filter(c => c[0] === 'bridge_page_login');
        assert.deepEqual(login, [['bridge_page_login', { deviceId: 'aa' }]]);
        assert.deepEqual(p.seen.opened, ['http://[fdce:b51e:968f:1::1]/login?c=aa'], 'Safari opens the code the computer gave');
        assert.equal(p.D.opening, null);

        // A radio-only or removed computer opens its menu instead, never a login.
        p.seen.invoked.length = 0;
        p.D.act('yd-open', 'cc', null);
        const radio = p.seen.menus.pop();
        assert.deepEqual(Array.from(radio.items, i => i.label || "-"), ['Open page', 'Rename', '-', 'Remove']);
        assert.equal(radio.items[0].disabled, true);
        assert.equal(radio.items[0].hint, 'Your devices never uses radio');
        p.D.act('yd-open', 'dd', null);
        assert.deepEqual(Array.from(p.seen.menus.pop().items, i => i.label), ['Remove']);
        assert.equal(p.seen.invoked.filter(c => c[0] === 'bridge_page_login').length, 0);

        // The menu's Open page goes through the login too.
        p.D.act('yd-menu', 'bb', null);
        p.seen.menus.pop().items[0].onSelect();
        await settle(); await settle();
        assert.deepEqual(p.seen.invoked.filter(c => c[0] === 'bridge_page_login'), [['bridge_page_login', { deviceId: 'bb' }]]);
        assert.equal(p.seen.opened.length, 2);

        // A refused login says so and opens nothing.
        const refused = load({ status: phone({ devices }), replies: { bridge_page_login: new Error('This computer no longer has this iPhone paired. Pair it again.') } });
        await settle();
        await refused.D.openPage('aa');
        assert.equal(refused.seen.opened.length, 0);
        assert.deepEqual(refused.seen.toasts[0], ['Couldn’t open Studio Mac’s page. This computer no longer has this iPhone paired. Pair it again.', 'toast-error']);
    }

    // ---------------------------------------------------------------- Rename and Remove
    {
        const p = load({ status: phone({ devices }) });
        await settle();
        p.D.act('yd-menu', 'aa', null);
        p.seen.menus.pop().items[1].onSelect();
        await settle(); await settle();
        assert.equal(p.seen.prompts[0].title, 'Rename device');
        assert.deepEqual(p.seen.invoked.filter(c => c[0] === 'rename_bridge_device'), [['rename_bridge_device', { deviceId: 'aa', name: 'Office Mac' }]]);
        p.D.act('yd-menu', 'dd', null);
        p.seen.menus.pop().items[0].onSelect();
        await settle(); await settle();
        assert.equal(p.seen.confirms[0].title, 'Remove Old Mac?');
        assert.equal(p.seen.confirms[0].message, 'Old Mac already removed this phone. This takes it off your list.');
        assert.deepEqual(p.seen.invoked.filter(c => c[0] === 'remove_bridge_device'), [['remove_bridge_device', { deviceId: 'dd' }]]);
        assert.deepEqual(p.seen.toasts.pop(), ['Old Mac removed', 'toast-success']);
    }

    // ---------------------------------------------------------------- Add a device
    {
        const p = load({ status: phone() });
        await settle();
        p.D.act('yd-add', null, null);
        const scan = p.seen.scanners[0];
        assert.equal(scan.title, 'Add a device');
        assert.equal(scan.cameraDeniedText, 'Ratspeak Core needs camera access to scan. You can still choose an image.');
        await assert.rejects(Promise.resolve(scan.preview('lxma://abc')), /Ratspeak Core device code/);
        assert.equal(await scan.preview(' rsbridge1:abc \n'), 'rsbridge1:abc');
        const sheet = p.RS.kit.dialog({ title: 'Add a device', body: '<div class="qr-scan-body"></div>', foot: '<button>Choose image</button>' });
        const scanBody = sheet.q('.qr-scan-body');
        scan.onPreview(scanBody, 'rsbridge1:abc', 'rsbridge1:abc', () => { sheet.close(null); scan.onClose(); }, sheet);
        assert(textOf(scanBody).includes('Reaching your computer…'));
        await settle(); await settle();
        assert.deepEqual(p.seen.invoked.filter(c => c[0] === 'pair_bridge_device'), [['pair_bridge_device', { qr: 'rsbridge1:abc', phoneName: 'iPhone' }]]);
        assert(textOf(scanBody).includes('Check that your computer shows'));
        assert.equal(scanBody.querySelector('.pair-code').textContent, '482 913');
        assert.equal(scanBody.querySelector('.pair-code').getAttribute('aria-label'), '4 8 2 9 1 3');
        assert(sheet.foot.querySelector('[data-scan-keep][data-pair="cancel"]'), 'the foot stays with Cancel');
        // The computer answers its name, then approves.
        const pairing = state => phone({ device_pairing: { request_id: 'req1', name: 'Studio Mac', comparison_code: '482 913', state, error: null },
            devices: state === 'approved' ? devices.slice(0, 1) : [] });
        p.listeners.bridge_changed(pairing('pending'));
        assert(textOf(scanBody).includes('Check that Studio Mac shows'));
        assert(textOf(scanBody).includes('Waiting for Studio Mac to approve…'));
        p.listeners.bridge_changed(pairing('approved'));
        assert(textOf(scanBody).includes('Studio Mac is added'));
        noHiddenWords(textOf(scanBody), 'Add a device');
        click(sheet.foot.querySelector('[data-pair="open"]'));
        await settle(); await settle();
        assert.deepEqual(p.seen.invoked.filter(c => c[0] === 'bridge_page_login'), [['bridge_page_login', { deviceId: 'aa' }]]);
        assert.equal(p.seen.invoked.filter(c => c[0] === 'cancel_bridge_pairing').length, 0, 'an approved pairing is not cancelled');

        // Refused, expired and failed each say so; closing while waiting cancels.
        for (const [state, words] of [['refused', 'Studio Mac refused this phone'], ['expired', 'The code expired'], ['failed', 'Couldn’t add Studio Mac']]) {
            const q = load({ status: phone() });
            await settle();
            q.D.openAdd();
            const s = q.seen.scanners[0];
            const d = q.RS.kit.dialog({ body: '<div class="qr-scan-body"></div>', foot: '<button>Choose image</button>' });
            s.onPreview(d.q('.qr-scan-body'), 'rsbridge1:abc', null, () => { d.close(null); s.onClose(); }, d);
            await settle(); await settle();
            q.listeners.bridge_changed(phone({ device_pairing: { request_id: 'req1', name: 'Studio Mac', comparison_code: '482 913', state, error: state === 'failed' ? 'This code is no longer valid. Scan a new one.' : null } }));
            assert(textOf(d.body).includes(words), state);
            if (state === 'failed') assert(textOf(d.body).includes('This code is no longer valid. Scan a new one.'));
            if (state !== 'refused') {
                click(d.foot.querySelector('[data-pair="again"]'));
                assert.equal(q.seen.scanners.length, 2, 'Scan again reopens the scanner');
            }
            assert.equal(q.seen.invoked.filter(c => c[0] === 'cancel_bridge_pairing').length, 0);
        }
        const c = load({ status: phone() });
        await settle();
        c.D.openAdd();
        const cs = c.seen.scanners[0];
        const cd = c.RS.kit.dialog({ body: '<div class="qr-scan-body"></div>', foot: '<button>Choose image</button>' });
        cs.onPreview(cd.q('.qr-scan-body'), 'rsbridge1:abc', null, () => { cd.close(null); cs.onClose(); }, cd);
        await settle(); await settle();
        click(cd.foot.querySelector('[data-pair="cancel"]'));
        await settle();
        assert.deepEqual(c.seen.invoked.filter(x => x[0] === 'cancel_bridge_pairing'), [['cancel_bridge_pairing', { requestId: 'req1' }]]);
        // The computer out of reach: the host's reason, in the dialog.
        const far = load({ status: phone(), replies: { pair_bridge_device: new Error('This computer can’t be reached. Check that it’s on, connected and sharing its page.') } });
        await settle();
        far.D.openAdd();
        const fs2 = far.seen.scanners[0];
        const fd = far.RS.kit.dialog({ body: '<div class="qr-scan-body"></div>', foot: '<button>Choose image</button>' });
        fs2.onPreview(fd.q('.qr-scan-body'), 'rsbridge1:abc', null, () => fd.close(null), fd);
        await settle(); await settle();
        assert(textOf(fd.body).includes('This computer can’t be reached.'));
        // An iPad names itself.
        const pad = load({ status: phone(), ua: 'Mozilla/5.0 (iPad; CPU OS 18_0 like Mac OS X)' });
        await settle();
        pad.D.openAdd();
        const pd = pad.RS.kit.dialog({ body: '<div class="qr-scan-body"></div>', foot: '<button>Choose image</button>' });
        pad.seen.scanners[0].onPreview(pd.q('.qr-scan-body'), 'rsbridge1:abc', null, () => {}, pd);
        await settle();
        assert.equal(pad.seen.invoked.filter(x => x[0] === 'pair_bridge_device')[0][1].phoneName, 'iPad');
    }

    // ---------------------------------------------------------------- Phone access
    {
        const m = load({ status: computer() });
        await settle();
        const toggle = m.doc.getElementById('share-device-toggle');
        toggle.checked = true;
        dispatch(toggle, makeEvent('change'));
        await settle(); await settle();
        assert.deepEqual(m.seen.invoked.filter(c => c[0] === 'set_bridge_share'), [['set_bridge_share', { enabled: true }]]);
        const holder = m.doc.getElementById('hosting-share-body');
        assert(holder.querySelector('[data-share="add"]'), 'Add a phone once sharing');
        assert(textOf(holder).includes('No phones added yet.'));

        click(holder.querySelector('[data-share="add"]'));
        await settle(); await settle();
        const sheet = m.seen.dialogs[0];
        assert.equal(sheet.opts.title, 'Add a phone');
        assert.deepEqual(m.seen.invoked.filter(c => c[0] === 'open_bridge_pairing'), [['open_bridge_pairing', {}]], 'the defaults');
        assert.deepEqual(m.seen.qr, ['rsbridge1:aebagbafaydqqcikbmga2dqpcbnfuws2ljnfuws2li'], 'the QR drawn from its text');
        assert(!sheet.body.innerHTML.includes('<svg/>'), 'never the host SVG as markup');
        assert(textOf(sheet.body).includes('Expires in 5:00') || textOf(sheet.body).includes('Expires in 4:59'));
        assert(sheet.body.querySelector('.hash[data-noun="Code"]'));
        noHiddenWords(textOf(sheet.body), 'Add a phone');

        // A phone asks: the request takes the QR's place.
        const request = { request_id: 'r1', name: 'Maya’s iPhone', comparison_code: '271 828', expires_in_seconds: 280 };
        const waiting = computer({ sharing: true, pairing: { expires_in_seconds: 280, approve_automatically: false, pending: request } });
        m.listeners.bridge_changed(waiting);
        assert(textOf(sheet.body).includes('Maya’s iPhone wants to pair'));
        assert.equal(sheet.body.querySelector('.pair-code').textContent, '271 828');
        // Refuse: back to the QR.
        m.setStatus(computer({ sharing: true, pairing: { expires_in_seconds: 270, approve_automatically: false, pending: null } }));
        click(sheet.foot.querySelector('[data-pair="refuse"]'));
        await settle(); await settle();
        assert.deepEqual(m.seen.invoked.filter(c => c[0] === 'answer_bridge_pairing').pop(), ['answer_bridge_pairing', { requestId: 'r1', approve: false }]);
        assert(sheet.body.querySelector('canvas'), 'the QR again');
        // Another phone, approved: the dialog closes with a toast and nothing more is closed.
        const second = Object.assign({}, request, { request_id: 'r2', name: 'Sam’s iPad' });
        m.listeners.bridge_changed(computer({ sharing: true, pairing: { expires_in_seconds: 260, approve_automatically: false, pending: second } }));
        m.setStatus(computer({ sharing: true, phones: [{ phone_id: 'p2', name: 'Sam’s iPad', paired_at: 1700000000, sessions: 0 }] }));
        click(sheet.foot.querySelector('[data-pair="approve"]'));
        await settle(); await settle();
        assert.deepEqual(m.seen.invoked.filter(c => c[0] === 'answer_bridge_pairing').pop(), ['answer_bridge_pairing', { requestId: 'r2', approve: true }]);
        assert.equal(sheet.closed, true);
        assert.deepEqual(m.seen.toasts.pop(), ['Sam’s iPad added', 'toast-success']);
        assert.equal(m.seen.invoked.filter(c => c[0] === 'close_bridge_pairing').length, 0);
        // The list, then Remove.
        const rows = m.doc.getElementById('hosting-share-body');
        assert(textOf(rows).includes('Your phones'));
        assert(textOf(rows).includes('Sam’s iPad'));
        assert(/Added long:20\d\d-\d\d-\d\d/.test(textOf(rows)));
        click(rows.querySelector('[data-share="remove"]'));
        await settle(); await settle();
        assert.equal(m.seen.confirms[0].title, 'Remove Sam’s iPad?');
        assert.deepEqual(m.seen.invoked.filter(c => c[0] === 'remove_bridge_phone'), [['remove_bridge_phone', { phoneId: 'p2' }]]);

        // Can change settings: off by default, set per phone at the computer; the last action shows.
        assert(!rows.querySelector('[data-phone-access="p2"]').hasAttribute('checked'), 'off by default');
        assert(!rows.querySelector('[data-phone-last]'), 'no last action before one');
        assert(textOf(rows).includes('Can change settings'));
        const access = rows.querySelector('[data-phone-access="p2"]');
        access.checked = true;
        dispatch(access, makeEvent('change'));
        await settle(); await settle();
        assert.deepEqual(m.seen.invoked.filter(c => c[0] === 'set_bridge_phone_access'), [['set_bridge_phone_access', { phoneId: 'p2', canChange: true }]]);
        m.listeners.bridge_changed(computer({ sharing: true, phones: [{ phone_id: 'p2', name: 'Sam’s iPad', paired_at: 1700000000, sessions: 1, can_change: true,
            last_action: { text: 'Paused Diamond', at: Math.floor(Date.now() / 1000) - 240 } }] }));
        await settle();
        const allowed = m.doc.getElementById('hosting-share-body');
        assert(allowed.querySelector('[data-phone-access="p2"]').hasAttribute('checked'));
        assert.equal(allowed.querySelector('[data-phone-last="p2"]').textContent, 'Paused Diamond, 4 minutes ago');
        noHiddenWords(textOf(allowed), 'Your phones');
        // A refused change turns the switch back.
        m.replies.set_bridge_phone_access = new Error('That phone is not paired');
        const again = allowed.querySelector('[data-phone-access="p2"]');
        again.checked = false;
        dispatch(again, makeEvent('change'));
        await settle(); await settle();
        assert.equal(again.checked, true, 'back as it was');

        // Closing the code closes the window.
        click(rows.querySelector('[data-share="add"]'));
        await settle(); await settle();
        m.seen.dialogs[1].close(null);
        await settle();
        assert.equal(m.seen.invoked.filter(c => c[0] === 'close_bridge_pairing').length, 1);

        // A request with no dialog open (the alert's tap, or the window shown later) opens it.
        const later = load({ status: computer({ sharing: true, pairing: { expires_in_seconds: 100, approve_automatically: false, pending: request } }) });
        await settle(); await settle();
        assert.equal(later.seen.dialogs.length, 1);
        assert(textOf(later.seen.dialogs[0].body).includes('Maya’s iPhone wants to pair'));
        assert.equal(later.D.showRequest(), later.D.showRequest(), 'one dialog');
        assert.equal(later.seen.dialogs.length, 1);
        // A phone has no request dialog.
        const p = load({ status: phone({ pairing: { expires_in_seconds: 100, approve_automatically: false, pending: request } }) });
        await settle();
        assert.equal(p.D.showRequest(), null);
        assert.equal(p.seen.dialogs.length, 0);
    }

    // ---------------------------------------------------------------- copy
    // Every string in the module a person can read: never "bridge" or "overlay".
    const strings = source.split('\n').filter(line => !/^\s*\/\//.test(line)).join('\n').match(/'(?:[^'\\]|\\.)*'/g).map(s => s.slice(1, -1))
        .filter(s => /[A-Z][a-z]/.test(s) && !/^[a-z_]+$/.test(s));
    strings.forEach(s => noHiddenWords(s, 'devices.js'));
    console.log('devices: ok');
})().catch(err => { console.error(err); process.exit(1); });
