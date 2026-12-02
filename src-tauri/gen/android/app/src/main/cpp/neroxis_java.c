// The `java` command of the Java runtime the map generator runs on, packed as
// <abi>/libneroxis_java.so (scripts/ensure-neroxis-android.mjs).
//
// Android runs an app's own programs only from its native library folder, and the
// runtime is unpacked into the app's files, where a program cannot run but a library
// can be loaded. So this does what the runtime's own bin/java does: it loads the
// runtime's lib/libjli.so and hands its arguments to JLI_Launch. JLI then finds the
// runtime from where it loaded libjli.so, as this program is not in a bin folder of it.
//
// The caller sets JAVA_HOME to the runtime's folder and LD_LIBRARY_PATH to the
// runtime's lib/server and lib folders and the app's native library folder, where
// the build puts libc++_shared.so for a runtime whose libraries need it.

#include <android/api-level.h>
#include <dlfcn.h>
#include <jni.h>
#include <malloc.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>

// JLI_Launch in src/java.base/share/native/libjli/java.h, unchanged since JDK 9.
typedef int (*JliLaunch)(int argc, char **argv, int jargc, const char **jargv, int appclassc,
                         const char **appclassv, const char *fullversion, const char *dotversion,
                         const char *pname, const char *lname, jboolean javaargs,
                         jboolean cpwildcard, jboolean javaw, jint ergo);

// Exit status for a runtime this could not start, apart from the JVM's own.
enum { NO_RUNTIME = 125 };

// The Android version the runtime is built for (scripts/android-java/build-runtime.sh).
enum { RUNTIME_API_LEVEL = 28 };

// From Android 11 on, malloc on arm64 puts a tag in the top byte of the pointers it
// returns, which the JVM does not expect of native memory. Off for this process before
// the runtime loads, as Termux's Java does: Android 12 and later have a switch for it,
// Android 11 only libc's own, the one its zygote turns it off with for older apps.
static void heap_pointer_tagging_off(int api_level) {
#if defined(__aarch64__)
  bool off = true;
  if (api_level >= 31) {
    off = mallopt(M_BIONIC_SET_HEAP_TAGGING_LEVEL, M_HEAP_TAGGING_LEVEL_NONE) == 1;
  } else if (api_level == 30) {
    // bionic's android_mallopt(M_SET_HEAP_TAGGING_LEVEL, &level, sizeof level).
    typedef bool (*AndroidMallopt)(int opcode, void *arg, size_t size);
    enum { M_SET_HEAP_TAGGING_LEVEL = 8 };
    AndroidMallopt android_mallopt = (AndroidMallopt)dlsym(RTLD_DEFAULT, "android_mallopt");
    int level = M_HEAP_TAGGING_LEVEL_NONE;
    off = android_mallopt != NULL &&
          android_mallopt(M_SET_HEAP_TAGGING_LEVEL, &level, sizeof level);
  }
  if (!off) {
    fprintf(stderr, "neroxis_java: could not turn heap pointer tagging off (API %d)\n",
            api_level);
  }
#else
  (void)api_level;
#endif
}

int main(int argc, char **argv) {
  int api_level = android_get_device_api_level();
  if (api_level < RUNTIME_API_LEVEL) {
    fprintf(stderr, "neroxis_java: the Java runtime needs Android 9 (API %d), this is API %d\n",
            RUNTIME_API_LEVEL, api_level);
    return NO_RUNTIME;
  }
  heap_pointer_tagging_off(api_level);

  const char *home = getenv("JAVA_HOME");
  if (home == NULL || home[0] != '/') {
    fprintf(stderr, "neroxis_java: JAVA_HOME names no runtime folder\n");
    return NO_RUNTIME;
  }
  char path[4096];
  int length = snprintf(path, sizeof path, "%s/lib/libjli.so", home);
  if (length < 0 || (size_t)length >= sizeof path) {
    fprintf(stderr, "neroxis_java: JAVA_HOME is too long\n");
    return NO_RUNTIME;
  }
  void *jli = dlopen(path, RTLD_NOW | RTLD_GLOBAL);
  if (jli == NULL) {
    fprintf(stderr, "neroxis_java: could not load %s: %s\n", path, dlerror());
    return NO_RUNTIME;
  }
  JliLaunch launch = (JliLaunch)dlsym(jli, "JLI_Launch");
  if (launch == NULL) {
    fprintf(stderr, "neroxis_java: %s has no JLI_Launch: %s\n", path, dlerror());
    return NO_RUNTIME;
  }
  // As bin/java's main.c calls it: no built-in Java arguments or class path, class
  // path wildcards expanded, "java" for the program's name and "openjdk" for the
  // launcher's. The version strings only name what -fullversion prints.
  return launch(argc, argv, 0, NULL, 0, NULL, "neroxis_java", "neroxis_java", "java", "openjdk",
                JNI_FALSE, JNI_TRUE, JNI_FALSE, 0);
}
