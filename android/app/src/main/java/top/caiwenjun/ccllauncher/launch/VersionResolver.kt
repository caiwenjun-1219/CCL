package top.caiwenjun.ccllauncher.launch

import org.json.JSONObject
import java.io.File

/**
 * 版本 JSON 继承链解析。和桌面启动器一样：子层在前，父层在后，
 * 最多 8 层防止 JSON 互相引用打转。
 */
object VersionResolver {
    fun resolve(gameDir: File, version: String): List<JSONObject> {
        val root = read(gameDir, version)
        val chain = mutableListOf(root)
        val seen = mutableSetOf(version)
        var cur = root
        repeat(8) {
            val parent = cur.optString("inheritsFrom", "").takeIf { it.isNotEmpty() } ?: return@repeat
            if (!seen.add(parent)) return@repeat
            val json = runCatching { read(gameDir, parent) }.getOrElse { return@repeat }
            chain.add(json)
            cur = json
        }
        return chain
    }

    private fun read(gameDir: File, version: String): JSONObject {
        val file = File(gameDir, "versions/$version/$version.json")
        require(file.isFile) { "找不到版本描述：${file.absolutePath}" }
        return JSONObject(file.readText(Charsets.UTF_8))
    }
}
