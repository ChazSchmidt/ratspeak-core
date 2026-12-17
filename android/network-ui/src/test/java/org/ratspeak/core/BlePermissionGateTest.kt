package org.ratspeak.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.ratspeak.core.BlePermissionGate.Action
import org.ratspeak.core.BlePermissionGate.Kind
import org.ratspeak.core.BlePermissionGate.Status

class BlePermissionGateTest {
    private fun inFront() = BlePermissionGate().apply { resumed(Status.PROMPT) }

    // On a Pixel, Ratspeak's "Needs permission" reached this window
    // while it was still behind, and the ask went nowhere. It waits for the
    // window to come to the front, then asks.
    @Test
    fun aHandOffBeforeTheWindowIsInFrontAsksOnArrival() {
        val gate = BlePermissionGate()
        assertEquals(Action.NONE, gate.request(Kind.USER, Status.PROMPT))
        assertEquals(Action.ASK, gate.resumed(Status.PROMPT))
        assertEquals(Action.NONE, gate.resumed(Status.PROMPT))
    }

    @Test
    fun aRequestThatWaitedIsGrantedOrSentToSettingsByThen() {
        val granted = BlePermissionGate()
        granted.request(Kind.USER, Status.PROMPT)
        assertEquals(Action.GRANTED, granted.resumed(Status.GRANTED))
        val blocked = BlePermissionGate()
        blocked.request(Kind.USER, Status.BLOCKED)
        assertEquals(Action.SETTINGS, blocked.resumed(Status.BLOCKED))
    }

    @Test
    fun theUsersAskOutranksAnArrivalWhileBehind() {
        val gate = BlePermissionGate()
        gate.request(Kind.USER, Status.PROMPT)
        gate.request(Kind.ARRIVAL, Status.PROMPT)
        assertEquals(Action.SETTINGS, gate.resumed(Status.BLOCKED))
    }

    // Coming to the front with Bluetooth Peer waiting asks once; a denial
    // is not asked again on every return.
    @Test
    fun anArrivalAsksOnceAndNeverLoopsAfterADenial() {
        val gate = inFront()
        assertEquals(Action.ASK, gate.request(Kind.ARRIVAL, Status.PROMPT))
        gate.paused()
        gate.answered()
        assertEquals(Action.NONE, gate.resumed(Status.PROMPT))
        assertEquals(Action.NONE, gate.request(Kind.ARRIVAL, Status.PROMPT))
        gate.paused()
        assertEquals(Action.NONE, gate.resumed(Status.PROMPT))
        assertEquals(Action.NONE, gate.request(Kind.ARRIVAL, Status.PROMPT))
        assertEquals("the user may still ask", Action.ASK, gate.request(Kind.USER, Status.PROMPT))
    }

    @Test
    fun oneAskAtATime() {
        val gate = inFront()
        assertEquals(Action.ASK, gate.request(Kind.USER, Status.PROMPT))
        assertEquals(Action.NONE, gate.request(Kind.USER, Status.PROMPT))
        assertEquals(Action.NONE, gate.request(Kind.ARRIVAL, Status.PROMPT))
        gate.answered()
        assertEquals(Action.ASK, gate.request(Kind.USER, Status.PROMPT))
    }

    // After "Don't allow" Android shows no prompt: arrivals stay quiet and
    // the user's ask opens Settings.
    @Test
    fun donTAskAgainSendsTheUserToSettings() {
        val gate = inFront()
        assertEquals(Action.NONE, gate.request(Kind.ARRIVAL, Status.BLOCKED))
        assertEquals(Action.SETTINGS, gate.request(Kind.USER, Status.BLOCKED))
        assertEquals(Action.SETTINGS, gate.request(Kind.USER, Status.BLOCKED))
    }

    @Test
    fun grantedNeedsNoAsk() {
        val gate = BlePermissionGate()
        assertEquals(Action.GRANTED, gate.request(Kind.USER, Status.GRANTED))
        assertEquals(Action.GRANTED, gate.request(Kind.ARRIVAL, Status.GRANTED))
        assertEquals(Action.NONE, gate.resumed(Status.GRANTED))
    }

    @Test
    fun statusFromWhatAndroidReports() {
        assertEquals(Status.GRANTED, BlePermissionGate.status(granted = true, blocked = true, rationale = false))
        assertEquals(Status.PROMPT, BlePermissionGate.status(granted = false, blocked = false, rationale = false))
        assertEquals(Status.PROMPT, BlePermissionGate.status(granted = false, blocked = true, rationale = true))
        assertEquals(Status.BLOCKED, BlePermissionGate.status(granted = false, blocked = true, rationale = false))
    }

    @Test
    fun onlyADenialWithoutRationaleBlocks() {
        assertTrue(BlePermissionGate.blockedAfter(answered = true, granted = false, rationale = false, before = false))
        assertFalse(BlePermissionGate.blockedAfter(answered = true, granted = false, rationale = true, before = true))
        assertFalse(BlePermissionGate.blockedAfter(answered = true, granted = true, rationale = false, before = true))
        assertTrue(BlePermissionGate.blockedAfter(answered = false, granted = false, rationale = false, before = true))
        assertFalse(BlePermissionGate.blockedAfter(answered = false, granted = false, rationale = false, before = false))
    }
}
