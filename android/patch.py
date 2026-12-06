"""Ajusta el proyecto Android que genera `tauri android init`:
permisos de archivos, compartir (FileProvider) y el puente con la app web."""
import pathlib, re, shutil

here = pathlib.Path(__file__).parent
gen = here.parent / "src-tauri" / "gen" / "android" / "app" / "src" / "main"
manifest = gen / "AndroidManifest.xml"
s = manifest.read_text()

perms = """
    <uses-permission android:name="android.permission.READ_EXTERNAL_STORAGE" android:maxSdkVersion="32" />
    <uses-permission android:name="android.permission.WRITE_EXTERNAL_STORAGE" android:maxSdkVersion="29" />
    <uses-permission android:name="android.permission.READ_MEDIA_IMAGES" />
    <uses-permission android:name="android.permission.READ_MEDIA_VIDEO" />
    <uses-permission android:name="android.permission.MANAGE_EXTERNAL_STORAGE" />
"""
if "MANAGE_EXTERNAL_STORAGE" not in s:
    s = re.sub(r"(<manifest[^>]*>)", lambda m: m.group(1) + perms, s, count=1)
# Sin copia automática de Android/Google: los datos de la app (catálogo, clave
# de la copia de Telegram) no salen del teléfono.
s = re.sub(r'\s*android:allowBackup="[^"]*"', "", s)
s = re.sub(r'\s*android:fullBackupContent="[^"]*"', "", s)
s = s.replace("<application", '<application android:allowBackup="false" android:fullBackupContent="false"', 1)
if "requestLegacyExternalStorage" not in s:
    s = s.replace("<application", '<application android:requestLegacyExternalStorage="true"', 1)
provider = """
        <provider
            android:name="androidx.core.content.FileProvider"
            android:authorities="${applicationId}.fileprovider"
            android:exported="false"
            android:grantUriPermissions="true">
            <meta-data
                android:name="android.support.FILE_PROVIDER_PATHS"
                android:resource="@xml/appfotos_file_paths" />
        </provider>
"""
if "appfotos_file_paths" not in s:
    s = s.replace("</application>", provider + "    </application>", 1)
# «Abrir con App Fotos» para fotos y vídeos.
view_filter = """
            <intent-filter>
                <action android:name="android.intent.action.VIEW" />
                <category android:name="android.intent.category.DEFAULT" />
                <data android:mimeType="image/*" />
                <data android:mimeType="video/*" />
            </intent-filter>"""
if "android.intent.action.VIEW" not in s:
    i = s.index("<activity")
    j = s.index("</activity>", i)
    s = s[:j] + view_filter + "\n        " + s[j:]
if 'android:launchMode' not in s:
    s = s.replace("<activity", '<activity android:launchMode="singleTask"', 1)
manifest.write_text(s)

xml = gen / "res" / "xml"
xml.mkdir(parents=True, exist_ok=True)
shutil.copy(here / "file_paths.xml", xml / "appfotos_file_paths.xml")

acts = list(gen.rglob("MainActivity.kt"))
assert len(acts) == 1, acts
shutil.copy(here / "MainActivity.kt", acts[0])
print("Android ajustado:", acts[0])
print(s)
