#!/usr/bin/env node
// Private network sharing: Ratspeak Core draws the QR with
// Ratspeak's encoder (contact_card.js; Add a device gives the scanner its own words and states), and the other
// device imports a file, an image of the QR, or pasted text. Only Your
// devices (iPhone and iPad) opens the shared camera scanner, to add a computer.
'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const dashboard = path.join(__dirname, '..', '..', 'dashboard');
const js = path.join(dashboard, 'static', 'js');
const read = file => fs.readFileSync(path.join(dashboard, file), 'utf8');
const settle = () => new Promise(resolve => setImmediate(resolve));
const plain = value => JSON.parse(JSON.stringify(value));
const html = read('index.html');

// Load order: jsQR, then the encoder, then the private network.
const at = file => html.indexOf('/static/js/' + file);
assert(at('vendor/jsQR.js') !== -1 && at('vendor/jsQR.js') < at('contact_card.js') && at('contact_card.js') < at('network_identity.js'));

// The camera: the shared encoder holds the scanner, and only Add a device opens it.
const devices = fs.readFileSync(path.join(js, 'devices.js'), 'utf8');
assert.equal((devices.match(/RS\.qr\.openScanner\(/g) || []).length, 1);
assert(!/getUserMedia|BarcodeDetector/.test(devices));
for (const file of fs.readdirSync(js).filter(name => name.endsWith('.js') && name !== 'contact_card.js' && name !== 'devices.js')) {
    const source = fs.readFileSync(path.join(js, file), 'utf8');
    assert(!/openScanner|openContactQrScanner|getUserMedia|BarcodeDetector/.test(source), file + ' must not open a camera');
}

// The real encoder and decoder read a private network's payload back.
const qrContext = { console, Math, Uint8ClampedArray, Uint8Array, Int32Array, Array, Object, Number, String, Error, Promise };
qrContext.window = qrContext;
qrContext.self = qrContext;
qrContext.RS = {};
vm.createContext(qrContext);
vm.runInContext(read('static/js/vendor/jsQR.js'), qrContext, { filename: 'jsQR.js' });
vm.runInContext(read('static/js/contact_card.js'), qrContext, { filename: 'contact_card.js' });
const payload = 'a1'.repeat(64);
const qr = qrContext.RS.qr.encode(payload, { version: 13, ecc: 'Q', mask: 0 });
const cell = 4, quiet = 4, side = (qr.size + quiet * 2) * cell;
const rgba = new Uint8ClampedArray(side * side * 4).fill(255);
for (let y = 0; y < qr.size; y++) for (let x = 0; x < qr.size; x++) {
    if (!qr.modules[y][x]) continue;
    for (let dy = 0; dy < cell; dy++) for (let dx = 0; dx < cell; dx++) {
        const i = (((y + quiet) * cell + dy) * side + (x + quiet) * cell + dx) * 4;
        rgba[i] = rgba[i + 1] = rgba[i + 2] = 0;
    }
}
assert.equal(qrContext.RS.qr.decodeImageData(rgba, side, side).data, payload);

// The page: menu, image import, paste, and the share copy.
function element(extra) {
    return Object.assign({
        listeners: {}, hidden: false, disabled: false, value: '', textContent: '', innerHTML: '',
        addEventListener(type, fn) { (this.listeners[type] = this.listeners[type] || []).push(fn); },
        fire(type, event) { (this.listeners[type] || []).forEach(fn => fn(Object.assign({ target: this, preventDefault() {} }, event || {}))); },
        remove() {}, click() {}, setAttribute() {}, getAttribute() { return null; }
    }, extra || {});
}
const seen = { invoked: [], menus: [], dialogs: [], toasts: [], inputs: [] };
const pixels = { data: new Uint8ClampedArray(4), width: 1, height: 1 };
const RS = {
    invoke(name, args) {
        seen.invoked.push([name, JSON.parse(JSON.stringify(args || {}))]);
        if (name === 'import_network_identity') return Promise.resolve({ exists: true, hash: 'ff'.repeat(16) });
        if (name === 'api_network_identity') return Promise.resolve({ exists: false });
        return Promise.resolve({});
    },
    qr: { decodeImageData: data => (data === pixels.data ? { data: ' ' + payload + '\n' } : null) },
    kit: {
        compact: () => false,
        icon: name => '<i>' + name + '</i>',
        hash: { copy: value => value },
        menu(trigger, opts) { seen.menus.push(opts); },
        dialog(opts) {
            const area = element();
            const button = element();
            const built = { opts, closed: undefined, q: selector => (selector === 'textarea' ? area : selector === '[data-netid="paste-import"]' ? button : null),
                close(value) { built.closed = value; }, area, button };
            seen.dialogs.push(built);
            return built;
        }
    }
};
const context = {
    RS, window: {}, console, Promise, Math,
    escapeHtml: value => String(value),
    showToast(...args) { seen.toasts.push(args); },
    createImageBitmap: () => Promise.resolve({ width: 4000, height: 2000, close() {} }),
    document: {
        addEventListener() {},
        getElementById: () => null,
        body: { appendChild(input) { seen.inputs.push(input); } },
        createElement(tag) {
            if (tag === 'canvas') {
                return { width: 0, height: 0, getContext: () => ({ drawImage() {}, getImageData: (x, y, w, h) => { seen.drawn = [w, h]; return pixels; } }) };
            }
            return element();
        }
    }
};
context.window = context;
vm.createContext(context);
vm.runInContext(read('static/js/network_identity.js'), context, { filename: 'network_identity.js' });

(async () => {
    const ni = RS.networkIdentity;
    ni.chooseImport({});
    const items = seen.menus[0].items;
    assert.deepEqual(plain(items.map(i => i.label)), ['From a file', 'From an image', 'Paste'], 'no scan, no camera');
    assert.deepEqual(plain(items.map(i => i.icon)), ['file', 'image', 'clip']);

    // An image of the QR: scaled to 1800 px at most, decoded here, imported as text.
    items[1].onSelect();
    const input = seen.inputs.at(-1);
    assert.equal(input.accept, 'image/*');
    input.files = [{}];
    input.fire('change');
    for (let i = 0; i < 5; i++) await settle();
    assert.deepEqual(seen.drawn, [1800, 900]);
    assert.deepEqual(seen.invoked.at(-1), ['import_network_identity', { args: { text: payload } }]);
    assert.equal(seen.toasts.at(-1)[0], 'Private network imported');

    // An image with no QR says so and imports nothing.
    const before = seen.invoked.length;
    pixels.data = new Uint8ClampedArray(4);
    const other = { data: new Uint8ClampedArray(8), width: 2, height: 1 };
    context.document.createElement = tag => (tag === 'canvas'
        ? { getContext: () => ({ drawImage() {}, getImageData: () => other }) } : element());
    items[1].onSelect();
    seen.inputs.at(-1).files = [{}];
    seen.inputs.at(-1).fire('change');
    for (let i = 0; i < 5; i++) await settle();
    assert.equal(seen.invoked.length, before);
    assert.equal(seen.toasts.at(-1)[0], 'No QR code found in that image.');

    // Paste: text, trimmed; Import waits for some.
    items[2].onSelect();
    const d = seen.dialogs.at(-1);
    assert.equal(d.opts.title, 'Paste a private network');
    assert.equal(d.opts.focus, 'textarea');
    assert.match(d.opts.foot, /data-netid="paste-import" disabled>Import/);
    d.area.value = '  ' + payload + '  ';
    d.area.fire('input');
    assert.equal(d.button.disabled, false);
    d.button.fire('click');
    assert.equal(d.button.disabled, true, 'one import at a time');
    for (let i = 0; i < 5; i++) await settle();
    assert.deepEqual(seen.invoked.at(-1), ['import_network_identity', { args: { text: payload } }]);
    assert.equal(d.closed, true);

    // The share dialog says where to import, not where to scan.
    const source = read('static/js/network_identity.js');
    assert(source.includes('To join, import this image or the file in Ratspeak Core on the other device.'));
    assert(!/Scan it in Ratspeak/.test(source));
    console.log('private network QR: ok');
})().catch(error => { console.error(error); process.exit(1); });
