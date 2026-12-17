package org.ratspeak.core

/**
 * When this window asks for Bluetooth (Android's Nearby devices), free of
 * Android types for tests. A request that reaches a window not yet in front
 * (Ratspeak's hand-off lands before the activity resumes) waits for it; the
 * window asks on its own at most once per process and never while an answer
 * is pending; after "Don't allow" twice (Android's own limit) only Settings
 * can grant it, so the user's asks go there and arrivals ask nothing.
 */
class BlePermissionGate {
    enum class Status { GRANTED, PROMPT, BLOCKED }

    /** ARRIVAL: the window came on screen with Bluetooth Peer waiting. USER: someone asked. */
    enum class Kind { ARRIVAL, USER }

    enum class Action { NONE, GRANTED, ASK, SETTINGS }

    private var resumed = false
    private var inFlight = false
    private var asked = false
    private var pending: Kind? = null

    fun request(kind: Kind, status: Status): Action {
        if (status == Status.GRANTED) {
            pending = null
            return Action.GRANTED
        }
        if (inFlight) return Action.NONE
        if (kind == Kind.ARRIVAL && (asked || status == Status.BLOCKED)) return Action.NONE
        if (!resumed) {
            if (pending != Kind.USER) pending = kind
            return Action.NONE
        }
        pending = null
        if (status == Status.BLOCKED) return Action.SETTINGS
        inFlight = true
        asked = true
        return Action.ASK
    }

    /** The window is in front: a request that waited for it runs now. */
    fun resumed(status: Status): Action {
        resumed = true
        val kind = pending ?: return Action.NONE
        pending = null
        return request(kind, status)
    }

    fun paused() {
        resumed = false
    }

    fun answered() {
        inFlight = false
    }

    companion object {
        /** `blocked` is what the last answer left; `rationale` is Android's should-show. */
        fun status(granted: Boolean, blocked: Boolean, rationale: Boolean): Status = when {
            granted -> Status.GRANTED
            blocked && !rationale -> Status.BLOCKED
            else -> Status.PROMPT
        }

        /**
         * Whether only Settings can grant it after an answer: a denial Android
         * will not ask about again leaves no rationale. A dismissed prompt
         * (no results) changes nothing.
         */
        fun blockedAfter(answered: Boolean, granted: Boolean, rationale: Boolean, before: Boolean): Boolean = when {
            !answered -> before
            granted -> false
            else -> !rationale
        }
    }
}
