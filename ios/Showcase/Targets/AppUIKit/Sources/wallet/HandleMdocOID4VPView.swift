import SpruceIDMobileSdk
import SpruceIDMobileSdkRs
import SwiftUI

struct HandleMdocOID4VP: Hashable {
    var url: String
    var credentialPackId: String?
}

public enum MdocOID4VPState {
    case err, selectCredential, selectiveDisclosure, loading, none
}

public class MdocOID4VPError {
    let title: String
    let details: String

    init(title: String, details: String) {
        self.title = title
        self.details = details
    }
}

struct HandleMdocOID4VPView: View {
    @EnvironmentObject private var credentialPackObservable:
        CredentialPackObservable
    @EnvironmentObject private var keyManager: KeyManager
    @Binding var path: NavigationPath
    var credentialPackId: String?

    var url: String

    @State private var handler: Oid4vp180137?
    @State private var request: InProgressRequest180137?
    @State private var selectedMatch: RequestMatch180137?
    @State private var credentialPacks: [CredentialPack] = []

    @State private var err: MdocOID4VPError?
    @State private var state = MdocOID4VPState.none

    func presentCredential() async {
        do {
            if let id = credentialPackId,
               let pack = credentialPackObservable.getById(credentialPackId: id) {
                credentialPacks = [pack]
            } else {
                credentialPacks = credentialPackObservable.credentialPacks
            }

            var credentials: [Mdoc] = []
            credentialPacks.forEach { credentialPack in
                credentialPack.list().forEach { credential in
                    if let mdoc = credential.asMsoMdoc() {
                        credentials.append(mdoc)
                    }
                }
            }

            if !credentials.isEmpty {
                let handlerRef = try Oid4vp180137(
                    credentials: credentials,
                    keystore: keyManager,
                    trustedVerifierRoots: TrustedCertificatesDataStore
                        .trustedVerifiers.trustedVerifierRoots()
                )
                handler = handlerRef
                request = try await handlerRef.processRequest(url: url)

                let matches = request!.matches()
                if matches.isEmpty {
                    err = MdocOID4VPError(
                        title: "No matching credential(s)",
                        details:
                            "There are no credentials in your wallet that match the verification request you have scanned"
                    )
                    state = .err
                } else if credentials.count > 1 {
                    state = .selectCredential
                } else {
                    selectedMatch = matches[0]
                    state = .selectiveDisclosure
                }
            } else {
                err = MdocOID4VPError(
                    title: "No matching credential(s)",
                    details:
                        "There are no credentials in your wallet that match the verification request you have scanned"
                )
                state = .err
            }
        } catch {
            err = MdocOID4VPError(
                title: oid4vpErrorTitle(error),
                details: oid4vpErrorDetails(error))
            state = .err
        }
    }

    func back(url: Url? = nil) {
        while !path.isEmpty {
            path.removeLast()
        }
        if url != nil {
            if let url = URL(string: url!) {
                UIApplication.shared.open(url)
            }
        }
    }

    var body: some View {
        switch state {
        case .err:
            ErrorView(
                errorTitle: err!.title,
                errorDetails: err!.details,
                onClose: {
                    back()
                }
            )
        case .selectCredential:
            MdocSelector(
                matches: request!.matches(),
                credentialPacks: credentialPacks,
                onContinue: { match in
                    selectedMatch = match
                    state = .selectiveDisclosure
                },
                onCancel: {
                    back()
                }
            )
        case .selectiveDisclosure:
            MdocFieldSelector(
                match: selectedMatch!,
                unverifiedVerifier: isUnverifiedVerifier(
                    request!.verifierAuthentication()),
                onContinue: { approvedResponse in
                    Task {
                        do {
                            let redirect = try await request!.respond(
                                approvedResponse: approvedResponse)
                            let credentialPack = credentialPacks.first {
                                credentialPack in
                                return credentialPack.get(
                                    credentialId: (selectedMatch?.credentialId())!
                                ) != nil
                            }!
                            let credentialInfo = getCredentialIdTitleAndIssuer(
                                credentialPack: credentialPack)
                            _ = WalletActivityLogDataStore.shared.insert(
                                credentialPackId: credentialPack.id
                                    .uuidString,
                                credentialId: credentialInfo.0,
                                credentialTitle: credentialInfo.1,
                                issuer: credentialInfo.2,
                                action: "Verification",
                                dateTime: Date(),
                                additionalInformation: ""
                            )
                            back(url: redirect)
                        } catch {
                            err = MdocOID4VPError(
                                title: "Failed to selective disclose fields",
                                details: error.localizedDescription
                            )
                            state = .err
                        }
                    }
                },
                onCancel: {
                    back()
                }
            )
            .id(selectedMatch?.credentialId())
        case .loading:
            LoadingView(loadingText: "Loading...")
        case .none:
            LoadingView(loadingText: "Loading...")
                .task {
                    await presentCredential()
                }
        }
    }
}

struct MdocFieldSelector: View {
    let match: RequestMatch180137
    let unverifiedVerifier: Bool
    let onContinue: (ApprovedResponse180137) -> Void
    let onCancel: () -> Void

    @State private var selectedFields: [String]
    let requiredFields: [String]

    /// Set by the user to share a credential that is expired / not yet valid.
    @State private var acknowledgedInvalid = false

    init(
        match: RequestMatch180137,
        unverifiedVerifier: Bool = false,
        onContinue: @escaping (ApprovedResponse180137) -> Void,
        onCancel: @escaping () -> Void
    ) {
        self.match = match
        self.unverifiedVerifier = unverifiedVerifier
        self.onContinue = onContinue
        self.onCancel = onCancel
        self.requiredFields = match.requestedFields()
            .filter { $0.required || $0.selectivelyDisclosable }
            .map { $0.id }
        self.selectedFields = self.requiredFields
    }

    /// Warning copy shown when the credential is not currently valid; `nil` when valid.
    private var invalidWarningText: String? {
        switch match.validityStatus() {
        case .valid:
            return nil
        case .expired:
            return "This credential has expired. The verifier is likely to reject "
                + "it, but you can choose to share it anyway."
        case .notYetValid:
            return "This credential is not yet valid. The verifier is likely to "
                + "reject it, but you can choose to share it anyway."
        case .invalid:
            return "This credential's issuer certificate can't be read. The verifier is "
                + "likely to reject it, but you can choose to share it anyway."
        @unknown default:
            return nil
        }
    }

    /// Whether the Approve button may proceed: always for valid credentials,
    /// otherwise only after the user explicitly opts in.
    private var canApprove: Bool {
        invalidWarningText == nil || acknowledgedInvalid
    }

    func toggleBinding(for field: RequestedField180137) -> Binding<Bool> {
        Binding {
            selectedFields.contains(where: { $0 == field.id })
        } set: { _ in
            if selectedFields.contains(field.id) {
                selectedFields.removeAll(where: { $0 == field.id })
            } else {
                selectedFields.append(field.id)
            }
        }
    }

    var body: some View {
        VStack {
            Group {
                Text("Verifier ")
                    .font(.customFont(font: .inter, style: .bold, size: .h2))
                    .foregroundColor(Color("ColorBlue600"))
                    + Text("is requesting access to the following information")
                    .font(.customFont(font: .inter, style: .bold, size: .h2))
                    .foregroundColor(Color("ColorStone950"))
            }
            .multilineTextAlignment(.center)

            if unverifiedVerifier {
                UnverifiedVerifierNote()
            }

            // NOTE: placeholder styling (system `.orange`, default fonts).
            if let warning = invalidWarningText {
                VStack(alignment: .leading, spacing: 8) {
                    Text(warning)
                        .font(.customFont(font: .inter, style: .medium, size: .h4))
                        .foregroundStyle(.white)
                        .fixedSize(horizontal: false, vertical: true)
                    Toggle(isOn: $acknowledgedInvalid) {
                        Text("Share anyway")
                            .font(.customFont(font: .inter, style: .medium, size: .h4))
                            .foregroundStyle(.white)
                    }
                    .toggleStyle(iOSCheckboxToggleStyle())
                }
                .padding(16)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color.orange)
                .clipShape(RoundedRectangle(cornerRadius: 8))
                .padding(.vertical, 8)
            }

            ScrollView {
                ForEach(match.requestedFields(), id: \.self) { field in
                    return MdocFieldSelectorItem(
                        field: field,
                        required: false,
                        isChecked: toggleBinding(for: field)
                    )
                }
            }

            HStack {
                Button {
                    onCancel()
                } label: {
                    Text("Cancel")
                        .frame(maxWidth: .infinity)
                        .font(
                            .customFont(font: .inter, style: .medium, size: .h4)
                        )
                }
                .foregroundColor(Color("ColorStone950"))
                .padding(.vertical, 13)
                .overlay(
                    RoundedRectangle(cornerRadius: 8)
                        .stroke(Color("ColorStone300"), lineWidth: 1)
                )
                Button {
                    let approvedResponse = ApprovedResponse180137(
                        credentialId: match.credentialId(),
                        approvedFields: selectedFields
                    )
                    onContinue(approvedResponse)
                } label: {
                    Text("Approve")
                        .frame(maxWidth: .infinity)
                        .font(
                            .customFont(font: .inter, style: .medium, size: .h4)
                        )
                }
                .foregroundColor(.white)
                .padding(.vertical, 13)
                .background(Color("ColorEmerald900"))
                .clipShape(RoundedRectangle(cornerRadius: 8))
                .disabled(!canApprove)
                .opacity(canApprove ? 1 : 0.6)
            }
            .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.horizontal, 24)
        .navigationBarBackButtonHidden(true)
    }
}

struct MdocFieldSelectorItem: View {
    let field: RequestedField180137
    let required: Bool
    @Binding var isChecked: Bool

    var body: some View {
        HStack {
            Toggle(isOn: $isChecked) {
                Text(field.displayableName)
                    .font(.customFont(font: .inter, style: .regular, size: .h4))
                    .foregroundStyle(Color("ColorStone950"))
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .toggleStyle(iOSCheckboxToggleStyle(enabled: !required))
        }
    }
}

struct MdocSelector: View {
    let matches: [RequestMatch180137]
    let credentialPacks: [CredentialPack]
    let onContinue: (RequestMatch180137) -> Void
    let onCancel: () -> Void

    @State private var selectedCredential: RequestMatch180137?

    func selectCredential(credential: RequestMatch180137) {
        if selectedCredential?.credentialId() == credential.credentialId() {
            selectedCredential = nil
        } else {
            selectedCredential = credential
        }
    }

    func toggleBinding(for credential: RequestMatch180137) -> Binding<Bool> {
        Binding {
            selectedCredential?.credentialId() == credential.credentialId()
        } set: { _ in
            selectCredential(credential: credential)
        }
    }

    /// Find the doctype for a credential by its ID
    func doctypeForCredential(_ credentialId: Uuid) -> String? {
        for pack in credentialPacks {
            if let cred = pack.get(credentialId: credentialId),
               let mdoc = cred.asMsoMdoc() {
                return mdoc.doctype()
            }
        }
        return nil
    }

    var body: some View {
        VStack {
            Text("Select the credential to share")
                .font(.customFont(font: .inter, style: .bold, size: .h2))
                .foregroundStyle(Color("ColorStone950"))
            ScrollView {
                ForEach(0..<matches.count, id: \.self) { idx in
                    let match = matches[idx]
                    let doctype = doctypeForCredential(match.credentialId())

                    MdocSelectorItem(
                        match: match,
                        doctype: doctype,
                        isChecked: toggleBinding(for: match)
                    )
                }
            }

            HStack {
                Button {
                    onCancel()
                } label: {
                    Text("Cancel")
                        .frame(maxWidth: .infinity)
                        .font(
                            .customFont(font: .inter, style: .medium, size: .h4)
                        )
                }
                .foregroundColor(Color("ColorStone950"))
                .padding(.vertical, 13)
                .overlay(
                    RoundedRectangle(cornerRadius: 8)
                        .stroke(Color("ColorStone300"), lineWidth: 1)
                )

                Button {
                    if selectedCredential != nil {
                        onContinue(selectedCredential!)
                    }
                } label: {
                    Text("Continue")
                        .frame(maxWidth: .infinity)
                        .font(
                            .customFont(font: .inter, style: .medium, size: .h4)
                        )
                }
                .foregroundColor(.white)
                .padding(.vertical, 13)
                .background(Color("ColorStone600"))
                .clipShape(RoundedRectangle(cornerRadius: 8))
                .opacity(selectedCredential == nil ? 0.6 : 1)
            }
            .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.horizontal, 24)
        .navigationBarBackButtonHidden(true)
    }
}

/// A short badge shown when a matched credential is not currently valid.
/// Returns `nil` when the credential is valid.
// NOTE (UI): copy and styling below use system colors (`.red`/`.orange`) as
// placeholders — adjust to the app's design system / asset-catalog colors.
func mdocValidityBadgeText(_ status: MdocValidityStatus) -> String? {
    switch status {
    case .valid: return nil
    case .expired: return "Expired"
    case .notYetValid: return "Not yet valid"
    case .invalid: return "Invalid"
    @unknown default: return nil
    }
}

struct MdocSelectorItem: View {
    let match: RequestMatch180137
    let doctype: String?
    @Binding var isChecked: Bool

    @State var expanded = false
    @State var requestedFields: [String]

    init(
        match: RequestMatch180137,
        doctype: String?,
        isChecked: Binding<Bool>
    ) {
        self.match = match
        self.doctype = doctype
        self.requestedFields = match.requestedFields().map { field in
            field.displayableName
        }
        self._isChecked = isChecked
    }

    var body: some View {
        VStack {
            HStack {
                Toggle(isOn: $isChecked) {
                    Text(credentialTypeDisplayName(for: doctype ?? ""))
                        .font(
                            .customFont(
                                font: .inter, style: .semiBold, size: .h3)
                        )
                        .foregroundStyle(Color("ColorStone950"))
                }
                .toggleStyle(iOSCheckboxToggleStyle())
                if let badge = mdocValidityBadgeText(match.validityStatus()) {
                    Text(badge)
                        .font(.customFont(font: .inter, style: .medium, size: .h4))
                        .foregroundStyle(.white)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 2)
                        .background(Color.red)
                        .clipShape(Capsule())
                }
                Spacer()
                if expanded {
                    Image("Collapse")
                        .onTapGesture {
                            expanded = false
                        }
                } else {
                    Image("Expand")
                        .onTapGesture {
                            expanded = true
                        }
                }
            }
            VStack(alignment: .leading) {
                ForEach(requestedFields, id: \.self) { field in
                    Text("• \(field)")
                        .font(
                            .customFont(
                                font: .inter, style: .regular, size: .h4)
                        )
                        .foregroundStyle(Color("ColorStone950"))
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            .hide(if: !expanded)
        }
        .padding(16)
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .stroke(Color("ColorBase300"), lineWidth: 1)
        )
        .padding(.vertical, 6)
    }
}
