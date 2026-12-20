package top.caiwenjun.ccllauncher.launch

import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.File
import java.io.FileOutputStream
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest

/**
 * 补齐游戏文件。参考 FCL 的下载链路：版本清单 -> 版本 JSON -> client jar /
 * libraries / assets index / objects。国内优先 BMCLAPI，失败退回官方源。
 */
object GameInstaller {
    private const val MANIFEST_BMCL = "https://bmclapi2.bangbang93.com/mc/game/version_manifest_v2.json"
    private const val MANIFEST_MOJANG = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json"

    fun ensure(gameDir: File, version: String, onLog: (String) -> Unit) {
        onLog("读取版本清单…")
        val manifestText = fetchText(MANIFEST_BMCL) ?: fetchText(MANIFEST_MOJANG)
            ?: error("两个版本清单都取不到")
        val manifest = JSONObject(manifestText)
        var info: JSONObject? = null
        for (key in listOf("versions", "latest")) {
            val array = manifest.optJSONArray(key) ?: continue
            for (i in 0 until array.length()) {
                val v = array.optJSONObject(i) ?: continue
                if (v.optString("id") == version) {
                    info = v
                    break
                }
            }
            if (info != null) break
        }
        // latest 是对象，单独处理
        if (info == null) {
            manifest.optJSONObject("latest")?.let { latest ->
                for (type in listOf("release", "snapshot")) {
                    val id = latest.optString(type, "")
                    if (id == version) {
                        val array = manifest.optJSONArray("versions") ?: break
                        for (i in 0 until array.length()) {
                            val v = array.optJSONObject(i) ?: continue
                            if (v.optString("id") == id) {
                                info = v
                                break
                            }
                        }
                        break
                    }
                }
            }
        }
        val versionUrl = info?.optString("url") ?: error("版本清单里没有 $version")

        val vdir = File(gameDir, "versions/$version")
        vdir.mkdirs()
        val jsonFile = File(vdir, "$version.json")
        onLog("下载 $version.json")
        download(versionUrl.replace("piston-meta.mojang.com", "bmclapi2.bangbang93.com"), jsonFile)
        val json = JSONObject(jsonFile.readText(Charsets.UTF_8))

        // client jar
        val client = json.optJSONObject("downloads")?.optJSONObject("client")
        if (client != null) {
            val jar = File(vdir, "$version.jar")
            if (!jar.isFile || jar.length() != client.optLong("size")) {
                onLog("下载 client.jar")
                download(client.optString("url"), jar)
            }
        }

        // libraries：Android 没有 os 规则，全收 artifact
        val libs = json.optJSONArray("libraries") ?:org.json.JSONArray()
        for (i in 0 until libs.length()) {
            val lib = libs.optJSONObject(i) ?: continue
            val artifact = lib.optJSONObject("downloads")?.optJSONObject("artifact") ?: continue
            val path = artifact.optString("path", "")
            if (path.isEmpty()) continue
            val dest = File(gameDir, "libraries/$path")
            if (dest.isFile && dest.length() == artifact.optLong("size")) continue
            onLog("下载库 ${path.substringAfterLast('/')}")
            download(artifact.optString("url"), dest)
        }

        // assets index + objects
        val index = json.optJSONObject("assetIndex")
        if (index != null) {
            val id = index.optString("id", "legacy")
            val indexFile = File(gameDir, "assets/indexes/$id.json")
            download(index.optString("url").replace("piston-meta.mojang.com", "bmclapi2.bangbang93.com"), indexFile)
            val objects = JSONObject(indexFile.readText(Charsets.UTF_8)).optJSONObject("objects")
            if (objects != null) {
                val keys = objects.keys()
                var done = 0
                while (keys.hasNext()) {
                    val name = keys.next()
                    val obj = objects.optJSONObject(name) ?: continue
                    val hash = obj.optString("hash")
                    val size = obj.optLong("size")
                    val dest = File(gameDir, "assets/objects/${hash.take(2)}/$hash")
                    if (dest.isFile && dest.length() == size) continue
                    download("https://bmclapi2.bangbang93.com/assets/${hash.take(2)}/$hash", dest)
                    done++
                    if (done % 50 == 0) onLog("资源 $done 个…")
                }
            }
        }
        onLog("文件齐全，可以启动")
    }

    private fun fetchText(url: String): String? = runCatching {
        val conn = URL(url).openConnection() as HttpURLConnection
        conn.connectTimeout = 15000
        conn.readTimeout = 30000
        conn.inputStream.use { it.bufferedReader(Charsets.UTF_8).readText() }
    }.getOrNull()

    private fun download(url: String, dest: File) {
        dest.parentFile?.mkdirs()
        val tmp = File(dest.absolutePath + ".part")
        val conn = URL(url).openConnection() as HttpURLConnection
        conn.connectTimeout = 15000
        conn.readTimeout = 120000
        BufferedInputStream(conn.inputStream).use { input ->
            FileOutputStream(tmp).use { output ->
                val buf = ByteArray(64 * 1024)
                while (true) {
                    val n = input.read(buf)
                    if (n < 0) break
                    output.write(buf, 0, n)
                }
            }
        }
        if (tmp.length() == 0L) error("下载为空：$url")
        if (dest.exists()) dest.delete()
        tmp.renameTo(dest) || error("重命名失败：${dest.name}")
    }

    @Suppress("unused")
    private fun sha1(file: File): String {
        val md = MessageDigest.getInstance("SHA-1")
        file.inputStream().use { input ->
            val buf = ByteArray(64 * 1024)
            while (true) {
                val n = input.read(buf)
                if (n < 0) break
                md.update(buf, 0, n)
            }
        }
        return md.digest().joinToString("") { "%02x".format(it) }
    }
}
