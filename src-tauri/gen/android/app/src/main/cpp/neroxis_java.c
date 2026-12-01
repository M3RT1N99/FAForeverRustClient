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
// libc++_shared.so is, which every library of the runtime needs.

#include <dlfcn.h>
#include <jni.h>
#include <stdio.h>
#include <stdlib.h>

// JLI_Launch in src/java.base/share/native/libjli/java.h, unchanged since JDK 9.
typedef int (*JliLaunch)(int argc, char **argv, int jargc, const char **jargv, int appclassc,
                         const char **appclassv, const char *fullversion, const char *dotversion,
                         const char *pname, const char *lname, jboolean javaargs,
                         jboolean cpwildcard, jboolean javaw, jint ergo);

// Exit status for a runtime this could not start, apart from the JVM's own.
enum { NO_RUNTIME = 125 };

int main(int argc, char **argv) {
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
