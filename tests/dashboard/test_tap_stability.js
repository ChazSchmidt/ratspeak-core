#!/usr/bin/env node
'use strict';
// A tap lands on the first touch. WKWebView clicks only if the node a finger went down on
// still answers where it lifts, so a live refresh must keep its controls (RS.kit.morph, the network card's
// tiles), and no recognizer may prevent, move or claim a touch inside the one tap slop (gestures.js). The
// stylesheet gives every control touch-action manipulation and takes taps away from decorations.

const assert = require('assert');
const fs = require('fs');
const path = require('path');
const vm = require('vm');
const { createDocument, makeEvent, dispatch } = require('./fixtures/mini_dom');
const harness = require('./fixtures/touch_harness');

const dashboardRoot = path.join(__dirname, '..', '..', 'dashboard');
const read = name => fs.readFileSync(path.join(dashboardRoot, name), 'utf8');
const tests = [];
const test = (name, fn) => tests.push({ name, fn });

function kitEnv() {
    const doc = createDocument('<div id="root"></div>');
    doc.readyState = 'loading';
    const context = {
        window: { matchMedia: () => ({ matches: false }), addEventListener() {} },
        document: doc, Intl, Date, Math, Set, console
    };
    context.window.window = context.window;
    context.window.document = doc;
    vm.createContext(context);
    vm.runInContext(read('static/js/ui_kit.js') + '\nthis.RS = window.RS;', context);
    return { doc, kit: context.RS.kit, root: doc.getElementById('root') };
}

const rows = list => '<ul class="ui-list">' + list.map(r =>
    '<li data-key="' + r.id + '"><button type="button" class="ui-row" data-hash="' + r.id + '">' + r.name +
    '<span class="ui-time">' + r.time + '</span></button></li>').join('') + '</ul>';

test('a refresh keeps every row and changes only what changed', () => {
    const { kit, root } = kitEnv();
    kit.morph(root, rows([{ id: 'a', name: 'Alice', time: '1m' }, { id: 'b', name: 'Bob', time: '2m' }]));
    const [a, b] = root.querySelectorAll('button');
    const ul = root.querySelector('ul');
    kit.morph(root, rows([{ id: 'a', name: 'Alice', time: '2m' }, { id: 'b', name: 'Bob', time: '3m' }]));
    const [a2, b2] = root.querySelectorAll('button');
    assert.strictEqual(a2, a, 'the row under a finger is the node it went down on');
    assert.strictEqual(b2, b);
    assert.strictEqual(root.querySelector('ul'), ul, 'unkeyed containers are kept in order');
    assert.strictEqual(a.querySelector('.ui-time').textContent, '2m', 'its time changes in place');
});

test('rows follow their keys when the order changes, and a key is never reused', () => {
    const { kit, root } = kitEnv();
    kit.morph(root, rows([{ id: 'a', name: 'Alice', time: '' }, { id: 'b', name: 'Bob', time: '' }, { id: 'c', name: 'Cy', time: '' }]));
    const [a, b, c] = root.querySelectorAll('button');
    kit.morph(root, rows([{ id: 'c', name: 'Cy', time: '' }, { id: 'a', name: 'Alice', time: '' }, { id: 'd', name: 'Dee', time: '' }]));
    const now = root.querySelectorAll('button');
    assert.deepStrictEqual(now.map(n => n.getAttribute('data-hash')), ['c', 'a', 'd']);
    assert.strictEqual(now[0], c, 'Cy moved to the top as the same node');
    assert.strictEqual(now[1], a);
    assert.notStrictEqual(now[2], b, 'Bob is gone, and Dee is not Bob reused');
    assert.ok(!b.isConnected);
});

test('a ripple and a press survive a refresh; a kept element stays as its code drew it', () => {
    const { kit, root, doc } = kitEnv();
    kit.morph(root, '<button type="button" class="ui-tab" id="t">Peers</button><div id="map" data-morph="keep"></div>');
    const tab = root.querySelector('#t');
    tab.classList.add('ripple-host');
    const ripple = doc.createElement('span');
    ripple.className = 'ripple';
    tab.appendChild(ripple);
    root.querySelector('#map').innerHTML = '<div class="netmap-plane"><button type="button">Ruby</button></div>';
    const node = root.querySelector('#map button');
    kit.morph(root, '<button type="button" class="ui-tab is-current" id="t">Peers</button><div id="map" data-morph="keep"></div>');
    assert.strictEqual(root.querySelector('#t'), tab);
    assert.ok(tab.classList.contains('ripple-host') && tab.classList.contains('is-current'));
    assert.strictEqual(ripple.parentNode, tab, 'the ripple stays until its animation ends');
    assert.strictEqual(root.querySelector('#map button'), node, 'the map plane is the map code\'s');
});

test('built elements keep only identical or keyed nodes, since their handlers close over their data', () => {
    const { kit, root, doc } = kitEnv();
    const build = names => {
        const box = doc.createElement('div');
        names.forEach(n => {
            const row = doc.createElement('button');
            if (n.key) row.setAttribute('data-key', n.key);
            row.textContent = n.text;
            box.appendChild(row);
        });
        return box;
    };
    kit.morph(root, build([{ key: 'room-a', text: 'a' }, { text: 'Join a channel by name' }, { text: 'Show more' }]));
    const [keyed, note, more] = root.querySelectorAll('button');
    kit.morph(root, build([{ key: 'room-a', text: 'a · 2 new' }, { text: 'Join a channel by name' }, { text: 'Show less' }]));
    const now = root.querySelectorAll('button');
    assert.strictEqual(now[0], keyed, 'a keyed row is kept and updated');
    assert.strictEqual(now[0].textContent, 'a · 2 new');
    assert.strictEqual(now[1], note, 'an identical one is kept');
    assert.notStrictEqual(now[2], more, 'a changed unkeyed one is the new node, with its own handler');
});

test('the network card keeps its Quick controls tiles across a status update', () => {
    const { kit, root } = kitEnv();
    const NS = kit.netStatus;
    const item = (name, state, extra) => Object.assign({ id: name, iface_type: 'tcp_client', name, state }, extra || {});
    const status = n => ({ connected: true, reach_count: n, last_announce_at: 1795023600 - n, paused_all: false, paused_count: 0,
        ways: [{ kind: 'tcp', items: [item('Ruby', 'up')] }, { kind: 'local', items: [item('Home Wi-Fi', 'up', { iface_type: 'auto', peers: n })] }],
        ble: { available: true, on: true, paused: false, state: 'on', expires_at: 1795023660 + 1200, duration: 1800, peer_count: 1, peers: ['Mara'] },
        local: { available: true } });
    const opts = { now: 1795023660000 };
    root.innerHTML = NS.render(NS.model(status(3), opts), { form: 'quick' });
    const tiles = root.querySelectorAll('[data-ns-tile]');
    assert.ok(tiles.length >= 2, 'the quick form draws tiles');
    NS.update(root, NS.model(status(4), opts), { form: 'quick' });
    NS.update(root, NS.model(status(5), opts), { form: 'quick' });
    const now = root.querySelectorAll('[data-ns-tile]');
    tiles.forEach((tile, i) => assert.strictEqual(now[i], tile, 'tile ' + tile.getAttribute('data-ns-tile') + ' is the same node'));
});

// One slop: below it nothing prevents, moves or claims a touch, so the click lands.
function gestureEnv() {
    const env = harness.load(dashboardRoot);
    const G = env.RS.gestures;
    assert.strictEqual(G.TAP_SLOP_PX, 10, 'one tap slop, iOS\'s 10 pt');
    return { env, G };
}
const prevented = r => r.start.defaultPrevented || r.moves.some(m => m.defaultPrevented) || r.end.defaultPrevented;

test('a 4 px drift on a sheet\'s button taps; the sheet waits for the slop', () => {
    const { env, G } = gestureEnv();
    const sheet = env.doc.createElement('div');
    sheet.innerHTML = '<button type="button">Save</button>';
    env.doc.body.appendChild(sheet);
    G.attachDragDismiss(sheet, { onCommit() {} });
    let clicks = 0;
    const button = sheet.querySelector('button');
    button.addEventListener('click', () => { clicks += 1; });
    const r = env.gesture(button, [[100, 300], [102, 302, 40], [100, 304, 40]]);
    assert.ok(!prevented(r) && r.clicked && clicks === 1, 'the tap clicks once');
    assert.ok(!sheet.style.transform, 'the sheet did not move under the finger');
    const pull = env.gesture(button, [[100, 300], [100, 320, 30], [100, 360, 30]], { open: true });
    assert.ok(pull.moves.some(m => m.defaultPrevented) && /translateY/.test(sheet.style.transform), 'past the slop the drag is the sheet\'s');
});

test('a hold never prevents its touch, so a tap under it clicks; once it fires, that touch clicks nothing', () => {
    const { env, G } = gestureEnv();
    const row = env.doc.createElement('button');
    env.doc.body.appendChild(row);
    let clicks = 0, holds = 0;
    row.addEventListener('click', () => { clicks += 1; });
    G.attachLongPress(row, { duration: 500, onFire() { holds += 1; } });
    const tap = env.gesture(row, [[50, 50], [53, 52, 40]], { hold: 60 });
    assert.ok(!prevented(tap) && tap.clicked && clicks === 1 && holds === 0, 'a tap with drift clicks');
    const held = env.gesture(row, [[50, 50]], { hold: 700 });
    assert.strictEqual(holds, 1, 'the hold fires');
    assert.ok(!held.start.defaultPrevented);
    assert.strictEqual(clicks, 1, 'the touch the hold took clicks nothing');
    const moved = env.gesture(row, [[50, 50], [62, 50, 30]], { hold: 700 });
    assert.strictEqual(holds, 1, 'past the slop the hold is cancelled');
    assert.ok(!moved.start.defaultPrevented);
});

test('pull to refresh and a swipe touch nothing inside the slop', () => {
    const { env, G } = gestureEnv();
    const list = env.doc.createElement('div');
    env.doc.body.appendChild(list);
    const ptrDetach = G.attachPullToRefresh(list, { onRefresh() {} });
    let progress = 0, commits = 0;
    G.attachSwipe(list, { direction: 'horizontal', onProgress() { progress += 1; }, onCommit() { commits += 1; } });
    const r = env.gesture(list, [[100, 100], [103, 103, 30], [104, 100, 30]]);
    assert.ok(!r.moves.some(m => m.defaultPrevented), 'nothing prevents a 4 px drift');
    assert.strictEqual(progress, 0, 'the swipe has not begun');
    env.gesture(list, [[100, 100], [104, 100, 4]]);
    assert.strictEqual(commits, 0, 'a quick tap with 4 px of drift is no flick');
    const ind = list.querySelector('.ptr-indicator');
    assert.ok(!ind || !ind.classList.contains('dragging'), 'the pull has not begun');
    if (typeof ptrDetach === 'function') ptrDetach();
});

test('the stylesheet: every control taps at once, and decorations take no taps', () => {
    const css = read('static/css/07-ui-components.css');
    const controls = 'button, a[href], input, select, textarea, label, summary, [role="button"], [role="tab"], [role="switch"], [role="link"]';
    assert.ok(css.includes(':where(' + controls), 'one rule gives every control touch-action manipulation');
    assert.match(css, /:where\(button[^{]*\{\s*touch-action: manipulation;/);
    assert.match(css, /:where\(:not\(button[^{]*\)\)::before,\s*:where\(:not\(button[^{]*\)\)::after \{\s*pointer-events: none;/,
        'a pseudo-element of anything but a control takes no taps');
});

let failed = 0;
for (const t of tests) {
    try { t.fn(); console.log('ok   ' + t.name); }
    catch (e) { failed += 1; console.log('FAIL ' + t.name + '\n' + (e && e.stack || e)); }
}
if (failed) { console.log(failed + ' failed'); process.exit(1); }
