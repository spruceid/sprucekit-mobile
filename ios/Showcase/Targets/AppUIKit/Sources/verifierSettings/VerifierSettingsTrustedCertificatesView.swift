import SwiftUI
import UniformTypeIdentifiers

struct VerifierSettingsTrustedCertificates: Hashable {}

struct VerifierSettingsTrustedCertificatesView: View {
    @Binding var path: NavigationPath

    func onBack() {
        path.removeLast()
    }

    var body: some View {
        VStack {
            VerifierSettingsTrustedCertificatesHeader(onBack: onBack)
            VerifierSettingsTrustedCertificatesBody()
        }
        .navigationBarBackButtonHidden(true)
    }
}

struct VerifierSettingsTrustedCertificatesHeader: View {
    var title = "Trusted Certificates"
    var onBack: () -> Void

    var body: some View {
        HStack {
            Image("Chevron")
                .rotationEffect(.degrees(90))
                .padding(.leading, 30)
            Text(title)
                .font(.customFont(font: .inter, style: .bold, size: .h2))
                .foregroundStyle(Color("ColorStone950"))
                .padding(.leading, 10)
            Spacer()
        }
        .onTapGesture {
            onBack()
        }
        .padding(.top, 10)
    }
}

struct VerifierSettingsTrustedCertificatesBody: View {
    var store = TrustedCertificatesDataStore.shared
    var explanation: String?
    var emptyMessage = "No Trusted Certificates Found"
    @State var trustedCertificates: [TrustedCertificate] = []

    @State private var selectedFiles: [(String, String)] = []
    @State private var showFilePicker = false
    @State private var isPresented = false
    @State private var alertContent = ""

    func loadCertificates() {
        trustedCertificates = store.getAllCertificates()
    }

    var body: some View {
        VStack {
            HStack {
                Spacer()
                Text("+ New Certificate")
                    .font(
                        .customFont(font: .inter, style: .semiBold, size: .h4)
                    )
                    .foregroundStyle(Color("ColorBlue600"))
                    .onTapGesture {
                        showFilePicker = true
                    }
            }
            if let explanation {
                Text(explanation)
                    .font(
                        .customFont(font: .inter, style: .regular, size: .p)
                    )
                    .foregroundColor(Color("ColorStone600"))
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.top, 10)
            }
            if trustedCertificates.isEmpty {
                VStack {
                    Text(emptyMessage)
                        .multilineTextAlignment(.center)
                        .font(
                            .customFont(
                                font: .inter, style: .regular, size: .h2)
                        )
                        .foregroundColor(Color("ColorStone400"))
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView(.vertical, showsIndicators: false) {
                    VStack(alignment: .leading) {
                        ForEach(trustedCertificates, id: \.self) {
                            item in
                            HStack {
                                Text(item.name)
                                    .font(
                                        .customFont(
                                            font: .inter, style: .bold,
                                            size: .h4)
                                    )
                                    .foregroundColor(Color("ColorStone950"))
                                    .onTapGesture {
                                        isPresented = true
                                        alertContent = item.content
                                    }
                                Spacer()
                                Image(systemName: "trash")
                                    .foregroundColor(Color("ColorStone950"))
                                    .font(.system(size: 20))
                                    .onTapGesture {
                                        _ = store.delete(id: item.id)
                                        loadCertificates()
                                    }
                            }

                            Divider()
                        }
                    }
                    .padding(.bottom, 10)
                }
                .padding(.top, 20)
            }
        }
        .padding(.top, 20)
        .padding(.horizontal, 30)
        .onAppear { loadCertificates() }
        .fileImporter(
            isPresented: $showFilePicker,
            allowedContentTypes: [UTType.x509Certificate],
            allowsMultipleSelection: true
        ) { result in
            handleFileSelection(result: result)
        }
        .overlay(content: {
            SimpleAlertDialog(
                isPresented: $isPresented,
                message: alertContent
            )
        })
    }

    private func handleFileSelection(result: Result<[URL], Error>) {
        switch result {
        case .success(let urls):
            var refused: [String] = []
            for url in urls {
                do {
                    let content = try readCertificateFile(from: url)
                    _ = store.insert(name: url.lastPathComponent, content: content)
                } catch {
                    refused.append("\(url.lastPathComponent): \(error.localizedDescription)")
                }
            }
            if !refused.isEmpty {
                ToastManager.shared.showError(message: refused.joined(separator: "\n"))
            }
        case .failure(let error):
            ToastManager.shared.showError(
                message: "Error selecting file: \(error.localizedDescription)")
        }
        loadCertificates()
    }

    /// The certificates in the file at `url`, as PEM (see `certificateFileToPem`).
    private func readCertificateFile(from url: URL) throws -> String {
        guard url.startAccessingSecurityScopedResource() else {
            throw CertificateFileReadError(message: "The file could not be opened.")
        }
        defer { url.stopAccessingSecurityScopedResource() }
        let data: Data
        do {
            data = try Data(contentsOf: url)
        } catch {
            throw CertificateFileReadError(
                message: "The file could not be read: \(error.localizedDescription)")
        }
        return try certificateFileToPem(data)
    }
}

private struct CertificateFileReadError: LocalizedError {
    let message: String
    var errorDescription: String? { message }
}
