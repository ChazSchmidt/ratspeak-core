package org.ratspeak.core

import androidx.startup.InitializationProvider

/** androidx.startup's own provider runs only in the default process; this one runs in `:netui`. */
class NetUiStartupProvider : InitializationProvider()
