package org.ratspeak.android

import android.app.Activity
import android.os.Bundle

/**
 * Receives USB_DEVICE_ATTACHED for a known radio chipset. Being visible for a
 * moment lets it start the network service, whose supervisor then reads the
 * device; it shows nothing and finishes at once.
 */
class UsbAttachActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        RatspeakService.start(this, RatspeakService.ACTION_USB_ATTACHED)
        finish()
    }
}
