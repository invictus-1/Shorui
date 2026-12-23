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
import java.io.IOException
import java.util.Locale
import java.util.UUID

/** Numbers of the problem log (problems/src/problem_list.rs) for what only this side knows of. They are all
 * it gets, with GitHub's answer: never a text, which could name a book. */
object Problem {
    const val CRASH = 1
    const val PAGE_START = 6
    const val PAGE_STOPPED = 7
    const val OPEN = 10
    const val SAVE = 20
    const val REACH = 40
    const val ANSWER = 43
    const val UPDATE_DOWNLOAD = 44
    const val UPDATE_SAVE = 45
    const val UPDATE_REFUSED = 46
    const val UPDATE_START = 47
    const val CLIPBOARD = 51

    /** `other` is what it is when the exception doesn't say. */
    fun note(e: Exception, other: Int) = when {
        e !is Stop -> Native.problem(other, 0)
        e.problem != 0 -> Native.problem(e.problem, e.answer)
        else -> {}
    }
}

/** Why something wasn't done: words for the screen, and a number for the problem log, or 0 for what is
 * no problem, such as a file Shorui isn't for. */
class Stop(text: String, val problem: Int = 0, val answer: Int = 0) : Exception(text)

/** The book engine (android/core). */
object Native {
    init { System.loadLibrary("shorui") }

    private var started = false

    @JvmStatic external fun start(data: String, own: String)
    @JvmStatic external fun serve(path: String, query: String?, api: ByteArray?): ByteArray?
    @JvmStatic external fun next(): String?
    @JvmStatic external fun add(files: String, read: Boolean)
    @JvmStatic external fun addFolder(folder: String)
    @JvmStatic external fun insert(file: String, at: Int)
    @JvmStatic external fun problem(code: Int, answer: Int)
    /** The words as the page gets them ({"lang", "table", "en"}), for a phone that speaks `tag` ("de-AT"). */
    @JvmStatic external fun words(tag: String): String?

    /** Passes on what the page and the engine want, for as long as the app lives. */
    fun listen(tell: (JSONObject) -> Unit) {
        if (started) return
        started = true
        // A crash on this side: the log gets to know that there was one.
        val then = Thread.getDefaultUncaughtExceptionHandler()
        Thread.setDefaultUncaughtExceptionHandler { t, e ->
            try { problem(Problem.CRASH, 0) } catch (_: Throwable) {}
            then?.uncaughtException(t, e)
        }
        Thread({ while (true) tell(JSONObject(next() ?: break)) }, "wishes").apply { isDaemon = true }.start()
    }

    // Called by the engine (core/src/files.rs).

    /** A file handle that is the engine's from now on, or -1. */
    @JvmStatic fun open(address: String): Int = try {
        Files.context.contentResolver.openFileDescriptor(Files.uri(address), "r")?.detachFd() ?: -1
    } catch (e: Exception) { -1 }

    @JvmStatic fun list(folder: String): String = try { Files.list(folder) } catch (e: Exception) { "" }
}

/** The words in the chosen language (lang/). The engine knows the setting, and only asks for the phone's language. */
object Words {
    private var tag = ""
    private var said: String? = null
    private var table: JSONObject? = null

    private fun phone() = Locale.getDefault().toLanguageTag()

    /** Whether the phone speaks another language than when they were loaded. */
    fun old() = tag != phone()

    @Synchronized fun load() {
        tag = phone()
        table = null
        said = try { Native.words(tag) } catch (e: LinkageError) { null }
    }

    @Synchronized fun of(key: String): String? {
        if (table == null) table = try { JSONObject(said ?: "{}").optJSONObject("table") } catch (e: Exception) { null }
        return table?.opt(key) as? String
    }
}

private val hole = Regex("\\{(\\w+)\\}")

/** A text in the chosen language, as in ui/lib.js: the English one is the key, `with` goes where {name} stands, and
 * what comes after || only tells two meanings apart. What isn't translated stays English. */
fun t(text: String, vararg with: Pair<String, Any>): String {
    val values = with.toMap()
    return hole.replace(Words.of(text) ?: text.substringBefore("||")) { values[it.groupValues[1]]?.toString() ?: it.value }
}

/** Files of other apps. A folder you picked is read where it is; single books are copied, because
 * Android only lets an app keep a limited number of them. */
object Files {
    @SuppressLint("StaticFieldLeak") // the app's own, which lives as long as it does
    lateinit var context: Context

    fun own(c: Context) = File(c.filesDir, "own")

    fun uri(address: String): Uri = Uri.parse(address.substringBefore('#'))

    /** The address of a folder, with the name to show behind it. The shelf keeps it, so it is the same in every language. */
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
        "application/vnd.comicbook+zip" to "cbz", "application/x-cbz" to "cbz", "application/x-fictionbook+xml" to "fb2", "text/plain" to "txt",
        "application/pdf" to "pdf", "application/msword" to "doc", "application/rtf" to "rtf", "text/rtf" to "rtf", "text/html" to "html", "text/markdown" to "md", "text/csv" to "csv",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" to "docx", "application/vnd.oasis.opendocument.text" to "odt",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" to "pptx", "application/vnd.oasis.opendocument.presentation" to "odp",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" to "xlsx", "application/vnd.ms-excel" to "xls", "application/vnd.oasis.opendocument.spreadsheet" to "ods")
    private val known = Regex("\\.(epub|azw3?|mobi|prc|cbz|fb2(\\.zip)?|fbz|txt|log|pdf|doc[xm]?|odt|rtf|ppt[xm]|odp|xls[xm]?|ods|csv|tsv|x?html?|md|markdown)$", RegexOption.IGNORE_CASE)
    private const val MOST = 2L shl 30

    private fun ending(type: String?): String? =
        type?.let { kinds[it.lowercase()] ?: MimeTypeMap.getSingleton().getExtensionFromMimeType(it) }?.takeIf { known.containsMatchIn(".$it") }

    private fun full() = Stop(t("There is no room for the book."), Problem.SAVE)

    /** `said` is the kind the other app gave, for files Android itself knows nothing about. */
    fun copy(c: Context, u: Uri, said: String? = null): File {
        // Never one of our own files, which another app could name to have a look at it.
        if (u.scheme != "content" || u.authority?.startsWith(c.packageName) == true) throw Stop(t("Open this book from a file manager, or with \"Add books\"."))
        var name = clean(name(u) ?: u.lastPathSegment?.substringAfterLast('/') ?: t("Book||file name")).takeLast(120)
        if (!known.containsMatchIn(name)) {
            val end = ending(c.contentResolver.getType(u)) ?: ending(said) ?: throw Stop(t("{name}: Shorui doesn't know this kind of file.", "name" to name))
            name += ".$end"
        }
        name = name.trimStart('.').ifEmpty { t("Book||file name") }
        val dir = File(own(c), UUID.randomUUID().toString())
        if (!dir.mkdirs()) throw full()
        val to = File(dir, name)
        try {
            val input = c.contentResolver.openInputStream(u) ?: throw Exception(t("{name} can't be read.", "name" to name))
            input.use { i ->
                to.outputStream().use { o ->
                    val b = ByteArray(1 shl 16)
                    var all = 0L
                    while (true) {
                        val n = i.read(b)
                        if (n < 0) break
                        all += n
                        if (all > MOST) throw Stop(t("{name} is too large.", "name" to name))
                        try { o.write(b, 0, n) } catch (_: IOException) { throw full() }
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
