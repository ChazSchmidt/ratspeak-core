package org.ratspeak.core.client;

oneway interface IRatspeakHostListener {
    void onHostState(int state, String reason);
}
