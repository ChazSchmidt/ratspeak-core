// Centralized values used across dashboard modules.

var RS = window.RS || {};

RS.config = {
    MOBILE_BREAKPOINT: 768,
    MOBILE_TOUCH_BREAKPOINT: 1024,
};

// Gesture thresholds consumed by gestures.js / view_stack.js.
RS.gestures = {
    // The one tap slop (iOS's 10 pt): a touch that moves less is a tap to every recognizer.
    TAP_SLOP_PX: 10,
    EDGE_MARGIN_TAB_SWIPE_PX: 30,
    SWIPE_VELOCITY_PX_MS: 0.3,
    SWIPE_DISTANCE_PX: 60,
    SWIPE_DISTANCE_TOAST_DISMISS_PX: 40,
    // Back swipe, after iOS: a pan past the tap slop; a 20 pt edge strip that pops over controls;
    // commit past half the width or on a release faster than the flick speed, never while
    // reversing; the page beneath starts 30% left under a 10% dim. Android's system back owns
    // a strip at each edge.
    BACK_SWIPE_EDGE_PX: 20,
    BACK_SWIPE_SYSTEM_EDGE_PX: 32,
    BACK_SWIPE_CONTENT_ANGLE_DEG: 45,
    BACK_SWIPE_EDGE_ANGLE_DEG: 60,
    BACK_SWIPE_FLICK_PX_MS: 0.3,
    BACK_SWIPE_REVERSE_PX_MS: 0.1,
    BACK_SWIPE_VELOCITY_WINDOW_MS: 60,
    BACK_SWIPE_SETTLE_MIN_MS: 100,
    BACK_SWIPE_SETTLE_MAX_MS: 350,
    BACK_SWIPE_PARALLAX: 0.3,
    BACK_SWIPE_DIM: 0.1,
    SWIPE_DWELL_SIDEBAR_OPEN_MS: 200,
    LONG_PRESS_BOTTOM_BAR_MS: 1350,
    LONG_PRESS_BOTTOM_BAR_DELAY_MS: 150,
    DRAG_DISMISS_THRESHOLD_PX: 60,
    DRAG_DISMISS_OPACITY_DENOM_PX: 300,
    DRAG_DISMISS_EXIT_MIN_MS: 140,
    DRAG_DISMISS_EXIT_MAX_MS: 260,
    DRAG_DISMISS_SETTLE_MS: 220,
    PULL_TO_REFRESH_DISTANCE_PX: 60,
    PULL_TO_REFRESH_RUBBER_BAND_FACTOR: 3,
    PULL_TO_REFRESH_MIN_MS: 600,
    PULL_TO_REFRESH_SUCCESS_MS: 300,
    RIPPLE_SELECTORS: [
        '.ui-tab', '.bottom-sheet-item',
        '.nr-btn', '.contacts-row', '.conn-row', '.conn-card'
    ],
    RIPPLE_HAPTIC_SELECTORS: [
        '.ui-tab', '.bottom-sheet-item', '.nr-btn'
    ],
    HAPTIC_DURATION_MAP: { light: 10, medium: 20, heavy: 30, success: 15, warning: 25, error: 40, selection: 8 }
};

// One bottom-sheet shell: create the overlay+sheet pair, animate open after a
// layout flush, animate close and remove after the CSS transition (0.3s).
// Rich dialogs (dialogs.js) layer their chrome on top.
RS.sheetShell = {
    create: function(opts) {
        opts = opts || {};
        var overlay = document.createElement('div');
        overlay.className = 'bottom-sheet-overlay' + (opts.overlayClass ? ' ' + opts.overlayClass : '');
        var sheet = document.createElement('div');
        // Marker class is intentionally style-free. Native Back can find
        // custom shells without forcing the visual rules of .bottom-sheet
        // onto them.
        sheet.className = 'rs-sheet-shell ' + (opts.sheetClass || 'bottom-sheet');
        var shell = { overlay: overlay, sheet: sheet };
        // Native Back needs one common escape hatch for sheets that are built
        // at runtime. Rich dialogs replace this with their state-aware close.
        sheet._ratspeakDismiss = function() {
            RS.sheetShell.dismiss(shell);
        };
        return shell;
    },
    present: function(shell) {
        document.body.appendChild(shell.overlay);
        document.body.appendChild(shell.sheet);
        // Force layout flush so the .open transition runs from closed state.
        shell.sheet.offsetHeight;
        shell.overlay.classList.add('active');
        shell.sheet.classList.add('open');
    },
    dismiss: function(shell, done) {
        if (shell.sheet) shell.sheet.classList.remove('open');
        if (shell.overlay) {
            shell.overlay.classList.remove('active');
            shell.overlay.classList.add('closing');
        }
        setTimeout(function() {
            if (shell.overlay && shell.overlay.parentNode) shell.overlay.remove();
            if (shell.sheet && shell.sheet.parentNode) shell.sheet.remove();
            if (typeof done === 'function') done();
        }, 300);
    }
};

// Invoke a backend command for a user-initiated action; failures surface as a
// toast instead of vanishing in a silent .catch. The rejection is swallowed
// (callers are fire-and-forget; chained .then handlers see undefined).
RS.invokeOrToast = function(command, args, failMessage) {
    return RS.invoke(command, args).catch(function(err) {
        // A locked identity answers with its PIN sheet, not a toast.
        if (err && err.code === 'locked') return undefined;
        var message = failMessage || 'Action failed';
        if (typeof showToast === 'function') {
            var copy = typeof toastErrorCopy === 'function'
                ? toastErrorCopy(err, message)
                : message;
            showToast(copy, 'toast-error', 3500);
        }
        return undefined;
    });
};

// The Active tier (heard in the last 2 hours): Network's Active peers.
RS.peerIsActive = function(c) { return c.status === 'reachable' || c.status === 'direct'; };
