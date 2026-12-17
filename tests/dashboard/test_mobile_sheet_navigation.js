#!/usr/bin/env node
'use strict';

var assert = require('assert');
var fs = require('fs');
var path = require('path');
var vm = require('vm');

var dashboardRoot = path.join(__dirname, '..', '..', 'dashboard');
var navSource = fs.readFileSync(path.join(dashboardRoot, 'static', 'js', 'nav.js'), 'utf8');
var dialogsSource = fs.readFileSync(path.join(dashboardRoot, 'static', 'js', 'dialogs.js'), 'utf8');
var sharedSource = fs.readFileSync(path.join(dashboardRoot, 'static', 'js', 'ui_shared.js'), 'utf8');
var constantsSource = fs.readFileSync(path.join(dashboardRoot, 'static', 'js', 'constants.js'), 'utf8');
var hubSource = fs.readFileSync(path.join(dashboardRoot, 'static', 'js', 'channel_hub.js'), 'utf8');

assert(navSource.includes("var VIEWS = ['network', 'hosting', 'activity', 'identity', 'settings'];"),
    'mobile swipes must traverse the five visible bottom-bar destinations');
assert(navSource.includes('var MORE_VIEWS = [];') && !navSource.includes('MOBILE_TAB_SLOTS') && !navSource.includes('_openMoreSheet'),
    'every destination fits the bottom bar, so there is no More sheet');

function functionSource(source, name) {
    var start = source.indexOf('function ' + name + '(');
    assert.notStrictEqual(start, -1, name + ' must exist');
    var brace = source.indexOf('{', start);
    var depth = 0;
    for (var index = brace; index < source.length; index++) {
        if (source[index] === '{') depth += 1;
        if (source[index] === '}') {
            depth -= 1;
            if (depth === 0) return source.slice(start, index + 1);
        }
    }
    throw new Error('unterminated function ' + name);
}

function classList(initial) {
    var values = new Set(initial || []);
    return {
        contains: function(value) { return values.has(value); },
        add: function(value) { values.add(value); },
        remove: function(value) { values.delete(value); }
    };
}

var firstDismissals = 0;
var topDismissals = 0;
var first = {
    classList: classList(['bottom-sheet', 'open']),
    _ratspeakDismiss: function() { firstDismissals += 1; }
};
var top = {
    classList: classList(['bottom-sheet', 'open']),
    _ratspeakDismiss: function() { topDismissals += 1; }
};
var openSheets = [first, top];
var floatingMenu = null;
var menuCloses = 0;

var context = {
    window: {},
    RS: { kit: { menu: function() {}, closeMenu: function() { menuCloses += 1; floatingMenu = null; } } },
    document: {
        querySelector: function(selector) {
            assert.strictEqual(selector, '.ui-pop:not(.msg-menu)');
            return floatingMenu;
        },
        querySelectorAll: function(selector) {
            assert.strictEqual(selector, '.rs-sheet-shell.open, .bottom-sheet.open');
            return openSheets;
        }
    }
};
context.window.RS = context.RS;
vm.createContext(context);
vm.runInContext(functionSource(navSource, '_closeOpenBottomSheet'), context);

floatingMenu = {};
assert.strictEqual(context._closeOpenBottomSheet(), true);
assert.strictEqual(menuCloses, 1, 'native Back closes an open anchored menu first');
assert.strictEqual(topDismissals, 0, 'and leaves the sheets beneath it alone');

assert.strictEqual(context._closeOpenBottomSheet(), true);
assert.strictEqual(topDismissals, 1, 'native Back dismisses the topmost dynamic sheet');
assert.strictEqual(firstDismissals, 0, 'native Back leaves lower sheets alone');

openSheets = [{ classList: classList(['bottom-sheet', 'open']) }];
assert.strictEqual(context._closeOpenBottomSheet(), false,
    'Back only dismisses sheets that expose a dismissal hook');
openSheets = [];
assert.strictEqual(context._closeOpenBottomSheet(), false, 'nothing open: Back goes on to navigation');

var sharedListeners = {};
var sharedDismissals = 0;
var focusTraps = 0;
var focusReleases = 0;
var sharedModal = {
    classList: classList(),
    _ratspeakDismiss: function() { sharedDismissals += 1; }
};
var sharedOverlay = { classList: classList() };
var sharedContext = {
    window: { RS: {}, addEventListener: function() {} },
    document: {
        activeElement: null,
        documentElement: { dataset: {} },
        getElementById: function() { return null; },
        addEventListener: function(name, handler) { sharedListeners[name] = handler; },
        removeEventListener: function(name, handler) {
            if (sharedListeners[name] === handler) delete sharedListeners[name];
        },
        createElement: function() { return {}; }
    },
    navigator: {},
    _trapFocus: function(modal) { focusTraps += 1; modal._focusTrapHandler = function() {}; },
    _releaseFocus: function(modal) { focusReleases += 1; delete modal._focusTrapHandler; },
    WeakMap: WeakMap,
    Date: Date,
    Math: Math,
    Array: Array,
    String: String,
    Promise: Promise,
    setTimeout: setTimeout,
    clearTimeout: clearTimeout,
    unescape: unescape,
    encodeURIComponent: encodeURIComponent
};
sharedContext.RS = sharedContext.window.RS;
vm.createContext(sharedContext);
vm.runInContext(sharedSource, sharedContext);
var originalDismiss = sharedModal._ratspeakDismiss;
sharedContext.RS.ui.openExistingSheet(sharedModal, sharedOverlay);
assert.strictEqual(sharedModal._ratspeakDismiss, originalDismiss,
    'opening a shared sheet must preserve feature-specific cleanup');
assert.strictEqual(focusTraps, 1, 'shared sheets establish one focus lifecycle');
assert.strictEqual(typeof sharedListeners.keydown, 'function');
sharedListeners.keydown({ key: 'Escape', preventDefault: function() {} });
assert.strictEqual(sharedDismissals, 1, 'Escape routes through feature-specific cleanup');
sharedContext.RS.ui.closeExistingSheet(sharedModal, sharedOverlay);
assert.strictEqual(focusReleases, 1);
assert.strictEqual(sharedListeners.keydown, undefined, 'closing removes the Escape listener');
assert(sharedSource.includes('RS.ui.bindHelpPopovers = function(root)'),
    'contextual help must use the shared anchored-popover primitive');
assert(sharedSource.includes("interactionModality !== 'touch'"),
    'touch activation must release transient button focus');
assert(hubSource.includes('RS.ui.focusAfterUpdate(initialFocus)'),
    'hub sheets only move focus for keyboard navigation');

var tabSwipe = functionSource(navSource, 'initTabSwipe');
assert(tabSwipe.includes('if (_isMobileNavigationBlocked()) return true;'),
    'tab swipes must not navigate beneath an open sheet');
assert(tabSwipe.includes('if (!isCompactLayout()) return true;'));
assert(tabSwipe.includes('switchView(VIEWS[nextIdx]);'),
    'tab swipes must follow the bottom-bar order');
assert(navSource.includes("'.bottom-sheet.open, .bottom-sheet-overlay.active, .ui-modal:not([hidden]), .ui-pop, '"),
    'kit sheets and anchored menus block swipe navigation like the older sheets');
assert(constantsSource.includes('sheet._ratspeakDismiss = function()'),
    'all dynamic sheet shells need a native Back dismissal hook');
assert(constantsSource.includes("sheet.className = 'rs-sheet-shell '"),
    'custom runtime sheets need a style-free marker for native Back');
var kitSource = fs.readFileSync(path.join(dashboardRoot, 'static', 'js', 'ui_kit.js'), 'utf8');
assert(kitSource.includes("modal._ratspeakDismiss = function() { if (dismissible()) close(null); return true; };") &&
    kitSource.includes("modal.className = 'ui-modal rs-sheet-shell open';"),
    'kit dialogs close through the native Back hook');
assert(navSource.includes('.ui-modal:not([hidden])'), 'swipes must not navigate beneath an open kit dialog');
assert(dialogsSource.includes('return _rsHandleNativeBack(opts, dismiss);'),
    'rich sheets must preserve their state-aware dismissal callback');
assert(dialogsSource.includes('var shell = RS.kit.dialog({') &&
    dialogsSource.includes("shell.body.setAttribute('data-sheet-scroll', '');") &&
    dialogsSource.includes('overlay._ratspeakDismiss = function() {'),
    'runtime dialogs are the kit dialog, found by native Back, with the body as the one scroll owner');

var dialogBackContext = {};
vm.createContext(dialogBackContext);
vm.runInContext(functionSource(dialogsSource, '_rsHandleNativeBack'), dialogBackContext);
var dismissedValues = [];
function recordDismiss(value) { dismissedValues.push(value); }
assert.strictEqual(dialogBackContext._rsHandleNativeBack({}, recordDismiss), true);
assert.deepStrictEqual(dismissedValues, [null],
    'ordinary rich sheets resolve their documented null cancel value');
dismissedValues = [];
assert.strictEqual(dialogBackContext._rsHandleNativeBack({
    nativeBackValue: function() { return false; }
}, recordDismiss), true);
assert.deepStrictEqual(dismissedValues, [false],
    'confirm dialogs preserve false-on-cancel through native Back');
dismissedValues = [];
assert.strictEqual(dialogBackContext._rsHandleNativeBack({
    nativeBackValue: function() { return { confirmed: false, checked: true }; }
}, recordDismiss), true);
assert.deepStrictEqual(JSON.parse(JSON.stringify(dismissedValues)), [
    { confirmed: false, checked: true }
], 'stateful dialog cancel values survive native Back');
dismissedValues = [];
assert.strictEqual(dialogBackContext._rsHandleNativeBack({
    nativeBackDismissible: false
}, recordDismiss), false);
assert.deepStrictEqual(dismissedValues, [],
    'native Back is consumed without closing a non-dismissible progress sheet');

var showDialogSource = functionSource(dialogsSource, '_rsShowDialog');
assert(showDialogSource.includes('nativeBackValue: function() { return resolveValue(false); }'),
    'prompt, confirm, and checkbox sheets derive the same cancel value for native Back');
var progressSource = functionSource(dialogsSource, 'rsProgress');
assert(progressSource.includes('nativeBackDismissible: false'),
    'progress sheets keep their non-dismissible contract on native Back');

var backHandler = functionSource(navSource, '_handleAppBackNavigation');
assert(backHandler.indexOf('_closeOpenBottomSheet()') < backHandler.indexOf('_activeViewDetail()') &&
    backHandler.indexOf('_activeViewDetail()') < backHandler.indexOf('RS.viewStack.depth()'),
    'Back closes sheets, then the open detail (a Settings section, an identity), then stacked views');
assert(backHandler.includes('switchView(LANDING_VIEW, { back: true, skipHistory: !!fromPopState });'),
    'Back returns to Network before it leaves the app');

process.stdout.write('Mobile sheet navigation tests passed.\n');
