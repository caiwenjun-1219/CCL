/*
 * JVM-in-process 启动层，参考 FCL 的 VMLauncher 与 PojavLauncher 的 jre_launcher.c。
 *
 * 流程：dlopen(libjvm.so) -> dlsym(JNI_CreateJavaVM) -> 创建 JavaVM ->
 * 找到 mainClass -> 调 public static void main(String[])。
 * libjvm.so 来自 Pojav 的 JRE 运行时包，不在这里编进 APK。
 */
#include <jni.h>
#include <dlfcn.h>
#include <stdlib.h>
#include <string.h>
#include <android/log.h>

#define LOG_TAG "CCL-JVM"
#define LOGI(...) __android_log_print(ANDROID_LOG_INFO, LOG_TAG, __VA_ARGS__)
#define LOGE(...) __android_log_print(ANDROID_LOG_ERROR, LOG_TAG, __VA_ARGS__)

typedef jint (*create_vm_fn)(JavaVM **, JNIEnv **, void *);

static char jre_path[4096] = {0};

JNIEXPORT void JNICALL
Java_top_caiwenjun_ccllauncher_launch_JvmLauncher_setJrePath(JNIEnv *env, jclass cls, jstring path) {
    (void)cls;
    if (path == NULL) return;
    const char *utf = (*env)->GetStringUTFChars(env, path, NULL);
    if (utf == NULL) return;
    strncpy(jre_path, utf, sizeof(jre_path) - 1);
    jre_path[sizeof(jre_path) - 1] = '\0';
    (*env)->ReleaseStringUTFChars(env, path, utf);
}

JNIEXPORT jint JNICALL
Java_top_caiwenjun_ccllauncher_launch_JvmLauncher_launch(JNIEnv *env, jclass cls, jobjectArray jargs) {
    (void)cls;
    const jsize count = (*env)->GetArrayLength(env, jargs);
    if (count < 2) {
        LOGE("参数太少，至少要 JVM 参数和 mainClass");
        return -1;
    }

    char **argv = calloc((size_t)count, sizeof(char *));
    if (argv == NULL) return -2;
    for (jsize i = 0; i < count; i++) {
        jstring s = (jstring)(*env)->GetObjectArrayElement(env, jargs, i);
        const char *utf = s ? (*env)->GetStringUTFChars(env, s, NULL) : NULL;
        argv[i] = utf ? strdup(utf) : strdup("");
        if (utf) (*env)->ReleaseStringUTFChars(env, s, utf);
        if (s) (*env)->DeleteLocalRef(env, s);
    }

    /* 最后一个参数是 mainClass；前面全是 JVM 参数。 */
    const char *main_class = argv[count - 1];
    char lib_path[4200];
    if (jre_path[0] != '\0') {
        snprintf(lib_path, sizeof(lib_path), "%s/libjvm.so", jre_path);
    } else {
        strncpy(lib_path, "libjvm.so", sizeof(lib_path) - 1);
        lib_path[sizeof(lib_path) - 1] = '\0';
    }

    LOGI("加载 %s", lib_path);
    void *handle = dlopen(lib_path, RTLD_LAZY | RTLD_GLOBAL);
    if (handle == NULL) {
        LOGE("dlopen 失败：%s", dlerror());
        goto cleanup_argv;
    }

    create_vm_fn create_vm = (create_vm_fn)dlsym(handle, "JNI_CreateJavaVM");
    if (create_vm == NULL) {
        LOGE("找不到 JNI_CreateJavaVM：%s", dlerror());
        goto cleanup_argv;
    }

    /* JVM 参数：跳过 -Xmx/-D... 这些，转成 JavaVMOption。
       带等号或不带等号的 -D 都能直接喂给 JVM。 */
    JavaVMOption *options = calloc((size_t)count, sizeof(JavaVMOption));
    if (options == NULL) goto cleanup_argv;
    jint nopts = 0;
    for (jsize i = 0; i < count - 1; i++) {
        if (argv[i][0] == '-') {
            options[nopts].optionString = argv[i];
            nopts++;
        }
    }

    JavaVMInitArgs vm_args;
    memset(&vm_args, 0, sizeof(vm_args));
    vm_args.version = JNI_VERSION_1_6;
    vm_args.nOptions = nopts;
    vm_args.options = options;
    vm_args.ignoreUnrecognized = JNI_TRUE;

    JavaVM *vm = NULL;
    JNIEnv *jenv = NULL;
    jint rc = create_vm(&vm, &jenv, &vm_args);
    if (rc != JNI_OK || vm == NULL || jenv == NULL) {
        LOGE("JNI_CreateJavaVM 失败：%d", rc);
        free(options);
        goto cleanup_argv;
    }

    /* 把 mainClass 的点号换成斜杠，FindClass 要的是内部名。 */
    char *class_name = strdup(main_class);
    for (char *p = class_name; *p; p++) if (*p == '.') *p = '/';

    jclass clazz = (*jenv)->FindClass(jenv, class_name);
    if (clazz == NULL) {
        LOGE("找不到主类 %s", main_class);
        (*jenv)->ExceptionClear(jenv);
    } else {
        jmethodID main_method = (*jenv)->GetStaticMethodID(
            jenv, clazz, "main", "([Ljava/lang/String;)V");
        if (main_method == NULL) {
            LOGE("找不到 main(String[])");
            (*jenv)->ExceptionClear(jenv);
        } else {
            jobjectArray game_args = (*jenv)->NewObjectArray(
                jenv, count - 2, (*jenv)->FindClass(jenv, "java/lang/String"), NULL);
            for (jsize i = 0; i < count - 2; i++) {
                jstring s = (*jenv)->NewStringUTF(jenv, argv[i + 1]);
                (*jenv)->SetObjectArrayElement(jenv, game_args, i, s);
                (*jenv)->DeleteLocalRef(jenv, s);
            }
            (*jenv)->CallStaticVoidMethod(jenv, clazz, main_method, game_args);
            if ((*jenv)->ExceptionCheck(jenv)) {
                (*jenv)->ExceptionDescribe(jenv);
                (*jenv)->ExceptionClear(jenv);
            }
            (*jenv)->DeleteLocalRef(jenv, game_args);
        }
        (*jenv)->DeleteLocalRef(jenv, clazz);
    }

    free(class_name);
    free(options);
    (*vm)->DestroyJavaVM(vm);
    free(argv);
    return 0;

cleanup_argv:
    for (jsize i = 0; i < count; i++) free(argv[i]);
    free(argv);
    return -3;
}
