#!/usr/bin/env node
// Hosting over index.html's own markup and fixtures/mini_dom.js: a page per service as in Settings,
// the open service's title alone in the header, each list row's status, Phone access only where
// it is offered, and a phone's list and Back.
'use strict';

const assert = require('assert');
const fs = require('fs');
const path = require('path');
const vm = require('vm');
const { createDocument } = require('./fixtures/mini_dom');

const root = path.join(__dirname, '..', '..', 'dashboard');
const html = fs.readFileSync(path.join(root, 'index.html'), 'utf8');
const view = html.slice(html.indexOf('<div class="view" id="view-hosting">'), html.indexOf('<div class="view" id="view-activity">'));
const source = fs.readFileSync(path.join(root, 'static', 'js', 'hosting.js'), 'utf8');

function page(opts) {
    opts = opts || {};
    const doc = createDocument('<html><body>' + view + '</body></html>');
    const stored = Object.assign({}, opts.stored || {});
    const context = {
        console, setTimeout, requestAnimationFrame: fn => fn(),
        document: doc,
        localStorage: { getItem: k => (k in stored ? stored[k] : null), setItem: (k, v) => { stored[k] = String(v); } },
        propagationStatus: opts.inbox || {},
        activeIdentity: () => opts.identity || null
    };
    context.window = context;
    context.matchMedia = () => ({ matches: !!opts.phone });
    context.RS = { networkView: { serversSummary: () => opts.servers || { total: 0, up: 0, on: 0 } } };
    doc.documentElement.dataset = doc.documentElement.dataset || {};
    if (opts.hub) doc.documentElement.dataset.channelHosting = 'on';
    vm.createContext(context);
    vm.runInContext(source, context, { filename: 'hosting.js' });
    const $ = sel => doc.querySelector(sel);
    const status = key => doc.querySelector('#hosting-section-nav [data-hosting-status="' + key + '"]').textContent;
    return { doc, $, status, stored, RS: context.RS };
}

const checks = [];
const check = (name, fn) => checks.push({ name, fn });

check('opens on Servers, with only its title in the header', () => {
    const p = page();
    assert(p.$('#hosting-panel-servers').classList.contains('settings-panel-selected'));
    assert.equal(p.$('#hosting-detail-title').textContent, 'Servers');
    assert.equal(p.$('#hosting-detail-desc'), null, 'a page does not describe itself');
    assert(!p.doc.querySelector('[data-hosting-desc]') && !p.doc.querySelector('.hosting-desc'));
    assert.equal(p.$('#hosting-section-nav [data-hosting-panel="hosting-panel-servers"]').getAttribute('aria-current'), 'page');
});

check('a row opens its service, and the choice is kept', () => {
    const p = page();
    p.$('#hosting-section-nav [data-hosting-panel="hosting-panel-hub"]').click();
    assert(p.$('#hosting-panel-hub').classList.contains('settings-panel-selected'));
    assert(!p.$('#hosting-panel-servers').classList.contains('settings-panel-selected'));
    assert.equal(p.$('#hosting-detail-title').textContent, 'Channel hub');
    assert.equal(p.stored.ratspeak_hosting_section, 'hosting-panel-hub');
    assert(p.$('#hosting-panel-hub #settings-channel-hosting-toggle'), 'the hub panel holds channel hosting\'s switch');
    const again = page({ stored: { ratspeak_hosting_section: 'hosting-panel-inbox' } });
    assert.equal(again.$('#hosting-detail-title').textContent, 'Offline Inbox');
});

check('each row says how its service is', () => {
    const idle = page();
    assert.equal(idle.status('servers'), 'None yet');
    assert.equal(idle.status('hub'), 'Off');
    assert.equal(idle.status('inbox'), 'Off');
    const busy = page({ servers: { total: 2, up: 1, on: 2 }, hub: true, inbox: { hosting_requested: true, hosting_enabled: true } });
    assert.equal(busy.status('servers'), '1 running');
    assert.equal(busy.status('hub'), 'On');
    assert.equal(busy.status('inbox'), 'On');
    assert.equal(busy.$('#hosting-section-nav [data-hosting-panel="hosting-panel-servers"] .ui-dot').className, 'ui-dot ui-dot--online');
    assert.equal(page({ servers: { total: 1, up: 0, on: 1 } }).status('servers'), 'Starting');
    assert.equal(page({ inbox: { hosting_requested: true } }).status('inbox'), 'Not ready');
    assert.equal(page({ identity: { is_hardware: true } }).status('inbox'), 'Not available');
});

check('Phone access shows only where it is offered, and says whether it is on', () => {
    const p = page({ stored: { ratspeak_hosting_section: 'hosting-panel-phone' } });
    assert.equal(p.$('#hosting-panel-phone').hidden, true, 'nothing to offer: no panel');
    assert.equal(p.$('#hosting-section-nav [data-hosting-panel="hosting-panel-phone"]').hidden, true, 'and no row');
    assert.equal(p.$('#hosting-detail-title').textContent, 'Servers', 'a kept choice that is gone falls back');
    const holder = p.$('#hosting-share-body');
    holder.innerHTML = '<input type="checkbox" id="share-device-toggle">';
    holder.hidden = false;
    p.$('#share-device-toggle').checked = true;
    p.RS.hosting.refresh();
    assert.equal(p.$('#hosting-panel-phone').hidden, false);
    assert.equal(p.$('#hosting-section-nav [data-hosting-panel="hosting-panel-phone"]').hidden, false);
    assert.equal(p.status('phone'), 'On');
});

check('a phone lists the services; a row opens one, and Back returns to the list', () => {
    const p = page({ phone: true });
    const detail = p.$('#view-hosting .settings-detail-pane'), list = p.$('#view-hosting .settings-nav-pane');
    assert(!detail.classList.contains('is-open'), 'the list first');
    p.$('#view-hosting .settings-index [data-hosting-panel="hosting-panel-inbox"]').click();
    assert(detail.classList.contains('is-open') && list.classList.contains('is-covered'));
    assert.equal(p.$('#hosting-mobile-title').textContent, 'Offline Inbox');
    assert.equal(p.RS.hosting.detailActive(), true, 'Back closes it before leaving Hosting (nav.js)');
    p.$('#hosting-mobile-back-btn').click();
    assert(!detail.classList.contains('is-open') && !list.classList.contains('is-covered'));
    const nav = fs.readFileSync(path.join(root, 'static', 'js', 'nav.js'), 'utf8');
    assert(nav.includes("    hosting: {\n        pane: '#view-hosting .settings-detail-pane',"));
});

(async () => {
    let failed = 0;
    for (const { name, fn } of checks) {
        try { await fn(); } catch (e) { failed++; console.error('FAIL ' + name + '\n  ' + String(e && e.message).split('\n')[0]); }
    }
    if (failed) { console.error(failed + ' of ' + checks.length + ' Hosting checks failed'); process.exit(1); }
    console.log('Hosting checks passed (' + checks.length + ')');
})();
