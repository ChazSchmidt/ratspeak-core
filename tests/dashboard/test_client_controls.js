#!/usr/bin/env node
'use strict';

const assert = require('assert');
const fs = require('fs');
const path = require('path');
const vm = require('vm');
const read = name => fs.readFileSync(path.join(__dirname, '..', '..', 'dashboard', name), 'utf8');
const state = read('static/js/state.js');
const health = read('static/js/health.js');
const shared = read('static/js/ui_shared.js');
const html = read('index.html');

// Classic scripts share one global scope. Check the actual loaded first-party
// files so a later Settings controller cannot silently replace another owner.
const owners = new Map();
for (const match of html.matchAll(/<script src="\/(static\/js\/(?!vendor\/)[^"?]+\.js)/g)) {
    for (const declaration of read(match[1]).matchAll(/^function (\w+)\(/gm)) {
        assert(!owners.has(declaration[1]), declaration[1] + ' is declared by both ' + owners.get(declaration[1]) + ' and ' + match[1]);
        owners.set(declaration[1], match[1]);
    }
}

// Connection rows open the kit menu, which picks a sheet or a popover by layout itself.
const networkView = read('static/js/network_view.js');
assert(networkView.includes("case 'c-menu': {") && networkView.includes('RS.kit.menu(el, { title: rowName(c), items: menuItems(c)'),
    'a connection row menu is the kit menu');
assert(!health.includes('function buildIfaceActionItems(') && !health.includes('function showInterfaceActionSheet('),
    'the old interface action sheet is gone');
assert(!/id="iface-action-(sheet|overlay)"/.test(html), 'the old phone action sheet is gone from the page');

function element() {
    return {
        handlers: {},
        addEventListener(name, cb) { this.handlers[name] = cb; }
    };
}

// Shared keyboard activation must not hijack nested controls or composing text.
const context = { window: {}, RS: { ui: {} } };
vm.createContext(context);
const binding = shared.slice(shared.indexOf('    RS.ui.bindKeyboardActivation ='), shared.indexOf('    var transportLabels'));
vm.runInContext(binding, context);
const control = element(); let clicks = 0;
control.click = () => clicks++;
context.RS.ui.bindKeyboardActivation(control);
for (const key of ['Enter', ' ']) control.handlers.keydown({ key, target: control, preventDefault() {} });
assert.equal(clicks, 2);
control.handlers.keydown({ key: 'Enter', target: {}, preventDefault() { throw new Error('nested control intercepted'); } });
control.handlers.keydown({ key: 'Enter', target: control, isComposing: true });
assert.equal(clicks, 2);

// Execute the actual clipboard helper with platform success/failure callbacks.
const copyStart = state.indexOf('window.RS.copyText =');
const copySource = state.slice(copyStart, state.indexOf('\n};\n', copyStart) + 3);
async function clipboard(execResult, fallbackResult) {
    const children = [], copied = [], restored = [];
    const previous = { isConnected: true, selectionStart: 2, selectionEnd: 5, selectionDirection: 'backward',
        focus() { document.activeElement = this; }, setSelectionRange(...args) { restored.push(args); } };
    const selection = { rangeCount: 1, getRangeAt: () => ({ cloneRange: () => ({ saved: true }) }), removeAllRanges() {}, addRange() {} };
    const document = {
        activeElement: previous, getSelection: () => selection,
        body: { appendChild(el) { children.push(el); el.parentNode = this; }, removeChild(el) { children.splice(children.indexOf(el), 1); document.activeElement = this; } },
        createElement() { return { style: {}, setAttribute() {}, select() { document.activeElement = this; }, setSelectionRange() {} }; },
        execCommand() { if (execResult instanceof Error) throw execResult; return execResult; }
    };
    const copyContext = { document, window: { RS: {} }, navigator: { clipboard: { writeText(text) { copied.push(text); return fallbackResult ? Promise.resolve() : Promise.reject(new Error('denied')); } } } };
    vm.runInNewContext(copySource, copyContext);
    const ok = await copyContext.window.RS.copyText('synthetic clipboard text');
    assert.equal(children.length, 0, 'clipboard success and failure must both remove the temporary textarea');
    assert.strictEqual(document.activeElement, previous, 'clipboard must restore the original input focus');
    assert.deepEqual(restored, [[2, 5, 'backward']], 'clipboard must preserve the selected input range');
    assert.equal(copied.length, execResult === true ? 0 : 1);
    return ok;
}
(async function() {
    assert(await clipboard(true, false));
    assert(await clipboard(false, true));
    assert(await clipboard(new Error('WebView copy failed'), true));
    assert.equal(await clipboard(new Error('WebView copy failed'), false), false);
    console.log('client controls: script ownership, kit row menu, keyboard and clipboard passed');
})().catch(error => { console.error(error); process.exitCode = 1; });
