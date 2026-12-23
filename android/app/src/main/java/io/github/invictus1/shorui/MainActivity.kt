// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

package io.github.invictus1.shorui

import android.annotation.SuppressLint
import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.DocumentsContract
import android.util.Log
import android.view.ActionMode
import android.view.KeyEvent
import android.view.Menu
import android.view.MotionEvent
import android.view.View
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.WindowManager
import android.webkit.PermissionRequest
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.FrameLayout
import android.widget.TextView
import org.json.JSONObject
import java.io.ByteArrayInputStream
import java.io.File
import java.util.concurrent.Executors

/**
 * Shorui's window: the shelf and the reader are pages (ui/ and android/web) in Android's WebView.
 *
 * Books come from anywhere, so they are kept on a short leash, as on Windows (src/books/mod.rs):
 * - The WebView can't reach the internet. Every answer comes from [answer], and each says that
 *   nothing else may be loaded.
 * - Scripts in a book never run, and there is no JavaScript bridge into the app. Our own page asks
 *   for things with a request header, which only a script can set.
 * - The page can't name files. It knows books by their ids.
 */
class MainActivity : Activity() {
    private lateinit var place: FrameLayout
    private lateinit var updater: Updater
    private val main = Handler(Looper.getMainLooper())
    private val work = Executors.newSingleThreadExecutor()
    private var web: WebView? = null
    private var ready = false
    private var crashes = 0
    private val waiting = ArrayList<JSONObject>()
    private var reading = false
    private var test = false
    private var full = false
    private var volumeTurns = false
    private var notes = ""
    private var out = ""
    private var insertAt = 0
    private val keptNotes by lazy { File(cacheDir, "notes to save") }

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        Files.context = applicationContext
        place = FrameLayout(this)
        place.setBackgroundColor(Color.BLACK)
        setContentView(place)
        edges()
        Native.start(filesDir.path, Files.own(this).path)
        Words.load()
        now = this
        // A test build keeps the screen on.
        test = applicationInfo.flags and android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE != 0
        if (test) awake()
        Native.listen { w -> main.post { now?.wish(w) } }
        updater = Updater(this) { event(it) }
        updater.register()
        startWeb()
        // After a turn of the screen the same intent comes again.
        if (state == null) open(intent)
        else {
            out = state.getString("out", "")
            notes = try { keptNotes.readText() } catch (e: Exception) { "" }
        }
        updater.daily()
    }

    /** Android may end Shorui while the window for saving is open. The answer then comes to a new one. */
    override fun onSaveInstanceState(state: Bundle) {
        super.onSaveInstanceState(state)
        state.putString("out", out)
        // Too long for the state itself.
        if (notes.isNotEmpty()) try { keptNotes.writeText(notes) } catch (e: Exception) { keptNotes.delete() }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        open(intent)
    }

    override fun onConfigurationChanged(c: Configuration) {
        super.onConfigurationChanged(c)
        if (!Words.old()) return
        Words.load()
        event(JSONObject().put("type", "language"))
    }

    override fun onResume() {
        super.onResume()
        web?.onResume()
        updater.resumed(true)
    }

    override fun onPause() {
        updater.resumed(false)
        // The page saves your place when it goes out of sight.
        web?.onPause()
        super.onPause()
    }

    override fun onDestroy() {
        if (now === this) now = null
        updater.unregister()
        work.shutdown()
        web?.let { place.removeView(it); it.destroy() }
        web = null
        super.onDestroy()
    }

    // ---- the page

    private fun tooOld(why: String) {
        place.removeAllViews()
        val t = TextView(this)
        t.text = why
        t.textSize = 17f
        t.setTextColor(Color.WHITE)
        val p = (24 * resources.displayMetrics.density).toInt()
        t.setPadding(p, p * 3, p, p)
        place.addView(t)
    }

    @SuppressLint("SetJavaScriptEnabled")
    private fun startWeb() {
        val w = try { Page(this) } catch (e: Exception) {
            // It is being updated this very moment, or turned off.
            Log.w("Shorui", "WebView", e)
            Native.problem(Problem.PAGE_START, 0)
            return tooOld(getString(R.string.webview_off))
        }
        val chrome = Regex("Chrome/(\\d+)").find(w.settings.userAgentString)?.groupValues?.get(1)?.toIntOrNull() ?: 0
        if (chrome < 51) {
            w.destroy()
            Native.problem(Problem.PAGE_START, 0)
            return tooOld(getString(R.string.webview_old, chrome))
        }
        w.setBackgroundColor(Color.BLACK)
        w.overScrollMode = View.OVER_SCROLL_NEVER
        w.settings.apply {
            javaScriptEnabled = true
            allowFileAccess = false
            allowContentAccess = false
            blockNetworkLoads = true
            mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
            cacheMode = WebSettings.LOAD_NO_CACHE
            setGeolocationEnabled(false)
            setSupportZoom(false)
            // Android's own letter size would break the pages' layout. The reader has a setting.
            textZoom = 100
            @Suppress("DEPRECATION")
            saveFormData = false
            if (Build.VERSION.SDK_INT >= 26) safeBrowsingEnabled = false // nothing is looked up online
        }
        w.webViewClient = Client()
        w.webChromeClient = object : WebChromeClient() {
            override fun onPermissionRequest(r: PermissionRequest) = r.deny()
            override fun onCreateWindow(v: WebView, dialog: Boolean, gesture: Boolean, m: android.os.Message) = false
            // Otherwise Android's log gets what went wrong in the page, and that can name a book.
            override fun onConsoleMessage(m: android.webkit.ConsoleMessage) = !test
        }
        w.setDownloadListener { _, _, _, _, _ -> }
        w.setOnApplyWindowInsetsListener { _, i -> insets(i); i }
        ready = false
        web = w
        place.addView(w, FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT)
        w.loadUrl("$HOME/app/index.html")
    }

    /** Selecting text brings the page's own little bar, so Android's stays empty. */
    private class Page(context: Context) : WebView(context) {
        private class Bare(val to: ActionMode.Callback) : ActionMode.Callback2() {
            override fun onCreateActionMode(m: ActionMode, menu: Menu) = to.onCreateActionMode(m, menu).also { if (bare(m)) menu.clear() }
            override fun onPrepareActionMode(m: ActionMode, menu: Menu): Boolean {
                to.onPrepareActionMode(m, menu)
                if (bare(m)) menu.clear()
                return true
            }
            override fun onActionItemClicked(m: ActionMode, i: android.view.MenuItem) = to.onActionItemClicked(m, i)
            override fun onDestroyActionMode(m: ActionMode) = to.onDestroyActionMode(m)
            override fun onGetContentRect(m: ActionMode, v: View, out: android.graphics.Rect) {
                (to as? ActionMode.Callback2)?.onGetContentRect(m, v, out) ?: super.onGetContentRect(m, v, out)
            }
            // Only in a book: a text field needs its Paste.
            private fun bare(@Suppress("UNUSED_PARAMETER") m: ActionMode) = !(now?.typing ?: false)
        }

        override fun startActionMode(c: ActionMode.Callback, type: Int): ActionMode? =
            super.startActionMode(if (Build.VERSION.SDK_INT >= 23) Bare(c) else c, type)

        override fun onCreateInputConnection(a: android.view.inputmethod.EditorInfo): android.view.inputmethod.InputConnection? {
            val c = super.onCreateInputConnection(a)
            now?.typing = c != null && a.inputType != 0
            return c
        }
    }

    @Volatile private var typing = false

    private inner class Client : WebViewClient() {
        override fun shouldInterceptRequest(v: WebView, r: WebResourceRequest): WebResourceResponse = answer(r)

        // Links in a book are handled by the page, which asks first.
        override fun shouldOverrideUrlLoading(v: WebView, r: WebResourceRequest) = !r.url.toString().startsWith("$HOME/")

        @Deprecated("for Android 6 and older")
        override fun shouldOverrideUrlLoading(v: WebView, url: String) = !url.startsWith("$HOME/")

        override fun onRenderProcessGone(v: WebView, d: RenderProcessGoneDetail): Boolean {
            place.removeView(v)
            v.destroy()
            web = null
            ready = false
            Native.problem(Problem.PAGE_STOPPED, 0)
            reading(false)
            if (++crashes > 5) tooOld(t("The page keeps stopping. Close Shorui and open it again.")) else {
                waiting.add(JSONObject().put("type", "say").put("text", t("The page stopped working, so it was started again.")))
                startWeb()
            }
            return true
        }
    }

    private fun answer(r: WebResourceRequest): WebResourceResponse {
        val none = WebResourceResponse("text/plain", "utf-8", 404, "Not found", emptyMap(), ByteArrayInputStream(ByteArray(0)))
        val u = r.url
        if (u.scheme != "https" || u.host != HOST || u.port != -1) return none
        val asked = r.requestHeaders.entries.firstOrNull { it.key.equals("x-shorui", true) }?.value
        val api = asked?.let { Uri.decode(it).toByteArray() }
        val a = Native.serve(u.encodedPath ?: "", u.encodedQuery, api) ?: return none
        val line = a.indexOf('\n'.code.toByte())
        val head = JSONObject(String(a, 0, line))
        val mime = head.getString("mime")
        val headers = HashMap<String, String>()
        head.getJSONObject("headers").let { h -> for (k in h.keys()) headers[k] = h.getString(k) }
        val code = head.getInt("code")
        return WebResourceResponse(mime.substringBefore(';'), if ("charset" in mime) "utf-8" else null, code, if (code == 200) "OK" else "No", headers,
            ByteArrayInputStream(a, line + 1, a.size - line - 1))
    }

    /** Tells the page something, once it is there. */
    private fun event(e: JSONObject) {
        main.post { if (ready) web?.evaluateJavascript("shorui($e)", null) else waiting.add(e) }
    }

    private fun say(text: String) = event(JSONObject().put("type", "say").put("text", text))

    private fun wish(w: JSONObject) {
        when (w.optString("do")) {
            "ready" -> {
                ready = true
                Words.load() // the page may have come again for another language
                web?.requestApplyInsets()
                waiting.toList().also { waiting.clear() }.forEach { event(it) }
                updater.tell()
            }
            "event" -> event(w.getJSONObject("event"))
            "files" -> ask(Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*").putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true), FILES,
                Intent(Intent.ACTION_GET_CONTENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*").putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true))
            "folder" -> ask(Intent(Intent.ACTION_OPEN_DOCUMENT_TREE), FOLDER, null)
            "title" -> reading(w.optString("title").isNotEmpty())
            "full" -> { full = w.optBoolean("on"); bars() }
            "volume" -> volumeTurns = w.optBoolean("on")
            "copy" -> try {
                (getSystemService(CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(ClipData.newPlainText("Shorui", w.optString("text")))
                if (Build.VERSION.SDK_INT < 33) say(t("Copied.")) // newer ones show it themselves
            } catch (e: Exception) {
                Native.problem(Problem.CLIPBOARD, 0)
                say(t("That couldn't be copied."))
            }
            "notes" -> {
                notes = w.optString("text")
                val name = w.optString("name").replace(Regex("[\\\\/:*?\"<>|\\x00-\\x1f]"), " ").trim().take(80).ifEmpty { t("Notes") }
                ask(Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("text/plain").putExtra(Intent.EXTRA_TITLE, "$name.txt"), NOTES, null)
            }
            "file" -> {
                out = w.optString("file")
                val name = w.optString("name").replace(Regex("[\\\\/:*?\"<>|\\x00-\\x1f]"), " ").trim().takeLast(90).ifEmpty { t("Copy||file name") }
                // The only file it may be is the one the engine made for this.
                if (File(out).parentFile != File(filesDir, "books/out")) return
                if (w.optBoolean("print")) print(File(out), name)
                else ask(Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType(kindOf(name)).putExtra(Intent.EXTRA_TITLE, name), COPY, null)
            }
            "insert" -> {
                insertAt = w.optInt("at")
                ask(Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("application/pdf"), INSERT, null)
            }
            "link" -> try { startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(w.optString("url"))).addCategory(Intent.CATEGORY_BROWSABLE)) } catch (e: Exception) { say(t("There is no browser for this link.")) }
            "licences" -> tooLong(assets.open("licences.txt").use { it.readBytes().decodeToString() })
            "daily" -> updater.daily = w.optBoolean("on")
            "check" -> updater.now()
            "install" -> updater.install()
            "leave" -> moveTaskToBack(true)
        }
    }

    private fun kindOf(name: String) = when (name.substringAfterLast('.').lowercase()) {
        "pdf" -> "application/pdf"
        "epub" -> "application/epub+zip"
        else -> "application/octet-stream"
    }

    /** Hands a PDF to Android's own print window. */
    private fun print(file: File, name: String) {
        val jobs = getSystemService(PRINT_SERVICE) as? android.print.PrintManager ?: return say(t("This device can't print."))
        try {
            jobs.print(name, object : android.print.PrintDocumentAdapter() {
                override fun onLayout(old: android.print.PrintAttributes?, new: android.print.PrintAttributes?, stop: android.os.CancellationSignal?, to: LayoutResultCallback, b: Bundle?) {
                    if (stop?.isCanceled == true) return to.onLayoutCancelled()
                    to.onLayoutFinished(android.print.PrintDocumentInfo.Builder(name).setContentType(android.print.PrintDocumentInfo.CONTENT_TYPE_DOCUMENT).build(), old != new)
                }
                override fun onWrite(pages: Array<out android.print.PageRange>?, to: android.os.ParcelFileDescriptor, stop: android.os.CancellationSignal?, done: WriteResultCallback) {
                    work.execute {
                        try {
                            file.inputStream().use { i -> java.io.FileOutputStream(to.fileDescriptor).use { i.copyTo(it) } }
                            done.onWriteFinished(arrayOf(android.print.PageRange.ALL_PAGES))
                        } catch (e: Exception) { done.onWriteFailed(null) }
                    }
                }
            }, null)
        } catch (e: Exception) { say(t("This device can't print.")) }
    }

    /** A long text to scroll through. */
    private fun tooLong(text: String) {
        val v = TextView(this)
        v.text = text
        v.textSize = 12f
        val p = (16 * resources.displayMetrics.density).toInt()
        v.setPadding(p, p, p, p)
        val s = android.widget.ScrollView(this)
        s.addView(v)
        android.app.AlertDialog.Builder(this, android.R.style.Theme_DeviceDefault_Dialog_Alert).setTitle(t("Licences")).setView(s).setPositiveButton(t("Close"), null).show()
    }

    // ---- books from elsewhere

    @Suppress("DEPRECATION")
    private fun ask(i: Intent, code: Int, or: Intent?) {
        // Old Android hides its own storage unless it's asked for.
        i.putExtra("android.content.extra.SHOW_ADVANCED", true)
        try { startActivityForResult(i, code) } catch (e: Exception) {
            if (or != null) ask(or, code, null) else say(t("This device has no file manager for that."))
        }
    }

    @Deprecated("what replaces it needs a library")
    override fun onActivityResult(code: Int, result: Int, data: Intent?) {
        @Suppress("DEPRECATION")
        super.onActivityResult(code, result, data)
        val text = notes
        if (code == NOTES) {
            notes = ""
            keptNotes.delete()
        }
        if (result != RESULT_OK || data == null) return
        when (code) {
            FILES -> {
                val many = data.clipData
                take(if (many != null) (0 until many.itemCount).mapNotNull { many.getItemAt(it).uri } else listOfNotNull(data.data), false)
            }
            FOLDER -> data.data?.let { tree ->
                work.execute {
                    try {
                        contentResolver.takePersistableUriPermission(tree, Intent.FLAG_GRANT_READ_URI_PERMISSION)
                        Native.addFolder(Files.folder(tree))
                    } catch (e: Exception) { say(t("Android doesn't let Shorui read that folder.")) }
                }
            }
            COPY -> data.data?.let { to ->
                val from = File(out)
                work.execute {
                    try {
                        // "t": what is longer in an older file there goes. So first see that there is a copy.
                        from.inputStream().use { i -> contentResolver.openOutputStream(to, "wt")!!.use { i.copyTo(it) } }
                        say(t("Saved."))
                    } catch (e: Exception) {
                        Native.problem(Problem.SAVE, 0)
                        say(t("The copy couldn't be saved."))
                    }
                }
            }
            INSERT -> data.data?.let { u ->
                val at = insertAt
                work.execute {
                    try {
                        val f = Files.copy(this, u)
                        Native.insert(f.path, at)
                        f.delete()
                        f.parentFile?.delete()
                    } catch (e: Exception) {
                        Problem.note(e, Problem.OPEN)
                        say(e.message ?: t("The file can't be read."))
                    }
                }
            }
            NOTES -> data.data?.let { to ->
                work.execute {
                    try {
                        if (text.isEmpty()) throw java.io.IOException()
                        contentResolver.openOutputStream(to, "wt")!!.use { it.write(text.toByteArray()) }
                        say(t("Saved."))
                    } catch (e: Exception) {
                        Native.problem(Problem.SAVE, 0)
                        say(t("The notes couldn't be saved."))
                    }
                }
            }
        }
    }

    /** "Open with Shorui" and "Share" in other apps. */
    private fun open(i: Intent?) {
        updater.testIntent(i)
        @Suppress("DEPRECATION")
        val u = when (i?.action) {
            Intent.ACTION_VIEW -> listOfNotNull(i.data)
            Intent.ACTION_SEND -> listOfNotNull(i.getParcelableExtra<Uri>(Intent.EXTRA_STREAM))
            Intent.ACTION_SEND_MULTIPLE -> i.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM).orEmpty()
            else -> return
        }
        take(u, u.size == 1, i.type.takeIf { u.size == 1 })
    }

    /** Copies books to Shorui's own folder and puts them on the shelf. */
    private fun take(all: List<Uri>, read: Boolean, said: String? = null) {
        if (all.isEmpty()) return
        work.execute {
            val got = ArrayList<String>()
            var bad: String? = null
            all.forEachIndexed { n, u ->
                if (all.size > 1) event(JSONObject().put("type", "shelf").put("done", n).put("of", all.size))
                try { got.add(Files.copy(this, u, said).path) } catch (e: Exception) {
                    Log.w("Shorui", "copy: ${e.javaClass.simpleName}") // its text can name the file
                    Problem.note(e, Problem.OPEN)
                    bad = e.message ?: t("The file can't be read.")
                }
            }
            if (got.isNotEmpty() || bad == null) Native.add(got.joinToString("\n"), read) else event(JSONObject().put("type", "shelf"))
            bad?.let { say(it) }
        }
    }

    // ---- the screen

    @Suppress("DEPRECATION")
    private fun edges() {
        if (Build.VERSION.SDK_INT >= 28) window.attributes.layoutInDisplayCutoutMode =
            if (Build.VERSION.SDK_INT >= 30) WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS else WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
        window.statusBarColor = Color.TRANSPARENT
        window.navigationBarColor = Color.TRANSPARENT
        if (Build.VERSION.SDK_INT >= 30) window.setDecorFitsSystemWindows(false)
        bars()
    }

    /** The page always has the whole screen, so bars that come and go don't move the text. */
    @Suppress("DEPRECATION")
    private fun bars() {
        if (Build.VERSION.SDK_INT >= 30) {
            val c = window.insetsController ?: return
            c.systemBarsBehavior = WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            if (full) c.hide(WindowInsets.Type.systemBars()) else c.show(WindowInsets.Type.systemBars())
            return
        }
        var f = View.SYSTEM_UI_FLAG_LAYOUT_STABLE or View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN or View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
        if (full) f = f or View.SYSTEM_UI_FLAG_FULLSCREEN or View.SYSTEM_UI_FLAG_HIDE_NAVIGATION or View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
        window.decorView.systemUiVisibility = f
    }

    @Suppress("DEPRECATION")
    private fun insets(i: WindowInsets) {
        val d = resources.displayMetrics.density
        val e = JSONObject().put("type", "insets")
        fun put(k: String, px: Int) = e.put(k, Math.ceil((px / d).toDouble()).toInt())
        if (Build.VERSION.SDK_INT >= 30) {
            val b = i.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout())
            put("top", b.top); put("bottom", b.bottom); put("left", b.left); put("right", b.right)
        } else {
            // Android 7 says 0 for the stable one. The other one has the keyboard in it.
            val nav = resources.getIdentifier("navigation_bar_height", "dimen", "android").let { if (it > 0) resources.getDimensionPixelSize(it) else 0 }
            put("top", i.systemWindowInsetTop); put("bottom", maxOf(i.stableInsetBottom, minOf(i.systemWindowInsetBottom, nav))); put("left", i.systemWindowInsetLeft); put("right", i.systemWindowInsetRight)
        }
        put("cut", if (Build.VERSION.SDK_INT >= 28) i.displayCutout?.safeInsetTop ?: 0 else 0)
        event(e)
    }

    private val sleep = Runnable { window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON) }

    /** The screen stays on while a book is open and something happens every ten minutes. */
    private fun awake() {
        main.removeCallbacks(sleep)
        if (!reading && !test) return sleep.run()
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        main.postDelayed(sleep, 10 * 60_000L)
    }

    private fun reading(yes: Boolean) {
        reading = yes
        if (!yes) { full = false; bars() }
        awake()
    }

    override fun dispatchTouchEvent(e: MotionEvent): Boolean {
        if (e.actionMasked == MotionEvent.ACTION_DOWN) awake()
        return super.dispatchTouchEvent(e)
    }

    override fun dispatchKeyEvent(e: KeyEvent): Boolean {
        val by = when (e.keyCode) {
            KeyEvent.KEYCODE_VOLUME_DOWN -> 1
            KeyEvent.KEYCODE_VOLUME_UP -> -1
            else -> return super.dispatchKeyEvent(e)
        }
        if (!reading || !volumeTurns) return super.dispatchKeyEvent(e)
        if (e.action == KeyEvent.ACTION_DOWN) {
            awake()
            event(JSONObject().put("type", "turn").put("by", by))
        }
        return true
    }

    @Deprecated("what replaces it starts with Android 13")
    override fun onBackPressed() {
        if (ready && web != null) event(JSONObject().put("type", "back")) else moveTaskToBack(true)
    }

    companion object {
        const val HOST = "shorui.localhost"
        const val HOME = "https://$HOST"
        private const val FILES = 1
        private const val FOLDER = 2
        private const val NOTES = 3
        private const val COPY = 4
        private const val INSERT = 5
        /** The window there is now: wishes from the engine go to it. */
        @SuppressLint("StaticFieldLeak")
        private var now: MainActivity? = null
    }
}
