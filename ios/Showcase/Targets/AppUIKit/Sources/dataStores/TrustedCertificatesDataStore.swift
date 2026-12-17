import Foundation
import SQLite

struct TrustedCertificate: Hashable {
    let id: Int64
    let name: String
    let content: String
}

let DEFAULT_TRUST_ANCHOR_IACA_SPRUCEID_HACI_PROD = (
    "spruceid-haci-prod-certificate.pem",
    """
    -----BEGIN CERTIFICATE-----
    MIICJDCCAcqgAwIBAgIJAOE5hRXm8PnwMAoGCCqGSM49BAMCMEcxETAPBgNVBAoM
    CFNwcnVjZUlEMQswCQYDVQQIDAJOWTELMAkGA1UEBhMCVVMxGDAWBgNVBAMMD1Nw
    cnVjZUlEIG1ETCBDQTAeFw0yNTA1MjAxMDQyMDNaFw0zMDA1MTkxMDQyMDNaMEcx
    ETAPBgNVBAoMCFNwcnVjZUlEMQswCQYDVQQIDAJOWTELMAkGA1UEBhMCVVMxGDAW
    BgNVBAMMD1NwcnVjZUlEIG1ETCBDQTBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IA
    BCl9YgK2qfIu4zO1br3YKeys5N7gznqjtW27w8brS4ejqeVYejdsoonT3GMSiJgs
    CjUgISZGZGTLD5uj8Qq5xImjgZ4wgZswHQYDVR0OBBYEFFEvLAdYAIUGN5BJiBOz
    VFFUphVhMB8GA1UdEgQYMBaGFGh0dHBzOi8vc3BydWNlaWQuY29tMDUGA1UdHwQu
    MCwwKqAooCaGJGh0dHBzOi8vY3JsLmhhY2kuc3BydWNlaWQueHl6L2lhY2EtMDAO
    BgNVHQ8BAf8EBAMCAQYwEgYDVR0TAQH/BAgwBgEB/wIBADAKBggqhkjOPQQDAgNI
    ADBFAiA3KpzFogVdNUCV+NTyBu+pEBDOmRFa735AFJMAOutzbAIhAJaRGpHvii65
    3q8/uns9PMOOf6rqN2R2hB7nUK5DEcVW
    -----END CERTIFICATE-----
    """
)

let DEFAULT_TRUST_ANCHOR_IACA_SPRUCEID_HACI_STAGING = (
    "spruceid-haci-staging-certificate.pem",
    """
    -----BEGIN CERTIFICATE-----
    MIICPjCCAeWgAwIBAgIIWVEstjwOoOAwCgYIKoZIzj0EAwIwUTERMA8GA1UECgwI
    U3BydWNlSUQxCzAJBgNVBAgMAk5ZMQswCQYDVQQGEwJVUzEiMCAGA1UEAwwZU3By
    dWNlSUQgbURMIENBIChTdGFnaW5nKTAeFw0yNTA0MDQxMTAxNDZaFw0zMDA0MDMx
    MTAxNDZaMFExETAPBgNVBAoMCFNwcnVjZUlEMQswCQYDVQQIDAJOWTELMAkGA1UE
    BhMCVVMxIjAgBgNVBAMMGVNwcnVjZUlEIG1ETCBDQSAoU3RhZ2luZykwWTATBgcq
    hkjOPQIBBggqhkjOPQMBBwNCAASJt4BBmA/JSHiIrWI00MMIgi8cJb0n67hpZjS6
    NipkOe8UIQtHzH+gyN8EARfwFD14X/vmy0wsWlQx3UlFL9wDo4GmMIGjMB0GA1Ud
    DgQWBBSMXLgb59dX6Vway9tD6N+5kGDktjAfBgNVHRIEGDAWhhRodHRwczovL3Nw
    cnVjZWlkLmNvbTA9BgNVHR8ENjA0MDKgMKAuhixodHRwczovL2NybC5oYWNpLnN0
    YWdpbmcuc3BydWNlaWQueHl6L2lhY2EtMDAOBgNVHQ8BAf8EBAMCAQYwEgYDVR0T
    AQH/BAgwBgEB/wIBADAKBggqhkjOPQQDAgNHADBEAiAiOqzt3ToFMtKdfw/ymsLm
    YulhRGtKCN95+3sKsGRxBwIgYU/+vwMuO6hY6KZYXb5FUS51xV6PSGUopGiBuTtM
    t7U=
    -----END CERTIFICATE-----
    """
)

let DEFAULT_TRUST_ANCHOR_CERTIFICATES = [
    // rust/tests/res/mdl/iaca-certificate.pem
    (
        "spruceid-iaca-certificate.pem",
        """
        -----BEGIN CERTIFICATE-----
        MIICHzCCAcWgAwIBAgIUPH2x3sBmPlTqGNOcR8LxMuuFy70wCgYIKoZIzj0EAwIw
        SjELMAkGA1UEBhMCVVMxCzAJBgNVBAgMAk5ZMREwDwYDVQQKDAhTcHJ1Y2VJRDEb
        MBkGA1UEAwwSU3BydWNlSUQgVGVzdCBJQUNBMB4XDTI2MDIxMjE0NTkxN1oXDTMx
        MDIxMjE0NTkxN1owSjELMAkGA1UEBhMCVVMxCzAJBgNVBAgMAk5ZMREwDwYDVQQK
        DAhTcHJ1Y2VJRDEbMBkGA1UEAwwSU3BydWNlSUQgVGVzdCBJQUNBMFkwEwYHKoZI
        zj0CAQYIKoZIzj0DAQcDQgAEmAZFZftRxWrlIuf1ZY4DW7QfAfTu36RumpvYZnKV
        FUNmyrNxGrtQlp2Tbit+9lUzjBjF9R8nvdidmAHOMg3zg6OBiDCBhTAdBgNVHQ4E
        FgQUJpZofWBt6ci5UVfOl8E9odYu8lcwDgYDVR0PAQH/BAQDAgEGMBIGA1UdEwEB
        /wQIMAYBAf8CAQAwGwYDVR0SBBQwEoEQdGVzdEBleGFtcGxlLmNvbTAjBgNVHR8E
        HDAaMBigFqAUhhJodHRwOi8vZXhhbXBsZS5jb20wCgYIKoZIzj0EAwIDSAAwRQIg
        QhPEuy4Iq9uuE+Qnf6FHcUo9kUQPj3enYprmpQoVqwUCIQC9QFOWun+UB5JdR+xI
        xQxcFGlOMkuKmUGnMq/YPh1gnA==
        -----END CERTIFICATE-----
        """
    ),
    (
        "spruceid-iaca-certificate-old.pem",
        """
        -----BEGIN CERTIFICATE-----
        MIIB0zCCAXqgAwIBAgIJANVHM3D1VFaxMAoGCCqGSM49BAMCMCoxCzAJBgNVBAYT
        AlVTMRswGQYDVQQDDBJTcHJ1Y2VJRCBUZXN0IElBQ0EwHhcNMjUwMTA2MTA0MDUy
        WhcNMzAwMTA1MTA0MDUyWjAqMQswCQYDVQQGEwJVUzEbMBkGA1UEAwwSU3BydWNl
        SUQgVGVzdCBJQUNBMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEmAZFZftRxWrl
        Iuf1ZY4DW7QfAfTu36RumpvYZnKVFUNmyrNxGrtQlp2Tbit+9lUzjBjF9R8nvdid
        mAHOMg3zg6OBiDCBhTAdBgNVHQ4EFgQUJpZofWBt6ci5UVfOl8E9odYu8lcwDgYD
        VR0PAQH/BAQDAgEGMBIGA1UdEwEB/wQIMAYBAf8CAQAwGwYDVR0SBBQwEoEQdGVz
        dEBleGFtcGxlLmNvbTAjBgNVHR8EHDAaMBigFqAUhhJodHRwOi8vZXhhbXBsZS5j
        b20wCgYIKoZIzj0EAwIDRwAwRAIgJFSMgE64Oiq7wdnWA3vuEuKsG0xhqW32HdjM
        LNiJpAMCIG82C+Kx875VNhx4hwfqReTRuFvZOTmFDNgKN0O/1+lI
        -----END CERTIFICATE-----
        """
    ),
    // rust/tests/res/mdl/utrecht-certificate.pem
    (
        "spruceid-utrecht-certificate.pem",
        """
        -----BEGIN CERTIFICATE-----
        MIICWTCCAf+gAwIBAgIULZgAnZswdEysOLq+G0uNW0svhYIwCgYIKoZIzj0EAwIw
        VjELMAkGA1UEBhMCVVMxCzAJBgNVBAgMAk5ZMREwDwYDVQQKDAhTcHJ1Y2VJRDEn
        MCUGA1UEAwweU3BydWNlSUQgVGVzdCBDZXJ0aWZpY2F0ZSBSb290MB4XDTI1MDIx
        MjEwMjU0MFoXDTI2MDIxMjEwMjU0MFowVjELMAkGA1UEBhMCVVMxCzAJBgNVBAgM
        Ak5ZMREwDwYDVQQKDAhTcHJ1Y2VJRDEnMCUGA1UEAwweU3BydWNlSUQgVGVzdCBD
        ZXJ0aWZpY2F0ZSBSb290MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEwWfpUAMW
        HkOzSctR8szsMNLeOCMyjk9HAkAYZ0HiHsBMNyrOcTxScBhEiHj+trE5d5fVq36o
        cvrVkt2X0yy/N6OBqjCBpzAdBgNVHQ4EFgQU+TKkY3MApIowvNzakcIr6P4ZQDQw
        EgYDVR0TAQH/BAgwBgEB/wIBADA+BgNVHR8ENzA1MDOgMaAvhi1odHRwczovL2lu
        dGVyb3BldmVudC5zcHJ1Y2VpZC5jb20vaW50ZXJvcC5jcmwwDgYDVR0PAQH/BAQD
        AgEGMCIGA1UdEgQbMBmBF2lzb2ludGVyb3BAc3BydWNlaWQuY29tMAoGCCqGSM49
        BAMCA0gAMEUCIAJrzCSS/VIjf7uTq+Kt6+97VUNSvaAAwdP6fscIvp4RAiEA0dOP
        Ld7ivuH83lLHDuNpb4NShfdBG57jNEIPNUs9OEg=
        -----END CERTIFICATE-----
        """
    ),
    // IACA Spruce HACI Staging
    DEFAULT_TRUST_ANCHOR_IACA_SPRUCEID_HACI_STAGING,
    // IACA Spruce HACI Prod
    DEFAULT_TRUST_ANCHOR_IACA_SPRUCEID_HACI_PROD,
]

class TrustedCertificatesDataStore {
    private let tableName: String
    private let defaultCertificates: [(String, String)]
    private let trustedCertificates: Table

    private let id = SQLite.Expression<Int64>("id")
    private let name = SQLite.Expression<String>("name")
    private let content = SQLite.Expression<String>("content")

    /// IACA roots used by the verifier side to check mdoc issuers.
    static let shared = TrustedCertificatesDataStore(
        tableName: DatabaseManager.TABLE_TRUSTED_CERTIFICATES,
        defaultCertificates: DEFAULT_TRUST_ANCHOR_CERTIFICATES,
        oldDatabasePath: "TrustedCertificatesDB/trusted_certificates.sqlite3"
    )

    /// Wallet side: CAs of the verifiers the wallet trusts for `x509_san_dns`
    /// and `x509_hash` requests. Starts empty: while it is, only `x509_san_dns`
    /// requests whose response goes to the host their certificate names are
    /// accepted, and the verifier is shown as unverified.
    static let trustedVerifiers = TrustedCertificatesDataStore(
        tableName: DatabaseManager.TABLE_TRUSTED_VERIFIER_CERTIFICATES,
        defaultCertificates: [],
        oldDatabasePath: nil
    )

    private init(
        tableName: String,
        defaultCertificates: [(String, String)],
        oldDatabasePath: String?
    ) {
        self.tableName = tableName
        self.defaultCertificates = defaultCertificates
        self.trustedCertificates = Table(tableName)
        createTableIfNotExists()
        if let oldDatabasePath {
            migrateFromOldDatabase(oldDatabasePath)
        }
        insertDefaultCertificates()
    }

    /// PEM certificates to pass as `trustedVerifierRoots`. `nil` when the
    /// store was read and is empty. If the store can't be read, this returns
    /// `[]` (`getAllCertificates()` returns `[]` on errors). The SDK treats
    /// both as "no certificate is trusted": an `x509_san_dns` verifier with a
    /// valid chain is then accepted only when its response goes to the host its
    /// certificate names, and is reported as unverified. An `x509_hash`
    /// verifier and an invalid chain are refused.
    func trustedVerifierRoots() -> [String]? {
        guard let database = getDatabase() else {
            print("\(tableName): database unavailable, trusting no X.509 verifier")
            return []
        }
        do {
            let rows = try database.prepare(trustedCertificates)
            let roots = rows.map { $0[content] }
            return roots.isEmpty ? nil : roots
        } catch {
            print("\(tableName): error reading trusted verifier roots: \(error)")
            return []
        }
    }

    private func getDatabase() -> Connection? {
        return DatabaseManager.shared.getDatabase()
    }

    private func createTableIfNotExists() {
        DatabaseManager.shared.createTableIfNotExists(tableName) { table in
            table.column(id, primaryKey: .autoincrement)
            table.column(name)
            table.column(content)
        }
    }

    private func migrateFromOldDatabase(_ oldDatabasePath: String) {
        let oldDbPath = DatabaseManager.shared.getOldDatabasePath(
            oldDatabasePath
        )

        DatabaseManager.shared.migrateFromOldDatabase(
            oldDbPath,
            tableName: tableName
        ) { oldDb, newDb in
            let oldTable = Table("trusted_certificates")
            let oldId = SQLite.Expression<Int64>("id")
            let oldName = SQLite.Expression<String>("name")
            let oldContent = SQLite.Expression<String>("content")

            let newTable = Table(self.tableName)
            let newId = SQLite.Expression<Int64>("id")
            let newName = SQLite.Expression<String>("name")
            let newContent = SQLite.Expression<String>("content")

            for row in try oldDb.prepare(oldTable) {
                let insert = newTable.insert(
                    newId <- row[oldId],
                    newName <- row[oldName],
                    newContent <- row[oldContent]
                )
                try newDb.run(insert)
            }

            let count = try oldDb.scalar(oldTable.count)
            print("\(self.tableName): Migrated \(count) records")
        }
    }

    private func insertDefaultCertificates() {
        guard let database = getDatabase() else { return }

        do {
            let count = try database.scalar(trustedCertificates.count)

            if count == 0 {
                // Insert default certificates
                for certificate in defaultCertificates {
                    let insert = trustedCertificates.insert(
                        name <- certificate.0,
                        content <- certificate.1
                    )
                    try database.run(insert)
                }

                print(
                    "\(tableName): Default certificates inserted successfully"
                )
            }
        } catch {
            print(
                "\(tableName): Error inserting default certificates: \(error)"
            )
        }
    }

    func insert(
        name: String,
        content: String
    ) -> Int64? {
        guard let database = getDatabase() else { return nil }

        let insert = trustedCertificates.insert(
            self.name <- name,
            self.content <- content
        )
        do {
            let rowID = try database.run(insert)
            return rowID
        } catch {
            print(error)
            return nil
        }
    }

    func getAllCertificates() -> [TrustedCertificate] {
        var certificates: [TrustedCertificate] = []
        guard let database = getDatabase() else { return [] }

        do {
            for certificate in try database.prepare(
                self.trustedCertificates
            ) {
                certificates.append(
                    TrustedCertificate(
                        id: certificate[id],
                        name: certificate[name],
                        content: certificate[content]
                    )
                )
            }
        } catch {
            print(error)
        }
        return certificates
    }

    func getCertificate(rowId: Int64) -> TrustedCertificate? {
        guard let database = getDatabase() else { return nil }

        do {
            for certificate in try database.prepare(
                self.trustedCertificates
            ) {
                let elemId = certificate[id]
                if elemId == rowId {
                    return TrustedCertificate(
                        id: certificate[id],
                        name: certificate[name],
                        content: certificate[content]
                    )
                }
            }
        } catch {
            print(error)
        }
        return nil
    }

    func delete(id: Int64) -> Bool {
        guard let database = getDatabase() else {
            return false
        }
        do {
            let filter = trustedCertificates.filter(self.id == id)
            try database.run(filter.delete())
            return true
        } catch {
            print(error)
            return false
        }
    }

    func deleteAll() -> Bool {
        guard let database = getDatabase() else {
            return false
        }
        do {
            for certificate in try database.prepare(
                self.trustedCertificates
            )
            where !delete(id: certificate[id]) {
                return false
            }
        } catch {
            print(error)
            return false
        }
        return true
    }
}
