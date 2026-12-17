// Push/pop view navigation. Stack is in-memory only; main tab persists
// via localStorage('ratspeak_view'), drill-down history is ephemeral.

var RS = window.RS || {};
RS.viewStack = RS.viewStack || {};
RS._viewStack = RS._viewStack || [];

(function() {
    var V = RS.viewStack;

    function _captureScroll(viewId) {
        var el = document.getElementById('view-' + viewId);
        return el ? el.scrollTop : 0;
    }

    function _ensureRoot() {
        if (RS._viewStack.length === 0) {
            RS._viewStack.push({ viewId: currentView, scrollY: 0, opts: {} });
        }
    }

    V.push = function(viewId, opts) {
        opts = opts || {};
        _ensureRoot();
        var top = RS._viewStack[RS._viewStack.length - 1];
        if (top) top.scrollY = _captureScroll(top.viewId);
        RS._viewStack.push({ viewId: viewId, scrollY: 0, opts: opts });
        switchView(viewId, opts);
    };

    // opts.transition: 'none' when a back swipe has already moved the pages.
    V.pop = function(opts) {
        opts = opts || {};
        if (RS._viewStack.length <= 1) return;
        RS._viewStack.pop();
        var prev = RS._viewStack[RS._viewStack.length - 1];

        switchView(prev.viewId, { back: true, transition: opts.transition });
        // _animateViewSwitch is async — defer scroll restore one frame.
        requestAnimationFrame(function() {
            var prevEl = document.getElementById('view-' + prev.viewId);
            if (prevEl) prevEl.scrollTop = prev.scrollY;
        });
        if (typeof opts.onPop === 'function') opts.onPop();
    };

    V.replace = function(viewId, opts) {
        opts = opts || {};
        if (RS._viewStack.length === 0) {
            RS._viewStack.push({ viewId: viewId, scrollY: 0, opts: opts });
        } else {
            RS._viewStack[RS._viewStack.length - 1] = { viewId: viewId, scrollY: 0, opts: opts };
        }
        switchView(viewId, opts);
    };

    V.depth = function() { return RS._viewStack.length; };

    V.top = function() {
        var s = RS._viewStack;
        return s.length ? s[s.length - 1] : null;
    };

    // The entry a pop returns to.
    V.below = function() {
        var s = RS._viewStack;
        return s.length > 1 ? s[s.length - 2] : null;
    };
})();
