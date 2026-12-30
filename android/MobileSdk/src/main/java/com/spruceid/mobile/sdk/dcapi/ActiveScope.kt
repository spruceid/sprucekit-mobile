package com.spruceid.mobile.sdk.dcapi

import android.content.Context

/**
 * The storage scope that DC API presentations read credential packs from.
 *
 * The app sets it to the scope of the signed in user's packs, or of their DC API copies, and
 * clears it when no user is signed in. [Activity] loads packs only under this scope, so a
 * presentation can never offer the credentials of another account on the device.
 *
 * The first [set] call makes the scope required: from then on, [Activity] refuses every request
 * while no scope is set. An app that never calls [set] keeps loading the packs saved without a
 * scope.
 */
object ActiveScope {
    private const val PREFERENCES = "com.spruceid.mobile.sdk.dcapi"
    private const val KEY = "active_scope"
    private const val REQUIRED_KEY = "active_scope_required"

    /** The active scope, or null when none is set. */
    fun get(context: Context): String? =
        preferences(context).getString(KEY, null)

    /** Whether the app has ever set the scope, so that no scope means no user. */
    fun isRequired(context: Context): Boolean =
        preferences(context).getBoolean(REQUIRED_KEY, false)

    /** Sets the active scope, or clears it when [scope] is null. */
    fun set(context: Context, scope: String?) {
        preferences(context)
            .edit()
            .putBoolean(REQUIRED_KEY, true)
            .apply { if (scope == null) remove(KEY) else putString(KEY, scope) }
            .commit()
    }

    private fun preferences(context: Context) =
        context.applicationContext.getSharedPreferences(PREFERENCES, Context.MODE_PRIVATE)
}
