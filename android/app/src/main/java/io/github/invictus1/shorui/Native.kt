// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

package io.github.invictus1.shorui

import android.annotation.SuppressLint
import android.content.Context
import android.net.Uri
import android.provider.DocumentsContract
import android.provider.DocumentsContract.Document
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import org.json.JSONObject
import java.io.File
import java.util.UUID

/** The book engine (android/core). */
object Native {
    init { System.loadLibrary("shorui") }

    private var started = false

    @JvmStatic external fun start(data: String, own: String)
    @JvmStatic external fun serve(path: String, query: String?, api: ByteArray?): ByteArray?
    @JvmStatic external fun next(): String?
    @JvmStatic external fun add(files: String, read: Boolean)
    @JvmStatic external fun addFolder(folder: String)

    /** Passes on what the page and the engine want, for as long as the app lives. */
    fun listen(tell: (JSONObject) -> Unit) {
        if (started) return
        started = true
        Thread({ while (true) tell(JSONObject(next() ?: break)) }, "wishes").apply { isDaemon = true }.start()
    }

    // Called by the engine (core/src/files.rs).

    /** A file handle that is the engine's from now on, or -1. */
    @JvmStatic fun open(address: String): Int = try {
        Files.context.contentResolver.openFileDescriptor(Files.uri(address), "r")?.detachFd() ?: -1
    } catch (e: Exception) { -1 }

    @JvmStatic fun list(folder: String): String = try { Files.list(folder) } catch (e: Exception) { "" }
}

/** Files of other apps. A folder you picked is read where it is; single books are copied, because
 * Android only lets an app keep a limited number of them. */
object Files {
    @SuppressLint("StaticFieldLeak") // the app's own, which lives as long as it does
    lateinit var context: Context

    fun own(c: Context) = File(c.filesDir, "own")

    fun uri(address: String): Uri = Uri.parse(address.substringBefore('#'))

    /** The address of a folder, with the name to show behind it. */
    fun folder(tree: Uri): String {
        val id = DocumentsContract.getTreeDocumentId(tree)
        // Old Android calls all of its storage "0".
        val name = name(DocumentsContract.buildDocumentUriUsingTree(tree, id))?.takeIf { it != "0" || id != "primary:" }
        return "$tree#/" + clean(name ?: if (id == "primary:") "Storage" else "Folder")
    }

    private fun clean(name: String) = name.replace(Regex("[/\\x00-\\x1f]"), " ").trim()

    private fun name(u: Uri): String? = try {
        context.contentResolver.query(u, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { if (it.moveToFirst()) it.getString(0) else null }
    } catch (e: Exception) { null }

    /** All files in a folder and those in it, one a line. */
    fun list(folder: String): String {
        val tree = uri(folder)
        val out = StringBuilder()
        val todo = ArrayDeque(listOf(Triple(DocumentsContract.getTreeDocumentId(tree), folder.substringAfter('#'), 0)))
        var count = 0
        while (todo.isNotEmpty() && count < 50_000) {
            val (id, path, depth) = todo.removeFirst()
            val kids = DocumentsContract.buildChildDocumentsUriUsingTree(tree, id)
            val ask = arrayOf(Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME, Document.COLUMN_MIME_TYPE)
            try {
                context.contentResolver.query(kids, ask, null, null, null)?.use { c ->
                    while (c.moveToNext() && count++ < 50_000) {
                        val kid = c.getString(0) ?: continue
                        val name = c.getString(1) ?: continue
                        if (name != clean(name)) continue
                        if (c.getString(2) == Document.MIME_TYPE_DIR) {
                            if (depth < 8) todo.add(Triple(kid, "$path/$name", depth + 1))
                        } else out.append(DocumentsContract.buildDocumentUriUsingTree(tree, kid)).append('#').append(path).append('/').append(name).append('\n')
                    }
                }
            } catch (e: Exception) { if (depth == 0) throw e }
        }
        return out.toString()
    }

    private val kinds = mapOf("application/epub+zip" to "epub", "application/x-mobipocket-ebook" to "mobi", "application/vnd.amazon.ebook" to "azw3", "application/vnd.amazon.mobi8-ebook" to "azw3",
        "application/vnd.comicbook+zip" to "cbz", "application/x-cbz" to "cbz", "application/x-fictionbook+xml" to "fb2", "text/plain" to "txt")
    private val known = Regex("\\.(epub|azw3?|mobi|prc|cbz|fb2(\\.zip)?|fbz|txt)$", RegexOption.IGNORE_CASE)
    private const val MOST = 2L shl 30

    fun copy(c: Context, u: Uri): File {
        // Never one of our own files, which another app could name to have a look at it.
        if (u.scheme != "content" || u.authority?.startsWith(c.packageName) == true) throw Exception("Open this book from a file manager, or with \"Add books\".")
        var name = clean(name(u) ?: u.lastPathSegment?.substringAfterLast('/') ?: "Book").takeLast(120)
        if (!known.containsMatchIn(name)) {
            val type = c.contentResolver.getType(u)
            val end = kinds[type] ?: MimeTypeMap.getSingleton().getExtensionFromMimeType(type)
            if (end == null || !known.containsMatchIn(".$end")) throw Exception("$name: Shorui doesn't know this kind of book.")
            name += ".$end"
        }
        name = name.trimStart('.').ifEmpty { "Book" }
        val dir = File(own(c), UUID.randomUUID().toString())
        if (!dir.mkdirs()) throw Exception("There is no room for the book.")
        val to = File(dir, name)
        try {
            val input = c.contentResolver.openInputStream(u) ?: throw Exception("$name can't be read.")
            input.use { i ->
                to.outputStream().use { o ->
                    val b = ByteArray(1 shl 16)
                    var all = 0L
                    while (true) {
                        val n = i.read(b)
                        if (n < 0) break
                        all += n
                        if (all > MOST) throw Exception("$name is too large.")
                        o.write(b, 0, n)
                    }
                }
            }
        } catch (e: Exception) {
            to.delete()
            dir.delete()
            throw e
        }
        return to
    }
}
