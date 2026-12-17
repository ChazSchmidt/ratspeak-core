#!/usr/bin/env node
// The network map's geometry, from the shipped kit (RS.kit.ringMap) and network_view.js: ways land on balanced
// angles whatever their labels say, Internet's one connected server sits exactly at the top, labels follow one rule,
// a phone's map is as tall as its drawing, and the strip under it keeps its room from the first view. Layout comes
// from a small box model of the map's CSS (sizes below).
'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { createDocument, Element } = require('./fixtures/mini_dom');

const js = name => fs.readFileSync(path.join(__dirname, '..', '..', 'dashboard', 'static', 'js', name), 'utf8');
const kitSource = js('ui_kit.js');

// ------------------------------------------------------------------ a box model of the map's CSS (phone sizes)
const BOX = { mapLeft: 17, mapTop: 200, mapW: 356, paneH: 566, heroSub: 34, heroH: 68, nodeR: 22, youR: 30, labelGap: 28, line: 17, charW: 7, capB: 120, tightB: 72 };
const num = v => parseFloat(v) || 0;
const has = (el, c) => el.classList.contains(c);
const shift = el => { const m = /translateY\((-?[\d.]+)px\)/.exec(el.style.transform || ''); return m ? +m[1] : 0; };
function rectOf(l, t, w, h) { return { left: l, top: t, right: l + w, bottom: t + h, width: w, height: h }; }
function planeOf(el) { let p = el; while (p && !has(p, 'netmap-plane')) p = p.parentNode; return p; }
function point(el) {
    const p = planeOf(el), pr = p.getBoundingClientRect();
    return { x: pr.left + num(el.style.left), y: pr.top + num(el.style.top) };
}
function labelSize(l) {
    const b = l.querySelector('b'), span = l.querySelector('span'), em = l.querySelector('em');
    const node = l.parentNode, short = has(l, 'is-short') || has(l, 'is-tight');
    const showSpan = span && !short && !has(node, 'is-ghost');
    const w = Math.max(Math.min(b.textContent.length * BOX.charW, has(l, 'is-tight') ? BOX.tightB : BOX.capB), showSpan ? span.textContent.length * 6 : 0, em ? em.textContent.length * 6 : 0);
    return { w, h: BOX.line * (1 + (showSpan ? 1 : 0) + (em ? 1 : 0)) };
}
function layout(el) {
    if (el.id === 'netmap-map') return rectOf(BOX.mapLeft, BOX.mapTop, BOX.mapW, num(el.style.height) || BOX.paneH);
    if (has(el, 'netmap-hero-sub')) return rectOf(BOX.mapLeft + 16, BOX.mapTop - BOX.heroH + 16, 120, BOX.heroSub - 16);
    if (has(el, 'netmap-plane')) {
        const map = el.parentNode && el.parentNode.id === 'netmap-map' ? el.parentNode : null;
        return rectOf(BOX.mapLeft, BOX.mapTop + (map ? shift(el) : 0), num(el.style.width), num(el.style.height));
    }
    if (has(el, 'netmap-node-btn')) { const c = point(el.parentNode); return rectOf(c.x - BOX.nodeR, c.y - BOX.nodeR, 2 * BOX.nodeR, 2 * BOX.nodeR); }
    if (has(el, 'netmap-you-ring')) { const c = point(el.parentNode); return rectOf(c.x - BOX.youR, c.y - BOX.youR, 2 * BOX.youR, 2 * BOX.youR); }
    if (has(el, 'netmap-you-name')) { const c = point(el.parentNode); return rectOf(c.x - 40, c.y + 46, 80, 18); }
    if (has(el, 'netmap-label')) {
        const c = point(el.parentNode), s = labelSize(el), x = c.x + num(el.style.marginLeft) - s.w / 2;
        return rectOf(x, has(el, 'at-top') ? c.y - BOX.labelGap - s.h : c.y + BOX.labelGap, s.w, s.h);
    }
    return rectOf(0, 0, 0, 0);
}
// Every element gets a style with setProperty, as a browser's has; the constructor's own `style = {}` lands here.
Object.defineProperty(Element.prototype, 'style', {
    configurable: true,
    get() { return this._style; },
    set(v) { this._style = Object.assign(v, { setProperty(k, val) { this[k] = String(val); } }); }
});
Element.prototype.getBoundingClientRect = function() { return layout(this); };
Element.prototype.getContext = () => null;
for (const [prop, get] of Object.entries({
    offsetWidth() { return has(this, 'netmap-label') ? labelSize(this).w : 100; },
    offsetHeight() {
        if (has(this, 'netmap-label')) return labelSize(this).h;
        if (!has(this, 'netmap-stage')) return 0;
        const map = this.querySelector('#netmap-map'), strip = this.querySelector('.netmap-ribbon');
        return BOX.heroH + (map ? num(map.style.height) : 0) + (strip ? 80 : 0);
    },
    offsetTop() { return this.id === 'netmap-map' ? BOX.heroH : 0; },
    firstChild() { return this.childNodes[0] || null; },
    childElementCount() { return this.children.length; },
    clientWidth() { return this.id === 'netmap-map' ? BOX.mapW : 0; },
    clientHeight() { return this.id === 'netmap-map' ? num(this.style.height) || BOX.paneH : 0; },
})) Object.defineProperty(Element.prototype, prop, { configurable: true, get });

function kit() {
    const doc = createDocument('');
    const context = { window: { matchMedia: () => ({ matches: false }), innerWidth: 390, innerHeight: 844, addEventListener() {} },
        document: doc, MutationObserver: function() { this.observe = () => {}; }, setTimeout, clearTimeout, Intl, Date, Math, console, Promise, JSON };
    context.window.window = context.window;
    vm.createContext(context);
    vm.runInContext(kitSource + '\nthis.RS = window.RS;', context, { filename: 'ui_kit.js' });
    return { ring: context.RS.kit.ringMap, doc };
}
const { ring } = kit();
const A = list => Array.from(list);
const round = a => { let r = Math.round(a) % 360; if (r > 180) r -= 360; if (r <= -180) r += 360; return r; };
const items = (kinds, lw) => kinds.map((kind, i) => ({ kind, lw: lw ? lw[i] : 40, lh: 17 }));
const gaps = a => a.map((x, i) => round(((i + 1 < a.length ? a[i + 1] : a[0] + 360) - x)));

const tests = [];
const test = (name, f) => tests.push({ name, f });

// ------------------------------------------------------------------ the ring's rules
test('four ways, one node each: the compass points, Internet at the top', () => {
    assert.deepEqual(A(ring.angles(['tcp', 'ble', 'local', 'lora'], 0).map(round)), [-90, 0, 90, 180]);
    assert.deepEqual(A(ring.angles(['tcp', 'ble', 'local', 'lora', 'host'], 0).map(round)), [-90, -18, 54, 126, -162]);
    assert.deepEqual(A(ring.angles(['tcp'], 0)), [-90]);
    assert.deepEqual(A(ring.angles(['tcp', 'tcp'], 0).map(round)), [180, 0], 'one way alone sits level');
});

test('label widths never tilt a ring that has room', () => {
    const plain = ring.spread(items(['tcp', 'ble', 'local', 'lora'], [36, 36, 36, 36]), 107, 22).map(it => it.a);
    const words = ring.spread(items(['tcp', 'ble', 'local', 'lora'], [60, 98, 92, 38]), 107, 22).map(it => it.a);
    assert.deepEqual(words.map(round), [-90, 0, 90, 180]);
    assert.deepEqual(words, plain);
});

test('several per way: inside gaps alike, gaps between ways alike and wider, Internet centred, the rest mirrored', () => {
    const a = ring.spread(items(['tcp', 'tcp', 'ble', 'local', 'lora'], [32, 84, 90, 70, 40]), 107, 22).map(it => it.a);
    const g = gaps(a);
    assert.equal(Math.round((a[0] + a[1]) / 2), -90, 'Internet\'s middle at the top');
    assert.equal(round(a[3]), 90, 'Local Network opposite');
    assert.equal(Math.round(a[2] + a[4]), 180, 'Bluetooth Peer and Radio mirror each other');
    assert.deepEqual(g.slice(1).map(Math.round), Array(4).fill(Math.round(g[1])), 'every gap between ways the same');
    assert(g[1] > g[0], 'ways sit further apart than one way\'s own');
});

test('a long name widens every inside gap alike, up to an even spread', () => {
    const kinds = ['tcp', 'tcp', 'local', 'lora', 'lora'];
    const short = gaps(ring.spread(items(kinds, [30, 30, 40, 30, 30]), 107, 22).map(it => it.a));
    const long = gaps(ring.spread(items(kinds, [30, 30, 40, 30, 116]), 107, 22).map(it => it.a));
    assert(long[0] > short[0], 'the long label\'s way and the other both widen');
    assert.equal(Math.round(long[0]), Math.round(long[3]));
    const crowded = gaps(ring.spread(items(['tcp', 'tcp', 'tcp', 'ble', 'local', 'lora'], [400, 400, 400, 40, 40, 40]), 107, 22).map(it => it.a));
    assert.deepEqual(crowded.map(Math.round), Array(6).fill(60), 'never past an even spread');
});

test('the first way\'s one connected node sits exactly at the top, whatever else the way holds', () => {
    const kinds = ['tcp', 'tcp', 'ble', 'local', 'lora'];
    assert.equal(ring.angles(kinds, 0, [0, 1, 3, 3, 3])[0], -90, 'connected first, connecting beside it');
    assert.equal(ring.angles(kinds, 0, [3, 0, 0, 0, 0])[1], -90, 'off first, connected second');
    assert.equal(ring.angles(['tcp', 'tcp', 'tcp', 'local'], 0, [2, 0, 3, 0])[1], -90, 'between paused and off');
    const two = ring.angles(['tcp', 'tcp', 'tcp', 'local'], 0, [0, 0, 3, 0]);
    assert.equal((two[0] + two[1]) / 2, -90, 'two connected: their middle');
    assert.equal(ring.angles(kinds, 0, [1, 2, 0, 0, 0])[0], -90, 'none connected: the one connecting');
    const plain = ring.angles(kinds, 0);
    assert.equal((plain[0] + plain[1]) / 2, -90, 'no ranks, or all alike: the way\'s middle');
    assert.deepEqual(A(ring.angles(kinds, 0, [1, 1, 0, 0, 0])), A(plain));
    for (const lw of [[30, 30, 40, 40, 40], [130, 200, 98, 92, 38]]) {
        const spread = ring.spread(items(kinds, lw).map((it, i) => Object.assign(it, { rank: i === 1 ? 0 : 1 })), 107, 22);
        assert.equal(spread[1].a, -90, 'label widths never turn it: ' + lw);
        const g = gaps(spread.map(it => it.a));
        assert.deepEqual(g.slice(1).map(Math.round), Array(4).fill(Math.round(g[1])), 'every gap between ways the same');
    }
});

test('one label rule: above on the upper part, below elsewhere, whatever the width', () => {
    assert.equal(ring.side(-90), 'at-top');
    assert.equal(ring.side(-30), 'at-top');
    assert.equal(ring.side(-10), 'at-bottom', 'a node beside you keeps its label under it');
    assert.equal(ring.side(0), 'at-bottom');
    assert.equal(ring.side(180), 'at-bottom');
    assert.equal(ring.side(90), 'at-bottom');
    const sides = lw => ring.spread(items(['tcp', 'ble', 'local', 'lora'], lw), 107, 22).map(it => it.at);
    assert.deepEqual(sides([20, 20, 20, 20]), ['at-top', 'at-bottom', 'at-bottom', 'at-bottom']);
    assert.deepEqual(sides([20, 140, 20, 20]), sides([20, 20, 20, 20]));
});

test('folding: "+N" holds two or more, a way keeps a node until nothing else folds', () => {
    const g = (n, k) => ({ kind: k, all: Array(n).fill(0), shown: n });
    const gs = [g(4, 'tcp'), g(1, 'ble'), g(2, 'lora')];
    assert(ring.fold(gs));
    assert.deepEqual(gs.map(x => x.shown), [2, 1, 2], 'the largest way folds two into its +2');
    assert(ring.fold(gs));
    assert.deepEqual(gs.map(x => x.shown), [1, 1, 2]);
    assert(ring.fold(gs));
    assert.deepEqual(gs.map(x => x.shown), [1, 1, 0], 'then a whole way folds');
    const lone = [g(1, 'tcp'), g(1, 'ble')];
    assert.equal(ring.fold(lone), false);
});

// ------------------------------------------------------------------ give way and the drawing's extent, on the box model
function plane(doc, html) {
    const map = doc.createElement('div');
    map.id = 'netmap-map';
    map.style.height = '400px';
    doc.body.appendChild(map);
    map.innerHTML = '<div class="netmap-plane" style="width:356px;height:414px">' + html + '</div>';
    return { map, plane: map.firstChild };
}
const node = (x, y, at, name, cls, word) => '<div class="netmap-node k-tcp' + (cls ? ' ' + cls : '') + '" style="left:' + x + 'px;top:' + y + 'px"><span class="netmap-node-btn"></span>' +
    '<span class="netmap-label ' + at + '"><b>' + name + '</b>' + (word === false ? '' : '<span>Connecting…</span>') + '</span></div>';

test('a label past the side slides back in; one that meets another gives way, lower rank first', () => {
    const { doc } = kit();
    const { map, plane: p } = plane(doc, node(10, 100, 'at-bottom', 'Bluetooth Peer') + node(200, 100, 'at-top', 'Ruby') + node(236, 100, 'at-top', 'Valley relay', 'is-paused'));
    const labels = p.querySelectorAll('.netmap-label');
    assert.equal(ring.fit([{ all: [1, 1, 1], shown: 3 }], () => p, map), p);
    assert.equal(labels[0].style.marginLeft, '47px', 'slid back inside the map, 8 px from its side');
    assert(!labels[1].classList.contains('is-short'), 'the connected node keeps its words');
    assert(labels[2].classList.contains('is-short'), 'the paused one drops its second line first');
});

test('round nodes: a label clear of a node\'s circle but inside its box stays', () => {
    const { doc } = kit();
    // A one-line label under a node, reaching into the corner of the next node's box but not its circle.
    const { map, plane: p } = plane(doc, node(150, 100, 'at-bottom', 'x'.repeat(5), '', false) + '<div class="netmap-node k-lora" style="left:188px;top:160px"><span class="netmap-node-btn"></span></div>');
    const label = p.querySelector('.netmap-label');
    ring.fit([{ all: [1], shown: 1 }], () => p, map);
    const own = label.getBoundingClientRect(), other = p.querySelectorAll('.netmap-node-btn')[1].getBoundingClientRect();
    assert(own.right > other.left && own.top < other.bottom, 'the boxes overlap');
    assert(!label.classList.contains('is-short'), 'but the circle is clear');
});

test('the extent covers nodes, the labels left and you', () => {
    const { doc } = kit();
    const { plane: p } = plane(doc, node(178, 100, 'at-top', 'Internet') + node(178, 300, 'at-bottom', 'Home'));
    const e = ring.extent(p);
    assert.equal(e.lo, 100 - 28 - 34);
    assert.equal(e.hi, 300 + 28 + 34);
    p.querySelectorAll('.netmap-label')[1].classList.add('is-quiet');
    assert.equal(ring.extent(p).hi, 300 + 22, 'a hidden label takes no room');
});

// ------------------------------------------------------------------ the Network view's map on a phone
function view(conns, opts) {
    opts = opts || {};
    const doc = createDocument('<div id="view-network"><div id="network-root"></div></div>');
    const context = {
        window: null, document: doc, console, Object, Array, JSON, Math, Date, Number, String, Promise, Set, Map, RegExp, isFinite, parseInt, parseFloat, Intl,
        setTimeout: f => { f(); return 1; }, clearTimeout() {}, setInterval: () => 1, requestAnimationFrame: () => 1, cancelAnimationFrame() {},
        performance: { now: () => 0 }, getComputedStyle: () => ({ getPropertyValue: () => '', position: 'static' }),
        navigator: { userAgent: 'iPhone' }, MutationObserver: function() { this.observe = () => {}; },
        escapeHtml: v => String(v).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;'),
        isCompactLayout: () => opts.phone !== false, isViewActive: () => true, innerWidth: 390, innerHeight: 844,
        // [name, section, state]: up (the default), pending, paused or off.
        networkConnectionItems: () => conns.map(c => ({ iface: { name: c[0] }, section: c[1], ifaceType: c[1], paused: c[2] === 'paused' || c[2] === 'off' })),
        getInterfaceLiveStatus: name => ({ name, online: (conns.find(c => c[0] === name) || [])[2] !== 'pending', txb: 0, rxb: 0 }),
        _cachedConfigIfaces: { lifecycle: { paused_all: false, paused_names: [], paused_count: 0, off: conns.filter(c => c[2] === 'off').map(c => c[0]) } },
        _blePeerEnabled: !!opts.ble, _bleVisiblePeersFromCache: () => (opts.ble || []).map(name => ({ identity_hash: name, name })),
        _resolveBlePeerLabel: p => ({ label: p.name }),
        _deriveBlePeerState: () => opts.bleState || (opts.ble ? 'starting' : 'off'),
        lastStats: null,
    };
    context.window = context;
    context.addEventListener = () => {};
    context.matchMedia = () => ({ matches: false, addEventListener() {} });
    context.RS = { invoke: () => Promise.resolve(null), listen() {} };
    vm.createContext(context);
    vm.runInContext(kitSource, context, { filename: 'ui_kit.js' });
    vm.runInContext(js('network_view.js'), context, { filename: 'network_view.js' });
    const NV = context.RS.networkView;
    NV.connectedOnce = !!conns.length;
    NV.mapCollapsed = false;
    NV.render(true);
    return read({ doc, NV, context });
}
function read(v) {
    const map = v.doc.getElementById('netmap-map'), p = map && map.firstChild;
    const ringEl = p.querySelector('.netmap-ring'), cx = +ringEl.getAttribute('cx'), cy = +ringEl.getAttribute('cy');
    const nodes = p.querySelectorAll('.netmap-node').map(n => ({
        kind: /k-(\w+)/.exec(n.className)[1], at: n.querySelector('.netmap-label').className.replace('netmap-label ', ''),
        name: n.querySelector('.netmap-label b').textContent, dx: num(n.style.left) - cx, dy: num(n.style.top) - cy,
        a: round(Math.atan2(num(n.style.top) - cy, num(n.style.left) - cx) * 180 / Math.PI)
    }));
    return Object.assign(v, { map, plane: p, nodes, r: +ringEl.getAttribute('r'), cx, cy, stage: map.parentNode });
}

test('first view on a phone: four ghosts at the compass points, labels by one rule', () => {
    const v = view([]);
    assert.deepEqual(v.nodes.map(n => [n.kind, n.a]), [['tcp', -90], ['ble', 0], ['local', 90], ['lora', 180]]);
    assert.deepEqual(v.nodes.map(n => n.at), ['at-top', 'at-bottom', 'at-bottom', 'at-bottom']);
    assert.equal(v.r, Math.round(BOX.mapW * 0.3), 'the ring follows the card\'s width');
    assert(v.plane.querySelector('.netmap-node.is-start'), 'Start here');
});

// On a Pixel, the map said "Connecting…" under a Bluetooth Peer waiting for its permission while
// its card said it needed permission. The node says what the card says.
test('a blocked Bluetooth Peer node says why, as its card does', () => {
    const label = v => v.plane.querySelectorAll('.netmap-node.k-ble .netmap-label')[0];
    for (const [state, name, word] of [['starting', 'Bluetooth Peer', 'Looking nearby…'], ['permission_needed', 'Bluetooth Peer', 'Needs permission'],
        ['bluetooth_off', 'Bluetooth Peer', 'Bluetooth is off']]) {
        const l = label(view([], { ble: [], bleState: state }));
        assert.deepEqual([l.querySelector('b').textContent, l.querySelector('span').textContent], [name, word], state);
        assert.equal(l.parentNode.classList.contains('is-pending'), state !== 'starting', state + ': blocked is not drawn as working');
    }
});

test('a phone\'s map card is as tall as its drawing, with the same room above and below', () => {
    for (const conns of [[], [['Ruby', 'tcp']], [['Ruby', 'tcp'], ['Valley relay', 'tcp'], ['Home Wi-Fi', 'local'], ['RNode', 'lora']]]) {
        const v = view(conns);
        const height = num(v.map.style.height), e = { lo: Infinity, hi: -Infinity };
        v.plane.querySelectorAll('.netmap-node-btn, .netmap-label:not(.is-quiet), .netmap-you-ring').forEach(el => {
            const r = el.getBoundingClientRect(); e.lo = Math.min(e.lo, r.top); e.hi = Math.max(e.hi, r.bottom);
        });
        const sub = v.doc.querySelector('.netmap-hero-sub').getBoundingClientRect().bottom;
        assert(height > 0, 'the height is set');
        assert.equal(Math.round(e.lo - sub), 24, 'from the totals line to the drawing');
        assert(Math.abs((BOX.mapTop + height) - e.hi - 24) <= 1, 'from the drawing to the card\'s foot: ' + ((BOX.mapTop + height) - e.hi));
        assert.equal(v.map.getAttribute('data-h'), String(height), 'the resize watch sees its own height');
        assert.equal(v.stage.style['--netmap-cy'], Math.round(BOX.heroH + shift(v.plane) + v.cy) + 'px', 'the glow centred on you');
    }
});

test('a desktop pane keeps its height; the map only places the drawing in it', () => {
    const v = view([], { phone: false });
    assert.equal(v.map.style.height || '', '', 'untouched');
    // Hosted servers are on Hosting, not the map.
    assert.deepEqual(v.nodes.map(n => [n.kind, n.a]), [['tcp', -90], ['ble', 0], ['local', 90], ['lora', 180]]);
    assert.deepEqual(v.nodes.map(n => n.at), ['at-top', 'at-bottom', 'at-bottom', 'at-bottom']);
    const you = v.plane.querySelector('.netmap-you');
    assert.equal(you.style.top, v.cy + 'px', 'you sit on the ring\'s centre');
    assert(!v.plane.querySelector('.netmap-you-ring').getAttribute('style'), 'your face is not nudged off it');
    const css = fs.readFileSync(path.join(__dirname, '..', '..', 'dashboard', 'static', 'css', '10-network-settings.css'), 'utf8');
    assert.match(css, /\.netmap-you \{[^}]*width: 0; height: 0;/, 'you are a point');
    assert.match(css, /\.netmap-you-ring \{ position: absolute; left: 0; top: 0; transform: translate\(-50%, -50%\);/, 'your face centred on it');
    assert.match(css, /\.netmap-you-name \{ position: absolute; left: 0; top: 46px; transform: translateX\(-50%\);/, 'your name under it');
});

test('Internet\'s one connected server sits exactly at the top, with every mix of the other ways', () => {
    const internet = [[['Ruby', 'tcp']], [['Ruby', 'tcp', 'pending']], [['Ruby', 'tcp', 'off']], [['Ruby', 'tcp'], ['Emerald', 'tcp', 'pending']],
        [['Emerald', 'tcp', 'off'], ['Ruby', 'tcp'], ['Sam’s server', 'tcp', 'paused']], [['Community backbone in the valley', 'tcp', 'pending'], ['Ruby', 'tcp']]];
    const bles = [null, ['Marisol Vega'], ['Marisol Vega Hernández', 'Juniper', 'Owl Creek']];
    const locals = [[], [['Home Wi-Fi', 'local']], [['Home Wi-Fi', 'local', 'pending']]];
    const radios = [[], [['RNode', 'lora']], [['RNode', 'lora', 'paused'], ['Ridge repeater on the north hill', 'lora']]];
    const hosts = [[], [['Sam’s hub', 'host']]];
    let checked = 0;
    for (const tcp of internet) for (const ble of bles) for (const local of locals) for (const lora of radios) for (const host of hosts) for (const phone of [true, false]) {
        if (!phone && (ble !== bles[1] || lora !== radios[1])) continue;
        const v = view([...tcp, ...local, ...lora, ...host], { ble, phone });
        const ruby = v.nodes.find(n => n.name === 'Ruby'), mix = JSON.stringify([tcp, ble, local, lora, host, phone]);
        assert(Math.abs(ruby.dx) < 0.05 && Math.abs(ruby.dy + v.r) < 0.05, 'Ruby at the top: ' + mix + ' ' + JSON.stringify(ruby));
        const spoke = v.plane.querySelector('.netmap-spoke[data-id="Ruby"]');
        assert.equal(+spoke.getAttribute('x1'), v.cx, 'its line runs straight up from you: ' + mix);
        assert.equal(+spoke.getAttribute('x2'), v.cx, mix);
        checked++;
    }
    assert.equal(checked, 360);
});

test('the strip keeps its room from the first view: a flat line before traffic, values in place', () => {
    const conns = [];
    const v = view(conns);
    const strip = () => v.doc.querySelector('.netmap-ribbon'), height = () => v.doc.querySelector('.netmap-stage').offsetHeight;
    assert(strip() && !strip().classList.contains('is-empty'), 'on a phone\'s first view');
    const flat = strip().querySelector('.net-spark-empty');
    assert(flat, 'the graph is one flat line');
    assert.equal(flat.getAttribute('y1'), '17');
    assert.equal(flat.getAttribute('y2'), '17', 'across the middle of its 34');
    assert(!strip().querySelector('.net-spark-line, .net-spark-fill'), 'and nothing else');
    assert.equal(v.doc.querySelector('[data-live="active"]').textContent, '0');
    assert.equal(v.doc.querySelector('[data-live="announce"]').textContent, '—');
    const first = height();
    assert.equal(first, BOX.heroH + num(v.map.style.height) + 80, 'the card counts the strip');
    v.NV.hist = [0, 0];
    v.NV.render();
    assert(strip().querySelector('.net-spark-empty'), 'samples without traffic keep the line');
    const kept = strip();
    v.NV.hist = [0, 1200, 300];
    v.NV.render();
    assert.equal(strip(), kept, 'the first traffic redraws the graph in place');
    assert(strip().querySelector('.net-spark-line') && !strip().querySelector('.net-spark-empty'), 'a graph');
    assert.equal(height(), first, 'and the card keeps its height');
    conns.push(['Ruby', 'tcp']);
    v.NV.render(true);
    assert(strip().querySelector('.net-spark-line'), 'a new connection keeps the strip');
    assert.deepEqual(Array.from(strip().children, c => c.className), ['netmap-ribbon-spark', 'netmap-stat', 'netmap-stat'], 'three columns, always');
    assert(view([], { phone: false }).doc.querySelector('.netmap-ribbon .net-spark-empty'), 'a pane too');
});

test('scrolled into Connectivity, the card growing above keeps the view in place', () => {
    const conns = [['Ruby', 'tcp']];
    const v = view(conns);
    const scroll = () => v.doc.getElementById('netmap-scroll');
    scroll().scrollTop = 150;
    const before = v.doc.querySelector('.netmap-stage').offsetHeight, at = scroll().scrollTop;
    conns[0][2] = 'pending';
    v.NV.render(true);
    const grown = v.doc.querySelector('.netmap-stage').offsetHeight - before;
    assert(grown > 0, 'a second line on the top label grows the drawing');
    assert.equal(scroll().scrollTop, at + grown, 'what was in view stays');
    const list = [['Ruby', 'tcp']];
    const top = view(list);
    list[0][2] = 'pending';
    top.NV.render(true);
    assert.equal(top.doc.getElementById('netmap-scroll').scrollTop, 0, 'at the top, the card simply grows');
});

test('the phone stylesheet: no fixed card height, the strip always shown, labels only above or below', () => {
    const css = fs.readFileSync(path.join(__dirname, '..', '..', 'dashboard', 'static', 'css', '10-network-settings.css'), 'utf8');
    const phone = css.slice(css.indexOf('/* Phone: the map is a card above Connectivity'), css.indexOf('@media (prefers-reduced-motion'));
    assert.doesNotMatch(phone, /\.netmap-stage\s*\{[^}]*height/, 'the card fits its drawing');
    assert.match(phone, /\.netmap-map \{ flex: none; \}/);
    assert.match(phone, /\.netmap-ribbon \{ gap: 16px; height: 80px;/);
    assert.doesNotMatch(css, /\.netmap-ribbon[.:][^{]*\{[^}]*(display: none|transparent)/, 'never hidden or emptied');
    assert.match(css, /\.netmap-stat b \{[^}]*min-width: var\(--net-count-slot[^}]*font-variant-numeric: tabular-nums/, 'fixed slots, tabular figures');
    assert.match(css, /\.net-spark-empty \{ stroke: var\(--border-surface-strong\);/, 'the empty line is grey');
    assert.doesNotMatch(css, /at-(mr|ml|tr|tl|br|bl)/, 'no beside or corner labels left');
});

(async () => {
    let failed = 0;
    for (const t of tests) {
        try { await t.f(); console.log('  ok  ' + t.name); } catch (e) { failed++; console.log('FAIL  ' + t.name + '\n' + (e && e.stack || e)); }
    }
    console.log(failed ? failed + ' failed' : tests.length + ' passed');
    process.exit(failed ? 1 : 0);
})();
