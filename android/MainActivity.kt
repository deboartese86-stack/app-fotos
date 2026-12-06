package es.appfotos.desktop

import android.Manifest
import android.app.Activity
import android.app.KeyguardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.MediaScannerConnection
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.Settings
import android.webkit.JavascriptInterface
import android.webkit.WebView
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import org.json.JSONArray
import java.io.File

class MainActivity : TauriActivity() {
  // El botón «Atrás» lo gestiona la app (ver onCreate), no la vista web.
  override val handleBackNavigation: Boolean = false

  /** Foto o vídeo abierto desde otra app («Abrir con App Fotos»), copiado a la caché. */
  @Volatile var openedFile: String? = null

  override fun onWebViewCreate(webView: WebView) {
    super.onWebViewCreate(webView)
    web = webView
    // Sin zoom de toda la pantalla: pellizcar cambia el tamaño de las fotos (lo hace la app).
    webView.settings.setSupportZoom(false)
    webView.settings.builtInZoomControls = false
    webView.settings.displayZoomControls = false
    webView.addJavascriptInterface(AppFotosBridge(this), "AppFotosAndroid")
  }

  override fun onCreate(savedInstanceState: android.os.Bundle?) {
    super.onCreate(savedInstanceState)
    fitSystemBars()
    // «Atrás» vuelve a la pantalla anterior de la app; solo sale desde la principal.
    onBackPressedDispatcher.addCallback(this, object : androidx.activity.OnBackPressedCallback(true) {
      override fun handleOnBackPressed() {
        val w = web
        if (w == null) { exitApp(); return }
        w.evaluateJavascript("(window.appBack && window.appBack()) ? 1 : 0") { r ->
          if (r != "1") exitApp()
        }
      }
      private fun exitApp() {
        isEnabled = false
        onBackPressedDispatcher.onBackPressed()
        isEnabled = true
      }
    })
    handleView(intent)
    if (lockEnabled()) showLock()
  }

  // ---------------- bloqueo opcional con huella o PIN del teléfono ----------------
  // Desactivado por defecto: se activa en Herramientas → «Bloqueo con huella».

  private val prefs by lazy { getSharedPreferences("appfotos", Context.MODE_PRIVATE) }
  private var lockView: android.view.View? = null
  @Volatile private var authInProgress = false
  private var stoppedAt = 0L
  private var onAuthOk: (() -> Unit)? = null

  /** ¿El teléfono tiene bloqueo de pantalla (huella, PIN, patrón)? Sin él no se puede usar. */
  fun lockAvailable(): Boolean =
    (getSystemService(Context.KEYGUARD_SERVICE) as KeyguardManager).isDeviceSecure

  fun lockEnabled(): Boolean = prefs.getBoolean("bloqueo", false) && lockAvailable()

  /** Activar o desactivar: siempre pide la huella o el PIN antes. */
  fun setLock(on: Boolean) {
    runOnUiThread {
      authenticate {
        prefs.edit().putBoolean("bloqueo", on).apply()
        web?.evaluateJavascript("window.appLockChanged && window.appLockChanged(${if (on) "true" else "false"})", null)
      }
    }
  }

  override fun onStop() {
    super.onStop()
    if (!authInProgress) stoppedAt = System.currentTimeMillis()
  }

  override fun onStart() {
    super.onStart()
    // Al volver a la app tras más de 30 segundos fuera, se vuelve a pedir.
    if (stoppedAt > 0 && !authInProgress && lockEnabled() &&
      System.currentTimeMillis() - stoppedAt > 30_000) showLock()
    stoppedAt = 0
  }

  private fun showLock() {
    if (lockView == null) {
      val box = android.widget.LinearLayout(this).apply {
        orientation = android.widget.LinearLayout.VERTICAL
        gravity = android.view.Gravity.CENTER
        setBackgroundColor(android.graphics.Color.rgb(0x17, 0x19, 0x1c))
        isClickable = true
        isFocusable = true
      }
      val title = android.widget.TextView(this).apply {
        text = "App Fotos está bloqueada"
        textSize = 20f
        setTextColor(android.graphics.Color.WHITE)
        gravity = android.view.Gravity.CENTER
        setPadding(32, 32, 32, 48)
      }
      val btn = android.widget.Button(this).apply {
        text = "Desbloquear"
        setOnClickListener { authenticate { hideLock() } }
      }
      box.addView(title)
      box.addView(btn)
      addContentView(box, android.view.ViewGroup.LayoutParams(
        android.view.ViewGroup.LayoutParams.MATCH_PARENT, android.view.ViewGroup.LayoutParams.MATCH_PARENT))
      lockView = box
    }
    lockView?.visibility = android.view.View.VISIBLE
    lockView?.bringToFront()
    authenticate { hideLock() }
  }

  private fun hideLock() {
    lockView?.visibility = android.view.View.GONE
  }

  /** Pide la huella o, si no, el PIN/patrón del teléfono. `ok` solo se llama si es correcto. */
  private fun authenticate(ok: () -> Unit) {
    if (!lockAvailable()) { ok(); return }
    if (authInProgress) return
    authInProgress = true
    // Android 10 o más: ventana del sistema con huella o PIN. Antes: pantalla de bloqueo del teléfono.
    if (Build.VERSION.SDK_INT >= 29) {
      val b = android.hardware.biometrics.BiometricPrompt.Builder(this)
        .setTitle("App Fotos")
        .setSubtitle("Usa tu huella o el bloqueo del teléfono")
      if (Build.VERSION.SDK_INT >= 30) {
        b.setAllowedAuthenticators(
          android.hardware.biometrics.BiometricManager.Authenticators.BIOMETRIC_WEAK or
            android.hardware.biometrics.BiometricManager.Authenticators.DEVICE_CREDENTIAL)
      } else {
        @Suppress("DEPRECATION")
        b.setDeviceCredentialAllowed(true)
      }
      b.build().authenticate(android.os.CancellationSignal(), mainExecutor,
        object : android.hardware.biometrics.BiometricPrompt.AuthenticationCallback() {
          override fun onAuthenticationSucceeded(result: android.hardware.biometrics.BiometricPrompt.AuthenticationResult?) {
            authInProgress = false
            ok()
          }
          override fun onAuthenticationError(errorCode: Int, errString: CharSequence?) {
            authInProgress = false
          }
        })
    } else {
      val km = getSystemService(Context.KEYGUARD_SERVICE) as KeyguardManager
      @Suppress("DEPRECATION")
      val i = km.createConfirmDeviceCredentialIntent("App Fotos", "Desbloquea para ver tus fotos")
      if (i == null) { authInProgress = false; ok(); return }
      onAuthOk = ok
      @Suppress("DEPRECATION")
      startActivityForResult(i, REQ_UNLOCK)
    }
  }

  @Deprecated("Solo Android 7–9")
  override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
    @Suppress("DEPRECATION")
    super.onActivityResult(requestCode, resultCode, data)
    if (requestCode == REQ_UNLOCK) {
      authInProgress = false
      val ok = onAuthOk
      onAuthOk = null
      if (resultCode == Activity.RESULT_OK) ok?.invoke()
    }
  }

  companion object {
    private const val REQ_UNLOCK = 4711
  }

  /** Que la app no quede debajo de la cámara, la barra de estado ni los botones del teléfono. */
  private fun fitSystemBars() {
    val root = findViewById<android.view.View>(android.R.id.content)
    val dark = (resources.configuration.uiMode and android.content.res.Configuration.UI_MODE_NIGHT_MASK) ==
      android.content.res.Configuration.UI_MODE_NIGHT_YES
    root.setBackgroundColor(if (dark) android.graphics.Color.rgb(0x17, 0x19, 0x1c) else android.graphics.Color.WHITE)
    androidx.core.view.WindowInsetsControllerCompat(window, window.decorView).apply {
      isAppearanceLightStatusBars = !dark
      isAppearanceLightNavigationBars = !dark
    }
  }

  @Volatile var web: WebView? = null

  /**
   * Cuánto tapan la cámara, la barra de estado y los botones del teléfono a la app,
   * en píxeles CSS. Se calcula lo que de verdad se solapa con la vista web,
   * así vale tanto si el teléfono dibuja la app bajo las barras como si no.
   */
  fun overlap(): String {
    val w = web ?: return "{}"
    val ins = androidx.core.view.ViewCompat.getRootWindowInsets(window.decorView) ?: return "{}"
    val b = ins.getInsets(androidx.core.view.WindowInsetsCompat.Type.systemBars() or
      androidx.core.view.WindowInsetsCompat.Type.displayCutout())
    val loc = IntArray(2); w.getLocationInWindow(loc)
    val winW = window.decorView.width; val winH = window.decorView.height
    val d = resources.displayMetrics.density
    val top = maxOf(0, b.top - loc[1])
    val bottom = maxOf(0, (loc[1] + w.height) - (winH - b.bottom))
    val left = maxOf(0, b.left - loc[0])
    val right = maxOf(0, (loc[0] + w.width) - (winW - b.right))
    return "{\"top\":${top / d},\"bottom\":${bottom / d},\"left\":${left / d},\"right\":${right / d}}"
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    handleView(intent)
  }

  private fun handleView(i: Intent?) {
    if (i?.action != Intent.ACTION_VIEW) return
    val uri = i.data ?: return
    Thread {
      try {
        val type = contentResolver.getType(uri) ?: i.type ?: ""
        val ext = android.webkit.MimeTypeMap.getSingleton().getExtensionFromMimeType(type) ?: "jpg"
        val dir = File(cacheDir, "abiertas")
        dir.mkdirs()
        dir.listFiles()?.forEach { it.delete() }
        val out = File(dir, "abierta-" + System.currentTimeMillis() + "." + ext)
        contentResolver.openInputStream(uri)?.use { input -> out.outputStream().use { input.copyTo(it) } }
        openedFile = out.absolutePath
      } catch (e: Exception) {
        openedFile = null
      }
    }.start()
  }
}

/** Lo que la app web necesita de Android: permiso de archivos, compartir y avisar a la galería. */
class AppFotosBridge(private val act: MainActivity) {
  /** Zonas tapadas por la cámara y las barras del teléfono (JSON en píxeles CSS). */
  @JavascriptInterface
  fun insets(): String = try { act.overlap() } catch (e: Exception) { "{}" }

  /** Devuelve (una sola vez) la foto abierta desde otra app, o "" si no hay. */
  @JavascriptInterface
  fun takeOpenedFile(): String {
    val f = act.openedFile ?: return ""
    act.openedFile = null
    return f
  }

  @JavascriptInterface
  fun hasAllFilesAccess(): Boolean =
    if (Build.VERSION.SDK_INT >= 30) Environment.isExternalStorageManager()
    else ContextCompat.checkSelfPermission(act, Manifest.permission.WRITE_EXTERNAL_STORAGE) == PackageManager.PERMISSION_GRANTED

  @JavascriptInterface
  fun requestAllFilesAccess() {
    act.runOnUiThread {
      if (Build.VERSION.SDK_INT >= 30) {
        try {
          act.startActivity(Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, Uri.parse("package:" + act.packageName)))
        } catch (e: Exception) {
          act.startActivity(Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION))
        }
      } else {
        ActivityCompat.requestPermissions(act, arrayOf(Manifest.permission.READ_EXTERNAL_STORAGE, Manifest.permission.WRITE_EXTERNAL_STORAGE), 1)
      }
    }
  }

  @JavascriptInterface
  fun share(json: String) {
    val arr = JSONArray(json)
    val uris = ArrayList<Uri>()
    for (i in 0 until arr.length()) {
      uris.add(FileProvider.getUriForFile(act, act.packageName + ".fileprovider", File(arr.getString(i))))
    }
    if (uris.isEmpty()) return
    val intent = if (uris.size == 1) {
      Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_STREAM, uris[0])
    } else {
      Intent(Intent.ACTION_SEND_MULTIPLE).putParcelableArrayListExtra(Intent.EXTRA_STREAM, uris)
    }
    val first = arr.getString(0).lowercase()
    intent.type = when {
      first.endsWith(".zip") -> "application/zip"
      uris.size == 1 && (first.endsWith(".mp4") || first.endsWith(".3gp") || first.endsWith(".mov")) -> "video/*"
      else -> "image/*"
    }
    intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    act.runOnUiThread { act.startActivity(Intent.createChooser(intent, "Compartir")) }
  }

  /** Comparte la propia app (su .apk instalado) para mandarla por WhatsApp, Drive, etc. */
  @JavascriptInterface
  fun shareApp() {
    Thread {
      try {
        val ver = try { act.packageManager.getPackageInfo(act.packageName, 0).versionName ?: "" } catch (e: Exception) { "" }
        val dir = File(act.cacheDir, "compartir").apply { mkdirs() }
        dir.listFiles()?.forEach { it.delete() }
        val out = File(dir, if (ver.isEmpty()) "AppFotos.apk" else "AppFotos-$ver.apk")
        File(act.applicationInfo.sourceDir).copyTo(out, overwrite = true)
        val uri = FileProvider.getUriForFile(act, act.packageName + ".fileprovider", out)
        val intent = Intent(Intent.ACTION_SEND)
          .setType("application/vnd.android.package-archive")
          .putExtra(Intent.EXTRA_STREAM, uri)
          .putExtra(Intent.EXTRA_TEXT, "Te paso App Fotos. Ábrelo e instálalo (permite «instalar apps desconocidas» si te lo pide).")
          .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        act.runOnUiThread { act.startActivity(Intent.createChooser(intent, "Compartir App Fotos")) }
      } catch (e: Exception) { }
    }.start()
  }

  /** Para que la galería del teléfono se entere de fotos movidas o eliminadas. */
  @JavascriptInterface
  fun scanFiles(json: String) {
    val arr = JSONArray(json)
    val paths = Array(arr.length()) { arr.getString(it) }
    MediaScannerConnection.scanFile(act, paths, null, null)
  }

  /** Bloqueo opcional con huella (desactivado por defecto). */
  @JavascriptInterface
  fun lockAvailable(): Boolean = act.lockAvailable()

  @JavascriptInterface
  fun lockEnabled(): Boolean = act.lockEnabled()

  /** Pide la huella y, si es correcta, activa o desactiva el bloqueo; avisa con window.appLockChanged. */
  @JavascriptInterface
  fun setLock(on: Boolean) = act.setLock(on)

  /** Presentación: que la pantalla no se apague y ocultar las barras del teléfono. */
  @JavascriptInterface
  fun presentation(on: Boolean) {
    act.runOnUiThread {
      val flag = android.view.WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON
      if (on) act.window.addFlags(flag) else act.window.clearFlags(flag)
      val c = androidx.core.view.WindowInsetsControllerCompat(act.window, act.window.decorView)
      if (on) {
        c.systemBarsBehavior = androidx.core.view.WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        c.hide(androidx.core.view.WindowInsetsCompat.Type.systemBars())
      } else {
        c.show(androidx.core.view.WindowInsetsCompat.Type.systemBars())
      }
    }
  }
}
