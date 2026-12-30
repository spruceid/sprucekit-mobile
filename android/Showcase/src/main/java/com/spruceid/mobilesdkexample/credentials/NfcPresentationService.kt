package com.spruceid.mobilesdkexample.credentials

import android.content.ComponentName
import com.spruceid.mobile.sdk.nfc.BaseNfcPresentationService
import com.spruceid.mobile.sdk.nfc.NfcPresentationError
import com.spruceid.mobile.sdk.rs.NegotiatedCarrierInfo
import com.spruceid.mobilesdkexample.utils.Toast

class NfcPresentationService : BaseNfcPresentationService() {

    override fun shouldPerformHandoverEngagement(): Boolean {
        return appInForeground() && shareScreenCallback != null
    }

    override fun negotiationStarted() {
        tapCallback?.invoke(true)
    }

    override fun negotiationEnded() {
        tapCallback?.invoke(false)
    }

    override fun negotiationFailed(error: NfcPresentationError) {

        if (!appInForeground()) {
            return // Should be unreachable
        }
        Toast.showError(error.humanReadable)
    }

    override fun negotiatedTransport(carrierInfo: NegotiatedCarrierInfo) {
        shareScreenCallback?.let {
            it(carrierInfo)
        } ?: run {
            Toast.showWarning("Please select a credential.")
        }
    }

    override fun componentName(): ComponentName {
        return ComponentName(applicationContext, NfcPresentationService::class.java)
    }

    companion object {
        /** Called with true when a tap starts, and with false when the phone left the reader. */
        var tapCallback: ((onReader: Boolean) -> Unit)? = null

        var shareScreenCallback: ((carrierInfo: NegotiatedCarrierInfo) -> Unit)? = null
    }
}
