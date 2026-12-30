import Foundation

/// The storage scope that DC API presentations read credential packs from.
///
/// The app sets it to the scope of the signed in user's packs, or of their DC API copies, and
/// clears it when no user is signed in. The DC API extension runs in its own process, so the value
/// lives in the App Group shared with the app. An extension that loads only
/// `CredentialPack.loadAll(storageManager:scope:)` under this scope never offers the credentials of
/// another account on the device.
///
/// The first `set` call makes the scope required: from then on, no scope means that no user is
/// signed in, and the extension should refuse every request. An app that never calls `set` keeps
/// loading the packs saved without a scope.
public enum DcApiActiveScope {
    static let key = "com.spruceid.mobile.sdk.dcapi.activeScope"
    static let requiredKey = "com.spruceid.mobile.sdk.dcapi.activeScopeRequired"

    /// The active scope, or nil when none is set.
    ///
    /// - Parameter appGroupId: The App Group shared by the app and the extension. Nil gives nil.
    public static func get(appGroupId: String?) -> String? {
        defaults(appGroupId)?.string(forKey: key)
    }

    /// Whether the app has ever set the scope, so that no scope means no user.
    ///
    /// - Parameter appGroupId: The App Group shared by the app and the extension. Nil gives false.
    public static func isRequired(appGroupId: String?) -> Bool {
        defaults(appGroupId)?.bool(forKey: requiredKey) ?? false
    }

    /// Sets the active scope, or clears it when `scope` is nil.
    ///
    /// - Parameter appGroupId: The App Group shared by the app and the extension.
    /// - Returns: False when `appGroupId` is nil or its defaults cannot be opened.
    @discardableResult
    public static func set(_ scope: String?, appGroupId: String?) -> Bool {
        guard let defaults = defaults(appGroupId) else { return false }
        defaults.set(true, forKey: requiredKey)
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
