package org.ratspeak.core.client;

import org.ratspeak.core.client.IRatspeakHostListener;

/**
 * Ratspeak Core's service, for apps signed with its key. Lifecycle only:
 * app traffic goes over the host connection, never through this binder.
 */
interface IRatspeakHost {
    int state();
    String failure();
    void addListener(IRatspeakHostListener listener);
    void removeListener(IRatspeakHostListener listener);
    void start();
    void stop();
    /** Clears a secret copied at `copiedAt` (its clip's timestamp) at `deadline` (elapsedRealtime). */
    void scheduleSecretClear(long copiedAt, long deadline);
    /** One end of a socket pair the host serves as the caller's app; null while it is not serving. */
    ParcelFileDescriptor openConnection();
    /** Stops and starts the host in one service run; starting needs no binder. */
    void restart();
}
