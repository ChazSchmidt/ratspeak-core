#!/usr/bin/env node
// Settings › About: Ratspeak Core checks its own repo's latest release, whose
// tag is v<version>, says the result on its update row, and offers the website
// first with GitHub as the other choice. A failed check points to the website.
'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const dashboard = path.join(__dirname, '..', '..', 'dashboard');
const source = fs.readFileSync(path.join(dashboard, 'static', 'js', 'settings.js'), 'utf8');

function functionSource(name) {
    const start = source.indexOf('function ' + name + '(');
    assert.notEqual(start, -1, name + ' must exist');
    let depth = 0;
    for (let index = source.indexOf('{', start); index < source.length; index++) {
        if (source[index] === '{') depth++;
        if (source[index] === '}' && --depth === 0) return source.slice(start, index + 1);
    }
    throw new Error('unterminated ' + name);
}

function varSource(name) {
    const match = source.match(new RegExp('^var ' + name + ' = .*;$', 'm'));
    assert(match, name + ' must exist');
    return match[0];
}

function element(tag) {
    return {
        tagName: (tag || 'div').toUpperCase(),
        children: [],
        listeners: {},
        attributes: {},
        className: '',
        classList: { add() {}, toggle() {} },
        textContent: '',
        title: '',
        hidden: false,
        disabled: false,
        appendChild(child) { this.children.push(child); return child; },
        setAttribute(name, value) { this.attributes[name] = String(value); },
        removeAttribute(name) { delete this.attributes[name]; },
        addEventListener(type, fn) { (this.listeners[type] = this.listeners[type] || []).push(fn); },
        fire(type, event) { (this.listeners[type] || []).forEach(fn => fn(event || { target: this })); },
        focus() {},
        querySelectorAll() { return []; },
        set innerHTML(value) { this._html = value; },
        get innerHTML() { return this._html || ''; }
    };
}

const settle = () => new Promise(resolve => setImmediate(resolve));

function load({ latest = 'v1.2.0', notes = '- Faster joins', fetchFails = false, status = 200, ios = false } = {}) {
    const seen = { fetched: [], opened: [], sheets: [], stored: {} };
    const nodes = { label: element('span'), btn: element('button'), desc: element('span'), group: { hidden: false } };
    nodes.row = { closest: () => nodes.group };
    const context = {
        isIOS: () => ios,
        rsConfirm: options => { seen.asked = (seen.asked || []).concat(options.title); return Promise.resolve(false); },
        console,
        Date,
        setTimeout,
        clearTimeout,
        AbortController,
        _settingsVersionValue: '1.0.0',
        _settingsUpdateCheckInFlight: false,
        _settingsUpdateState: 'idle',
        _settingsUpdateRelease: null,
        _settingsUpdateReason: '',
        _settingsLastChecked: 0,
        localStorage: {
            getItem: key => (key in seen.stored ? seen.stored[key] : null),
            setItem: (key, value) => { seen.stored[key] = String(value); }
        },
        fetch(url) {
            seen.fetched.push(url);
            if (fetchFails) return Promise.reject(new Error('offline'));
            return Promise.resolve({
                ok: status === 200,
                status,
                json: () => Promise.resolve({ tag_name: latest, body: '## ' + latest + '\n\n' + notes, published_at: '2026-11-01T00:00:00Z' })
            });
        },
        document: {
            getElementById: id => ({ 'settings-update-label': nodes.label, 'settings-update-btn': nodes.btn, 'settings-update-desc': nodes.desc, 'settings-update-row': nodes.row })[id] || null,
            createElement: element,
            createTextNode: text => ({ textContent: text })
        },
        showToast() {},
        _rsBuildSheet(opts, onClose) {
            const sheet = { opts, overlay: element(), sheet: element(), body: element(), footer: element(), present() {},
                dismiss(value) { this.dismissed = true; if (onClose) onClose(value); } };
            seen.sheets.push(sheet);
            return sheet;
        },
        RS: {
            gestures: { attachDragDismiss() {} },
            ui: { prefersKeyboardFocus: () => false },
            openExternalUrl(url) { seen.opened.push(url); return Promise.resolve(true); }
        },
        window: { RS: { diag() {} } }
    };
    vm.runInNewContext([
        varSource('RATSPEAK_RELEASE_LATEST_URL'),
        varSource('RATSPEAK_DOWNLOAD_URL'),
        varSource('RATSPEAK_RELEASES_URL'),
        varSource('RATSPEAK_RELEASE_TAG_RE'),
        varSource('RATSPEAK_CORE_TAG_RE'),
        varSource('SETTINGS_UPDATE_CHECKED_KEY'),
        functionSource('_settingsNormalizeVersion'),
        functionSource('_settingsVersionParts'),
        functionSource('_settingsVersionSuffixRank'),
        functionSource('_settingsComparePrerelease'),
        functionSource('_settingsCompareVersions'),
        functionSource('_settingsLastCheckedText'),
        functionSource('_settingsUpdatesOffered'),
        functionSource('renderSettingsUpdateRow'),
        functionSource('promptRatspeakUpdateCheck'),
        functionSource('_settingsSetUpdateState'),
        functionSource('_settingsRecordUpdateCheck'),
        functionSource('_settingsFocusUpdateButton'),
        functionSource('_settingsUpdateError'),
        functionSource('_settingsLatestRelease'),
        functionSource('_settingsReleaseNotesBody'),
        functionSource('_settingsReleaseUrl'),
        functionSource('_settingsElement'),
        functionSource('_settingsRenderReleaseNotes'),
        functionSource('_settingsShowUpdateAvailable'),
        functionSource('_settingsUpdateFailureReason'),
        functionSource('checkRatspeakUpdate')
    ].join('\n'), context, { filename: 'settings.js' });
    return { context, seen, nodes };
}

// Version order: a pre-release sorts below its release, identifiers numerically where they are
// numbers, and the legacy letter suffix (no hyphen) still sorts above its release.
{
    const ctx = {};
    vm.runInNewContext(['_settingsNormalizeVersion', '_settingsVersionParts', '_settingsVersionSuffixRank',
        '_settingsComparePrerelease', '_settingsCompareVersions'].map(functionSource).join('\n'), ctx);
    const ascending = [
        ['1.0.34', '1.0.34a'], ['1.0.34a', '1.0.34b'], ['1.0.34z', '1.0.35'],
        ['1.0.1-beta', '1.0.1'], ['1.0.0', '1.0.1-beta'],
        ['2.0.0-rc.1', '2.0.0'], ['2.0.0-rc1', '2.0.0-rc2'], ['2.0.0-rc2', '2.0.0'],
        ['2.0.0-rc.2', '2.0.0-rc.10'], ['2.0.0-rc2', '2.0.0-rc10'],
        ['1.0.0-alpha', '1.0.0-alpha.1'], ['1.0.0-alpha.1', '1.0.0-alpha.beta'], ['1.0.0-alpha.beta', '1.0.0-beta'],
        ['1.0.0-beta', '1.0.0-beta.2'], ['1.0.0-beta.2', '1.0.0-beta.11'], ['1.0.0-beta.11', '1.0.0-rc.1'],
        ['1.0.0-1', '1.0.0-alpha'], ['1.9.9', '2.0.0-rc.1']
    ];
    for (const [low, high] of ascending) {
        assert.equal(ctx._settingsCompareVersions(low, high), -1, low + ' < ' + high);
        assert.equal(ctx._settingsCompareVersions(high, low), 1, high + ' > ' + low);
    }
    for (const [a, b] of [['2.0.0', 'v2.0.0'], ['1.0.34a', 'Ratspeak 1.0.34a'], ['2.0.0-rc.1', 'v2.0.0-rc.1+build.5'], ['2.0', '2.0.0']]) {
        assert.equal(ctx._settingsCompareVersions(a, b), 0, a + ' == ' + b);
    }
}

const footer = sheet => sheet.footer.children.filter(child => child.tagName === 'BUTTON');

(async () => {
    // An update: the row says which version, and the sheet offers the website first.
    let h = load();
    await h.context.checkRatspeakUpdate('1.0.0');
    assert.deepEqual(h.seen.fetched, ['https://api.github.com/repos/ratspeak/ratspeak-core/releases/latest'],
        'Ratspeak Core checks its own releases');
    assert.equal(h.context._settingsUpdateState, 'update');
    assert.equal(h.nodes.label.textContent, 'Version 1.2.0 is available');
    assert.equal(h.nodes.btn.textContent, 'Update');
    assert.ok(h.seen.stored.ratspeak_core_update_last_checked, 'the check is recorded for this app');

    h.context._settingsShowUpdateAvailable(h.context._settingsUpdateRelease, '1.0.0');
    const sheet = h.seen.sheets[0];
    assert.equal(sheet.body.children[0].children[0].textContent, 'Ratspeak Core 1.2.0');
    assert.deepEqual(footer(sheet).map(button => button.textContent), ['View on GitHub', 'Download']);
    footer(sheet)[1].fire('click');
    await settle();
    assert.deepEqual(h.seen.opened, ['https://ratspeak.org/download.html#desktop'], 'Download opens the website');
    footer(sheet)[0].fire('click');
    await settle();
    assert.equal(h.seen.opened[1], 'https://github.com/ratspeak/ratspeak-core/releases/tag/v1.2.0',
        'GitHub opens this release, built from the constants and the validated tag');

    // The tag decides, never a version the notes name.
    h = load({ latest: 'v1.0.0', notes: 'With Ratspeak Core 1.2.0 and Ratspeak 2.1.0.' });
    await h.context.checkRatspeakUpdate('1.0.0');
    assert.equal(h.context._settingsUpdateState, 'current');
    h = load({ latest: 'v1.0.1-beta' });
    await h.context.checkRatspeakUpdate('1.0.0');
    assert.equal(h.context._settingsUpdateState, 'update');
    assert.equal(h.nodes.label.textContent, 'Version 1.0.1-beta is available');
    // A tag that is not v<version> is not a Ratspeak Core release: the check fails, offering nothing.
    for (const latest of ['ratspeak-core-v1.2.0', 'v1.2', '1.2.0', 'v1.2.0 ']) {
        h = load({ latest });
        await h.context.checkRatspeakUpdate('1.0.0');
        assert.equal(h.context._settingsUpdateState, 'failed', latest);
        assert.equal(h.context._settingsUpdateRelease, null, latest);
    }

    // Up to date: the row says so, with no dialog.
    h = load({ latest: 'v1.0.0' });
    await h.context.checkRatspeakUpdate('1.0.0');
    assert.equal(h.context._settingsUpdateState, 'current');
    assert.equal(h.nodes.label.textContent, 'You’re up to date.');
    assert.equal(h.nodes.btn.hidden, true);
    assert.equal(h.seen.sheets.length, 0);

    // A failed check says why and points to the website.
    for (const opts of [{ fetchFails: true }, { status: 429 }]) {
        h = load(opts);
        await h.context.checkRatspeakUpdate('1.0.0');
        assert.equal(h.context._settingsUpdateState, 'failed');
        assert.equal(h.nodes.label.textContent, 'Couldn’t check for updates');
        assert.equal(h.nodes.btn.textContent, 'Try again');
        assert.equal(h.nodes.desc.hidden, false);
        assert.match(h.nodes.desc.textContent, /ratspeak\.org/, 'a failed check points to the website');
    }

    // No version of its own: nothing is fetched.
    h = load();
    await h.context.checkRatspeakUpdate('');
    h.context._settingsVersionValue = '';
    await h.context.checkRatspeakUpdate('');
    assert.equal(h.context._settingsUpdateState, 'failed');
    assert.match(h.context._settingsUpdateReason, /Ratspeak Core couldn't read its own version/);

    assert(source.includes("RS.invoke('app_info')"), 'About shows this app’s own version');

    // iPhone and iPad update from the App Store: no row, no check, no download link (App Review 2.4.5, 2.5.2).
    for (const ios of [true, false]) {
        h = load({ ios });
        h.context.renderSettingsUpdateRow();
        h.context.promptRatspeakUpdateCheck('1.0.0');
        assert.equal(h.nodes.group.hidden, ios, 'the update row shows everywhere but iOS');
        assert.deepEqual(h.seen.asked || [], ios ? [] : ['Check for updates?']);
    }
    console.log('Update check tests passed');
})().catch(error => {
    console.error(error);
    process.exit(1);
});
