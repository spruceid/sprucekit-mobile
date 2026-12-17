import Foundation

/// The storage scope that DC API presentations read credential packs from.
///
/// The app sets it to the scope it saves the signed in user's packs under, and clears it when no
/// user is signed in. The DC API extension runs in its own process, so the value lives in the
/// App Group shared with the app. An extension that loads only `CredentialPack.loadAll(storageManager:scope:)`
/// under this scope never offers the credentials of another account on the device.
public enum DcApiActiveScope {
    static let key = "com.spruceid.mobile.sdk.dcapi.activeScope"

    /// The active scope, or nil when none is set.
    ///
    /// - Parameter appGroupId: The App Group shared by the app and the extension. Nil gives nil.
    public static func get(appGroupId: String?) -> String? {
        defaults(appGroupId)?.string(forKey: key)
    }

    /// Sets the active scope, or clears it when `scope` is nil.
    ///
    /// - Parameter appGroupId: The App Group shared by the app and the extension.
    /// - Returns: False when `appGroupId` is nil or its defaults cannot be opened.
    @discardableResult
    public static func set(_ scope: String?, appGroupId: String?) -> Bool {
        guard let defaults = defaults(appGroupId) else { return false }
        if let scope {
            defaults.set(scope, forKey: key)
        } else {
            defaults.removeObject(forKey: key)
        }
        return true
    }

    private static func defaults(_ appGroupId: String?) -> UserDefaults? {
        guard let appGroupId else { return nil }
        return UserDefaults(suiteName: appGroupId)
    }
}
