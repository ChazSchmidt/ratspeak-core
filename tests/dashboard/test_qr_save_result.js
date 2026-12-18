#!/usr/bin/env node
// A desktop QR save says "saved" only when the file was written: a cancelled
// dialog says nothing and a failed save says so.
'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const js = path.join(__dirname, '..', '..', 'dashboard', 'static', 'js');
const identitySource = fs.readFileSync(path.join(js, 'identity.js'), 'utf8');
const contactSource = fs.readFileSync(path.join(js, 'contact_card.js'), 'utf8');

function functionSource(source, name) {
    const start = source.indexOf('function ' + name + '(');
    assert.notEqual(start, -1, name + ' must exist');
    let depth = 0;
    for (let index = source.indexOf('{', start); index < source.length; index++) {
        if (source[index] === '{') depth++;
        if (source[index] === '}' && --depth === 0) return source.slice(start, index + 1);
    }
    throw new Error('unterminated ' + name);
}

function load() {
    const seen = { toasts: [], handlers: [] };
    const context = {
        setTimeout(callback, ms) {
            const timer = setTimeout(callback, ms);
            timer.unref();
            return timer;
        },
        clearTimeout,
        Promise,
        Uint8Array,
        Blob: function Blob() {},
        URL: { createObjectURL: () => 'blob:tauri://localhost/1', revokeObjectURL() {} },
        document: {
            createElement: () => ({ style: {}, click() {}, remove() {} }),
            body: { appendChild() {} }
        },
        navigator: {},
        hasAndroidIdentityDocumentBridge: () => false,
        hasAndroidIdentityExportBridge: () => false,
        isTauriDesktop: () => true,
        isTauriMobile: () => false,
        showToast(...args) { seen.toasts.push(args); },
        window: {},
        RS: {
            listen(name, handler) {
                seen.handlers.push(handler);
                return Promise.resolve(() => {});
            }
        }
    };
    context.window.RS = context.RS;
    vm.runInNewContext([
        functionSource(identitySource, 'desktopDownloadResult'),
        functionSource(identitySource, 'hasIOSFileExport'),
        functionSource(identitySource, 'saveBytesToUserFile'),
        functionSource(contactSource, 'saveQrBlob'),
        functionSource(contactSource, 'announceQrSave')
    ].join('\n'), context, { filename: 'qr-save.js' });
    return { context, seen };
}

const settle = () => new Promise(resolve => setImmediate(resolve));
const blob = { arrayBuffer: () => Promise.resolve(new ArrayBuffer(1)) };

async function saveEndingWith(status) {
    const h = load();
    const saving = h.context.saveQrBlob(blob, 'card.png').then(h.context.announceQrSave);
    await settle();
    h.seen.handlers[0]({ url: 'blob:tauri://localhost/1', status });
    return { saving, toasts: h.seen.toasts };
}

(async () => {
    let run = await saveEndingWith('saved');
    await run.saving;
    assert.deepEqual(run.toasts, [['QR image saved', 'toast-success', 2500]]);

    run = await saveEndingWith('cancelled');
    await run.saving;
    assert.deepEqual(run.toasts, [], 'a cancelled dialog says nothing');

    run = await saveEndingWith('failed');
    await assert.rejects(run.saving, /Couldn't save the QR image/);
    assert.deepEqual(run.toasts, [], 'a failed save never says it saved');

    const h = load();
    h.context.announceQrSave('share');
    h.context.announceQrSave('share_sheet');
    assert.deepEqual(h.seen.toasts, [['QR code shared', 'toast-success', 2500]]);

    const share = functionSource(contactSource, 'showIdentityShareScreen');
    assert(share.includes('.then(announceQrSave)'), 'the contact card announces through announceQrSave');
    assert(contactSource.includes('announceSave: announceQrSave'), 'other sheets announce the same way');

    console.log('qr save result: ok');
})().catch(error => {
    console.error(error);
    process.exit(1);
});
