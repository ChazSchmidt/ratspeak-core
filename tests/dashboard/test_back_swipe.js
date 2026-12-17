#!/usr/bin/env node
'use strict';
// The back swipe: the shared recognizer over the real Settings page (fixtures/back_swipe_cases.js),
// then what this app's navigation hands it to close.

const assert = require('assert');
const fs = require('fs');
const path = require('path');
const vm = require('vm');
const cases = require('./fixtures/back_swipe_cases');
const harness = require('./fixtures/touch_harness');

const dashboardRoot = path.join(__dirname, '..', '..', 'dashboard');
const navSource = fs.readFileSync(path.join(dashboardRoot, 'static', 'js', 'nav.js'), 'utf8');

cases.run(dashboardRoot);
cases.runAndroidEdges(dashboardRoot);

function functionSource(source, name) {
    const start = source.indexOf('function ' + name + '(');
    assert.notStrictEqual(start, -1, name + ' must exist');
    let depth = 0;
    for (let i = source.indexOf('{', start); i < source.length; i++) {
        if (source[i] === '{') depth += 1;
        if (source[i] === '}' && --depth === 0) return source.slice(start, i + 1);
    }
    throw new Error('unterminated ' + name);
}
function varSource(source, name) {
    const start = source.indexOf('var ' + name + ' = {');
    assert.notStrictEqual(start, -1, name + ' must exist');
    return source.slice(start, source.indexOf('\n};\n', start) + 3);
}

// This app's navigation: a Settings section or an identity closes to its list, a pushed view
// pops to the one beneath; nothing else goes back, and nothing under a sheet or setup.
function navEnv(globals) {
    const calls = { switches: [], closes: 0 };
    const env = harness.load(dashboardRoot, {
        scripts: ['static/js/view_stack.js'],
        globals: Object.assign({
            currentView: 'settings',
            isTouchDevice: () => true,
            isAndroid: () => false,
            isCompactLayout: () => true,
            _isMobileNavigationBlocked: () => false,
            _isSetupActive: () => false,
            _navTransitioning: false,
            settingsDetailOpen: true,
            isSettingsMobileDetailActive() { return env.context.settingsDetailOpen; },
            showSettingsMobileSectionIndex() {
                calls.closes += 1;
                env.context.settingsDetailOpen = false;
                env.doc.querySelector('#settings-page .settings-detail-pane').classList.remove('is-open');
            },
            switchView(viewId, opts) { calls.switches.push([viewId, opts]); env.context.currentView = viewId; }
        }, globals || {})
    });
    vm.runInContext([
        varSource(navSource, 'VIEW_DETAIL_LEVELS'),
        functionSource(navSource, '_activeViewDetail'),
        functionSource(navSource, '_backSwipeSurface'),
        functionSource(navSource, '_splitPaneBeside'),
        functionSource(navSource, 'initViewDetailSwipeBack'),
        'initViewDetailSwipeBack();'
    ].join('\n'), env.context);
    env.doc.querySelector('#settings-page .settings-detail-pane').classList.add('is-open');
    env.calls = calls;
    return env;
}

{
    const env = navEnv();
    const detail = env.doc.querySelector('#settings-page .settings-detail-pane');
    const surface = env.context._backSwipeSurface();
    assert.strictEqual(surface.top, detail, 'an open Settings section is the page a swipe closes');
    assert.strictEqual(surface.under, env.doc.querySelector('#settings-page .settings-nav-pane'), 'over the sections list');
    env.drag(detail.querySelector('.ui-prop .ui-switch input'), 120, 300, 330, 300);
    env.settle();
    assert.equal(env.calls.closes, 1, 'a swipe that starts on a toggle closes the section');
    assert.equal(env.context._backSwipeSurface(), null, 'the sections list is the root: nothing more to close');
}

{
    const env = navEnv({ _isMobileNavigationBlocked: () => true });
    env.drag(env.doc.querySelector('#settings-page .settings-detail-pane button.ui-prop'), 120, 300, 330, 300);
    env.settle();
    assert.equal(env.calls.closes, 0, 'nothing goes back beneath an open sheet or menu');
}
for (const [what, globals] of [['on a wide window', { isCompactLayout: () => false }],
    ['during setup', { _isSetupActive: () => true }], ['mid-transition', { _navTransitioning: true }]]) {
    assert.equal(navEnv(globals).context._backSwipeSurface(), null, 'no back swipe ' + what);
}

{
    const env = navEnv({ currentView: 'identity' });
    let open = true;
    env.context.RS.nav = undefined;
    env.context.VIEW_DETAIL_LEVELS.identity = {
        pane: '#identity-detail', active: () => open, close: () => { open = false; }
    };
    const surface = env.context._backSwipeSurface();
    assert.strictEqual(surface.top, env.doc.getElementById('identity-detail'), 'an identity\'s detail closes');
    assert.ok(surface.under.contains(env.doc.getElementById('identity-list')), 'over the identity list');
    env.drag(env.doc.getElementById('identity-detail'), 120, 300, 330, 300);
    env.settle();
    assert.equal(open, false);
}

{
    const env = navEnv({ currentView: 'hosting', settingsDetailOpen: false });
    env.context.RS._viewStack.push({ viewId: 'network', scrollY: 0, opts: {} }, { viewId: 'hosting', scrollY: 0, opts: {} });
    const surface = env.context._backSwipeSurface();
    assert.strictEqual(surface.top, env.doc.getElementById('view-hosting'), 'a pushed view is the page');
    assert.strictEqual(surface.under, env.doc.getElementById('view-network'), 'over the view it was pushed from');
    env.drag(env.doc.getElementById('view-hosting'), 120, 300, 330, 300);
    env.settle();
    assert.deepEqual(JSON.parse(JSON.stringify(env.calls.switches)), [['network', { back: true, transition: 'none' }]],
        'the pop lands without a second slide: the swipe already moved the pages');
}

assert.equal(navEnv({ currentView: 'network', settingsDetailOpen: false }).context._backSwipeSurface(), null,
    'a tab with nothing open has nothing to go back to');

// One back recognizer; the old edge-only one and its thresholds are gone.
assert.ok(!navSource.includes('initDrillDownSwipeBack'), 'one back swipe, not an edge one beside a content one');
assert.ok(navSource.includes("if (_navInitialLoad || transitionType === 'none') {"),
    'a pop the swipe already moved switches views without animating them again');
const constants = fs.readFileSync(path.join(dashboardRoot, 'static', 'js', 'constants.js'), 'utf8');
assert.ok(!/EDGE_ZONE_PX|SWIPE_DISTANCE_DRILLBACK_PX/.test(constants), 'the 40 px edge and 80 px distance are retired');

console.log('back swipe tests passed');
