package dev.agentbus.panel

import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import java.io.File

/**
 * The app's own files (what came on the bus, what was shared in), read-only, to the apps the user hands them to:
 * SHARE and COPY in the viewer. Not exported: an app reads one only through the grant on the intent or clip.
 */
class FilesProvider : ContentProvider() {
    companion object {
        const val AUTHORITY = "dev.agentbus.panel.files"

        /** A file under the app's storage as a content URI */
        fun uri(path: String): Uri = Uri.Builder().scheme("content").authority(AUTHORITY).path(File(path).canonicalPath).build()

        /** Its name without the bus's prefix (<ts>-<hash>-) */
        fun displayName(f: File): String = f.name.replace(Regex("^\\d+-[0-9a-f]{8}-"), "")

        fun mime(f: File): String =
            MimeTypeMap.getSingleton().getMimeTypeFromExtension(f.extension.lowercase()) ?: "application/octet-stream"
    }

    /** the file a URI names, only when it is inside the app's own storage */
    private fun file(uri: Uri): File? {
        val ctx: Context = context ?: return null
        val f = File(uri.path ?: return null).canonicalFile
        val roots = listOf(ctx.filesDir, ctx.cacheDir).map { it.canonicalPath + File.separator }
        return f.takeIf { it.isFile && roots.any { r -> it.path.startsWith(r) } }
    }

    override fun onCreate() = true

    override fun getType(uri: Uri): String? = file(uri)?.let { mime(it) }

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor {
        val f = file(uri) ?: throw java.io.FileNotFoundException(uri.toString())
        return ParcelFileDescriptor.open(f, ParcelFileDescriptor.MODE_READ_ONLY)
    }

    override fun query(uri: Uri, projection: Array<out String>?, selection: String?, args: Array<out String>?, sort: String?): Cursor? {
        val f = file(uri) ?: return null
        val cols = projection ?: arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        return MatrixCursor(cols, 1).apply {
            addRow(cols.map { c -> when (c) { OpenableColumns.DISPLAY_NAME -> displayName(f); OpenableColumns.SIZE -> f.length(); else -> null } })
        }
    }

    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun delete(uri: Uri, selection: String?, args: Array<out String>?) = 0
    override fun update(uri: Uri, values: ContentValues?, selection: String?, args: Array<out String>?) = 0
}
