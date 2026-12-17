(function() {
    window.RS = window.RS || {};
    RS.ui = RS.ui || {};
    RS.text = RS.text || {};

    // Keep focus behavior appropriate to the user's latest input method.
    // Touch controls should release their transient focus after activation,
    // while keyboard and assistive activation retain visible focus and focus
    // restoration across rebuilt surfaces.
    var interactionModality = 'keyboard';

    function setInteractionModality(value) {
        interactionModality = value;
        document.documentElement.dataset.inputModality = value;
    }

    document.addEventListener('keydown', function(event) {
        if (event.metaKey || event.ctrlKey || event.altKey) return;
        setInteractionModality('keyboard');
    }, true);
    document.addEventListener('pointerdown', function(event) {
        setInteractionModality(event.pointerType === 'touch' ? 'touch' : 'pointer');
    }, true);
    document.addEventListener('touchstart', function() {
        setInteractionModality('touch');
    }, { capture: true, passive: true });

    RS.ui.prefersKeyboardFocus = function() {
        return interactionModality === 'keyboard';
    };

    RS.ui.focusAfterUpdate = function(element) {
        if (!element || !RS.ui.prefersKeyboardFocus()) return;
        try { element.focus({ preventScroll: true }); }
        catch (_) { element.focus(); }
    };

    document.addEventListener('click', function(event) {
        if (interactionModality !== 'touch') return;
        var target = event.target && event.target.closest
            ? event.target.closest('button, a[href], [role="button"]')
            : null;
        if (!target || target.hasAttribute('data-keep-touch-focus')) return;
        setTimeout(function() {
            if (document.activeElement === target && typeof target.blur === 'function') target.blur();
        }, 0);
    }, true);

    RS.text.utf8Length = function(value) {
        var text = String(value == null ? '' : value);
        if (window.TextEncoder) return new TextEncoder().encode(text).length;
        return unescape(encodeURIComponent(text)).length;
    };

    RS.text.truncateUtf8 = function(value, maxBytes) {
        var result = '';
        var used = 0;
        Array.from(String(value == null ? '' : value)).some(function(character) {
            var bytes = RS.text.utf8Length(character);
            if (used + bytes > maxBytes) return true;
            result += character;
            used += bytes;
            return false;
        });
        return result;
    };

    RS.ui.bindKeyboardActivation = function(element) {
        if (!element || element._ratspeakKeyboardActivationBound) return;
        element._ratspeakKeyboardActivationBound = true;
        element.addEventListener('keydown', function(event) {
            if (event.target !== element || event.defaultPrevented || event.isComposing) return;
            if (event.key !== 'Enter' && event.key !== ' ') return;
            event.preventDefault();
            element.click();
        });
    };

    var transportLabels = { auto: 'Automatic', on: 'On', off: 'Off' };
    var transportChoices = [
        { label: 'Automatic', value: 'auto', hint: 'Relays only over suitable non-radio connections.' },
        { label: 'On', value: 'on', hint: 'Always relay traffic.' },
        { label: 'Off', value: 'off', hint: 'Never relay traffic.' }
    ];

    function elementRef(elOrId) {
        return typeof elOrId === 'string' ? document.getElementById(elOrId) : elOrId;
    }

    var helpPopover = null;
    var helpTrigger = null;
    var helpPinned = false;

    function ensureHelpPopover() {
        if (helpPopover) return helpPopover;
        helpPopover = document.createElement('div');
        helpPopover.id = 'rs-help-popover';
        // The kit tooltip, placed beside its info icon button.
        helpPopover.className = 'ui-tooltip rs-help-popover';
        helpPopover.setAttribute('role', 'tooltip');
        helpPopover.hidden = true;
        document.body.appendChild(helpPopover);
        return helpPopover;
    }

    function positionHelpPopover() {
        if (!helpTrigger || !helpPopover || helpPopover.hidden) return;
        var margin = 12;
        var gap = 8;
        var triggerRect = helpTrigger.getBoundingClientRect();
        var popoverRect = helpPopover.getBoundingClientRect();
        var safe = safeAreaInsets();
        var minTop = safe.top + margin;
        var maxBottom = window.innerHeight - safe.bottom - margin;
        var left = triggerRect.left + (triggerRect.width - popoverRect.width) / 2;
        left = Math.max(safe.left + margin,
            Math.min(left, window.innerWidth - safe.right - popoverRect.width - margin));
        var top = triggerRect.bottom + gap;
        var placement = 'below';
        if (top + popoverRect.height > maxBottom &&
            triggerRect.top - gap - popoverRect.height >= minTop) {
            top = triggerRect.top - gap - popoverRect.height;
            placement = 'above';
        }
        top = Math.max(minTop, Math.min(top, maxBottom - popoverRect.height));
        helpPopover.style.left = Math.round(left) + 'px';
        helpPopover.style.top = Math.round(top) + 'px';
        helpPopover.dataset.placement = placement;
    }

    function closeHelpPopover() {
        if (!helpTrigger) return;
        helpTrigger.classList.remove('open');
        helpTrigger.setAttribute('aria-expanded', 'false');
        helpTrigger.removeAttribute('aria-describedby');
        helpTrigger = null;
        helpPinned = false;
        if (helpPopover) {
            helpPopover.classList.remove('open');
            helpPopover.hidden = true;
        }
    }

    function openHelpPopover(trigger, pinned) {
        var text = trigger && trigger.getAttribute('data-tooltip');
        if (!text) return;
        if (helpTrigger && helpTrigger !== trigger) closeHelpPopover();
        var popover = ensureHelpPopover();
        helpTrigger = trigger;
        helpPinned = !!pinned;
        popover.textContent = text;
        popover.hidden = false;
        trigger.classList.add('open');
        trigger.setAttribute('aria-expanded', 'true');
        trigger.setAttribute('aria-describedby', popover.id);
        positionHelpPopover();
        requestAnimationFrame(function() {
            if (helpTrigger === trigger) popover.classList.add('open');
        });
    }

    RS.ui.bindHelpPopovers = function(root) {
        var scope = root || document;
        var triggers = scope.querySelectorAll('[data-tooltip]');
        triggers.forEach(function(trigger) {
            if (trigger._ratspeakHelpPopoverBound) return;
            trigger._ratspeakHelpPopoverBound = true;
            trigger.setAttribute('aria-expanded', 'false');
            trigger.addEventListener('click', function(event) {
                event.preventDefault();
                event.stopPropagation();
                if (helpTrigger === trigger && helpPinned) closeHelpPopover();
                else openHelpPopover(trigger, true);
            });
            trigger.addEventListener('focus', function() {
                if (RS.ui.prefersKeyboardFocus()) openHelpPopover(trigger, false);
            });
            trigger.addEventListener('blur', function() {
                if (helpTrigger === trigger && !helpPinned) closeHelpPopover();
            });
            trigger.addEventListener('pointerenter', function(event) {
                if (event.pointerType !== 'touch') openHelpPopover(trigger, false);
            });
            trigger.addEventListener('pointerleave', function(event) {
                if (event.pointerType === 'touch' || helpPinned || document.activeElement === trigger) return;
                if (helpTrigger === trigger) closeHelpPopover();
            });
        });
    };

    document.addEventListener('click', function(event) {
        if (helpTrigger && !helpTrigger.contains(event.target)) closeHelpPopover();
    });
    document.addEventListener('keydown', function(event) {
        if (event.key === 'Escape') closeHelpPopover();
    });
    window.addEventListener('resize', positionHelpPopover);
    window.addEventListener('scroll', positionHelpPopover, true);

    function currentNetworkType() {
        if (navigator.connection && navigator.connection.type) return navigator.connection.type;
        if (navigator.connection && navigator.connection.effectiveType) return navigator.connection.effectiveType;
        return 'unknown';
    }

    // A segmented control (Settings › Network › Relay for other devices) or a badge.
    function showTransportMode(el, mode) {
        if (!el) return;
        if (el.getAttribute('role') === 'radiogroup') {
            Array.prototype.forEach.call(el.querySelectorAll('[role="radio"]'), function(btn) {
                btn.setAttribute('aria-checked', btn.getAttribute('data-value') === mode ? 'true' : 'false');
            });
        } else {
            el.textContent = transportLabels[mode] || mode.toUpperCase();
        }
        el.setAttribute('data-value', mode);
    }

    RS.ui.applyTransportModePayload = function(elOrId, data, opts) {
        opts = opts || {};
        var mode = (data && data.mode) || 'off';
        showTransportMode(elementRef(elOrId), mode);
        if (opts.toastSuppressed && data && data.suppressed && typeof showToast === 'function') {
            showToast('Relaying is managed by Ratspeak\u2019s shared service on this device.', 'toast-info', 5000);
        }
    };

    RS.ui.setTransportMode = function(elOrId, mode) {
        var el = elementRef(elOrId);
        var previous = el ? el.getAttribute('data-value') : '';
        showTransportMode(el, mode);
        return RS.invoke('set_transport_mode', {
            args: { mode: mode, network_type: currentNetworkType() }
        }).then(function() {
            return mode;
        }).catch(function(err) {
            if (previous) showTransportMode(el, previous);
            if (typeof showToast === 'function') {
                showToast((err && err.message) || 'Could not change relaying', 'toast-error', 8000);
            }
            return null;
        });
    };

    RS.ui.openTransportModeChoice = function(elOrId) {
        var badge = elementRef(elOrId);
        if (typeof rsChoice !== 'function') return Promise.resolve(null);
        return rsChoice({
            title: 'Relay for other devices',
            message: 'Relay packets for other nodes on the network.',
            choices: transportChoices
        }).then(function(mode) {
            if (!mode) return null;
            var previousText = badge ? badge.textContent : '';
            var previousValue = badge ? badge.getAttribute('data-value') : '';
            if (badge) {
                badge.textContent = transportLabels[mode] || mode;
                badge.setAttribute('data-value', mode);
            }
            return RS.invoke('set_transport_mode', {
                args: { mode: mode, network_type: currentNetworkType() }
            }).then(function() {
                return mode;
            }).catch(function(err) {
                if (badge) {
                    badge.textContent = previousText || 'Off';
                    if (previousValue) badge.setAttribute('data-value', previousValue);
                    else badge.removeAttribute('data-value');
                }
                if (typeof showToast === 'function') {
                    showToast((err && err.message) || 'Could not change Relay for other devices', 'toast-error', 8000);
                }
                return null;
            });
        });
    };

    RS.ui.bindTransportChoice = function(elOrId) {
        var badge = elementRef(elOrId);
        if (!badge || badge._ratspeakTransportChoiceBound) return;
        badge._ratspeakTransportChoiceBound = true;
        function openChoice() {
            RS.ui.openTransportModeChoice(badge);
        }
        badge.addEventListener('click', openChoice);
        badge.addEventListener('keydown', function(e) {
            if (e.key === 'Enter' || e.key === ' ') {
                e.preventDefault();
                openChoice();
            }
        });
    };

    RS.ui.openExistingSheet = function(modalId, overlayId) {
        var modal = elementRef(modalId);
        var overlay = elementRef(overlayId);
        if (!modal) return null;
        modal.classList.add('open');
        if (overlay) overlay.classList.add('active');
        // Feature close callbacks may clear pending edits or secrets. Never
        // replace them with the generic visual close used by simple sheets.
        if (typeof modal._ratspeakDismiss !== 'function') {
            modal._ratspeakDismiss = function() {
                RS.ui.closeExistingSheet(modal, overlay);
            };
        }
        if (!modal._ratspeakEscapeHandler) {
            modal._ratspeakEscapeHandler = function(event) {
                if (event.key === 'Escape' && modal.classList.contains('open')) {
                    event.preventDefault();
                    modal._ratspeakDismiss();
                }
            };
            document.addEventListener('keydown', modal._ratspeakEscapeHandler);
        }
        if (typeof _trapFocus === 'function' && !modal._focusTrapHandler) _trapFocus(modal);
        return modal;
    };

    RS.ui.closeExistingSheet = function(modalId, overlayId) {
        var modal = elementRef(modalId);
        var overlay = elementRef(overlayId);
        if (!modal) return;
        if (modal._ratspeakEscapeHandler) {
            document.removeEventListener('keydown', modal._ratspeakEscapeHandler);
            modal._ratspeakEscapeHandler = null;
        }
        if (typeof _releaseFocus === 'function') _releaseFocus(modal);
        modal.classList.remove('open');
        if (overlay) overlay.classList.remove('active');
    };

    function interfaceLiveStatus(ifaceName) {
        return typeof getInterfaceLiveStatus === 'function' ? getInterfaceLiveStatus(ifaceName) : null;
    }

    function interfaceConfigEnabled(iface) {
        if (!iface || typeof iface !== 'object') return true;
        var enabled = iface.enabled;
        if (enabled === undefined || enabled === null) enabled = iface.interface_enabled;
        if (enabled === undefined || enabled === null) return true;
        return !/^(false|no|0|off)$/i.test(String(enabled).trim());
    }

    RS.ui.createInterfaceRow = function(iface, ifaceType) {
        var row = document.createElement('div');
        row.className = 'hub-iface-row';
        var paused = !interfaceConfigEnabled(iface);
        if (paused) row.classList.add('is-paused');

        var statusDot = document.createElement('span');
        statusDot.className = 'hub-iface-status';
        statusDot.dataset.ifaceName = iface.name;
        var liveData = interfaceLiveStatus(iface.name);
        if (paused) {
            statusDot.classList.add('paused');
            statusDot.title = 'Paused';
        } else if (liveData) {
            statusDot.classList.add(liveData.online ? 'up' : 'down');
            statusDot.title = liveData.online ? 'Connected' : 'Disconnected';
        } else {
            statusDot.classList.add('unknown');
            statusDot.title = 'Waiting for status...';
        }

        var nameSpan = document.createElement('span');
        nameSpan.className = 'hub-iface-name';
        nameSpan.textContent = iface.name;
        nameSpan.title = iface.name;

        var detailSpan = document.createElement('span');
        detailSpan.className = 'hub-iface-detail';
        detailSpan.textContent = iface.ifac_error ? (iface.ifac_migration ? 'IFAC size needs confirmation' : iface.ifac_error) : (typeof getIfaceDetailText === 'function' ? getIfaceDetailText(iface, ifaceType) : '');

        row.appendChild(statusDot);
        row.appendChild(nameSpan);
        row.appendChild(detailSpan);

        var actions = document.createElement('span');
        actions.className = 'hub-iface-actions';
        if (iface.ifac_error && typeof resolveInterfaceIfacUnits === 'function') {
            var unitsBtn = document.createElement('button');
            unitsBtn.className = 'nr-btn-sm nr-btn-muted';
            unitsBtn.textContent = iface.ifac_migration ? 'Confirm size' : 'IFAC settings';
            unitsBtn.addEventListener('click', function() { resolveInterfaceIfacUnits(ifaceType, iface.name, iface); });
            actions.appendChild(unitsBtn);
        }

        var removeBtn = document.createElement('button');
        removeBtn.className = 'danger-btn-sm';
        removeBtn.textContent = 'Remove';
        removeBtn.title = 'Remove this interface';
        removeBtn.addEventListener('click', function() {
            rsConfirm({ message: 'Remove "' + iface.name + '"?', danger: true, confirmText: 'Remove' }).then(function(ok) {
                if (ok) removeHubInterface(ifaceType, iface.name);
            });
        });
        actions.appendChild(removeBtn);
        row.appendChild(actions);

        return row;
    };

    RS.ui.openActionMenu = function(trigger, items, opts) {
        opts = opts || {};
        if (!trigger || !items || !items.length) return Promise.resolve(null);
        if (typeof isCompactLayout === 'function' && isCompactLayout() && typeof rsChoice === 'function' && opts.mobileSheet !== false) {
            var choices = items.filter(function(item) { return !item.separator && !item.disabled; }).map(function(item, idx) {
                return {
                    label: item.label,
                    value: idx,
                    icon: item.icon || '',
                    hint: item.hint || '',
                    danger: !!item.danger
                };
            });
            return rsChoice({
                title: opts.title || 'Actions',
                showTitle: opts.showTitle !== false,
                choices: choices
            }).then(function(idx) {
                if (idx === null || idx === undefined) return null;
                var item = items.filter(function(candidate) { return !candidate.separator && !candidate.disabled; })[idx];
                if (item && typeof item.onSelect === 'function') item.onSelect();
                return item || null;
            });
        }
        if (typeof actionPopover === 'function') {
            actionPopover(trigger, items, opts);
        }
        return Promise.resolve(null);
    };
})();
