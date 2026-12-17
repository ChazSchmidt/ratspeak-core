#!/usr/bin/env node
// Settings › Developer › Diagnostic log: shown only where the host keeps a log,
// switched through the host (a refusal goes back), and viewed, copied or
// saved as plain text; Save bundles every Ratspeak process's log.
'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const dashboard = path.join(__dirname, '..', '..', 'dashboard');
const read = file => fs.readFileSync(path.join(dashboard, file), 'utf8');
const settings = read('static/js/settings.js');

function functionSource(name) {
    const start = settings.indexOf('function ' + name + '(');
    assert.notEqual(start, -1, name + ' must exist');
    let depth = 0;
    for (let index = settings.indexOf('{', start); index < settings.length; index++) {
        if (settings[index] === '{') depth++;
        if (settings[index] === '}' && --depth === 0) return settings.slice(start, index + 1);
    }
    throw new Error('unterminated ' + name);
}

const settle = () => new Promise(resolve => setImmediate(resolve));

function load(replies) {
    const seen = { invoked: [], toasts: [], copied: [], saved: [], sheets: [] };
    const document = { activeElement: null };
    function element(tag) {
        const el = {
            tagName: tag.toUpperCase(),
            children: [],
            listeners: {},
            className: '',
            textContent: '',
            hidden: false,
            checked: false,
            disabled: false,
            attributes: {},
            setAttribute(name, value) { this.attributes[name] = String(value); },
            closest() { return null; },
            appendChild(child) { this.children.push(child); return child; },
            addEventListener(type, fn) { (this.listeners[type] = this.listeners[type] || []).push(fn); },
            fire(type, event) { (this.listeners[type] || []).forEach(fn => fn(event || { target: this })); },
            focus() { document.activeElement = this; },
            querySelectorAll() { return []; }
        };
        Object.defineProperty(el, 'innerHTML', {
            set() { throw new Error('log text must never be parsed as HTML'); }
        });
        return el;
    }
    const nodes = {};
    for (const id of ['row', 'toggle', 'view']) nodes[id] = element(id === 'row' ? 'div' : 'input');
    nodes.row.hidden = true;
    document.getElementById = id => nodes[{
        'settings-diagnostic-log-row': 'row',
        'settings-diagnostic-log-toggle': 'toggle',
        'settings-diagnostic-log-view': 'view'
    }[id]] || null;
    document.createElement = element;
    const context = {
        console,
        document,
        TextEncoder,
        Date,
        showToast(...args) { seen.toasts.push(args); },
        saveBytesToUserFile(bytes, name, type) {
            seen.saved.push({ text: new TextDecoder().decode(bytes), name, type });
            return Promise.resolve();
        },
        _rsBuildSheet(opts) {
            const sheet = {
                opts,
                overlay: element('div'),
                sheet: element('div'),
                body: element('div'),
                footer: element('div'),
                presented: false,
                dismissed: false,
                present() { this.presented = true; },
                dismiss() { this.dismissed = true; }
            };
            seen.sheets.push(sheet);
            return sheet;
        },
        RS: {
            gestures: { attachDragDismiss() {} },
            copyText(text) {
                seen.copied.push(text);
                return Promise.resolve(true);
            },
            invoke(name, args) {
                seen.invoked.push(args === undefined ? [name] : [name, JSON.parse(JSON.stringify(args))]);
                const reply = (replies[name] || []).shift();
                return reply instanceof Error ? Promise.reject(reply) : Promise.resolve(reply);
            }
        }
    };
    vm.runInNewContext([
        'var _settingsDiagnosticLogBound = false;',
        'var _settingsDiagnosticLogBusy = false;',
        'var _settingsDiagnosticLogEnabled = false;',
        functionSource('_settingsSyncSwitch'),
        functionSource('syncDiagnosticLogToggleState'),
        functionSource('adoptDiagnosticLog'),
        functionSource('saveDiagnosticLogEnabled'),
        functionSource('diagnosticLogFileName'),
        'var DIAGNOSTIC_LOG_PROCESSES = ' + settings.split('var DIAGNOSTIC_LOG_PROCESSES = ')[1].split('};')[0] + '};',
        functionSource('diagnosticBundleText'),
        functionSource('saveDiagnosticBundle'),
        functionSource('showDiagnosticLog'),
        functionSource('initDiagnosticLogToggle')
    ].join('\n'), context, { filename: 'settings.js' });
    return { context, seen, nodes };
}

function choose(h, value) {
    h.nodes.toggle.checked = value === 'on';
    h.nodes.toggle.fire('change');
}

const buttons = sheet => sheet.footer.children.map(button => button.textContent);

(async () => {
    // The row starts hidden and stays hidden where the host keeps no log.
    assert.match(read('index.html'), /id="settings-diagnostic-log-row" hidden>/);
    assert.match(read('index.html'), /role="switch" id="settings-diagnostic-log-toggle"/, 'the kit switch');
    assert.match(read('static/css/10-network-settings.css'), /#view-settings \[hidden\][^{]*\{ display: none !important; \}/,
        'a hidden settings row must not be shown by its own display rule');
    assert.match(read('static/js/nav.js'), /settings: function\(\) \{[^}]*initDiagnosticLogToggle\(\);/,
        'opening Settings reads the log state');
    let h = load({ api_diagnostic_log: [{ enabled: false, available: false }] });
    h.context.initDiagnosticLogToggle();
    await settle();
    assert.equal(h.nodes.row.hidden, true, 'no log here, no row');

    // Shown and set from the host.
    h = load({
        api_diagnostic_log: [{ enabled: false, available: true }],
        set_diagnostic_log: [{ enabled: true, available: true }, new Error('The diagnostic log could not be opened')]
    });
    h.context.initDiagnosticLogToggle();
    await settle();
    assert.equal(h.nodes.row.hidden, false);
    assert.equal(h.nodes.toggle.checked, false);

    choose(h, 'on');
    assert.equal(h.nodes.toggle.disabled, true, 'one change at a time');
    await settle();
    assert.deepEqual(h.seen.invoked.at(-1), ['set_diagnostic_log', { enabled: true }]);
    assert.equal(h.nodes.toggle.checked, true);
    assert.equal(h.nodes.toggle.disabled, false);

    // A refused change goes back, with the host's reason.
    choose(h, 'off');
    await settle();
    assert.equal(h.nodes.toggle.checked, true, 'still on, as the host has it');
    assert.deepEqual(h.seen.toasts.at(-1), ['The diagnostic log could not be opened', 'toast-error', 4000]);

    // The viewer shows the tail as text, with Copy and Save.
    const text = '2026-10-22T10:00:00Z INFO ratspeak_host: <img src=x onerror=alert(1)>\nnext line\n';
    h = load({
        api_diagnostic_log: [{ enabled: true, available: true }],
        api_diagnostic_log_tail: [{ text }, { text: '' }, new Error('The diagnostic log could not be read')],
        api_diagnostic_bundle: [{ parts: [
            { process: 'host', text },
            { process: 'messenger', text: 'INFO ratspeak_lib: alert posted' },
            { process: 'network', text: '' },
            { process: 'core-tui', text: 'INFO ratspeak_core_tui: attached\n' }
        ] }, { parts: [] }]
    });
    h.context.initDiagnosticLogToggle();
    await settle();
    h.nodes.view.fire('click');
    await settle();
    let sheet = h.seen.sheets[0];
    assert.equal(sheet.opts.title, 'Diagnostic log');
    assert(sheet.presented);
    const shown = sheet.body.children[0];
    assert.equal(shown.tagName, 'PRE');
    assert.equal(shown.textContent, text);
    assert.deepEqual(buttons(sheet), ['Copy', 'Save…', 'Close']);

    sheet.footer.children[0].fire('click');
    await settle();
    assert.deepEqual(h.seen.copied, [text]);
    assert.deepEqual(h.seen.toasts.at(-1), ['Log copied', 'toast-success', 3000]);

    // Save: one file with every process's log under its app's name, the host's first.
    sheet.footer.children[1].fire('click');
    await settle();
    assert.deepEqual(h.seen.invoked.at(-1), ['api_diagnostic_bundle']);
    assert.equal(h.seen.saved.length, 1);
    assert.equal(h.seen.saved[0].text,
        '== Ratspeak Core Host ==\n' + text + '\n' +
        '== Ratspeak ==\nINFO ratspeak_lib: alert posted\n\n' +
        '== Ratspeak Core in the terminal ==\nINFO ratspeak_core_tui: attached\n');
    assert.equal(h.seen.saved[0].type, 'text/plain');
    assert.match(h.seen.saved[0].name, /^ratspeak-logs-\d{4}-\d{2}-\d{2}-\d{4}\.txt$/);

    sheet.footer.children[2].fire('click');
    assert(sheet.dismissed);

    // An empty log says how to fill it and offers nothing to copy, but Save still gathers the others.
    h.nodes.view.fire('click');
    await settle();
    sheet = h.seen.sheets[1];
    assert.match(sheet.body.children[0].textContent, /Reproduce the problem/);
    assert.deepEqual(buttons(sheet), ['Save…', 'Close']);
    sheet.footer.children[0].fire('click');
    await settle();
    assert.equal(h.seen.saved.length, 1, 'nothing at all to save');
    assert.deepEqual(h.seen.toasts.at(-1), ['No logs to save yet', 'toast-info', 3000]);

    // A failed read says so, without a sheet.
    h.nodes.view.fire('click');
    await settle();
    assert.equal(h.seen.sheets.length, 2);
    assert.deepEqual(h.seen.toasts.at(-1), ['The diagnostic log could not be read', 'toast-error', 4000]);

    console.log('Diagnostic log tests passed');
})().catch(error => {
    console.error(error);
    process.exit(1);
});
