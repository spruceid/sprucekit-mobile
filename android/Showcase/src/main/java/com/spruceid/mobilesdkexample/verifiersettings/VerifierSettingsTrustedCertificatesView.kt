package com.spruceid.mobilesdkexample.verifiersettings

import android.content.Context
import android.database.Cursor
import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.draw.scale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.navigation.NavController
import com.spruceid.mobilesdkexample.R
import com.spruceid.mobilesdkexample.db.TrustedCertificates
import com.spruceid.mobilesdkexample.ui.theme.ColorBlue600
import com.spruceid.mobilesdkexample.ui.theme.ColorStone400
import com.spruceid.mobilesdkexample.ui.theme.ColorStone600
import com.spruceid.mobilesdkexample.ui.theme.ColorStone950
import com.spruceid.mobilesdkexample.ui.theme.Inter
import com.spruceid.mobilesdkexample.utils.SimpleAlertDialog
import com.spruceid.mobilesdkexample.utils.activityHiltViewModel
import com.spruceid.mobilesdkexample.viewmodels.FileData
import com.spruceid.mobilesdkexample.viewmodels.TrustedCertificatesViewModel
import kotlinx.coroutines.launch

@Composable
fun VerifierSettingsTrustedCertificatesView(
    navController: NavController
) {
    Column(
        Modifier
            .padding(all = 20.dp)
            .padding(top = 20.dp)
    ) {
        VerifierSettingsTrustedCertificatesHeader(
            onBack = {
                navController.popBackStack()
            }
        )
        VerifierSettingsTrustedCertificatesBody()
    }
}

@Composable
fun VerifierSettingsTrustedCertificatesHeader(
    title: String = "Trusted Certificates",
    onBack: () -> Unit
) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier
            .height(36.dp)
            .clickable {
                onBack()
            }
    ) {
        Image(
            painter = painterResource(id = R.drawable.chevron),
            contentDescription = stringResource(id = R.string.chevron),
            modifier = Modifier
                .rotate(180f)
                .scale(0.4f)
        )
        Text(
            text = title,
            fontFamily = Inter,
            fontWeight = FontWeight.SemiBold,
            fontSize = 20.sp,
            color = ColorStone950
        )
        Spacer(Modifier.weight(1f))
    }
}

@Composable
fun VerifierSettingsTrustedCertificatesBody() {
    val trustedCertificatesViewModel: TrustedCertificatesViewModel = activityHiltViewModel()
    val trustedCertificates by trustedCertificatesViewModel.trustedCertificates.collectAsState()

    TrustedCertificatesListBody(
        certificates = trustedCertificates.map {
            CertificateListItem(id = it.id, name = it.name, content = it.content)
        },
        onAdd = { file ->
            trustedCertificatesViewModel.saveCertificate(
                TrustedCertificates(
                    name = file.name,
                    content = file.content
                )
            )
        },
        onDelete = { id -> trustedCertificatesViewModel.deleteCertificate(id) }
    )
}

data class CertificateListItem(val id: Long, val name: String, val content: String)

/**
 * A list of PEM certificates with "+ New Certificate" (file picker) and delete. A picked PEM or DER
 * certificate is stored as PEM; any other file is refused with a dialog.
 */
@Composable
fun TrustedCertificatesListBody(
    certificates: List<CertificateListItem>,
    onAdd: suspend (FileData) -> Unit,
    onDelete: suspend (Long) -> Unit,
    explanation: String? = null,
    emptyMessage: String? = null
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var importError by remember { mutableStateOf<String?>(null) }

    val filePickerLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.OpenMultipleDocuments()
    ) { uris: List<Uri>? ->
        uris?.let {
            val refused = mutableListOf<String>()
            val selectedFiles = it.mapNotNull { uri ->
                val name = getFileName(context, uri) ?: "Unknown Name"
                try {
                    FileData(name, readCertificateFile(context, uri))
                } catch (e: CertificateFileException) {
                    refused.add("$name: ${e.message}")
                    null
                }
            }
            if (refused.isNotEmpty()) {
                importError = refused.joinToString("\n")
            }

            selectedFiles.forEach { file ->
                scope.launch {
                    onAdd(file)
                }
            }
        }
    }
    importError?.let { message ->
        AlertDialog(
            onDismissRequest = { importError = null },
            confirmButton = {
                TextButton(onClick = { importError = null }) { Text("OK") }
            },
            title = { Text("Certificate not added") },
            text = { Text(message) }
        )
    }
    Row(
        modifier = Modifier
            .padding(top = 20.dp)
    ) {
        Spacer(Modifier.weight(1f))
        Text(
            text = "+ New Certificate",
            fontFamily = Inter,
            fontWeight = FontWeight.SemiBold,
            fontSize = 14.sp,
            color = ColorBlue600,
            modifier = Modifier.clickable {
                // Certificates are published as .pem (x-pem-file), .crt / .cer
                // (x-x509-ca-cert, pkix-cert) or with no specific type.
                filePickerLauncher.launch(
                    arrayOf(
                        "application/x-x509-ca-cert",
                        "application/x-pem-file",
                        "application/pkix-cert",
                        "application/octet-stream"
                    )
                )
            }
        )
    }

    explanation?.let {
        Text(
            text = it,
            fontFamily = Inter,
            fontWeight = FontWeight.Normal,
            fontSize = 14.sp,
            color = ColorStone600,
            modifier = Modifier.padding(top = 10.dp)
        )
    }

    Spacer(modifier = Modifier.height(16.dp))

    if (certificates.isEmpty() && emptyMessage != null) {
        Text(
            text = emptyMessage,
            fontFamily = Inter,
            fontWeight = FontWeight.Normal,
            fontSize = 16.sp,
            color = ColorStone400,
            modifier = Modifier.padding(top = 20.dp)
        )
    }

    LazyColumn {
        items(certificates) { certificate ->
            Column(
                modifier = Modifier.padding(vertical = 12.dp)
            ) {
                SimpleAlertDialog(
                    trigger = {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically
                        ) {
                            Text(
                                text = certificate.name,
                                fontFamily = Inter,
                                fontWeight = FontWeight.SemiBold,
                                fontSize = 18.sp,
                                color = ColorStone950,
                                modifier = Modifier.weight(4f)
                            )
                            Spacer(Modifier.weight(1f))
                            Icon(
                                imageVector = Icons.Default.Delete,
                                contentDescription = stringResource(id = R.string.delete),
                                tint = ColorStone950,
                                modifier = Modifier.clickable {
                                    scope.launch {
                                        onDelete(certificate.id)
                                    }
                                }
                            )
                        }
                    },
                    message = certificate.content
                )
            }
            HorizontalDivider()
        }
    }
}

/**
 * The certificates in the file at [uri], as PEM (see [certificateFileToPem]).
 *
 * @throws CertificateFileException when the file can't be read or holds no certificate.
 */
fun readCertificateFile(context: Context, uri: Uri): String {
    val bytes = try {
        context.contentResolver.openInputStream(uri)?.use { it.readBytes() }
    } catch (e: Exception) {
        throw CertificateFileException("The file could not be read: ${e.message}")
    } ?: throw CertificateFileException("The file could not be read.")
    return certificateFileToPem(bytes)
}

fun getFileName(context: Context, uri: Uri): String? {
    return try {
        context.contentResolver.query(uri, null, null, null, null)?.use { cursor: Cursor ->
            val nameIndex = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
            if (cursor.moveToFirst() && nameIndex >= 0) {
                cursor.getString(nameIndex)
            } else {
                null
            }
        }
    } catch (e: Exception) {
        "Unknown Name"
    }
}