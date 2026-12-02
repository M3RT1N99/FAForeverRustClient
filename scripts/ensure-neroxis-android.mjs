// The Java runtime the map generator runs on in the Android app, for test builds only. The
// Gradle build (src-tauri/gen/android/app/build.gradle.kts) runs this for every APK.
//
// NEROXIS_ANDROID_RUNTIMES names a folder with an unpacked Java 25 runtime for each ABI the APK
// is built for, as <folder>/<abi>/ (its `release` file, lib/libjli.so, lib/server/libjvm.so).
// For each ABI it packs:
// - <abi>/libneroxis_java.so, the runtime's `java` command, built here with the NDK from
//   src/main/cpp/neroxis_java.c: Android runs an app's own programs only from its native
//   library folder, and the runtime is unpacked into the app's files, where none runs;
// - <abi>/libc++_shared.so, the NDK's C++ library, where a library of the runtime needs it:
//   one built with the NDK's defaults does, the JDK's own build (build-runtime.sh) none;
// - assets/neroxis-java/<abi>/, the runtime's files without bin/ (no program runs from the
//   app's files) and lib/ct.sym (the compiler's), and runtime.sha256 beside them: each file's
//   SHA-256, size and path, which the client checks the files it unpacks against.
// It writes what it packed to --shipped, for the licence notice (scripts/android-notices.mjs):
// the ABIs, the runtime's version and one packed copy of it, whose legal/ and SOURCE.txt the
// notice carries. Without NEROXIS_ANDROID_RUNTIMES, it packs nothing, and the client generates
// no maps on Android.
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { dirname, join, relative, resolve, sep } from "node:path";
import { parseArgs } from "node:util";

const root = resolve(import.meta.dirname, "..");
const LAUNCHER = join(root, "src-tauri", "gen", "android", "app", "src", "main", "cpp", "neroxis_java.c");
// The app's minSdk (app/build.gradle.kts), which the launcher is linked for.
const API_LEVEL = 26;
// Per ABI: the NDK's target, its sysroot's library folder and the ELF machine of its code.
const ABIS = {
  "arm64-v8a": { target: "aarch64-linux-android", libraries: "aarch64-linux-android", machine: 183 },
  "armeabi-v7a": { target: "armv7a-linux-androideabi", libraries: "arm-linux-androideabi", machine: 40 },
  x86: { target: "i686-linux-android", libraries: "i686-linux-android", machine: 3 },
  x86_64: { target: "x86_64-linux-android", libraries: "x86_64-linux-android", machine: 62 },
};
// Not packed: no program runs from the app's files, and the generator compiles nothing.
const LEFT_OUT = new Set(["bin", join("lib", "ct.sym")]);

const say = (message) => console.log(`[neroxis-java] ${message}`);

function prepare({ jniLibs, assets, ndk, abis, shipped }) {
  // What an earlier build packed for an ABI that now has none.
  for (const directory of [jniLibs, assets]) {
    rmSync(directory, { recursive: true, force: true });
    mkdirSync(directory, { recursive: true });
  }
  const runtimes = process.env.NEROXIS_ANDROID_RUNTIMES || "";
  if (!runtimes) {
    say("NEROXIS_ANDROID_RUNTIMES is not set: the APK ships no Java runtime, and the client generates no maps.");
    writeFileSync(shipped, JSON.stringify({ abis: [] }));
    return;
  }
  const packedAbis = [];
  let packedVersion = null;
  const prebuilt = join(ndk, "toolchains", "llvm", "prebuilt", hostTag());
  for (const abi of abis) {
    const known = ABIS[abi];
    if (!known) throw new Error(`no NDK target is known for the ABI ${abi}`);
    const runtime = join(runtimes, abi);
    const version = javaVersion(runtime);
    const machine = elfMachine(join(runtime, "lib", "server", "libjvm.so"));
    if (machine !== known.machine) {
      throw new Error(`${runtime}'s libjvm.so is code for ELF machine ${machine}, not ${abi}'s ${known.machine}`);
    }
    say(`TEST BUILD: packing the Java ${version} runtime in ${runtime} for ${abi}.`);

    const libraries = join(jniLibs, abi);
    mkdirSync(libraries, { recursive: true });
    execFileSync(join(prebuilt, "bin", process.platform === "win32" ? "clang.exe" : "clang"), [
      `--target=${known.target}${API_LEVEL}`, "-O2", "-fPIE", "-pie", "-Wall", "-Wextra", "-Werror",
      "-o", join(libraries, "libneroxis_java.so"), LAUNCHER, "-ldl",
    ], { stdio: "inherit" });
    if (needsSharedCxx(prebuilt, runtime)) {
      copyFileSync(join(prebuilt, "sysroot", "usr", "lib", known.libraries, "libc++_shared.so"), join(libraries, "libc++_shared.so"));
    }

    const packed = join(assets, "neroxis-java", abi);
    const lines = [];
    for (const file of filesOf(runtime)) {
      const path = relative(runtime, file).split(sep).join("/");
      const bytes = readFileSync(file);
      mkdirSync(dirname(join(packed, path)), { recursive: true });
      writeFileSync(join(packed, path), bytes);
      lines.push(`${createHash("sha256").update(bytes).digest("hex")} ${bytes.length} ${path}`);
    }
    lines.sort((a, b) => (a.split(" ")[2] < b.split(" ")[2] ? -1 : 1));
    writeFileSync(join(packed, "runtime.sha256"), `${lines.join("\n")}\n`);
    say(`packed ${lines.length} files for ${abi}`);
    packedAbis.push(abi);
    packedVersion = version;
  }
  // Every ABI's runtime is built from the same source, so the notice needs one's legal/.
  const runtime = packedAbis.length > 0 ? join(assets, "neroxis-java", packedAbis[0]) : null;
  writeFileSync(shipped, JSON.stringify({ abis: packedAbis, version: packedVersion, runtime }));
}

// Whether a library of the runtime names the NDK's C++ library among those it needs.
function needsSharedCxx(prebuilt, runtime) {
  const readelf = join(prebuilt, "bin", process.platform === "win32" ? "llvm-readelf.exe" : "llvm-readelf");
  return filesOf(runtime).some(
    (file) => file.endsWith(".so") && execFileSync(readelf, ["--dynamic", file], { encoding: "utf8" }).includes("[libc++_shared.so]"),
  );
}

// The NDK's folder of prebuilt tools for this computer.
function hostTag() {
  const tags = { win32: "windows-x86_64", linux: "linux-x86_64", darwin: "darwin-x86_64" };
  const tag = tags[process.platform];
  if (!tag) throw new Error(`the NDK has no tools for ${process.platform}`);
  return tag;
}

// JAVA_VERSION of a runtime's `release` file, which must be 25: the generator is built for it.
function javaVersion(runtime) {
  const release = join(runtime, "release");
  if (!existsSync(release)) throw new Error(`${runtime} is no Java runtime: it has no release file`);
  const version = /^JAVA_VERSION="([^"]+)"/m.exec(readFileSync(release, "utf8"))?.[1];
  if (!version || version.split(".")[0] !== "25") {
    throw new Error(`${runtime} is Java ${version ?? "of no version"}, and the map generator needs 25`);
  }
  return version;
}

// e_machine of an ELF file, read from its header.
function elfMachine(path) {
  const header = readFileSync(path).subarray(0, 20);
  if (header.readUInt32BE(0) !== 0x7f454c46) throw new Error(`${path} is not an ELF file`);
  return header.readUInt16LE(18);
}

// Every file below `folder` but those left out, in a stable order.
function filesOf(folder, base = folder) {
  return readdirSync(folder).sort().flatMap((name) => {
    const path = join(folder, name);
    if (LEFT_OUT.has(relative(base, path))) return [];
    return statSync(path).isDirectory() ? filesOf(path, base) : [path];
  });
}

const { values } = parseArgs({
  options: {
    "jni-libs": { type: "string" },
    assets: { type: "string" },
    ndk: { type: "string" },
    abi: { type: "string", multiple: true },
    shipped: { type: "string" },
  },
});
if (!values["jni-libs"] || !values.assets || !values.ndk || !values.abi || !values.shipped) {
  console.error("Usage: node scripts/ensure-neroxis-android.mjs --jni-libs <dir> --assets <dir> --ndk <dir> --shipped <json> --abi <abi>...");
  process.exit(2);
}
try {
  prepare({ jniLibs: values["jni-libs"], assets: values.assets, ndk: values.ndk, abis: values.abi, shipped: values.shipped });
} catch (error) {
  console.error(`[neroxis-java] ${error.message}`);
  process.exit(1);
}
