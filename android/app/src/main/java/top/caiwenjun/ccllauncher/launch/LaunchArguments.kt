package top.caiwenjun.ccllauncher.launch

import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.UUID

/**
 * 生成 JVM + 游戏参数。启动链路参考 FCL 的 FCLGameLauncher：
 * classpath 沿继承链收集、LWJGL 走 Android 补丁 natives、参数占位符按
 * Minecraft 官方 JSON 替换，最后交给 JNI 在进程内创建 JVM 执行 mainClass。
 */
object LaunchArguments {

    data class Request(
        val gameDir: File,
        val version: String,
        val username: String,
        val accessToken: String = "0",
        val uuid: String = "",
        val memoryMb: Int = 768,
        val server: String? = null,
    )

    /** Android 的 natives 不来自官方 JSON（没有 android classifier），用 FCL/Pojav 的补丁包。 */
    private const val NATIVES_ANDROID = "natives-android"

    fun build(req: Request): List<String> {
        val chain = VersionResolver.resolve(req.gameDir, req.version)
        val mainClass = chain.firstNotNullOfOrNull { it.optString("mainClass", "").takeIf(String::isNotEmpty) }
            ?: "net.minecraft.client.main.Main"
        val assetIndex = chain.firstNotNullOfOrNull { it.optJSONObject("assetIndex")?.optString("id") }
            ?: "legacy"

        val cp = mutableListOf<String>()
        for (layer in chain) {
            val id = layer.optString("id", req.version)
            val jar = File(req.gameDir, "versions/$id/$id.jar")
            if (jar.isFile) cp += jar.absolutePath
        }
        // 父层在前、子层在后，子层可以覆盖同名库
        for (layer in chain.asReversed()) {
            val libraries = layer.optJSONArray("libraries") ?: continue
            for (i in 0 until libraries.length()) {
                val lib = libraries.optJSONObject(i) ?: continue
                // Android 上没有 os.name=android 规则，收集全部 artifact；
                // 这和 FCL 的做法一致：先全收，再由 LWJGL Android 补丁覆盖 natives。
                val path = lib.optJSONObject("downloads")?.optJSONObject("artifact")?.optString("path")
                    ?: continue
                cp += File(req.gameDir, "libraries/$path").absolutePath
                // FCL 打包的 lwjgl android natives 走单独的 classifier
                val nativePath = lib.optJSONObject("downloads")
                    ?.optJSONObject("classifiers")
                    ?.optJSONObject(NATIVES_ANDROID)
                    ?.optString("path")
                if (!nativePath.isNullOrEmpty()) {
                    cp += File(req.gameDir, "libraries/$nativePath").absolutePath
                }
            }
        }

        val instance = File(req.gameDir, "instances/${req.version}").apply { mkdirs() }
        val natives = File(req.gameDir, "versions/${req.version}/natives").apply { mkdirs() }
        val uuid = req.uuid.ifEmpty {
            UUID.nameUUIDFromBytes("OfflinePlayer:${req.username}".toByteArray()).toString()
        }

        val subst: (String) -> String = { text ->
            if (!text.contains("\${")) {
                text
            } else {
            var s = text
            s = s.replace("\${natives_directory}", natives.absolutePath)
                .replace("\${library_directory}", File(req.gameDir, "libraries").absolutePath)
                .replace("\${classpath_separator}", ":")
                .replace("\${classpath}", cp.joinToString(":"))
                .replace("\${launcher_name}", "CCL Android")
                .replace("\${launcher_version}", "0.3.0")
                .replace("\${auth_player_name}", req.username)
                .replace("\${auth_uuid}", uuid)
                .replace("\${auth_access_token}", req.accessToken)
                .replace("\${auth_session}", "token:${req.accessToken}:$uuid")
                .replace("\${auth_xuid}", "")
                .replace("\${clientid}", "")
                .replace("\${user_properties}", "{}")
                .replace("\${user_type}", if (req.accessToken == "0") "legacy" else "msl")
                .replace("\${version_type}", "release")
                .replace("\${version_name}", req.version)
                .replace("\${game_directory}", instance.absolutePath)
                .replace("\${assets_root}", File(req.gameDir, "assets").absolutePath)
                .replace("\${assets_index_name}", assetIndex)
                .replace("\${game_assets}", File(req.gameDir, "assets/virtual/$assetIndex").absolutePath)
            s
            }
        }

        val args = mutableListOf(
            "-Xmx${req.memoryMb.coerceIn(256, 2048)}M",
            "-Djava.library.path=${natives.absolutePath}",
            "-Dorg.lwjgl.librarypath=${natives.absolutePath}",
            "-Duser.home=${instance.absolutePath}",
        )
        // JVM 参数：父层在前，子层在后
        for (layer in chain.asReversed()) {
            for (value in valuesOf(layer.optJSONObject("arguments")?.optJSONArray("jvm"))) {
                args += subst(value)
            }
        }
        args += mainClass

        // 游戏参数：新版 arguments.game，旧版 minecraftArguments 整串
        for (layer in chain.asReversed()) {
            layer.optString("minecraftArguments", "").takeIf(String::isNotEmpty)?.let { legacy ->
                args += legacy.split(Regex("\\s+")).map(subst)
            }
            for (value in valuesOf(layer.optJSONObject("arguments")?.optJSONArray("game"))) {
                args += subst(value)
            }
        }
        if (!req.server.isNullOrEmpty()) {
            args += "--quickPlayMultiplayer=${req.server}"
        }
        return args
    }

    /** 一条参数可能是字符串，也可能是带 rules 的对象（Android 一律接受值）。 */
    private fun valuesOf(array: JSONArray?): List<String> {
        if (array == null) return emptyList()
        val out = mutableListOf<String>()
        for (i in 0 until array.length()) {
            when (val v = array.opt(i)) {
                is String -> out += v
                is JSONObject -> {
                    when (val value = v.opt("value")) {
                        is String -> out += value
                        is JSONArray -> for (j in 0 until value.length()) {
                            value.optString(j, "").takeIf(String::isNotEmpty)?.let { out += it }
                        }
                    }
                }
            }
        }
        return out
    }
}
