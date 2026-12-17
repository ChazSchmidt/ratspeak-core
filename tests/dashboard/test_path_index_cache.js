#!/usr/bin/env node
'use strict';

// The path index cache: read on attach, one read at a time, a delta only on its
// base, no read while the window is hidden (the host sends no deltas then), an
// identity switch drops the old routes, and the capped path_table still fills
// in until the index is read.

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const js = path.join(__dirname, '..', '..', 'dashboard', 'static', 'js');
const read = name => fs.readFileSync(path.join(js, name), 'utf8');
const events = read('tauri_events.js');
const settle = () => new Promise(resolve => setImmediate(resolve));

const bootstrap = events.slice(events.indexOf('function _rsLoadIdentityViews'), events.indexOf('if (document.readyState'));
assert(bootstrap.includes('PeersCache.refreshPathIndex()'), 'the bootstrap reads the path index');

const reads = [];
const visibility = {};
const doc = {
    hidden: false,
    addEventListener(name, fn) { visibility[name] = fn; }
};
const context = {
    window: { RS: { diag() {} }, addEventListener() {} },
    document: doc,
    setInterval() { return 1; },
    Date,
    console,
    lastStats: null,
};
context.RS = {
    kit: { time: { lastHeard: () => '' }, mark: () => '' },
    invoke(name) {
        assert.equal(name, 'get_path_index');
        return new Promise(resolve => reads.push(resolve));
    }
};
vm.createContext(context);
vm.runInContext(read('peers_cache.js') + '\nthis.PeersCache = PeersCache;', context);
const cache = context.PeersCache;
const hash = 'ab'.repeat(16);
const other = 'cd'.repeat(16);
const entry = hops => ({ hops, via: null, expires: 1, timestamp: Date.now() / 1000, interface: 'TCP' });
const hopsOf = h => cache.enriched().find(row => row.hash === h).hops;

(async function() {
    cache.replace([hash, other].map(h => ({ hash: h, display_name: 'Peer ' + h.slice(0, 2), services: ['lxmf.delivery'], last_seen: Date.now() / 1000 })));

    // Until the index is read, the capped path_table fills in the routes.
    context.lastStats = { path_table: [Object.assign({ hash: hash }, entry(3))] };
    assert.equal(hopsOf(hash), 3, 'path_table stands in before the index is read');

    cache.refreshPathIndex();
    cache.refreshPathIndex();
    assert.equal(reads.length, 1, 'one read in flight');
    reads.shift()({ revision: 10, entries: { [hash]: entry(2) } });
    await settle();
    assert.equal(hopsOf(hash), 2, 'the index wins once read');

    cache.applyPathIndexDelta({ base: 10, revision: 11, upsert: { [other]: entry(1) }, remove: [] });
    assert.equal(reads.length, 0, 'a delta on its base applies without a read');
    assert.equal(hopsOf(other), 1);
    cache.syncPathIndex(11);
    assert.equal(reads.length, 0, 'stats at the same revision need no read');

    // Hidden: the tray window gets no deltas, so it only goes stale.
    doc.hidden = true;
    cache.applyPathIndexDelta({ base: 99, revision: 100, upsert: { [hash]: entry(4) }, remove: [] });
    assert.equal(reads.length, 0, 'a delta on another base marks a hidden window stale without a read');
    cache.syncPathIndex(101);
    cache.syncPathIndex(102);
    assert.equal(reads.length, 0, 'no read on any revision while hidden');
    doc.hidden = false;
    visibility.visibilitychange();
    assert.equal(reads.length, 1, 'shown again, it reads the index once');
    reads.shift()({ revision: 102, entries: { [hash]: entry(5) } });
    await settle();
    assert.equal(hopsOf(hash), 5);
    visibility.visibilitychange();
    assert.equal(reads.length, 0, 'an index read once stays until it goes stale');

    cache.applyPathIndexDelta({ base: 7, revision: 8, upsert: {}, remove: [] });
    assert.equal(reads.length, 1, 'a delta on a stale base reads the index again');
    reads.shift()({ revision: 103, entries: { [hash]: entry(5) } });
    await settle();

    // An identity switch drops the old routes and their revision.
    cache.clear();
    context.lastStats = null;
    cache.replace([{ hash: hash, display_name: 'Peer', services: ['lxmf.delivery'], last_seen: Date.now() / 1000 }]);
    assert.equal(hopsOf(hash), null, 'no route survives clear()');
    cache.applyPathIndexDelta({ base: 103, revision: 104, upsert: { [hash]: entry(1) }, remove: [] });
    assert.equal(reads.length, 1, 'a delta after clear() needs a fresh read');
    reads.shift()({ revision: 104, entries: {} });
    await settle();
    assert.equal(hopsOf(hash), null);

    console.log('Path index cache tests passed');
})().catch(err => { console.error(err); process.exit(1); });
