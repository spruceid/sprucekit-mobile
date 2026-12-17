import SpruceIDMobileSdk
import SpruceIDMobileSdkRs
import SwiftUI

struct HandleOID4VP: Hashable {
    var url: String
    var credentialPackId: String?
}

enum Oid4vpSignerError: Error {
    /// Illegal argument
    case illegalArgumentException(reason: String)
}

class Signer: PresentationSigner {
    // The shared/legacy fallback key.    
    private let keyId: String
    private let didJwk = DidMethodUtils(method: DidMethod.jwk)

    init(keyId: String?) throws {
        self.keyId =
            if keyId == nil { DEFAULT_SIGNING_KEY_ID } else { keyId! }
        if !KeyManager.keyExists(id: self.keyId) {
            _ = KeyManager.generateSigningKey(id: self.keyId)
        }
    }

    private func jwkFor(_ keyId: String) throws -> String {
        guard let jwk = KeyManager.getJwk(id: keyId) else {
            throw Oid4vpSignerError.illegalArgumentException(
                reason: "No signing key for id \(keyId)")
        }
        return jwk.description
    }

    func sign(keyId: String, payload: Data) async throws -> Data {
        let signature = KeyManager.signPayload(
            id: keyId, payload: [UInt8](payload))
        if signature == nil {
            throw Oid4vpSignerError.illegalArgumentException(
                reason: "Failed to sign payload")
        } else {
            return Data(signature!)
        }
    }

    func algorithm() -> String {
        // Parse the fallback key's jwk as a JSON object and return the "alg" field
        let jwk = (try? jwkFor(self.keyId)) ?? ""
        let json = getGenericJSON(jsonString: jwk)
        return json?.dictValue?["alg"]?.toString() ?? "ES256"
    }

    func verificationMethod(keyId: String) async -> String {
        return (try? await didJwk.vmFromJwk(jwk: jwkFor(keyId))) ?? ""
    }

    func did(keyId: String) -> String {
        return (try? didJwk.didFromJwk(jwk: jwkFor(keyId))) ?? ""
    }

    func jwk(keyId: String) -> String {
        return (try? jwkFor(keyId)) ?? ""
    }

    func cryptosuite() -> String {
        // TODO: Add an uniffi enum type for crypto suites.
        return "ecdsa-rdfc-2019"
    }
}

public enum OID4VPState {
    case err, selectCredential, selectiveDisclosure, loading, none
}

public class OID4VPError {
    let title: String
    let details: String

    init(title: String, details: String) {
        self.title = title
        self.details = details
    }
}

struct HandleOID4VPView: View {
    @EnvironmentObject private var credentialPackObservable:
        CredentialPackObservable
    @Binding var path: NavigationPath
    var credentialPackId: String?
    var url: String

    @State private var requestVersion: Oid4vpVersion?
    @State private var holder: Holder?
    @State private var permissionRequest: PermissionRequest?
    @State private var permissionResponse: PermissionResponse?
    @State private var lSelectedCredentials: [PresentableCredential]?
    @State private var draft18Holder: Draft18Holder?
    @State private var draft18PermissionRequest: Draft18PermissionRequest?
    @State private var draft18PermissionResponse: Draft18PermissionResponse?
    @State private var draft18Requirements: [Draft18CredentialRequirement] = []
    @State private var draft18SelectedCredentials: [Draft18PresentableCredential]?
    @State private var draft18RequestedFieldsByCredentialId: [String: [Draft18RequestedField]] = [:]
    @State private var credentialClaims: [String: [String: GenericJSON]] = [:]
    @State private var credentialPacks: [CredentialPack] = []

    // Track selective disclosure progress for multiple credentials
    @State private var currentDisclosureIndex: Int = 0
    @State private var allSelectedFields: [[String]] = []

    @State private var err: OID4VPError?
    // A v1 request without a matching credential: nothing is sent unless the user declines.
    @State private var canDeclineUnmatched = false
    @State private var declining = false
    @State private var state = OID4VPState.none

    func credentialTitle(parsedCredential: ParsedCredential) -> String {
        if let name = credentialClaims[parsedCredential.id()]?["name"]?.toString() {
            return name
        } else if let types = credentialClaims[parsedCredential.id()]?["type"]?.arrayValue {
            var title = ""
            types.forEach {
                if $0.toString() != "VerifiableCredential" {
                    title = $0.toString().camelCaseToWords()
                    return
                }
            }
            return title
        } else if let mdoc = parsedCredential.asMsoMdoc() {
            return credentialTypeDisplayName(for: mdoc.doctype())
        } else if let dcSdJwt = parsedCredential.asDcSdJwt() {
            return credentialTypeDisplayName(for: dcSdJwt.vct())
        } else {
            return "Credential"
        }
    }

    func draft18RequestedFields(for credential: Draft18PresentableCredential) -> [Draft18RequestedField] {
        let credentialId = credential.asParsedCredential().id()
        return draft18RequestedFieldsByCredentialId[credentialId] ?? []
    }

    func buildDraft18Requirements(
        request: Draft18PermissionRequest,
        credentials: [Draft18PresentableCredential]
    ) -> ([Draft18CredentialRequirement], [String: [Draft18RequestedField]]) {
        var orderedDescriptorIds: [String] = []
        var groupedCredentials: [String: [Draft18PresentableCredential]] = [:]
        var descriptorNames: [String: String] = [:]
        var fieldMap: [String: [Draft18RequestedField]] = [:]

        credentials.forEach { credential in
            let parsedCredential = credential.asParsedCredential()
            let fields = request.requestedFields(credential: credential)
            fieldMap[parsedCredential.id()] = fields

            let descriptorId = credential.inputDescriptorId()
            if !orderedDescriptorIds.contains(descriptorId) {
                orderedDescriptorIds.append(descriptorId)
            }

            groupedCredentials[descriptorId, default: []].append(credential)
            if descriptorNames[descriptorId] == nil {
                descriptorNames[descriptorId] = fields.first?.name()
                    ?? fields.first?.purpose()
                    ?? credentialTitle(parsedCredential: parsedCredential)
            }
        }

        let requirements = orderedDescriptorIds.map { descriptorId in
            Draft18CredentialRequirement(
                descriptorId: descriptorId,
                displayName: descriptorNames[descriptorId] ?? "Credential",
                credentials: groupedCredentials[descriptorId] ?? []
            )
        }

        return (requirements, fieldMap)
    }

    func presentCredential() async {
        do {
            if let id = credentialPackId,
               let pack = credentialPackObservable.getById(credentialPackId: id) {
                credentialPacks = [pack]
            } else {
                credentialPacks = credentialPackObservable.credentialPacks
            }
            var credentials: [ParsedCredential] = []
            credentialPacks.forEach { credentialPack in
                credentials += credentialPack.list()
                credentialClaims = credentialClaims.merging(
                    credentialPack.findCredentialClaims(claimNames: [
                        "name", "type"
                    ])
                ) { (_, new) in new }
            }

            let newurl = url.replacing("authorize", with: "")
            requestVersion = getOid4vpVersion(request: newurl)

            switch requestVersion {
            case .v1:
                let signer = try Signer(keyId: DEFAULT_SIGNING_KEY_ID)
                holder = try await Holder.newWithCredentials(
                    providedCredentials: credentials,
                    trustedDids: trustedDids,
                    signer: signer,
                    keyId: DEFAULT_SIGNING_KEY_ID,
                    contextMap: defaultLdJsonContext(),
                    keystore: KeyManager(),
                    trustedVerifierRoots: TrustedCertificatesDataStore
                        .trustedVerifiers.trustedVerifierRoots()
                )
                let tmpPermissionRequest = try await holder!.authorizationRequest(req: Url(newurl))
                let permissionRequestCredentials = tmpPermissionRequest.credentials()

                permissionRequest = tmpPermissionRequest
                let requirements = tmpPermissionRequest.credentialRequirements()

                if !permissionRequestCredentials.isEmpty {
                    let canSkipSelection =
                        requirements.count == 1 && requirements.first?.credentials.count == 1

                    if canSkipSelection {
                        lSelectedCredentials = permissionRequestCredentials
                        currentDisclosureIndex = 0
                        allSelectedFields = []
                        state = .selectiveDisclosure
                    } else {
                        state = OID4VPState.selectCredential
                    }
                } else {
                    err = OID4VPError(
                        title: "No matching credential(s)",
                        details:
                            "There are no credentials in your wallet that match the verification request you have scanned"
                    )
                    state = .err
                }
            // Draft 13 requests are served by translating them onto the
            // draft-18 engine, so they share the same flow here.
            case .draft18, .draft13:
                let signer = try Draft18Signer(keyId: DEFAULT_SIGNING_KEY_ID)
                draft18Holder = try await Draft18Holder.newWithCredentials(
                    providedCredentials: credentials,
                    trustedDids: trustedDids,
                    signer: signer,
                    keyId: DEFAULT_SIGNING_KEY_ID,
                    contextMap: defaultLdJsonContext()
                )
                let tmpPermissionRequest = try await draft18Holder!.authorizationRequest(req: newurl)
                let permissionRequestCredentials = tmpPermissionRequest.credentials()

                draft18PermissionRequest = tmpPermissionRequest
                let (requirements, requestedFields) = buildDraft18Requirements(
                    request: tmpPermissionRequest,
                    credentials: permissionRequestCredentials
                )
                draft18Requirements = requirements
                draft18RequestedFieldsByCredentialId = requestedFields

                if !permissionRequestCredentials.isEmpty {
                    let canSkipSelection =
                        requirements.count == 1 && requirements.first?.credentials.count == 1

                    if canSkipSelection {
                        draft18SelectedCredentials = permissionRequestCredentials
                        currentDisclosureIndex = 0
                        allSelectedFields = []
                        state = .selectiveDisclosure
                    } else {
                        state = .selectCredential
                    }
                } else {
                    err = OID4VPError(
                        title: "No matching credential(s)",
                        details:
                            "There are no credentials in your wallet that match the verification request you have scanned"
                    )
                    state = .err
                }
            case .unsupported, nil:
                err = OID4VPError(
                    title: "Unsupported request",
                    details: "Unable to determine whether the request is OID4VP v1.0 or draft 18."
                )
                state = .err
            }
        } catch {
            canDeclineUnmatched =
                (error as? Oid4vpError) == .PermissionRequest(.NoCredentialsFound)
            err = OID4VPError(
                title: oid4vpErrorTitle(error),
                details: oid4vpErrorDetails(error))
            state = .err
        }
    }

    func declineUnmatchedRequest() {
        declining = true
        Task {
            do {
                _ = try await holder?.denyUnmatchedRequest()
                back()
            } catch {
                ToastManager.shared.showError(message: "Failed to decline the request")
                declining = false
            }
        }
    }

    func back() {
        while !path.isEmpty {
            path.removeLast()
        }
    }

    func submitResponse() async {
        var redirectUri: Url?
        do {
            switch requestVersion {
            case .v1:
                permissionResponse = try await permissionRequest?
                    .createPermissionResponse(
                        selectedCredentials: lSelectedCredentials!,
                        selectedFields: allSelectedFields,
                        responseOptions: ResponseOptions(
                            forceArraySerialization: false
                        )
                    )
                redirectUri = try await holder?.submitPermissionResponse(
                    response: permissionResponse!)

                for credential in lSelectedCredentials! {
                    if let credentialPack = credentialPacks.first(where: { pack in
                        pack.get(credentialId: credential.asParsedCredential().id()) != nil
                    }) {
                        let credentialInfo = getCredentialIdTitleAndIssuer(
                            credentialPack: credentialPack)
                        _ = WalletActivityLogDataStore.shared.insert(
                            credentialPackId: credentialPack.id.uuidString,
                            credentialId: credentialInfo.0,
                            credentialTitle: credentialInfo.1,
                            issuer: credentialInfo.2,
                            action: "Verification",
                            dateTime: Date(),
                            additionalInformation: ""
                        )
                    }
                }
            // Draft 13 requests are served by translating them onto the
            // draft-18 engine, so they share the same flow here.
            case .draft18, .draft13:
                draft18PermissionResponse = try await draft18PermissionRequest?
                    .createPermissionResponse(
                        selectedCredentials: draft18SelectedCredentials!,
                        selectedFields: allSelectedFields,
                        responseOptions: Draft18ResponseOptions(
                            shouldStripQuotes: false,
                            forceArraySerialization: false,
                            removeVpPathPrefix: false
                        )
                    )
                _ = try await draft18Holder?.submitPermissionResponse(
                    response: draft18PermissionResponse!)

                for credential in draft18SelectedCredentials! {
                    if let credentialPack = credentialPacks.first(where: { pack in
                        pack.get(credentialId: credential.asParsedCredential().id()) != nil
                    }) {
                        let credentialInfo = getCredentialIdTitleAndIssuer(
                            credentialPack: credentialPack)
                        _ = WalletActivityLogDataStore.shared.insert(
                            credentialPackId: credentialPack.id.uuidString,
                            credentialId: credentialInfo.0,
                            credentialTitle: credentialInfo.1,
                            issuer: credentialInfo.2,
                            action: "Verification",
                            dateTime: Date(),
                            additionalInformation: ""
                        )
                    }
                }
            case .unsupported, nil:
                throw Oid4vpSignerError.illegalArgumentException(reason: "Missing request version")
            }

            ToastManager.shared.showSuccess(message: "Shared successfully")
            back()
            // OID4VP 1.0 §8.2: when the verifier answers the response with a
            // redirect_uri, the wallet MUST send the user agent there.
            if let redirectUri, let url = URL(string: redirectUri) {
                await UIApplication.shared.open(url)
            }
        } catch {
            err = OID4VPError(
                title: "Failed to submit presentation",
                details: error.localizedDescription
            )
            state = .err
        }
    }

    var body: some View {
        switch state {
        case .err:
            ErrorView(
                errorTitle: err!.title,
                errorDetails: err!.details,
                note: canDeclineUnmatched
                    ? "Declining tells the verifier that you won't share anything. Closing sends nothing."
                    : nil,
                declineDisabled: declining,
                onClose: back,
                onDecline: canDeclineUnmatched ? declineUnmatchedRequest : nil
            )
        case .selectCredential:
            if requestVersion == .draft18 || requestVersion == .draft13 {
                Draft18CredentialSelector(
                    requirements: draft18Requirements,
                    credentialClaims: credentialClaims,
                    getRequestedFields: draft18RequestedFields,
                    onContinue: { selectedCredentials in
                        draft18SelectedCredentials = selectedCredentials
                        currentDisclosureIndex = 0
                        allSelectedFields = []
                        state = .selectiveDisclosure
                    },
                    onCancel: back
                )
            } else {
                CredentialSelector(
                    requirements: permissionRequest!.credentialRequirements(),
                    credentialClaims: credentialClaims,
                    getRequestedFields: { credential in
                        return permissionRequest!.requestedFields(
                            credential: credential)
                    },
                    onContinue: { selectedCredentials in
                        lSelectedCredentials = selectedCredentials
                        currentDisclosureIndex = 0
                        allSelectedFields = []
                        state = .selectiveDisclosure
                    },
                    onCancel: back
                )
            }
        case .selectiveDisclosure:
            if requestVersion == .draft18 || requestVersion == .draft13 {
                let currentCredential = draft18SelectedCredentials![currentDisclosureIndex]
                let totalCredentials = draft18SelectedCredentials!.count

                let currentCredentialPack = credentialPacks.first { pack in
                    pack.get(credentialId: currentCredential.asParsedCredential().id()) != nil
                }
                let allClaimsForCredential = currentCredentialPack?.getCredentialClaims(
                    credential: currentCredential.asParsedCredential(),
                    claimNames: []
                ) ?? [:]

                Draft18DataFieldSelector(
                    requestedFields: draft18RequestedFields(for: currentCredential),
                    selectedCredential: currentCredential,
                    currentIndex: currentDisclosureIndex,
                    totalCount: totalCredentials,
                    onContinue: { selectedFields in
                        allSelectedFields.append(selectedFields)

                        if currentDisclosureIndex + 1 < totalCredentials {
                            currentDisclosureIndex += 1
                            state = .loading
                            DispatchQueue.main.async {
                                state = .selectiveDisclosure
                            }
                        } else {
                            Task {
                                await submitResponse()
                            }
                        }
                    },
                    onCancel: back,
                    allClaims: allClaimsForCredential
                )
            } else {
                let currentCredential = lSelectedCredentials![currentDisclosureIndex]
                let totalCredentials = lSelectedCredentials!.count

                let currentCredentialPack = credentialPacks.first { pack in
                    pack.get(credentialId: currentCredential.asParsedCredential().id()) != nil
                }
                let allClaimsForCredential = currentCredentialPack?.getCredentialClaims(
                    credential: currentCredential.asParsedCredential(),
                    claimNames: []
                ) ?? [:]

                DataFieldSelector(
                    requestedFields: permissionRequest!.requestedFields(
                        credential: currentCredential),
                    selectedCredential: currentCredential,
                    currentIndex: currentDisclosureIndex,
                    totalCount: totalCredentials,
                    onContinue: { selectedFields in
                        allSelectedFields.append(selectedFields)

                        if currentDisclosureIndex + 1 < totalCredentials {
                            currentDisclosureIndex += 1
                            state = .loading
                            DispatchQueue.main.async {
                                state = .selectiveDisclosure
                            }
                        } else {
                            Task {
                                await submitResponse()
                            }
                        }
                    },
                    onCancel: back,
                    allClaims: allClaimsForCredential,
                    unverifiedVerifier: isUnverifiedVerifier(
                        permissionRequest!.verifierAuthentication())
                )
            }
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

struct DataFieldSelector: View {
    let requestedFields: [RequestedField]
    let selectedCredential: PresentableCredential
    let currentIndex: Int
    let totalCount: Int
    let onContinue: ([String]) -> Void
    let onCancel: () -> Void
    let allClaims: [String: GenericJSON]
    let unverifiedVerifier: Bool

    @State private var selectedFields: [String]
    let requiredFields: [String]

    init(
        requestedFields: [RequestedField],
        selectedCredential: PresentableCredential,
        currentIndex: Int = 0,
        totalCount: Int = 1,
        onContinue: @escaping ([String]) -> Void,
        onCancel: @escaping () -> Void,
        allClaims: [String: GenericJSON] = [:],
        unverifiedVerifier: Bool = false
    ) {
        self.requestedFields = requestedFields
        self.selectedCredential = selectedCredential
        self.currentIndex = currentIndex
        self.totalCount = totalCount
        self.onContinue = onContinue
        self.onCancel = onCancel
        self.allClaims = allClaims
        self.unverifiedVerifier = unverifiedVerifier
        self.requiredFields =
            requestedFields
            .filter { $0.required() }
            .map { $0.path() }
        self.selectedFields = self.requiredFields
    }

    func toggleBinding(for field: RequestedField) -> Binding<Bool> {
        Binding {
            selectedFields.contains(where: { $0 == field.path() })
        } set: { _ in
            if selectedCredential.selectiveDisclosable() && !field.required() {
                if selectedFields.contains(field.path()) {
                    selectedFields.removeAll(where: { $0 == field.path() })
                } else {
                    selectedFields.append(field.path())
                }
            }
        }
    }

    var hasMoreCredentials: Bool {
        currentIndex + 1 < totalCount
    }

    var body: some View {
        VStack {
            // Progress indicator for multi-credential flow
            if totalCount > 1 {
                HStack {
                    Text("Credential \(currentIndex + 1) of \(totalCount)")
                        .font(.customFont(font: .inter, style: .medium, size: .p))
                        .foregroundStyle(Color("ColorStone500"))
                    Spacer()
                }
                .padding(.bottom, 8)
            }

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

            ScrollView {
                if requestedFields.isEmpty && !selectedCredential.selectiveDisclosable() {
                    // No specific fields requested, show all claims from the credential
                    ForEach(Array(allClaims.keys.sorted()), id: \.self) { claimName in
                        SelectiveDisclosureItem(
                            fieldName: claimName,
                            required: true,
                            isChecked: .constant(true)
                        )
                    }
                } else {
                    ForEach(requestedFields, id: \.self) { field in
                        SelectiveDisclosureItem(
                            field: field,
                            required: field.required() || !selectedCredential.selectiveDisclosable(),
                            isChecked: toggleBinding(for: field)
                        )
                    }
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
                    onContinue(selectedFields)
                } label: {
                    Text(hasMoreCredentials ? "Next" : "Approve")
                        .frame(maxWidth: .infinity)
                        .font(
                            .customFont(font: .inter, style: .medium, size: .h4)
                        )
                }
                .foregroundColor(.white)
                .padding(.vertical, 13)
                .background(Color("ColorEmerald900"))
                .clipShape(RoundedRectangle(cornerRadius: 8))
            }
            .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.horizontal, 24)
        .navigationBarBackButtonHidden(true)
    }
}

struct SelectiveDisclosureItem: View {
    let field: RequestedField?
    let fieldName: String?
    let required: Bool
    @Binding var isChecked: Bool

    init(field: RequestedField, required: Bool, isChecked: Binding<Bool>) {
        self.field = field
        self.fieldName = nil
        self.required = required
        self._isChecked = isChecked
    }

    init(fieldName: String, required: Bool, isChecked: Binding<Bool>) {
        self.field = nil
        self.fieldName = fieldName
        self.required = required
        self._isChecked = isChecked
    }

    private var displayName: String {
        if let field = field {
            return field.name()?.camelCaseToWords().capitalized.replaceUnderscores() ?? ""
        } else if let fieldName = fieldName {
            return fieldName.camelCaseToWords().capitalized.replaceUnderscores()
        }
        return ""
    }

    var body: some View {
        HStack {
            Toggle(isOn: $isChecked) {
                Text(displayName)
                    .font(.customFont(font: .inter, style: .regular, size: .h4))
                    .foregroundStyle(Color("ColorStone950"))
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .toggleStyle(iOSCheckboxToggleStyle(enabled: !required))
        }
    }
}

struct CredentialSelector: View {
    let requirements: [CredentialRequirement]
    let credentialClaims: [String: [String: GenericJSON]]
    let getRequestedFields: (PresentableCredential) -> [RequestedField]
    let onContinue: ([PresentableCredential]) -> Void
    let onCancel: () -> Void

    // Track current requirement index (step-by-step flow)
    @State private var currentIndex: Int = 0
    // Track selected credential per requirement (by index)
    @State private var selectedByRequirement: [Int: PresentableCredential] = [:]

    var currentRequirement: CredentialRequirement {
        requirements[currentIndex]
    }

    var hasMoreRequirements: Bool {
        currentIndex + 1 < requirements.count
    }

    var currentSelectionValid: Bool {
        !currentRequirement.required || selectedByRequirement[currentIndex] != nil
    }

    func selectCredential(credential: PresentableCredential) {
        let credId = credential.asParsedCredential().id()
        if let current = selectedByRequirement[currentIndex],
           current.asParsedCredential().id() == credId
        {
            // Deselect if tapping the same credential
            selectedByRequirement.removeValue(forKey: currentIndex)
        } else {
            // Select this credential for this requirement
            selectedByRequirement[currentIndex] = credential
        }
    }

    func getCredentialTitle(credential: PresentableCredential) -> String {
        if let name = credentialClaims[credential.asParsedCredential().id()]?[
            "name"]?.toString()
        {
            return name
        } else if let types = credentialClaims[
            credential.asParsedCredential().id()]?["type"]?
            .arrayValue
        {
            var title = ""
            types.forEach {
                if $0.toString() != "VerifiableCredential" {
                    title = $0.toString().camelCaseToWords()
                    return
                }
            }
            return title
        } else if let mdoc = credential.asParsedCredential().asMsoMdoc() {
            return credentialTypeDisplayName(for: mdoc.doctype())
        } else if let dcSdJwt = credential.asParsedCredential().asDcSdJwt() {
            return credentialTypeDisplayName(for: dcSdJwt.vct())
        } else {
            return ""
        }
    }

    func isSelected(credential: PresentableCredential) -> Bool {
        guard let selected = selectedByRequirement[currentIndex] else { return false }
        return selected.asParsedCredential().id() == credential.asParsedCredential().id()
    }

    func toggleBinding(for credential: PresentableCredential) -> Binding<Bool> {
        Binding {
            isSelected(credential: credential)
        } set: { _ in
            selectCredential(credential: credential)
        }
    }

    /// Get selected credentials in the order of the requirements
    func getSelectedCredentials() -> [PresentableCredential] {
        requirements.indices.compactMap { index in
            selectedByRequirement[index]
        }
    }

    func goToNextOrFinish() {
        if hasMoreRequirements {
            currentIndex += 1
        } else {
            onContinue(getSelectedCredentials())
        }
    }

    var body: some View {
        VStack {
            // Progress indicator
            if requirements.count > 1 {
                HStack {
                    Text("Requirement \(currentIndex + 1) of \(requirements.count)")
                        .font(.customFont(font: .inter, style: .medium, size: .p))
                        .foregroundStyle(Color("ColorStone500"))
                    Spacer()
                }
                .padding(.bottom, 8)
            }

            // Header with requirement name
            VStack(spacing: 4) {
                Text("Select a credential for")
                    .font(.customFont(font: .inter, style: .regular, size: .h3))
                    .foregroundStyle(Color("ColorStone700"))

                HStack {
                    Text(currentRequirement.displayName)
                        .font(.customFont(font: .inter, style: .bold, size: .h2))
                        .foregroundStyle(Color("ColorBlue600"))

                    if !currentRequirement.required {
                        Text("(Optional)")
                            .font(.customFont(font: .inter, style: .regular, size: .p))
                            .foregroundStyle(Color("ColorStone400"))
                    }
                }
            }
            .multilineTextAlignment(.center)
            .padding(.bottom, 8)

            ScrollView {
                ForEach(
                    Array(currentRequirement.credentials.enumerated()), id: \.offset
                ) { _, credential in
                    CredentialSelectorItem(
                        credential: credential,
                        requestedFields: getRequestedFields(credential),
                        getCredentialTitle: { cred in
                            getCredentialTitle(credential: cred)
                        },
                        isChecked: toggleBinding(for: credential)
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
                    if currentSelectionValid {
                        goToNextOrFinish()
                    }
                } label: {
                    Text(hasMoreRequirements ? "Next" : "Continue")
                        .frame(maxWidth: .infinity)
                        .font(
                            .customFont(font: .inter, style: .medium, size: .h4)
                        )
                }
                .foregroundColor(.white)
                .padding(.vertical, 13)
                .background(Color("ColorStone600"))
                .clipShape(RoundedRectangle(cornerRadius: 8))
                .opacity(currentSelectionValid ? 1 : 0.6)
            }
            .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.horizontal, 24)
        .navigationBarBackButtonHidden(true)
    }
}

struct CredentialSelectorItem: View {
    let credential: PresentableCredential
    let requestedFields: [String]
    let getCredentialTitle: (PresentableCredential) -> String
    @Binding var isChecked: Bool

    @State var expanded = false

    init(
        credential: PresentableCredential,
        requestedFields: [RequestedField],
        getCredentialTitle: @escaping (PresentableCredential) -> String,
        isChecked: Binding<Bool>
    ) {
        self.credential = credential
        self.requestedFields = requestedFields.map { field in
            (field.name() ?? "").capitalized
        }
        self.getCredentialTitle = getCredentialTitle
        self._isChecked = isChecked
    }

    var body: some View {
        VStack {
            HStack {
                Toggle(isOn: $isChecked) {
                    Text(getCredentialTitle(credential))
                        .font(
                            .customFont(
                                font: .inter, style: .semiBold, size: .h3)
                        )
                        .foregroundStyle(Color("ColorStone950"))
                }
                .toggleStyle(iOSCheckboxToggleStyle())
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
