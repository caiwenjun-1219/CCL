package top.caiwenjun.ccllauncher

import android.graphics.Color
import android.os.Bundle
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import androidx.appcompat.app.AppCompatActivity
import top.caiwenjun.ccllauncher.launch.GameInstaller
import top.caiwenjun.ccllauncher.launch.JvmLauncher
import top.caiwenjun.ccllauncher.launch.LaunchArguments

class MainActivity : AppCompatActivity() {
    private lateinit var log: TextView
    private lateinit var version: EditText
    private lateinit var username: EditText
    private lateinit var jrePath: EditText
    private lateinit var server: EditText

    private val gameDir: java.io.File
        get() = java.io.File(getExternalFilesDir(null) ?: filesDir, "game")

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(32, 32, 32, 32)
            setBackgroundColor(Color.rgb(18, 24, 34))
        }
        val title = TextView(this).apply {
            text = "CCL 启动器 · Android"
            textSize = 22f
            setTextColor(Color.WHITE)
            setPadding(0, 0, 0, 24)
        }
        root.addView(title)

        version = input("版本", "26.3")
        username = input("用户名", "Player")
        jrePath = input("JRE 目录", "/sdcard/ccl/jre")
        server = input("服务器（可选）", "")
        root.addView(version.parent as android.view.View)
        root.addView(username.parent as android.view.View)
        root.addView(jrePath.parent as android.view.View)
        root.addView(server.parent as android.view.View)

        val buttons = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            setPadding(0, 16, 0, 16)
        }
        buttons.addView(button("补全文件") { download() })
        buttons.addView(button("查看参数") { dumpArgs() })
        buttons.addView(button("启动") { startGame() })
        root.addView(buttons)

        log = TextView(this).apply {
            textSize = 12f
            setTextColor(Color.rgb(190, 210, 225))
            setTextIsSelectable(true)
        }
        root.addView(ScrollView(this).apply { addView(log) }, LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f
        ))
        setContentView(root)

        append("游戏目录：${gameDir.absolutePath}")
        append("JRE 运行时需自行准备，见 android/README.md")
    }

    private fun input(label: String, hint: String): EditText {
        val wrapper = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        wrapper.addView(TextView(this).apply {
            text = label
            textSize = 12f
            setTextColor(Color.rgb(140, 180, 200))
        })
        return EditText(this).apply {
            setHint(hint)
            setTextColor(Color.WHITE)
            setHintTextColor(Color.rgb(110, 130, 145))
            wrapper.addView(this, LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT
            ))
        }
    }

    private fun button(text: String, onClick: () -> Unit): Button =
        Button(this).apply {
            this.text = text
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
            setOnClickListener { onClick() }
        }

    private fun append(line: String) {
        runOnUiThread { log.append("$line\n") }
    }

    private fun request() = LaunchArguments.Request(
        gameDir = gameDir,
        version = version.text.toString().trim().ifEmpty { "26.3" },
        username = username.text.toString().trim().ifEmpty { "Player" },
        server = server.text.toString().trim().ifEmpty { null },
    )

    private fun download() {
        Thread {
            try {
                GameInstaller.ensure(gameDir, request().version) { append(it) }
            } catch (e: Exception) {
                append("失败：${e.message}")
            }
        }.start()
    }

    private fun dumpArgs() {
        Thread {
            try {
                append(LaunchArguments.build(request()).joinToString("\n"))
            } catch (e: Exception) {
                append("失败：${e.message}")
            }
        }.start()
    }

    private fun startGame() {
        val path = jrePath.text.toString().trim()
        if (path.isEmpty()) {
            Toast.makeText(this, "先填 JRE 目录", Toast.LENGTH_SHORT).show()
            return
        }
        Thread {
            try {
                val args = LaunchArguments.build(request()).toTypedArray()
                append("调用 JVM，参数 ${args.size} 项…")
                JvmLauncher.setJrePath(path)
                val code = JvmLauncher.launch(args)
                append("JVM 退出，code=$code")
            } catch (e: Exception) {
                append("启动失败：${e.message}")
            }
        }.start()
    }
}
