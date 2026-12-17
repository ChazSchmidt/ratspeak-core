#!/usr/bin/env node
// A drive that cannot lock the profile to one host is named at startup, beside
// the storage warning, and nothing is shown when the lock holds.
'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const js = path.join(__dirname, '..', '..', 'dashboard', 'static', 'js');
const events = fs.readFileSync(path.join(js, 'tauri_events.js'), 'utf8');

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

async function toasts(progress) {
    const shown = [];
    const context = {
        console,
        announceCache: null,
        RS: {
            invoke(name) {
                return Promise.resolve(name === 'api_startup_progress' ? progress : []);
            }
        },
        showToast(message, kind) { shown.push([message, kind]); },
        loadIdentities() {}
    };
    vm.runInNewContext(functionSource(events, '_rsBootstrapOnLoad') + '\n' +
        functionSource(events, '_rsLoadIdentityViews') + '\n_rsBootstrapOnLoad();',
        context, { filename: 'tauri_events.js' });
    await new Promise(resolve => setImmediate(resolve));
    return shown;
}

(async () => {
    const warning = "This drive can't lock Ratspeak's data.";
    assert.deepEqual(
        await toasts({ stage: 'ready', profile_lock_warning: warning }),
        [[warning, 'toast-warning']]
    );
    assert.deepEqual(await toasts({ stage: 'ready', profile_lock_warning: null }), []);
    console.log('profile lock warning: ok');
})().catch(error => {
    console.error(error);
    process.exit(1);
});
