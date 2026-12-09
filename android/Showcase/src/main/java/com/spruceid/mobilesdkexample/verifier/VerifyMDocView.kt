package com.spruceid.mobilesdkexample.verifier

import android.bluetooth.BluetoothAdapter
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.PagerState
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.BottomAppBar
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.navigation.NavController
import com.google.accompanist.permissions.ExperimentalPermissionsApi
import com.spruceid.mobile.sdk.BLESessionStateDelegate
import com.spruceid.mobile.sdk.IsoMdlReader
import com.spruceid.mobile.sdk.getBluetoothManager
import com.spruceid.mobile.sdk.getPermissions
import com.spruceid.mobile.sdk.nfc.rememberNfcReaderEngagement
import com.spruceid.mobile.sdk.rs.ReaderHandover
import com.spruceid.mobile.sdk.rs.VerifiedDocument
import com.spruceid.mobilesdkexample.ErrorView
import com.spruceid.mobilesdkexample.LoadingView
import com.spruceid.mobilesdkexample.R
import com.spruceid.mobilesdkexample.ScanningComponent
import com.spruceid.mobilesdkexample.ScanningType
import com.spruceid.mobilesdkexample.db.VerificationActivityLogs
import com.spruceid.mobilesdkexample.navigation.Screen
import com.spruceid.mobilesdkexample.ui.theme.ColorBase50
import com.spruceid.mobilesdkexample.ui.theme.ColorBase600
import com.spruceid.mobilesdkexample.ui.theme.ColorBlue600
import com.spruceid.mobilesdkexample.ui.theme.ColorStone300
import com.spruceid.mobilesdkexample.ui.theme.Inter
import com.spruceid.mobilesdkexample.utils.Toast
import com.spruceid.mobilesdkexample.utils.activityHiltViewModel
import com.spruceid.mobilesdkexample.utils.checkAndRequestBluetoothPermissions
import com.spruceid.mobilesdkexample.utils.getCurrentSqlDate
import com.spruceid.mobilesdkexample.viewmodels.TrustedCertificatesViewModel
import com.spruceid.mobilesdkexample.viewmodels.VerificationActivityLogsViewModel
import kotlinx.coroutines.launch

val defaultElements: Map<String, Map<String, Boolean>> =
    mapOf(
        "org.iso.18013.5.1" to mapOf(
            // Mandatory
            "family_name" to false,
            "given_name" to false,
            "birth_date" to false,
            "issue_date" to false,
            "expiry_date" to false,
            "issuing_country" to false,
            "issuing_authority" to false,
            "document_number" to false,
            "portrait" to false,
            "driving_privileges" to false,
            // Optional
            "middle_name" to false,
            "birth_place" to false,
            "resident_address" to false,
            "height" to false,
            "weight" to false,
            "eye_colour" to false,
            "hair_colour" to false,
            "organ_donor" to false,
            "sex" to false,
            "nationality" to false,
            "place_of_issue" to false,
            "signature" to false,
            "phone_number" to false,
            "email_address" to false,
            "emergency_contact" to false,
            "vehicle_class" to false,
            "endorsements" to false,
            "restrictions" to false,
            "barcode_data" to false,
            "card_design_issuer" to false,
            "card_expiry_date" to false,
            "time_of_issue" to false,
            "time_of_expiry" to false,
            "portrait_capture_date" to false,
            "signature_capture_date" to false,
            "document_discriminator" to false,
            "audit_information" to false,
            "compliance_type" to false,
            "permit_identifier" to false,
            "veteran_indicator" to false,
            "resident_city" to false,
            "resident_postal_code" to false,
            "resident_state" to false,
            "issuing_jurisdiction" to false,
            "age_over_18" to false,
            "age_over_21" to false,
        ),
        "org.iso.18013.5.1.aamva" to mapOf(
            "DHS_compliance" to false,
            "DHS_temporary_lawful_status" to false,
            "real_id" to false,
            "jurisdiction_version" to false,
            "jurisdiction_id" to false,
            "organ_donor" to false,
            "domestic_driving_privileges" to false,
            "veteran" to false,
            "sex" to false,
            "name_suffix" to false
        )
    )

val ageOver18Elements: Map<String, Map<String, Boolean>> =
    mapOf(
        "org.iso.18013.5.1" to mapOf(
            "age_over_18" to false,
        )
    )

/** ISO 18013-5 mobile driver's license doctype. */
const val MDL_DOC_TYPE = "org.iso.18013.5.1.mDL"

/** ISO/IEC TS 23220-4 Annex C Photo ID doctype (spelled with a lowercase `id` in the spec). */
const val PHOTO_ID_DOC_TYPE = "org.iso.23220.photoid.1"

/**
 * Photo-ID-specific namespace (Annex C table 2). Identical in spelling to [PHOTO_ID_DOC_TYPE],
 * which the spec reuses -- named separately so the doctype and namespace layers of a request stay
 * distinguishable at a glance.
 */
const val PHOTO_ID_NAMESPACE = "org.iso.23220.photoid.1"

/**
 * Photo ID data elements, split between the ISO/IEC 23220-2 common namespace (Annex C table 1)
 * and the Photo ID specific namespace (Annex C table 2).
 */
val photoIdElements: Map<String, Map<String, Boolean>> =
    mapOf(
        "org.iso.23220.1" to mapOf(
            // Mandatory
            "family_name_unicode" to false,
            "given_name_unicode" to false,
            "birth_date" to false,
            "portrait" to false,
            "issue_date" to false,
            "expiry_date" to false,
            "issuing_authority_unicode" to false,
            "issuing_country" to false,
            "age_over_18" to false,
            // Recommended
            "age_in_years" to false,
            "age_birth_year" to false,
            // Optional
            "portrait_capture_date" to false,
            "birthplace" to false,
            "name_at_birth" to false,
            "resident_address_unicode" to false,
            "resident_city_unicode" to false,
            "resident_postal_code" to false,
            "resident_country" to false,
            "resident_city_latin1" to false,
            "sex" to false,
            "nationality" to false,
            "document_number" to false,
            "issuing_subdivision" to false,
            "family_name_latin1" to false,
            "given_name_latin1" to false,
        ),
        PHOTO_ID_NAMESPACE to mapOf(
            "person_id" to false,
            "birth_country" to false,
            "birth_state" to false,
            "birth_city" to false,
            "administrative_number" to false,
            "resident_street" to false,
            "resident_house_number" to false,
            "travel_document_number" to false,
            "resident_state" to false,
        )
    )

/** What the mdoc reader asks for: which document type, and which data elements. */
enum class MDocVerificationProfile {
    /** ISO 18013-5 mobile driver's license. */
    MDL,

    /** ISO 18013-5 mobile driver's license, requesting only `age_over_18`. */
    MDL_AGE_OVER_18,

    /** ISO/IEC TS 23220-4 Annex C Photo ID. */
    PHOTO_ID;

    /**
     * Requested data elements, keyed by document type, then namespace, then element identifier.
     * The value is the reader's intent to retain the element.
     */
    val requestedItems: Map<String, Map<String, Map<String, Boolean>>>
        get() = when (this) {
            MDL -> mapOf(MDL_DOC_TYPE to defaultElements)
            MDL_AGE_OVER_18 -> mapOf(MDL_DOC_TYPE to ageOver18Elements)
            PHOTO_ID -> mapOf(PHOTO_ID_DOC_TYPE to photoIdElements)
        }
}

enum class State {
    ENABLE_BLUETOOTH,
    SCANNING,
    TRANSMITTING,
    DONE,

    /** The holder ended the session without sending a response. */
    ENDED
}

@OptIn(
    ExperimentalMaterial3Api::class,
    ExperimentalPermissionsApi::class
)
@Composable
fun VerifyMDocView(
    navController: NavController,
    profile: MDocVerificationProfile = MDocVerificationProfile.MDL
) {
    val verificationActivityLogsViewModel: VerificationActivityLogsViewModel =
        activityHiltViewModel()
    val trustedCertificatesViewModel: TrustedCertificatesViewModel = activityHiltViewModel()
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var reader by remember { mutableStateOf<IsoMdlReader?>(null) }

    var scanProcessState by remember {
        mutableStateOf(State.ENABLE_BLUETOOTH)
    }

    var documents by remember { mutableStateOf<List<VerifiedDocument>>(emptyList()) }
    var failedDocTypes by remember { mutableStateOf<List<String>>(emptyList()) }
    var warnings by remember { mutableStateOf<List<String>>(emptyList()) }
    var responseProcessingErrors by remember { mutableStateOf<String?>(null) }

    var isBluetoothEnabled by remember {
        mutableStateOf(getBluetoothManager(context)!!.adapter.isEnabled)
    }

    val launcherMultiplePermissions = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions()
    ) { permissionsMap ->
        val areGranted = permissionsMap.values.reduce { acc, next -> acc && next }
        if (!areGranted) {
            // @TODO: Show dialog
        }
    }

    DisposableEffect(Unit) {
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context?, intent: Intent?) {
                if (intent?.action == BluetoothAdapter.ACTION_STATE_CHANGED) {
                    val state =
                        intent.getIntExtra(BluetoothAdapter.EXTRA_STATE, BluetoothAdapter.ERROR)
                    when (state) {
                        BluetoothAdapter.STATE_OFF -> isBluetoothEnabled = false
                        BluetoothAdapter.STATE_ON -> isBluetoothEnabled = true
                        else -> {}
                    }
                }
            }
        }
        val filter = IntentFilter(BluetoothAdapter.ACTION_STATE_CHANGED)
        context.registerReceiver(receiver, filter)
        onDispose {
            context.unregisterReceiver(receiver)
        }
    }

    LaunchedEffect(key1 = isBluetoothEnabled) {
        checkAndRequestBluetoothPermissions(
            context,
            getPermissions().toTypedArray(),
            launcherMultiplePermissions
        )
        if (isBluetoothEnabled) {
            scanProcessState = State.SCANNING
        }
    }

    val bleCallback: BLESessionStateDelegate = object : BLESessionStateDelegate() {
        override fun update(state: Map<String, Any>) {
            if (state.containsKey("mdl")) {
                // This callback runs on the BLE thread, and verification can fetch a CRL over
                // the network: verify off it, then update the UI on the main thread.
                val bytes = state["mdl"] as ByteArray
                val current = reader
                scope.launch {
                    val response = current?.verifyResponse(bytes)
                    if (response != null) {
                        documents = response.documents
                        failedDocTypes = response.failedDocTypes
                        warnings = response.warnings
                        responseProcessingErrors = response.errors
                    }
                    scanProcessState = State.DONE
                }
            } else if (state.containsKey("sessionEnded")) {
                // For example, the holder declined the request.
                scanProcessState = State.ENDED
            }
        }

        override fun error(error: Exception) {
            TODO("Not yet implemented")
        }
    }

    fun back() {
        navController.navigate(
            Screen.HomeScreen.route.replace("{tab}", "verifier")
        ) {
            popUpTo(0)
        }
    }

    fun onHandover(handover: ReaderHandover) {
        scanProcessState = State.TRANSMITTING
        checkAndRequestBluetoothPermissions(
            context.applicationContext,
            getPermissions().toTypedArray(),
            launcherMultiplePermissions
        )
        val bluetooth = getBluetoothManager(context.applicationContext)
        scope.launch {
            try {
                reader = IsoMdlReader(
                    bleCallback,
                    handover,
                    profile.requestedItems,
                    trustedCertificatesViewModel.trustedCertificates.value.map {
                        it.content
                    },
                    bluetooth!!,
                    context.applicationContext,
                )
            } catch (e: Exception) {
                e.localizedMessage?.let { Toast.showError(it) }
                back()
            }

        }
    }

    val pagerState = rememberPagerState(initialPage = 0, pageCount = { 2 })

    // Only engage NFC taps while the user is actively on the NFC tab and
    // we're still in SCANNING. The SDK keeps reader mode on regardless so
    // the device stays in initiator role (suppressing wallet pickers,
    // foreign HCE, and OS tag dispatchers).
    val nfcActive = scanProcessState == State.SCANNING && pagerState.settledPage == 1
    val nfcPhase by rememberNfcReaderEngagement(
        onHandover = ::onHandover,
        active = nfcActive,
    )

    when (scanProcessState) {
        State.ENABLE_BLUETOOTH -> if (!isBluetoothEnabled) {
            Box(
                Modifier
                    .padding(vertical = 40.dp)
                    .padding(horizontal = 30.dp)
                    .navigationBarsPadding()
            ) {
                Column(
                    verticalArrangement = Arrangement.Center,
                    horizontalAlignment = Alignment.CenterHorizontally,
                    modifier = Modifier.fillMaxSize()
                ) {
                    Text(
                        text = "Enable Bluetooth to start",
                        fontFamily = Inter,
                        fontWeight = FontWeight.Normal,
                        fontSize = 16.sp,
                        modifier = Modifier.padding(vertical = 20.dp)
                    )
                }
                Column(
                    modifier = Modifier.fillMaxSize(),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.Bottom
                ) {
                    Button(
                        onClick = ::back,
                        shape = RoundedCornerShape(5.dp),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = Color.Transparent,
                            contentColor = Color.Black,
                        ),
                        border = BorderStroke(1.dp, ColorStone300),
                        modifier = Modifier
                            .fillMaxWidth()
                    ) {
                        Text(
                            text = "Cancel",
                            fontFamily = Inter,
                            fontWeight = FontWeight.SemiBold,
                            color = Color.Black,
                        )
                    }
                }
            }
        }

        State.SCANNING -> Column(modifier = Modifier.fillMaxSize()) {
            Box(modifier = Modifier.weight(1f)) {
                HorizontalPager(state = pagerState) { page ->
                    when (page) {
                        0 -> ScanningComponent(
                            ScanningType.QRCODE,
                            title = "",
                            subtitle = "",
                            onRead = { uri -> onHandover(ReaderHandover.newQr(uri)) },
                            onCancel = ::back,
                        )
                        1 -> VerifyMDocNfcTab(
                            phase = nfcPhase,
                            onCancel = ::back,
                        )
                    }
                }
            }
            VerifyMDocEngagementTabs(pagerState) { index ->
                scope.launch { pagerState.animateScrollToPage(index) }
            }
        }

        State.TRANSMITTING -> LoadingView("Verifying...", "Cancel", ::back)
        State.DONE -> VerifierMDocResultView(
            documents = documents,
            failedDocTypes = failedDocTypes,
            warnings = warnings,
            responseProcessingErrors = responseProcessingErrors,
            onClose = ::back,
            logVerification = { title, issuer, status ->
                scope.launch {
                    verificationActivityLogsViewModel.saveVerificationActivityLog(
                        VerificationActivityLogs(
                            credentialTitle = title,
                            issuer = issuer,
                            status = status,
                            verificationDateTime = getCurrentSqlDate(),
                            additionalInformation = ""
                        )
                    )
                }
            }
        )

        State.ENDED -> ErrorView(
            errorTitle = "The holder declined or ended the session.",
            errorDetails = "The holder ended the Bluetooth session before sending a response. " +
                "No data was received.",
            onClose = ::back
        )
    }
}

@Composable
private fun VerifyMDocEngagementTabs(
    pagerState: PagerState,
    changeTab: (Int) -> Unit,
) {
    val icons = listOf(
        R.drawable.qrcode_scanner to "QR code engagement",
        R.drawable.wallet to "NFC engagement",
    )
    BottomAppBar(containerColor = ColorBase50) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceEvenly,
        ) {
            icons.forEachIndexed { index, (drawable, alt) ->
                Button(
                    onClick = { changeTab(index) },
                    modifier = Modifier.weight(1f),
                    contentPadding = PaddingValues(0.dp),
                    colors = ButtonDefaults.buttonColors(containerColor = Color.Transparent),
                ) {
                    val active = pagerState.currentPage == index
                    Image(
                        painter = painterResource(id = drawable),
                        contentDescription = alt,
                        colorFilter = ColorFilter.tint(
                            if (active) ColorBlue600 else ColorBase600,
                        ),
                        modifier = Modifier
                            .width(32.dp)
                            .height(32.dp)
                            .padding(end = 3.dp)
                            .drawBehind {
                                drawLine(
                                    color = if (active) ColorBlue600 else Color.Transparent,
                                    start = androidx.compose.ui.geometry.Offset(0f, 0f),
                                    end = androidx.compose.ui.geometry.Offset(size.width, 0f),
                                    strokeWidth = 4.dp.toPx(),
                                )
                            },
                    )
                }
            }
        }
    }
}
