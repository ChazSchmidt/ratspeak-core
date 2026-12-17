#!/usr/bin/env node
// Hosting › Offline Inbox: the stamp cost and tolerance sliders over the shared kit (RS.kit.slider,
// RS.kit.wireSlider, RS.kit.stampCost) and fixtures/mini_dom.js.
'use strict';

const assert = require('assert');
const fs = require('fs');
const path = require('path');
const vm = require('vm');
const { createDocument } = require('./fixtures/mini_dom');

const js = path.join(__dirname, '..', '..', 'dashboard', 'static', 'js');
const kitSource = fs.readFileSync(path.join(js, 'ui_kit.js'), 'utf8');
const propSource = fs.readFileSync(path.join(js, 'propagation.js'), 'utf8');

function page(opts) {
    opts = opts || {};
    const doc = createDocument('<div id="hosting-inbox-body"></div>');
    const calls = [], toasts = [], timers = [], listeners = {};
    const context = {
        console, document: doc, Promise,
        setTimeout: fn => { timers.push(fn); return timers.length; },
        clearTimeout: id => { if (id) timers[id - 1] = null; },
        escapeHtml: value => String(value).replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c])),
        activeIdentity: () => ({ is_hardware: !!opts.hardware }),
        showToast: (...args) => toasts.push(args),
        ratspeakDeveloperModeEnabled: () => !!opts.developer,
        addEventListener: (type, fn) => { listeners[type] = fn; },
        matchMedia: () => ({ matches: false })
    };
    context.window = context;
    vm.createContext(context);
    vm.runInContext(kitSource, context, { filename: 'ui_kit.js' });
    context.RS.invoke = async (command, args) => {
        calls.push({ command, args: JSON.parse(JSON.stringify(args.args)) });
        if (opts.refuse) throw new Error('refused');
        const next = Object.assign({}, context.propagationStatus);
        if (args.args.stamp_cost_exact !== undefined) next.local_node_stamp_cost_exact = args.args.stamp_cost_exact;
        if (args.args.stamp_flex !== undefined) next.local_node_stamp_flex = args.args.stamp_flex;
        return next;
    };
    vm.runInContext(propSource.slice(0, propSource.indexOf('RS.listen(')), context, { filename: 'propagation.js' });
    context.propagationStatus = Object.assign({ hosting_requested: true, hosting_enabled: true, local_node_hash: 'ab'.repeat(16),
        local_node_stamp_cost: 23, local_node_stamp_cost_exact: 22.5, local_node_stamp_flex: 3 }, opts.status || {});
    context.RS.kit.hash = { copy: () => '' };
    context.renderPropagationHosting();
    const $ = sel => doc.querySelector(sel);
    const flush = () => { const run = timers.splice(0).filter(Boolean); run.forEach(fn => fn()); };
    const settle = () => new Promise(resolve => setImmediate(resolve));
    return { doc, $, calls, toasts, flush, settle, context, listeners };
}

function move(input, value, keyed) {
    if (keyed) input.dispatchEvent({ type: 'keydown', key: 'ArrowRight' });
    else input.dispatchEvent({ type: 'pointerdown' });
    input.value = String(value);
    input.dispatchEvent({ type: 'input' });
    input.dispatchEvent({ type: 'change' });
}

const checks = [];
const check = (name, fn) => checks.push({ name, fn });

check('the shared formatter reads a cost as people do', () => {
    const p = page();
    const cost = p.context.RS.kit.stampCost;
    assert.deepStrictEqual([cost(22.5), cost(23.19921875), cost(17.8), cost(13), cost(null), cost(NaN)],
        ['22.5', '23.2', '17.8', '13', '', '']);
});

check('the cost slider runs 13 to 26, default 22.5, from the exact cost', () => {
    const p = page({ status: { local_node_stamp_cost: 25, local_node_stamp_cost_exact: 24.80078125 } });
    const input = p.$('#prop-host-cost');
    assert.equal(input.getAttribute('min'), '13');
    assert.equal(input.getAttribute('max'), '26');
    assert.equal(input.getAttribute('step'), '0.1');
    assert.equal(p.$('#prop-host-cost-row [data-slider-value]').textContent, '24.8');
    assert.equal(input.getAttribute('aria-valuetext'), '24.8');
    assert.equal(p.$('#prop-host-cost-desc').textContent, 'Higher keeps out more spam; lower lets slower devices send sooner.');
    const scale = p.$('#prop-host-cost-row .ui-slider-scale').textContent;
    assert(scale.startsWith('13') && scale.endsWith('26'), scale);
    assert.equal(p.$('#prop-host-cost-row [data-slider-reset]').getAttribute('aria-label'), 'Use the default, 22.5');
    assert(!p.$('#prop-host-cost-btn'), 'the 8 / 12 / 16 menu is gone');
    assert(!p.doc.body.textContent.includes('Work senders do'), 'its old description is gone');
});

check('the default reads as the default, with no Use default', () => {
    const p = page();
    assert.equal(p.$('#prop-host-cost').getAttribute('aria-valuetext'), '22.5, the default');
    assert(!p.$('#prop-host-cost-row [data-slider-reset]'));
    assert.equal(p.$('#prop-host-cost-row .ui-slider-scale .at').textContent, 'Default');
});

check('a dragged cost saves once on release, on the 1/256 grid', async () => {
    const p = page();
    move(p.$('#prop-host-cost'), 23.2);
    await p.settle();
    assert.deepStrictEqual(p.calls, [{ command: 'set_propagation_hosting', args: { enabled: true, stamp_cost_exact: Math.round(23.2 * 256) / 256 } }]);
    assert.equal(p.$('#prop-host-cost-row [data-slider-value]').textContent, '23.2');
});

check('keys save 500 ms after the last press; Page and Home/End move as the kit says', async () => {
    const p = page();
    const input = p.$('#prop-host-cost');
    move(input, 22.6, true);
    input.dispatchEvent({ type: 'keydown', key: 'PageUp' });
    assert.equal(input.value, '23.6', 'Page Up moves ten steps');
    assert.equal(p.calls.length, 0, 'nothing saves while keys are pressed');
    input.dispatchEvent({ type: 'keydown', key: 'End' });
    assert.equal(input.value, '26');
    assert.equal(input.getAttribute('aria-valuetext'), '26, the highest');
    p.flush();
    await p.settle();
    assert.equal(p.calls.length, 1);
    assert.equal(p.calls[0].args.stamp_cost_exact, 26);
    input.dispatchEvent({ type: 'keydown', key: 'Home' });
    assert.equal(input.getAttribute('aria-valuetext'), '13, the lowest');
});

check('Use default puts 22.5 back, saves it, and keeps focus on the slider', async () => {
    const p = page({ status: { local_node_stamp_cost_exact: 24.80078125 } });
    p.$('#prop-host-cost-row [data-slider-reset]').click();
    await p.settle();
    assert.equal(p.calls[0].args.stamp_cost_exact, 22.5);
    assert.equal(p.doc.activeElement, p.$('#prop-host-cost'));
    assert.equal(p.$('#prop-host-cost-row .ui-slider-scale .at').textContent, 'Default');
});

check('a refusal puts back the saved cost and says so', async () => {
    const p = page({ refuse: true });
    move(p.$('#prop-host-cost'), 25);
    await p.settle();
    await p.settle();
    assert.equal(p.$('#prop-host-cost-row [data-slider-value]').textContent, '22.5');
    assert(p.toasts.some(t => t[1] === 'toast-error'));
});

check('hosting off shows the cost dimmed and disabled; a hardware key shows none', () => {
    const off = page({ status: { hosting_requested: false, hosting_enabled: false } });
    assert(off.$('#prop-host-cost').hasAttribute('disabled'));
    assert(off.$('#prop-host-cost-row').classList.contains('is-disabled'));
    assert(!off.$('#prop-host-cost-row [data-slider-reset]'));
    const hardware = page({ hardware: true });
    assert(!hardware.$('#prop-host-cost'));
});

check('tolerance shows in developer mode, or once changed, with its floor', async () => {
    assert(!page().$('#prop-host-flex'), 'not shown by default');
    const changed = page({ status: { local_node_stamp_flex: 5 } });
    assert(changed.$('#prop-host-flex'), 'a changed tolerance stays visible');
    const p = page({ developer: true });
    const flex = p.$('#prop-host-flex');
    assert.equal(p.$('#prop-host-flex-label').textContent, 'Stamp tolerance');
    assert.equal(flex.getAttribute('min'), '0');
    assert.equal(flex.getAttribute('max'), '6');
    assert.equal(p.doc.querySelectorAll('#prop-host-flex-row .ui-slider-tick').length, 6, 'a tick per step but the default');
    assert.equal(p.$('#prop-host-flex-help').textContent, 'Accepts stamps of 19.5 and up.');
    const cost = p.$('#prop-host-cost');
    cost.value = '24.8';
    cost.dispatchEvent({ type: 'input' });
    assert.equal(p.$('#prop-host-flex-help').textContent, 'Accepts stamps of 21.8 and up.', 'the floor follows the cost');
    move(flex, 5);
    await p.settle();
    assert.equal(p.calls.find(c => c.args.stamp_flex !== undefined).args.stamp_flex, 5);
});

check('Use default on a changed tolerance keeps its row under focus until focus moves on', async () => {
    const p = page({ status: { local_node_stamp_flex: 5 } });
    p.$('#prop-host-flex-row [data-slider-reset]').click();
    await p.settle();
    assert.equal(p.calls[0].args.stamp_flex, 3);
    p.flush();
    assert(p.$('#prop-host-flex-row'), 'the row stays while focus is in it');
    assert.equal(p.doc.activeElement, p.$('#prop-host-flex'), 'focus stays on the slider');
    assert.equal(p.$('#prop-host-flex-row .ui-slider-scale .at').textContent, 'Default');
    p.$('#prop-host-cost').focus();
    p.flush();
    assert(!p.$('#prop-host-flex-row'), 'at the default and out of developer mode, it goes once focus leaves');
    assert.equal(p.doc.activeElement, p.$('#prop-host-cost'));
});

check('the host switch carries no phone battery line, asks nothing on a phone, and the page has no intro', () => {
    const p = page();
    const text = p.doc.body.textContent;
    assert(!text.includes('A phone can pause'), text);
    assert(!text.includes('Hold messages for people'), text);
    assert(!propSource.includes('steadier inbox') && !propSource.includes('Host anyway'), 'no phone confirm');
});

(async () => {
    let failed = 0;
    for (const c of checks) {
        try { await c.fn(); } catch (error) { failed++; console.error('FAIL ' + c.name + '\n  ' + (error && error.stack || error)); }
    }
    if (failed) { console.error(failed + ' of ' + checks.length + ' stamp cost checks failed'); process.exit(1); }
    console.log('Stamp cost checks passed (' + checks.length + ')');
})();
