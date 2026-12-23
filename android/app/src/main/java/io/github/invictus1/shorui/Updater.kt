// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

package io.github.invictus1.shorui

import android.app.Activity
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ApplicationInfo
import android.content.pm.PackageInfo
import android.content.pm.PackageInstaller
import android.content.pm.PackageManager
import android.os.Build
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL
import java.security.KeyStore
import java.security.cert.CertificateFactory
import javax.net.ssl.HttpsURLConnection
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocketFactory
import javax.net.ssl.TrustManagerFactory

/**
 * Quiet daily update check, as on Windows (src/updates.rs): a few seconds after launch, at most
 * once every 24 hours, ask GitHub for the latest release. If it is newer and has an APK, the page
 * says so. Nothing is downloaded until you tap "Update". Then: download the APK, make sure it is
 * Shorui signed with the same key as this install, and hand it to Android's installer, which asks
 * you to confirm.
 *
 * The only network traffic is these HTTPS requests to GitHub.
 */
class Updater(private val activity: Activity, private val page: (JSONObject) -> Unit) {
    private val data: File = activity.filesDir
    private val feed = "https://api.github.com/repos/invictus-1/Shorui/releases?per_page=30"
    private val downloads = "https://github.com/invictus-1/Shorui/releases/download/"
    private val debug = activity.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE != 0
    private val state = File(data, "update.json")
    // the random part keeps other apps from sending it: before Android 13 any app could, and Shorui
    // opens the screen that comes with it
    private val action = "${activity.packageName}.UPDATE_STATUS.${java.util.UUID.randomUUID()}"
    private var resumed = false
    private var confirm: Intent? = null

    /** Android only lets an app on screen open the installer's question, so it waits for that. */
    fun resumed(yes: Boolean) {
        resumed = yes
        if (yes) confirm?.let { confirm = null; ask(it) }
    }

    private fun ask(i: Intent) = try { activity.startActivity(i) } catch (e: Exception) {
        busy = false
        Native.problem(Problem.UPDATE_START, 0)
        notify("error", e.message ?: t("not installed"))
    }

    @Volatile private var busy = false

    // Debug builds only: `am start ... --es shorui-update-feed http://127.0.0.1:8765/latest.json`
    // (with `adb reverse`) tests the whole flow against a local copy of a release.
    private var testFeed: String? = null
    fun testIntent(intent: Intent?) {
        if (debug) intent?.getStringExtra("shorui-update-feed")?.let { testFeed = it }
    }

    private val current: String = packageInfo(activity.packageName, 0)?.versionName ?: "0"

    private val prefs = activity.getSharedPreferences("updates", Context.MODE_PRIVATE)
    var daily: Boolean
        get() = prefs.getBoolean("daily", true)
        set(v) = prefs.edit().putBoolean("daily", v).apply()

    /** The page is there: what it shows under Shorui's name. */
    fun tell() {
        page(JSONObject().put("type", "update").put("version", current).put("daily", daily))
    }

    /** At launch: say what is already known at once, ask GitHub if the last answer is a day old. */
    fun daily() {
        if (!daily) return
        // debug builds are signed with another key: no update could install over them anyway
        if (debug && testFeed == null) return
        thread {
            Thread.sleep(2500)
            val saved = saved()
            val known = saved.optString("latest")
            if (newer(known, current) && saved.optString("apk").isNotEmpty()) notify("available", known)
            if (kotlin.math.abs(System.currentTimeMillis() / 1000 - saved.optLong("checked")) < 24 * 3600 && testFeed == null) return@thread
            check(quiet = true)
        }
    }

    /** "Check now" in Settings. */
    fun now() = thread { check(quiet = false) }

    private fun check(quiet: Boolean) {
        try {
            val text = get(testFeed ?: feed).decodeToString().trim()
            val list = if (text.startsWith("[")) JSONArray(text) else JSONArray().put(JSONObject(text))
            // the newest release with an APK: one without is for Windows only
            var version = ""
            var apk = ""
            for (n in 0 until list.length()) {
                val release = list.getJSONObject(n)
                if (release.optBoolean("draft") || release.optBoolean("prerelease")) continue
                val tag = release.getString("tag_name").removePrefix("v")
                val assets = release.optJSONArray("assets")
                for (i in 0 until (assets?.length() ?: 0)) {
                    val a = assets!!.getJSONObject(i)
                    val name = a.optString("name")
                    val url = a.optString("browser_download_url")
                    if (name.startsWith("Shorui") && name.endsWith(".apk") && allowed(url) && newer(tag, version.ifEmpty { "0" })) {
                        version = tag
                        apk = url
                    }
                }
            }
            val save = JSONObject().put("checked", System.currentTimeMillis() / 1000).put("latest", version).put("apk", apk)
            data.mkdirs()
            try { state.writeText(save.toString()) } catch (e: IOException) { throw Stop(e.message ?: t("can't save"), Problem.SAVE) }
            when {
                newer(version, current) && apk.isNotEmpty() -> notify("available", version)
                !quiet -> notify("current", current)
            }
        } catch (e: Exception) {
            Problem.note(e, if (e is IOException) Problem.REACH else Problem.ANSWER)
            if (!quiet) notify("error", e.message ?: e.javaClass.simpleName)
        }
    }

    /** The user tapped "Update to x.y.z". */
    fun install() {
        if (busy) return
        val saved = saved()
        val version = saved.optString("latest")
        val url = saved.optString("apk")
        if (url.isEmpty() || !allowed(url)) { notify("error", t("no update to install")); return }
        busy = true
        thread {
            val apk = File(activity.cacheDir, "Shorui.apk")
            var step = Problem.UPDATE_DOWNLOAD
            try {
                download(url, apk) { pct -> notify("downloading", version, pct.toString()) }
                notify("verifying", version)
                step = Problem.UPDATE_REFUSED
                verify(apk, version)
                step = Problem.UPDATE_START
                commit(apk)
            } catch (e: Exception) {
                Problem.note(e, step)
                busy = false
                notify("error", e.message ?: e.javaClass.simpleName)
            } finally {
                apk.delete() // Android's installer has its own copy
                File(apk.path + ".part").delete()
            }
        }
    }

    // Only Shorui's own release downloads (and a local test feed in debug builds).
    private fun allowed(url: String) = url.startsWith(downloads) || (debug && testFeed != null && url.startsWith("http://127.0.0.1:"))

    /** Shorui, the version GitHub named, signed by the key this install was signed with. */
    private fun verify(apk: File, version: String) {
        val theirs = archiveInfo(apk.path, 0) ?: throw Exception(t("the download is not an APK"))
        if (theirs.packageName != activity.packageName) throw Exception(t("the download is not Shorui"))
        if (theirs.versionName != version) throw Exception(t("the download is version {got}, not {version}", "got" to theirs.versionName.toString(), "version" to version))
        // Before Android 9 there is no safe way to read the download's signature here. Android
        // itself refuses an update that isn't signed with this install's key, on every version.
        if (Build.VERSION.SDK_INT < 28) return
        val flags = PackageManager.GET_SIGNING_CERTIFICATES
        val mine = packageInfo(activity.packageName, flags)?.signingInfo ?: throw Exception(t("can't read this install's signature"))
        val got = archiveInfo(apk.path, flags)?.signingInfo ?: throw Exception(t("the download is not signed"))
        fun certs(s: android.content.pm.SigningInfo) = s.apkContentsSigners.map { it.toByteArray().toList() }.toSet()
        if (certs(got) != certs(mine)) throw Exception(t("the download is not signed with Shorui's key"))
    }

    private fun commit(apk: File) {
        val installer = activity.packageManager.packageInstaller
        val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL)
        params.setAppPackageName(activity.packageName)
        val id = installer.createSession(params)
        try {
            installer.openSession(id).use { s ->
                s.openWrite("shorui.apk", 0, apk.length()).use { out ->
                    apk.inputStream().use { it.copyTo(out) }
                    s.fsync(out)
                }
                val status = Intent(action).setPackage(activity.packageName)
                val mutable = if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0
                val pending = PendingIntent.getBroadcast(activity, id, status, PendingIntent.FLAG_UPDATE_CURRENT or mutable)
                s.commit(pending.intentSender)
            }
        } catch (e: Exception) {
            try { installer.abandonSession(id) } catch (_: Exception) {}
            throw e
        }
    }

    /** Android's answer: ask the user to confirm, or say why it did not install. */
    private val receiver = object : BroadcastReceiver() {
        override fun onReceive(ctx: Context, intent: Intent) {
            when (intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
                PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                    @Suppress("DEPRECATION")
                    val question = if (Build.VERSION.SDK_INT >= 33) intent.getParcelableExtra(Intent.EXTRA_INTENT, Intent::class.java)
                        else intent.getParcelableExtra(Intent.EXTRA_INTENT)
                    if (question != null) { if (resumed) ask(question) else confirm = question }
                }
                PackageInstaller.STATUS_SUCCESS -> busy = false
                else -> {
                    busy = false
                    when (intent.getIntExtra(PackageInstaller.EXTRA_STATUS, 0)) {
                        PackageInstaller.STATUS_FAILURE_ABORTED -> {} // "Cancel" in Android's question
                        PackageInstaller.STATUS_FAILURE_STORAGE -> Native.problem(Problem.UPDATE_SAVE, 0)
                        else -> Native.problem(Problem.UPDATE_START, 0)
                    }
                    val why = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE)
                    notify("error", if (intent.getIntExtra(PackageInstaller.EXTRA_STATUS, 0) == PackageInstaller.STATUS_FAILURE_ABORTED) "cancelled" else (why ?: t("not installed")))
                }
            }
        }
    }

    fun register() = if (Build.VERSION.SDK_INT >= 33) activity.registerReceiver(receiver, IntentFilter(action), Context.RECEIVER_NOT_EXPORTED)
        else @Suppress("UnspecifiedRegisterReceiverFlag") activity.registerReceiver(receiver, IntentFilter(action))
    fun unregister() = try { activity.unregisterReceiver(receiver) } catch (_: Exception) {}

    private fun notify(what: String, about: String, more: String = "") {
        val e = JSONObject().put("type", "update")
        when (what) {
            "available" -> e.put("found", about).put("offer", true).put("text", t("Shorui {version} is out.", "version" to about))
            "current" -> e.put("text", t("This is the newest version."))
            "downloading" -> e.put("text", t("Downloading, {n}%", "n" to more))
            "verifying" -> e.put("text", t("Checking the download"))
            else -> {
                val why = if (about == "cancelled") t("Not updated.") else t("No luck: {why}", "why" to about)
                e.put("text", why)
                page(JSONObject().put("type", "say").put("text", why))
            }
        }
        page(e)
    }

    private fun saved(): JSONObject = try { JSONObject(state.readText()) } catch (_: Exception) { JSONObject() }

    /** GitHub's downloads come with a certificate that Android only knows since 7.1.1. Older ones get
     * the one behind it (ISRG Root X1, Let's Encrypt) on top of their own. */
    private val trust: SSLSocketFactory? by lazy {
        if (Build.VERSION.SDK_INT >= 25) null else try {
            val all = KeyStore.getInstance(KeyStore.getDefaultType()).apply { load(null) }
            val own = KeyStore.getInstance("AndroidCAStore").apply { load(null) }
            // not those somebody added to the device
            for (a in own.aliases()) if (a.startsWith("system:")) all.setCertificateEntry(a, own.getCertificate(a))
            all.setCertificateEntry("isrg", activity.resources.openRawResource(R.raw.isrg_root_x1).use { CertificateFactory.getInstance("X.509").generateCertificate(it) })
            val known = TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm()).apply { init(all) }
            SSLContext.getInstance("TLS").apply { init(null, known.trustManagers, null) }.socketFactory
        } catch (e: Exception) { null }
    }

    private fun connect(url: String): HttpURLConnection = (URL(url).openConnection() as HttpURLConnection).apply {
        trust?.let { (this as? HttpsURLConnection)?.sslSocketFactory = it }
        connectTimeout = 10_000
        readTimeout = 20_000
        setRequestProperty("User-Agent", "Shorui-Android")
        setRequestProperty("Accept", "application/vnd.github+json")
        instanceFollowRedirects = true
    }

    private fun get(url: String): ByteArray {
        val c = connect(url)
        try {
            if (c.responseCode != 200) throw Stop(t("GitHub answered {code}", "code" to c.responseCode), Problem.ANSWER, c.responseCode)
            return c.inputStream.use { it.readBytes() }
        } finally { c.disconnect() }
    }

    private fun download(url: String, to: File, progress: (Int) -> Unit) {
        val c = connect(url)
        try {
            if (c.responseCode != 200) throw Stop(t("download failed ({code})", "code" to c.responseCode), Problem.UPDATE_DOWNLOAD, c.responseCode)
            val total = c.contentLengthLong
            var got = 0L
            var shown = -1
            val part = File(to.path + ".part")
            c.inputStream.use { input ->
                part.outputStream().use { out ->
                    val buf = ByteArray(64 * 1024)
                    while (true) {
                        val n = input.read(buf)
                        if (n < 0) break
                        try { out.write(buf, 0, n) } catch (e: IOException) { throw Stop(e.message ?: t("can't save the download"), Problem.UPDATE_SAVE) }
                        got += n
                        val pct = if (total > 0) (got * 100 / total).toInt() else 0
                        if (pct != shown) { shown = pct; progress(pct) }
                    }
                }
            }
            if (total > 0 && got != total) throw Exception(t("download cut off"))
            if (!part.renameTo(to)) throw Stop(t("can't save the download"), Problem.UPDATE_SAVE)
        } finally { c.disconnect() }
    }

    private fun packageInfo(name: String, flags: Int): PackageInfo? = try {
        if (Build.VERSION.SDK_INT >= 33) activity.packageManager.getPackageInfo(name, PackageManager.PackageInfoFlags.of(flags.toLong()))
        else @Suppress("DEPRECATION") activity.packageManager.getPackageInfo(name, flags)
    } catch (_: Exception) { null }

    private fun archiveInfo(path: String, flags: Int): PackageInfo? =
        if (Build.VERSION.SDK_INT >= 33) activity.packageManager.getPackageArchiveInfo(path, PackageManager.PackageInfoFlags.of(flags.toLong()))
        else @Suppress("DEPRECATION") activity.packageManager.getPackageArchiveInfo(path, flags)

    private fun thread(body: () -> Unit) = Thread(body, "shorui-update").apply { isDaemon = true }.start()

    companion object {
        /** "0.7.10" > "0.7.9": compared number by number. */
        fun newer(a: String, b: String): Boolean {
            if (a.isEmpty()) return false
            val x = a.split('.').map { it.toIntOrNull() ?: 0 }
            val y = b.split('.').map { it.toIntOrNull() ?: 0 }
            for (i in 0 until maxOf(x.size, y.size)) {
                val d = x.getOrElse(i) { 0 } - y.getOrElse(i) { 0 }
                if (d != 0) return d > 0
            }
            return false
        }
    }
}
