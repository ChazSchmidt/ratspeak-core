#!/usr/bin/env node
// Settings › Appearance: Color mode in Light, Auto, Dark order, and one
// Theme row that opens the kit's menu (a sheet on a phone) with all ten families, Funhouse last, the current
// one checked and focused. Ratspeak Core shows only that group and Text size, and ignores the messenger's
// conversation background. The kit's additions: RS.kit.swatch, the contrast glyph, the menu's focus on its
// checked item, and the popover's align: 'end' and placement: 'below' or 'side'. Runs the real index.html panel,
// theme.js, ui_kit.js, and settings.js's appearance functions over fixtures/mini_dom.js.
'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { createDocument, Element } = require('./fixtures/mini_dom');

const root = path.join(__dirname, '..', '..');
const read = file => fs.readFileSync(path.join(root, file), 'utf8');
const index = read('dashboard/index.html');
const settings = read('dashboard/static/js/settings.js');
const themeSource = read('dashboard/static/js/theme.js');
const kitSource = read('dashboard/static/js/ui_kit.js');

const panel = name => {
    const start = index.indexOf('<div class="settings-panel" id="panel-settings-' + name + '"');
    assert.notEqual(start, -1, name);
    return index.slice(start, index.indexOf('\n\n<div class="settings-panel"', start));
};
function functionSource(name) {
    const start = settings.indexOf('function ' + name + '(');
    assert.notEqual(start, -1, name + ' must exist');
    let depth = 0;
    for (let i = settings.indexOf('{', start); i < settings.length; i++) {
        if (settings[i] === '{') depth++;
        if (settings[i] === '}' && --depth === 0) return settings.slice(start, i + 1);
    }
    throw new Error('unterminated ' + name);
}

// Laid-out sizes for the kit's placement: a 520 px panel, 200 px tall.
Object.defineProperty(Element.prototype, 'offsetHeight', { configurable: true, get() { return this.classList.contains('ui-pop') ? 200 : 20; } });
Object.defineProperty(Element.prototype, 'offsetWidth', { configurable: true, get() { return this.classList.contains('ui-pop') ? 520 : 100; } });

function page({ phone = false, refuse = null, html = panel('appearance') } = {}) {
    const timers = [];
    const doc = createDocument(html);
    const listeners = {};
    const seen = { invoked: [], toasts: [], pending: [] };
    const window = {
        innerWidth: phone ? 390 : 1280, innerHeight: 800,
        matchMedia: query => ({ matches: phone && /max-width/.test(query), addEventListener() {} }),
        addEventListener: (type, fn) => { (listeners[type] = listeners[type] || []).push(fn); },
        removeEventListener: (type, fn) => { listeners[type] = (listeners[type] || []).filter(f => f !== fn); },
        dispatchEvent: event => { (listeners[event.type] || []).slice().forEach(fn => fn(event)); return true; },
        CustomEvent: function(type, options) { this.type = type; this.detail = options && options.detail; }
    };
    window.window = window;
    const storage = {};
    const context = {
        window, document: doc, CustomEvent: window.CustomEvent,
        localStorage: { getItem: k => (k in storage ? storage[k] : null), setItem: (k, v) => { storage[k] = String(v); }, removeItem: k => { delete storage[k]; } },
        MutationObserver: function() { this.observe = () => {}; this.disconnect = () => {}; },
        setTimeout: (fn, ms) => { timers.push(fn); return timers.length; }, clearTimeout() {},
        showToast: (...args) => seen.toasts.push(args),
        Intl, Date, Math, console, Promise, JSON
    };
    vm.createContext(context);
    vm.runInContext(themeSource, context, { filename: 'theme.js' });
    vm.runInContext(kitSource + '\nthis.RS = window.RS;', context, { filename: 'ui_kit.js' });
    context.RS.invoke = (name, args) => {
        seen.invoked.push([name, JSON.parse(JSON.stringify(args))]);
        return new Promise((resolve, reject) => seen.pending.push(() => (refuse ? reject(refuse) : resolve({ theme_family: args.family, theme_mode: args.mode }))));
    };
    vm.runInContext([
        'var _appearanceControlsInitialized = false; var _appearanceSaving = false;',
        ...['_settingsSyncSeg', '_settingsBindSeg', '_appearanceFamily', 'syncAppearanceControls', 'saveAppearance', 'openThemeMenu', 'initThemeToggle'].map(functionSource)
    ].join('\n'), context, { filename: 'settings.js' });
    context.initThemeToggle();
    const $ = sel => doc.querySelector(sel);
    return {
        doc, $, seen, context, storage,
        select: () => $('#theme-family-select'),
        menu: () => doc.querySelector('.ui-menu'),
        items: () => doc.querySelectorAll('.ui-menu-item'),
        settle: async () => {
            for (let i = 0; i < 10; i++) await Promise.resolve();
            seen.pending.splice(0).forEach(fn => fn());
            for (let i = 0; i < 10; i++) await Promise.resolve();
        }
    };
}

const ORDER = ['Ratspeak', 'Nord', 'Everforest', 'Gruvbox', 'Catppuccin', 'Rosé Pine', 'Burrow', 'Broadsheet', 'Delft', 'Funhouse'];
const tests = [];
const test = (name, fn) => tests.push({ name, fn });

test('the panel: Color mode on one wrapping row, then the Theme row; no theme cards; Core has no Conversations', () => {
    const appearance = panel('appearance');
    const p = page();
    const group = p.$('#settings-theme-group');
    const rows = group.children;
    assert.equal(rows.length, 2);
    assert(rows[0].classList.contains('settings-prop-wrap'), 'the mode control wraps under its label on a phone');
    assert.equal(rows[0].querySelector('.ui-prop-label').textContent, 'Color mode');
    const seg = p.$('#theme-toggle');
    assert.equal(seg.getAttribute('role'), 'radiogroup');
    assert.equal(seg.getAttribute('aria-labelledby'), 'settings-color-mode-label');
    assert(!seg.classList.contains('ui-seg--block'));
    const buttons = seg.querySelectorAll('[role="radio"]');
    assert.deepEqual(buttons.map(b => [b.getAttribute('data-value'), b.textContent]), [['light', 'Light'], ['auto', 'Auto'], ['dark', 'Dark']]);
    // Auto's glyph is the kit's contrast circle, never a monitor.
    assert(appearance.includes('data-value="auto">' + p.context.RS.kit.icon('contrast') + 'Auto</button>'));
    assert(!appearance.includes('System') && !appearance.includes('<rect x="2" y="3" width="20" height="14"'));
    assert.equal(rows[1].id, 'theme-family-row');
    assert.equal(rows[1].querySelector('.ui-prop-label').textContent, 'Theme');
    const select = p.select();
    assert.equal(select.getAttribute('aria-haspopup'), 'menu');
    assert.equal(select.getAttribute('aria-expanded'), 'false');
    assert(select.classList.contains('ui-select--inline'));
    assert(!appearance.includes('theme-family-grid') && !appearance.includes('settings-swatch') && !appearance.includes('data-family'));
    // Core: only this group and Text size; no conversation background anywhere.
    assert(!appearance.includes('Conversations') && !appearance.includes('conv-bg-select'));
    assert(index.includes('<span class="lbl">Appearance<small>Theme, color mode, and text size</small></span>'));
    assert(appearance.indexOf('id="settings-theme-group"') < appearance.indexOf('id="settings-text-scale-tiles"'));
});

test('Ratspeak Core ignores the conversation background', () => {
    for (const file of ['dashboard/index.html', 'dashboard/static/js/settings.js', 'dashboard/static/js/host.js']) {
        const source = read(file);
        assert(!/conversation_background|set_conversation_background|commitBackground|data-chat-bg/.test(source), file);
    }
    const css = fs.readFileSync(path.join(root, 'dashboard/static/css/modules.txt'), 'utf8').split('\n').filter(Boolean)
        .map(name => read('dashboard/static/css/' + name)).join('\n');
    assert(!css.includes('data-chat-bg') && !css.includes('chat-bg'), 'no background layer in Core');
    // Funhouse draws no dots of its own, and the theme cards' art is gone.
    assert(!css.includes('#lxmf-messages') && !css.includes('--fh-dot') && !css.includes('.settings-swatch'));
});

test('the row shows the current family: its swatch, its name, and "Theme: <name>"', () => {
    const p = page();
    const select = p.select();
    assert.equal(select.getAttribute('aria-label'), 'Theme: Nord');
    assert.equal(select.querySelector('.v').textContent, 'Nord');
    const swatch = select.querySelector('svg.ui-swatch');
    assert(swatch, 'a swatch');
    assert.equal(swatch.getAttribute('aria-hidden'), 'true');
    assert.equal(select.children[0], swatch, 'the swatch leads the value');
    assert(select.children[2].classList.contains('ui-ico'), 'the chevron ends it');
    // The swatch is the family's preview colours: light page and accent left, dark ones right.
    const fills = swatch.querySelectorAll('[fill]').map(el => el.getAttribute('fill'));
    assert.deepEqual(fills.slice(0, 4), ['#ECEFF4', '#252A34', '#46658A', '#88C0D0']);
    assert.equal(p.context.RS.kit.swatch('nord'), p.context.RS.kit.swatch(p.context.RS.appearance.families[1]));
    assert.equal(p.context.RS.kit.swatch('acid'), '');
    // Any change, from here or the host, reaches the row.
    p.context.RS.appearance.commit('funhouse', 'dark');
    assert.equal(select.getAttribute('aria-label'), 'Theme: Funhouse');
    assert.deepEqual(select.querySelector('svg.ui-swatch').querySelectorAll('[fill]').map(el => el.getAttribute('fill')).slice(0, 4),
        ['#FFF6EC', '#160E26', '#B3105A', '#FF6BD6']);
    assert.equal(p.$('#theme-toggle [data-value="dark"]').getAttribute('aria-checked'), 'true');
});

test('the menu on desktop: ten families in order, Funhouse last, Default under Nord, the current one checked and focused', () => {
    for (const current of ['nord', 'delft', 'ratspeak']) {
        const p = page();
        p.context.RS.appearance.commit(current, 'auto');
        p.select().click();
        const menu = p.menu();
        assert(menu && menu.classList.contains('ui-pop'), 'a menu under the row');
        assert.equal(menu.getAttribute('role'), 'menu');
        assert.equal(menu.getAttribute('aria-label'), 'Theme');
        assert.equal(p.select().getAttribute('aria-expanded'), 'true');
        const items = p.items();
        assert.deepEqual(items.map(i => i.querySelector('.lbl').childNodes[0].textContent), ORDER);
        items.forEach(item => {
            assert.equal(item.getAttribute('role'), 'menuitemradio');
            assert.equal(item.querySelector('svg.ui-swatch').getAttribute('aria-hidden'), 'true');
        });
        assert.equal(items[1].querySelector('.lbl small').textContent, 'Default');
        assert.equal(items.filter(i => i.querySelector('small')).length, 1, 'only Nord has a hint');
        const checked = items.filter(i => i.getAttribute('aria-checked') === 'true');
        assert.equal(checked.length, 1);
        assert.equal(checked[0].querySelector('.lbl').childNodes[0].textContent, ORDER[p.context.RS.appearance.families.findIndex(f => f.id === current)]);
        assert.equal(p.doc.activeElement, checked[0], current + ': the checked theme takes focus');
    }
});

test('picking a theme applies it at once, saves it, and closes the list; the current one just closes', async () => {
    const p = page();
    p.select().click();
    p.items()[8].click();
    assert.equal(p.menu(), null, 'the menu closed');
    assert.equal(p.select().getAttribute('aria-expanded'), 'false');
    assert.equal(p.doc.documentElement.getAttribute('data-theme-family'), 'delft', 'applied before the host answers');
    assert.deepEqual(p.seen.invoked, [['set_appearance', { family: 'delft', mode: 'auto' }]]);
    assert(p.select().disabled, 'disabled while saving');
    assert.equal(p.$('#settings-theme-group').getAttribute('aria-busy'), 'true');
    assert(p.$('#theme-toggle [data-value="dark"]').disabled);
    await p.settle();
    assert(!p.select().disabled);
    assert.equal(p.$('#settings-theme-group').getAttribute('aria-busy'), 'false');
    assert.equal(p.select().getAttribute('aria-label'), 'Theme: Delft');
    assert.equal(p.storage['rs-theme-family'], 'delft');

    p.select().click();
    p.items()[8].click();
    assert.equal(p.menu(), null);
    assert.equal(p.seen.invoked.length, 1, 'the current theme sends nothing');
});

test('a refused save rolls the theme back with "Could not save appearance"', async () => {
    const p = page({ refuse: {} });
    p.select().click();
    p.items()[9].click();
    assert.equal(p.doc.documentElement.getAttribute('data-theme-family'), 'funhouse');
    await p.settle();
    assert.equal(p.doc.documentElement.getAttribute('data-theme-family'), 'nord');
    assert.equal(p.select().getAttribute('aria-label'), 'Theme: Nord');
    assert.deepEqual(p.seen.toasts, [['Could not save appearance', 'toast-error', 4000]]);
});

test('Color mode saves with the current family', async () => {
    const p = page();
    p.$('#theme-toggle [data-value="dark"]').click();
    assert.deepEqual(p.seen.invoked, [['set_appearance', { family: 'nord', mode: 'dark' }]]);
    await p.settle();
    assert.equal(p.$('#theme-toggle [data-value="dark"]').getAttribute('aria-checked'), 'true');
    assert.equal(p.$('#theme-toggle [data-value="auto"]').getAttribute('aria-checked'), 'false');
});

test('on a phone the list is a sheet titled Theme, with every hint', () => {
    const p = page({ phone: true });
    p.select().click();
    const sheet = p.doc.querySelector('.ui-dialog');
    assert(sheet, 'a sheet');
    assert.equal(sheet.getAttribute('role'), 'dialog');
    assert.equal(sheet.querySelector('.ui-dialog-title').textContent, 'Theme');
    assert.equal(sheet.querySelector('.ui-menu--sheet').getAttribute('aria-label'), 'Theme');
    assert.equal(sheet.querySelectorAll('.ui-menu-item').length, 10);
    p.doc.querySelectorAll('.ui-menu-item')[3].click();
    assert.deepEqual(p.seen.invoked, [['set_appearance', { family: 'gruvbox', mode: 'auto' }]]);
});

test('kit: a menu with no checked item still focuses its first item, and a disabled checked one is skipped', () => {
    const p = page({ html: '<button id="t">t</button>' });
    const kit = p.context.RS.kit;
    kit.menu(p.$('#t'), { items: [{ label: 'A', disabled: true }, { label: 'B' }, { label: 'C' }] });
    assert.equal(p.doc.activeElement.textContent, 'B');
    kit.closeMenu();
    kit.menu(p.$('#t'), { items: [{ label: 'A', checked: false }, { label: 'B', checked: true, disabled: true }, { label: 'C', checked: false }] });
    assert.equal(p.doc.activeElement.textContent, 'A');
    kit.closeMenu();
});

test('kit: the popover keeps its placement for existing callers and adds align end and placement below', () => {
    const p = page({ html: '<button id="t">t</button>' });
    const kit = p.context.RS.kit;
    const trigger = p.$('#t');
    trigger.getBoundingClientRect = () => ({ top: 300, bottom: 344, left: 600, right: 1000, width: 400, height: 44 });
    let h = kit.popover(trigger, { html: '<p>x</p>' });
    assert.equal(h.el.style.bottom, (800 - 300 + 8) + 'px', 'above when there is room');
    assert.equal(h.el.style.top, '');
    assert.equal(h.el.style.left, '600px', 'left edges together');
    assert.equal(h.el.style.transformOrigin, undefined);
    h.close();
    h = kit.popover(trigger, { html: '<p>x</p>', align: 'end', placement: 'below' });
    assert.equal(h.el.style.top, (344 + 8) + 'px', 'under the trigger');
    assert.equal(h.el.style.bottom, '');
    assert.equal(h.el.style.left, (1000 - 520) + 'px', 'right edges together');
    assert.equal(h.el.style.transformOrigin, 'top right');
    h.close();
    // Near the bottom it stays on screen.
    trigger.getBoundingClientRect = () => ({ top: 700, bottom: 744, left: 20, right: 300, width: 280, height: 44 });
    h = kit.popover(trigger, { html: '<p>x</p>', align: 'end', placement: 'below' });
    assert.equal(h.el.style.top, (800 - 200 - 16) + 'px');
    assert.equal(h.el.style.left, '8px', 'never off the left edge');
    h.close();
});

test('kit: placement side opens beside the sidebar, bottoms level, and flips when there is no room', () => {
    const p = page({ html: '<nav class="ui-sidebar" id="side"><button id="t">t</button></nav><button id="lone">x</button>' });
    const kit = p.context.RS.kit;
    const side = p.$('#side'), trigger = p.$('#t');
    side.getBoundingClientRect = () => ({ top: 0, bottom: 800, left: 0, right: 216, width: 216, height: 800 });
    trigger.getBoundingClientRect = () => ({ top: 740, bottom: 788, left: 8, right: 208, width: 200, height: 48 });
    let h = kit.popover(trigger, { html: '<p>x</p>', placement: 'side' });
    assert.equal(h.el.style.left, (216 + 8) + 'px', 'beside the sidebar, not the trigger');
    assert.equal(h.el.style.bottom, (800 - 788) + 'px', 'bottoms level');
    assert.equal(h.el.style.top, '');
    assert.equal(h.el.style.maxHeight, '640px');
    assert.equal(h.el.style.transformOrigin, 'bottom left');
    h.close();
    side.getBoundingClientRect = () => ({ top: 0, bottom: 800, left: 900, right: 1116, width: 216, height: 800 });
    h = kit.popover(trigger, { html: '<p>x</p>', placement: 'side' });
    assert.equal(h.el.style.left, (900 - 8 - 520) + 'px', 'no room to the right: the other side');
    assert.equal(h.el.style.transformOrigin, 'bottom right');
    h.close();
    const lone = p.$('#lone');
    lone.getBoundingClientRect = () => ({ top: 100, bottom: 796, left: 40, right: 300, width: 260, height: 696 });
    h = kit.popover(lone, { html: '<p>x</p>', placement: 'side' });
    assert.equal(h.el.style.left, (300 + 8) + 'px', 'outside a sidebar it sits beside the trigger');
    assert.equal(h.el.style.bottom, '8px', 'never closer than 8 px to the window\'s foot');
    h.close();
});

(async () => {
    for (const { name, fn } of tests) {
        try { await fn(); } catch (error) { console.error('FAIL', name); throw error; }
    }
    console.log('Appearance settings tests passed (' + tests.length + ')');
})().catch(error => { console.error(error); process.exit(1); });
