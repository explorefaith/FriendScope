package com.friendscope.app

object NativeBridge {
    @JvmStatic
    external fun onFilePickResult(requestId: Long, status: Int, fd: Int, name: String, size: Long)

    @JvmStatic
    external fun onDirectoryPickResult(requestId: Long, status: Int, treeUri: String, name: String)

    @JvmStatic
    external fun onFacebookResult(status: Int, accessToken: String, userId: String, expiresAt: Long, message: String)

    @JvmStatic
    external fun onBackPressed()

    @JvmStatic
    external fun onSystemThemeChanged(dark: Boolean)
}
