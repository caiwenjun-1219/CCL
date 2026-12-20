package top.caiwenjun.ccllauncher.launch

/**
 * JVM-in-process 启动层，参考 FCL / Pojav 的 VMLauncher：
 * 不 spawn 一个 java 进程，而是在当前进程里 dlopen libjvm.so、
 * JNI_CreateJavaVM，然后反射调用 mainClass.main(String[])。
 *
 * libjvm.so / libawt_* / liblwjgl.so 属于 Pojav 的运行时包，不随 APK 分发，
 * 启动前由 [setJrePath] 指向解压后的目录（见 android/README.md）。
 */
object JvmLauncher {
    init {
        System.loadLibrary("ccljvm")
    }

    /** 设置 libjvm.so 所在目录，必须在 [launch] 之前调用。 */
    external fun setJrePath(path: String)

    /** 传入完整命令行（含 mainClass），返回 JVM 退出码。 */
    external fun launch(argv: Array<String>): Int
}
