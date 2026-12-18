#!/usr/bin/env node
// The network data move: Ratspeak Core shows its progress on a full-window card,
// a stopped move offers Try again and Continue without old data, and the status is
// read again when the host comes up, so a move that fails early still shows.
'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const dashboard = path.join(__dirname, '..', '..', 'dashboard');
const source = fs.readFileSync(path.join(dashboard, 'static/js/migration.js'), 'utf8');
const css = fs.readFileSync(path.join(dashboard, 'static/css/10-views.css'), 'utf8');

function context(rs) {
    const appended = [];
    const ctx = {
        escapeHtml: value => String(value).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/"/g, '&quot;'),
        document: {
            querySelector: selector => (selector === '#view-setup .solo-mark' ? { outerHTML: '<span class="solo-mark"></span>' } : null),
            createElement: () => ({ innerHTML: '', querySelector: () => null }),
            body: { appendChild: el => appended.push(el), classList: { add() {}, remove() {} } },
        },
        Intl, Promise, setTimeout, clearTimeout,
        RS: rs || {},
    };
    ctx.appended = appended;
    return ctx;
}

const model = context();
vm.runInNewContext(source.slice(0, source.indexOf('\n(function() {')), model, { filename: 'migration.js' });

const running = model.migrationModel({ state: 'running', phase: 'peers', done: 10, total: 40, fraction: 0.4, elapsed_ms: 2000 }, 0);
assert.equal(running.title, 'Finishing the update');
assert.match(running.lead, /^Ratspeak Core is moving its network data/);
assert.equal(running.pct, 40);

const failed = model.migrationModel({ state: 'failed', phase: 'keys', error: { code: 'no_permission', can_skip: true } }, 0.2);
assert.equal(failed.fraction, 0.2, 'the bar never moves back');
assert.equal(failed.lead, 'Ratspeak Core can’t save to its data folder. Your messages, contacts, and identity are safe.');

const markup = model._migrationMarkup(failed);
assert(markup.includes('<span class="solo-mark"></span>'), 'the card carries first run’s mark');
assert(/id="migration-retry">Try again</.test(markup), 'a stopped move can be tried again here');
assert(/id="migration-skip" aria-describedby="migration-skip-note">Continue without old data</.test(markup));
assert(!markup.includes('data-open-network-app'), 'Ratspeak Core hands the move to no other app');
const noSkip = model._migrationMarkup(model.migrationModel({ state: 'failed', phase: 'keys', error: { code: 'other', can_skip: false } }, 0));
assert(/id="migration-skip"[^>]* hidden>/.test(noSkip) && /id="migration-skip-note" hidden>/.test(noSkip),
    'Continue without old data is offered only when the host allows it');
const unsaid = model._migrationMarkup(model.migrationModel({ state: 'failed', phase: 'keys', error: { code: 'other' } }, 0));
assert(/id="migration-skip"[^>]* hidden>/.test(unsaid), 'a host that does not say so never offers it');
assert(model._migrationMarkup(running).includes('It keeps going if you close this window.'));
assert(/\.migration-screen \{ position: fixed; inset: 0;/.test(css), 'the card covers the window');

// Bootstrap: one read at load, and another each time the host link comes up.
(async function() {
    const reads = [];
    const listeners = {};
    let answer = () => Promise.reject(new Error('host not running'));
    const boot = context({
        invoke: command => { reads.push(command); return answer(); },
        listen: (event, fn) => { listeners[event] = fn; return Promise.resolve(() => {}); },
    });
    vm.runInNewContext(source, boot, { filename: 'migration.js' });
    const settle = () => new Promise(resolve => setImmediate(resolve));
    await settle();
    assert.deepEqual(reads, ['get_network_migration_status']);
    assert.equal(typeof listeners['network-migration'], 'function', 'progress events are followed');
    assert.equal(typeof listeners.host_state, 'function', 'the host link is followed');

    listeners.host_state({ state: 'stopped' });
    await settle();
    assert.equal(reads.length, 1, 'a stopped host is not asked');

    answer = () => Promise.resolve({ state: 'failed', phase: 'keys', error: { code: 'no_space', can_skip: true } });
    listeners.host_state({ state: 'ready' });
    await settle();
    assert.deepEqual(reads, ['get_network_migration_status', 'get_network_migration_status'], 'ready reads the status again');
    assert.equal(boot.appended.length, 1, 'a move that failed before the window saw it shows its card');
    assert(boot.appended[0].innerHTML.includes('id="migration-retry"'));

    listeners.host_state({ state: 'starting' });
    await settle();
    assert.equal(reads.length, 3, 'starting reads it too');

    console.log('migration card: ok');
})().catch(err => { console.error(err); process.exit(1); });
