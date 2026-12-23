package com.friendscope.app

import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.ContentResolver
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import android.provider.Settings
import com.facebook.CallbackManager
import com.facebook.FacebookCallback
import com.facebook.FacebookException
import com.facebook.FacebookSdk
import com.facebook.login.LoginManager
import com.facebook.login.LoginResult

object PlatformBridge {
    private const val REQUEST_OPEN = 4101
    private const val REQUEST_CREATE = 4102
    private const val REQUEST_TREE = 4103

    private var activity: Activity? = null
    private var secureStore: SecureStore? = null
    private var callbackManager: CallbackManager? = null
    private var pendingFileRequestId = 0L
    private var pendingDirectoryRequestId = 0L
    private val mainHandler = Handler(Looper.getMainLooper())

    fun attach(activity: Activity) {
        this.activity = activity
        secureStore = SecureStore(activity.applicationContext)
    }

    fun detach() {
        activity = null
        callbackManager = null
    }

    private fun runOnUi(block: () -> Unit) {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            block()
        } else {
            mainHandler.post(block)
        }
    }

    @JvmStatic
    fun pickFile(requestId: Long, mimeTypes: Array<String>) {
        val act = activity
        if (act == null) {
            NativeBridge.onFilePickResult(requestId, 2, -1, "", -1L)
            return
        }
        pendingFileRequestId = requestId
        runOnUi {
            try {
                val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                    addCategory(Intent.CATEGORY_OPENABLE)
                    type = if (mimeTypes.size == 1) mimeTypes[0] else "*/*"
                    if (mimeTypes.size > 1) {
                        putExtra(Intent.EXTRA_MIME_TYPES, mimeTypes)
                    }
                }
                act.startActivityForResult(intent, REQUEST_OPEN)
            } catch (_: Exception) {
                NativeBridge.onFilePickResult(requestId, 2, -1, "", -1L)
            }
        }
    }

    @JvmStatic
    fun createDocument(requestId: Long, suggestedName: String, mime: String) {
        val act = activity
        if (act == null) {
            NativeBridge.onFilePickResult(requestId, 2, -1, "", -1L)
            return
        }
        pendingFileRequestId = requestId
        runOnUi {
            try {
                val intent = Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
                    addCategory(Intent.CATEGORY_OPENABLE)
                    type = mime
                    putExtra(Intent.EXTRA_TITLE, suggestedName)
                }
                act.startActivityForResult(intent, REQUEST_CREATE)
            } catch (_: Exception) {
                NativeBridge.onFilePickResult(requestId, 2, -1, "", -1L)
            }
        }
    }

    @JvmStatic
    fun pickDirectory(requestId: Long) {
        val act = activity
        if (act == null) {
            NativeBridge.onDirectoryPickResult(requestId, 2, "", "")
            return
        }
        pendingDirectoryRequestId = requestId
        runOnUi {
            try {
                val intent = Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).apply {
                    addFlags(
                        Intent.FLAG_GRANT_READ_URI_PERMISSION or
                            Intent.FLAG_GRANT_WRITE_URI_PERMISSION or
                            Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION
                    )
                }
                act.startActivityForResult(intent, REQUEST_TREE)
            } catch (_: Exception) {
                NativeBridge.onDirectoryPickResult(requestId, 2, "", "")
            }
        }
    }

    fun handleActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (requestCode == REQUEST_OPEN || requestCode == REQUEST_CREATE) {
            val requestId = pendingFileRequestId
            pendingFileRequestId = 0L
            val act = activity
            if (act == null || resultCode != Activity.RESULT_OK || data?.data == null) {
                NativeBridge.onFilePickResult(requestId, 1, -1, "", -1L)
                return
            }
            val uri = data.data!!
            try {
                val mode = if (requestCode == REQUEST_CREATE) "w" else "r"
                val descriptor = act.contentResolver.openFileDescriptor(uri, mode)
                if (descriptor == null) {
                    NativeBridge.onFilePickResult(requestId, 2, -1, "", -1L)
                    return
                }
                val pair = queryNameAndSize(act.contentResolver, uri)
                val fd = descriptor.detachFd()
                NativeBridge.onFilePickResult(requestId, 0, fd, pair.first, pair.second)
            } catch (_: Exception) {
                NativeBridge.onFilePickResult(requestId, 2, -1, "", -1L)
            }
            return
        }
        if (requestCode == REQUEST_TREE) {
            val requestId = pendingDirectoryRequestId
            pendingDirectoryRequestId = 0L
            val act = activity
            if (act == null || resultCode != Activity.RESULT_OK || data?.data == null) {
                NativeBridge.onDirectoryPickResult(requestId, 1, "", "")
                return
            }
            val uri = data.data!!
            try {
                try {
                    act.contentResolver.takePersistableUriPermission(
                        uri,
                        Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION
                    )
                } catch (_: SecurityException) {
                }
                val name = queryNameAndSize(act.contentResolver, uri).first
                NativeBridge.onDirectoryPickResult(requestId, 0, uri.toString(), name.ifBlank { "Selected folder" })
            } catch (_: Exception) {
                NativeBridge.onDirectoryPickResult(requestId, 2, "", "")
            }
        }
    }

    private fun queryNameAndSize(resolver: ContentResolver, uri: Uri): Pair<String, Long> {
        var name = ""
        var size = -1L
        try {
            resolver.query(
                uri,
                arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE),
                null,
                null,
                null
            )?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val nameIndex = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (nameIndex >= 0 && !cursor.isNull(nameIndex)) {
                        name = cursor.getString(nameIndex)
                    }
                    val sizeIndex = cursor.getColumnIndex(OpenableColumns.SIZE)
                    if (sizeIndex >= 0 && !cursor.isNull(sizeIndex)) {
                        size = cursor.getLong(sizeIndex)
                    }
                }
            }
        } catch (_: Exception) {
        }
        return Pair(name, size)
    }

    private fun findChild(resolver: ContentResolver, treeUri: Uri, name: String): Uri? {
        val treeId = DocumentsContract.getTreeDocumentId(treeUri)
        val childrenUri = DocumentsContract.buildChildDocumentsUriUsingTree(treeUri, treeId)
        resolver.query(
            childrenUri,
            arrayOf(
                DocumentsContract.Document.COLUMN_DOCUMENT_ID,
                DocumentsContract.Document.COLUMN_DISPLAY_NAME
            ),
            null,
            null,
            null
        )?.use { cursor ->
            while (cursor.moveToNext()) {
                val id = cursor.getString(0)
                val displayName = cursor.getString(1)
                if (displayName == name) {
                    return DocumentsContract.buildDocumentUriUsingTree(treeUri, id)
                }
            }
        }
        return null
    }

    @JvmStatic
    fun listDirectory(treeUri: String): String {
        val act = activity ?: return "ERR\u0000Not attached"
        return try {
            val uri = Uri.parse(treeUri)
            val treeId = DocumentsContract.getTreeDocumentId(uri)
            val childrenUri = DocumentsContract.buildChildDocumentsUriUsingTree(uri, treeId)
            val names = ArrayList<String>()
            act.contentResolver.query(
                childrenUri,
                arrayOf(DocumentsContract.Document.COLUMN_DISPLAY_NAME),
                null,
                null,
                null
            )?.use { cursor ->
                while (cursor.moveToNext()) {
                    val displayName = cursor.getString(0)
                    if (displayName != null) {
                        names.add(displayName)
                    }
                }
            }
            buildString {
                append("OK")
                for (name in names) {
                    append('\u0000')
                    append(name)
                }
            }
        } catch (e: Exception) {
            "ERR\u0000" + (e.message ?: "Folder could not be read")
        }
    }

    @JvmStatic
    fun createChild(treeUri: String, name: String, mime: String, replace: Boolean): String {
        val act = activity ?: return "ERR\u0000Not attached"
        return try {
            val resolver = act.contentResolver
            val uri = Uri.parse(treeUri)
            val existing = findChild(resolver, uri, name)
            if (existing != null && !replace) {
                return "ERR\u0000File already exists: $name"
            }
            val target: Uri
            val mode: String
            if (existing != null) {
                target = existing
                mode = "wt"
            } else {
                val treeId = DocumentsContract.getTreeDocumentId(uri)
                val parent = DocumentsContract.buildDocumentUriUsingTree(uri, treeId)
                val created = DocumentsContract.createDocument(resolver, parent, mime, name)
                    ?: return "ERR\u0000File could not be created: $name"
                target = created
                mode = "w"
            }
            val descriptor = resolver.openFileDescriptor(target, mode)
                ?: return "ERR\u0000File could not be opened: $name"
            val actualName = queryNameAndSize(resolver, target).first.ifBlank { name }
            val fd = descriptor.detachFd()
            "OK\u0000$fd\u0000$actualName"
        } catch (e: Exception) {
            "ERR\u0000" + (e.message ?: "File could not be created")
        }
    }

    @JvmStatic
    fun copyText(text: String): Boolean {
        val act = activity ?: return false
        runOnUi {
            try {
                val manager = act.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
                manager.setPrimaryClip(ClipData.newPlainText("FriendScope", text))
            } catch (_: Exception) {
            }
        }
        return true
    }

    @JvmStatic
    fun isFacebookConfigured(): Boolean = BuildConfig.FACEBOOK_CONFIGURED

    @JvmStatic
    fun startFacebookLogin() {
        val act = activity
        if (act == null || !BuildConfig.FACEBOOK_CONFIGURED) {
            NativeBridge.onFacebookResult(2, "", "", 0L, "Facebook Login is not configured in this build.")
            return
        }
        runOnUi {
            try {
                FacebookSdk.fullyInitialize()
                val manager = CallbackManager.Factory.create()
                callbackManager = manager
                LoginManager.getInstance().registerCallback(
                    manager,
                    object : FacebookCallback<LoginResult> {
                        override fun onSuccess(result: LoginResult) {
                            val token = result.accessToken
                            callbackManager = null
                            NativeBridge.onFacebookResult(
                                0,
                                token.token,
                                token.userId ?: "",
                                token.expires.time,
                                ""
                            )
                        }

                        override fun onCancel() {
                            callbackManager = null
                            NativeBridge.onFacebookResult(1, "", "", 0L, "")
                        }

                        override fun onError(error: FacebookException) {
                            callbackManager = null
                            NativeBridge.onFacebookResult(
                                2,
                                "",
                                "",
                                0L,
                                error.message ?: "Facebook login failed"
                            )
                        }
                    }
                )
                LoginManager.getInstance().logInWithReadPermissions(act, listOf("public_profile"))
            } catch (e: Exception) {
                callbackManager = null
                NativeBridge.onFacebookResult(
                    2,
                    "",
                    "",
                    0L,
                    e.message ?: "Facebook login could not be started."
                )
            }
        }
    }

    @JvmStatic
    fun facebookLogout() {
        runOnUi {
            try {
                if (BuildConfig.FACEBOOK_CONFIGURED) {
                    LoginManager.getInstance().logOut()
                }
            } catch (_: Exception) {
            }
            callbackManager = null
        }
    }

    fun handleFacebookResult(requestCode: Int, resultCode: Int, data: Intent?): Boolean {
        val manager = callbackManager ?: return false
        val handled = manager.onActivityResult(requestCode, resultCode, data)
        if (handled) {
            callbackManager = null
        }
        return handled
    }

    @JvmStatic
    fun securePut(key: String, value: String): Boolean = secureStore?.put(key, value) ?: false

    @JvmStatic
    fun secureGet(key: String): String {
        val store = secureStore ?: return "E\u0000Secure storage unavailable"
        return try {
            val value = store.get(key)
            if (value == null) "M" else "K\u0000$value"
        } catch (e: Exception) {
            "E\u0000" + (e.message ?: "Secure storage could not be read")
        }
    }

    @JvmStatic
    fun secureDelete(key: String): Boolean = secureStore?.remove(key) ?: false

    @JvmStatic
    fun isSystemDark(): Boolean {
        val act = activity ?: return false
        val mode = act.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK
        return mode == Configuration.UI_MODE_NIGHT_YES
    }

    @JvmStatic
    fun reduceMotionEnabled(): Boolean {
        val act = activity ?: return false
        return try {
            Settings.Global.getFloat(act.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f) == 0f
        } catch (_: Exception) {
            false
        }
    }

    @JvmStatic
    fun finishApp() {
        runOnUi {
            try {
                activity?.finish()
            } catch (_: Exception) {
            }
        }
    }
}
