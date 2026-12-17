// Hosting: a page per service, as Settings lays out its sections. A computer lists the services beside
// the one open; a phone lists them and opens one, with Back to the list (nav.js VIEW_DETAIL_LEVELS).
// Each list row says how its service is; the renderers call refresh() after drawing.
(function() {
    'use strict';

    var STORE = 'ratspeak_hosting_section';
    var FIRST = 'hosting-panel-servers';
    var shown = null;
    var phoneDetail = false;

    function phone() { return !!(window.matchMedia && window.matchMedia('(max-width: 768px)').matches); }
    function view() { return document.getElementById('view-hosting'); }
    function available(panel) { return !!panel && !panel.hidden; }
    function firstAvailable() {
        var items = document.querySelectorAll('#hosting-section-nav [data-hosting-panel]');
        for (var i = 0; i < items.length; i++) {
            if (available(document.getElementById(items[i].dataset.hostingPanel))) return items[i].dataset.hostingPanel;
        }
        return FIRST;
    }

    function syncLayout() {
        var page = document.getElementById('hosting-page');
        if (!page) return;
        var open = phone() && phoneDetail;
        var detail = page.querySelector('.settings-detail-pane');
        var pane = page.querySelector('.settings-nav-pane');
        if (detail) detail.classList.toggle('is-open', open);
        if (pane) pane.classList.toggle('is-covered', open);
    }

    function select(panelId, opts) {
        opts = opts || {};
        if (!available(document.getElementById(panelId))) panelId = firstAvailable();
        var changed = shown !== panelId;
        shown = panelId;
        document.querySelectorAll('#view-hosting .hosting-panel').forEach(function(el) {
            el.classList.toggle('settings-panel-selected', el.id === panelId);
        });
        var current = null;
        document.querySelectorAll('#hosting-section-nav [data-hosting-panel]').forEach(function(item) {
            var on = item.dataset.hostingPanel === panelId;
            if (on) { item.setAttribute('aria-current', 'page'); current = item; }
            else item.removeAttribute('aria-current');
        });
        if (current) {
            ['hosting-detail-title', 'hosting-mobile-title'].forEach(function(id) {
                var el = document.getElementById(id);
                if (el) el.textContent = current.dataset.hostingTitle;
            });
        }
        if (changed) {
            var pane = document.querySelector('#view-hosting .settings-detail-pane');
            if (pane) pane.scrollTop = 0;
        }
        if (!opts.skipStore) { try { localStorage.setItem(STORE, panelId); } catch (_) {} }
        if (opts.showPhoneDetail) phoneDetail = true;
        syncLayout();
    }

    function showIndex(opts) {
        opts = opts || {};
        phoneDetail = false;
        syncLayout();
        if (phone() && opts.restoreFocus !== false) {
            var row = document.querySelector('#view-hosting .settings-index [data-hosting-panel="' + shown + '"]');
            if (row) requestAnimationFrame(function() { row.focus({ preventScroll: true }); });
        }
    }

    // ---- Status lines
    function line(key, text, tone) {
        document.querySelectorAll('#view-hosting [data-hosting-status="' + key + '"]').forEach(function(el) {
            if (el.textContent !== text) el.textContent = text;
            var dot = el.parentNode && el.parentNode.querySelector('.ui-dot');
            if (dot) dot.className = 'ui-dot' + (tone ? ' ui-dot--' + tone : '');
        });
    }
    function serversLine() {
        var sum = RS.networkView && RS.networkView.serversSummary ? RS.networkView.serversSummary() : null;
        if (!sum) return line('servers', '', '');
        if (!sum.total) return line('servers', 'None yet', '');
        if (sum.up) return line('servers', sum.up + ' running', 'online');
        if (sum.on) return line('servers', 'Starting', 'warning');
        line('servers', 'Off', '');
    }
    function hubLine() {
        var on = document.documentElement.dataset.channelHosting === 'on';
        line('hub', on ? 'On' : 'Off', on ? 'online' : '');
    }
    function inboxLine() {
        var ai = typeof activeIdentity === 'function' ? activeIdentity() : null;
        if (ai && ai.is_hardware) return line('inbox', 'Not available', '');
        var st = typeof propagationStatus !== 'undefined' && propagationStatus ? propagationStatus : {};
        if (st.hosting_requested && st.hosting_enabled) return line('inbox', 'On', 'online');
        if (st.hosting_requested) return line('inbox', 'Not ready', 'warning');
        line('inbox', 'Off', '');
    }
    // Phone access is a computer's alone: its panel and rows show once the share body has something.
    function phoneLine() {
        var holder = document.getElementById('hosting-share-body');
        var offered = !!holder && !holder.hidden;
        var panel = document.getElementById('hosting-panel-phone');
        if (panel) panel.hidden = !offered;
        document.querySelectorAll('#view-hosting [data-hosting-panel="hosting-panel-phone"]').forEach(function(el) { el.hidden = !offered; });
        var toggle = document.getElementById('share-device-toggle');
        var on = !!(toggle && toggle.checked);
        line('phone', on ? 'On' : 'Off', on ? 'online' : '');
        if (!offered && shown === 'hosting-panel-phone') select(firstAvailable(), { skipStore: true });
    }
    function refresh() {
        if (!view()) return;
        serversLine();
        hubLine();
        inboxLine();
        phoneLine();
    }

    function init() {
        var root = view();
        if (!root) return;
        root.querySelectorAll('[data-hosting-panel]').forEach(function(item) {
            item.addEventListener('click', function() { select(item.dataset.hostingPanel, { showPhoneDetail: phone() }); });
        });
        var back = document.getElementById('hosting-mobile-back-btn');
        if (back) back.addEventListener('click', function() { showIndex(); });
        // A switch flipped on a panel changes its row at once; its renderer confirms it.
        root.addEventListener('change', function() { setTimeout(refresh, 0); });
        if (typeof watchViewLayout === 'function') {
            watchViewLayout('hosting', function() { select(shown || firstAvailable(), { skipStore: true }); });
        }
        var stored = null;
        try { stored = localStorage.getItem(STORE); } catch (_) {}
        select(stored || FIRST, { skipStore: true });
        refresh();
    }
    if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', init);
    else init();

    window.RS = window.RS || {};
    RS.hosting = {
        refresh: refresh,
        select: select,
        shown: function() { return shown; },
        detailActive: function() { return phone() && phoneDetail; },
        showIndex: showIndex
    };
})();
