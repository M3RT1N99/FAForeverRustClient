#!/usr/bin/env bash
# Builds the Java runtime the map generator runs on in the Android app from source:
# OpenJDK's jdk25u at jdk-25.0.5.1-ga with Termux's Android patches (termux-packages
# 1aff0f70, packages/openjdk-25) and ours (patches/), cross-compiled with NDK r29 for
# Android 9 (API 28) and jlinked to the six modules the generator needs.
#
# Usage: build-runtime.sh <downloads> <work> <out> <abi>...
#   <downloads>  a folder that holds the pinned files below, in any of its subfolders
#   <work>       where they are unpacked and built, on a Linux file system: about 20 GB
#   <out>        gets <abi>/ for each ABI, the folder NEROXIS_ANDROID_RUNTIMES names, and
#                neroxis-java-source.tar.xz: this script, the patches and SOURCE.txt
#   <abi>        x86_64 or arm64-v8a
#
# It runs on Linux x86_64 and needs bash, tar, xz, unzip, patch, make, autoconf,
# dpkg-deb, zip, file and the host's clang (the build JDK, the host's copy of the JDK that
# the cross build makes to run jlink with). A run again after a failed one keeps what is
# unpacked and built; new pins or patches start the source again.
set -euo pipefail

# The pinned downloads, by file name, with where they come from and their checksum.
JDK_TAG=jdk-25.0.5.1-ga
JDK_URL=https://github.com/openjdk/jdk25u/archive/refs/tags/$JDK_TAG.tar.gz
JDK_SHA256=b4a28f325bc5f38f87c13489a5825613bba78a0e55ebe4202a993e982c62922e # Termux's pin
BOOT_JDK_URL=https://download.java.net/java/GA/jdk25/bd75d5f9689641da8e1daabeccb5528b/36/GPL/openjdk-25_linux-x64_bin.tar.gz
BOOT_JDK_SHA256=59cdcaf255add4721de38eb411d4ecfe779356b61fb671aee63c7dec78054c2b # Termux's pin
NDK_URL=https://dl.google.com/android/repository/android-ndk-r29-linux.zip
NDK_SHA1=87e2bb7e9be5d6a1c6cdf5ec40dd4e0c6d07c30b # Google's (repository2-3.xml)
TERMUX_URL=https://github.com/termux/termux-packages/tree/1aff0f705e7af17636f90fba33b0e30d6f1acd50/packages/openjdk-25
# Termux's patches that are applied, in their order, by their git blob ids at that commit.
# Left out: 0011 (Termux's bin/java when the program is app_process; ours is the
# launcher), 0014 (links libfontmanager to libawt_xawt, which a headless build has not:
# ours links libawt_headless), 0023 and 0033 (Termux's prefix in paths), 0036 (libiconv,
# which bionic has from API 28) and tmpdir-path-length.diff (the length of Termux's prefix).
TERMUX_PATCHES='
31ed09fa227920abc8c635230afadd87a540d5be 0001-libinet-include-netinet-in.h-for-android-builds.patch
303c3781085b4adba1ed234448e370d245e025e6 0002-os_linux-add-android-checks-and-fixes.patch
a67c884cfc65f5b7ff9ebab2239a5a529a53ab3d 0003-Define-sys-gettid-on-arm-and-aarch64.patch
302adaa8ec0d53491b4155fa6b3cde3faf27a915 0004-Disable-posix-print-uptime-overridden-by-linux.patch
88a92d168d3ebf4eb8751e2aedd03c9e6602b1b5 0005-android-prevent-build-of-libsa.patch
d2bf9f8bc690676ae058ee6d23b9cb751942b3d5 0006-aarch64_get_thread_helper-Thread-current.patch
d47aa53dfea4ed3f2ce708660fea5f9e993ca015 0007-Remove-aarch64_get_thread_helper.patch
6b195c5b266bd9f1301c6d84eed5a1818f2b7be9 0008-Use-Android-s-strerror_r.patch
d4b1c5ee6d7480bf6f54b6312d3cdea9ef98f4c9 0009-Add-CXXFLAGS_JDKLIB-to-CXXFLAGS.patch
bc1f20fff5db894844e5ee74c995012fd2934bc7 0010-Use-ASCII-codeset-on-android.patch
b768de5316a0b1c07eb874852ffb82c43c800a4c 0012-arm-cast-address-to-char-when-clearing-cache.patch
ff6c6d2cdc4a874728c0271a92ab65f147f90a23 0013-Don-t-run-fpu_control-related-functions-on-Android.patch
dcac9ba8c78c437b75a9af27e9c4c6bd7f78985a 0015-Try-to-get-libjvm.so-path-from-proc-self-maps-on-and.patch
9eba9f2772d1d61f3f887ef25b9d12cfaf29ab35 0016-Warn-instead-of-exiting-if-getcpu-2-is-unsupported.patch
03f93abaa874f72754875b7b036f93dffb3ef54d 0017-Remove-pre-UAL-aliases.patch
d5249b8fbf6b80f904e22923c0687c5c641d2425 0018-arm-fix-assembly-in-os_linux_arm.cpp.patch
5fdce14792f2a84931d4640f939ce38d73644581 0019-Add-workaround-for-tagged-pointers-on-Android-12.patch
33fdc478e3ae78163e4ce58e713a758e9f597690 0020-x86-always-compile-with-PIC.patch
f5b99865da822cfe30597e627fed755c828a0b9d 0021-Fix-StackOverflowError-on-ARM.patch
5fdbd59d2269dacc8b7edf66998d16c608488701 0022-android-dlvsym-is-available-if-ANDROID_API-24.patch
39dfa3d1b0935c5934601b677480fb101f370008 0024-elfFile.hpp-no-need-to-define-ELF-32-64-_ST_TYPE-on-.patch
fb41cc111cff3601b2284c8fe706a2b95ed78138 0025-os-linux-add-getloadavg-implementation-for-android.patch
fde1671a09bc10b0b89066671ecce3b31143a0a0 0026-libjava-change-return-type-of-strerror_r.patch
ef21584297b415a2af423aafa958b108d0c97807 0027-make-cflags-handle-arm-like-other-arches.patch
e4b41af6a2eed0519f8a34c54ebecd344d64ce20 0028-Fix-bugs-in-File.getCanonicalPath.patch
028af626cc2fe69c9b8386cf13474ca6e7d7fd1f 0029-version-script-remove-local-symbols.patch
ae085c312a42d8afdaad456882319f8d99004936 0030-make-autoconf-define-ARM-for-arm-build-with-clang.patch
8d48d7471765db2e323882196ccce8e69e1aefc9 0031-hotspot-os_linux-do-not-use-dlinfo-and-RTLD_DI_LINKM.patch
e8e24a001ad590e2146ff8892051cd2e68d532e3 0032-OUTTREE-bionic-type-redef-fix.patch
2178ab3694e724e0b3367d69560fb522ef2dfd96 0034-Do-not-disable-new-dtags.patch
48eaf434fcf9420456acc29f559166a148cbcf8d 0035-disable-statx-syscall.patch
2a9491aa59e6840dde712d4a790d5578c977f205 0037-android-skip-proc-ipv6-check.patch
'
# The headers of CUPS and fontconfig, Ubuntu 24.04's (archive.ubuntu.com, noble-updates
# and noble), which the JDK compiles against: it loads both at run time where they are,
# and Android has neither. Only their headers are used, so no Linux header comes along.
HEADER_DEBS='
f2c4a43590f2784ac05dadb8522b6cd47c33f7ba0eba258661897ccf53dcb093 libcups2-dev_2.4.7-1.2ubuntu7.14_amd64.deb
15104f65288320c16f9040324d7a6e49ed4e08a16cd99d28d71c1e1239b47edc libcupsimage2-dev_2.4.7-1.2ubuntu7.14_amd64.deb
7948f3037b39d8bc751dc6104ff490c2d2f1b145d2969227ba591ceb917f9f05 libfontconfig-dev_2.15.0-1.1ubuntu2_amd64.deb
'
API=28
# The modules whose jlinked runtime made the desktop's maps in P1's pilot.
MODULES=java.base,java.desktop,java.prefs,java.sql,java.logging,java.xml
HOST_CC=clang-18
HOST_CXX=clang++-18

here=$(cd "$(dirname "$0")" && pwd)
die() { echo "build-runtime: $*" >&2; exit 1; }
say() { echo "[build-runtime] $*"; }

[ $# -ge 4 ] || die "usage: $0 <downloads> <work> <out> <abi>..."
downloads=$(cd "$1" && pwd)
mkdir -p "$2" "$3"
work=$(cd "$2" && pwd)
out=$(cd "$3" && pwd)
shift 3
abis=("$@")
for abi in "${abis[@]}"; do
  case "$abi" in x86_64 | arm64-v8a) ;; *) die "unknown ABI $abi: x86_64 or arm64-v8a" ;; esac
done
for tool in tar xz unzip patch make autoconf dpkg-deb zip file sha1sum sha256sum "$HOST_CC" "$HOST_CXX"; do
  command -v "$tool" > /dev/null || die "$tool is missing"
done

# The one file of that name below the downloads folder.
pinned() {
  local hits
  hits=$(find "$downloads" -type f -name "$1")
  [ -n "$hits" ] && [ "$(printf '%s\n' "$hits" | wc -l)" -eq 1 ] || die "$downloads needs exactly one $1"
  printf '%s\n' "$hits"
}
# Dies unless the file's checksum is the pin.
check() { # <sha1|sha256|blob> <file> <pin>
  local got
  case "$1" in
    # The id git gives the file's content: the SHA-1 of "blob <size>\0" and the content.
    blob) got=$({ printf 'blob %d\0' "$(stat -c %s "$2")"; cat "$2"; } | sha1sum | cut -d' ' -f1) ;;
    *) got=$("$1sum" "$2" | cut -d' ' -f1) ;;
  esac
  [ "$got" = "$3" ] || die "$2 is not the pinned file: its $1 is $got, not $3"
}
# Runs the rest of the line unless the stamp holds the key already; then writes it.
stamped() { # <stamp> <key> <command>...
  local stamp=$work/stamps/$1 key=$2
  shift 2
  [ "$(cat "$stamp" 2> /dev/null)" = "$key" ] && return 0
  rm -f "$stamp"
  "$@"
  mkdir -p "$work/stamps"
  printf '%s\n' "$key" > "$stamp"
}

say "checking the pinned files in $downloads"
jdk_tarball=$(pinned "$JDK_TAG.tar.gz")
check sha256 "$jdk_tarball" "$JDK_SHA256"
boot_jdk_tarball=$(pinned "${BOOT_JDK_URL##*/}")
check sha256 "$boot_jdk_tarball" "$BOOT_JDK_SHA256"
ndk_zip=$(pinned "${NDK_URL##*/}")
check sha1 "$ndk_zip" "$NDK_SHA1"
patches=()
while read -r blob name; do
  [ -n "$name" ] || continue
  file=$(pinned "$name")
  check blob "$file" "$blob"
  patches+=("$file")
done <<< "$TERMUX_PATCHES"
debs=()
while read -r sha name; do
  [ -n "$name" ] || continue
  file=$(pinned "$name")
  check sha256 "$file" "$sha"
  debs+=("$file")
done <<< "$HEADER_DEBS"
ours=("$here"/patches/*.patch)

unpack_ndk() {
  rm -rf "$work/ndk"
  mkdir -p "$work/ndk"
  unzip -q "$ndk_zip" -d "$work/ndk"
}
unpack_boot_jdk() {
  rm -rf "$work/boot-jdk"
  mkdir -p "$work/boot-jdk"
  tar -xzf "$boot_jdk_tarball" --strip-components=1 -C "$work/boot-jdk"
}
unpack_headers() {
  rm -rf "$work/headers"
  mkdir -p "$work/headers"
  local deb
  for deb in "${debs[@]}"; do dpkg-deb -x "$deb" "$work/headers"; done
}
unpack_source() {
  rm -rf "$work/jdk"
  mkdir -p "$work/jdk"
  tar -xzf "$jdk_tarball" --strip-components=1 -C "$work/jdk"
  local p
  for p in "${patches[@]}" "${ours[@]}"; do
    say "applying $(basename "$p")"
    patch --batch --forward --silent -p1 -d "$work/jdk" < "$p" || die "$(basename "$p") does not apply"
  done
}
say "unpacking"
stamped ndk "$NDK_SHA1" unpack_ndk
stamped boot-jdk "$BOOT_JDK_SHA256" unpack_boot_jdk
stamped headers "$(printf '%s' "$HEADER_DEBS" | sha256sum | cut -d' ' -f1)" unpack_headers
source_key=$( (echo "$JDK_SHA256"; echo "$TERMUX_PATCHES"; sha256sum "${ours[@]}" | cut -d' ' -f1) | sha256sum | cut -d' ' -f1)
stamped source "$source_key" unpack_source

ndk_bin=$(echo "$work"/ndk/android-ndk-*/toolchains/llvm/prebuilt/linux-x86_64/bin)
[ -x "$ndk_bin/clang" ] || die "the NDK has no clang in $ndk_bin"
# The JDK links -lpthread and -lrt on Linux. bionic's libc has both, and the NDK no
# libraries of those names: empty archives answer the linker, as Termux's toolchain does.
mkdir -p "$work/link-shims"
for lib in pthread rt; do printf '!<arch>\n' > "$work/link-shims/lib$lib.a"; done
# No fused multiply-add in the native code where the C source does not ask for one: as
# on the desktop's x86_64, where the compilers make none.
flags="-D__ANDROID__=1 -DLE_STANDALONE -ffp-contract=off"

build_abi() {
  local abi=$1 target
  case "$abi" in
    x86_64) target=x86_64-linux-android ;;
    arm64-v8a) target=aarch64-linux-android ;;
  esac
  local conf=android-$abi
  local build=$work/jdk/build/$conf
  local args=(
    --with-conf-name="$conf"
    # Linux, also in WSL, where configure would otherwise build for Windows.
    --build=x86_64-pc-linux-gnu
    --openjdk-target="$target"
    --with-toolchain-type=clang
    --with-boot-jdk="$work/boot-jdk"
    --with-jvm-variants=server
    --with-debug-level=release
    --with-native-debug-symbols=none
    --enable-headless-only
    --disable-precompiled-headers
    --disable-warnings-as-errors
    --enable-option-checking=fatal
    --with-version-pre=
    --with-version-opt=
    # The source's own date in the build, not today's: a build again makes the same files.
    --with-source-date=version
    --with-freetype=bundled
    --with-zlib=bundled
    --with-libjpeg=bundled
    --with-giflib=bundled
    --with-libpng=bundled
    --with-lcms=bundled
    --with-cups-include="$work/headers/usr/include"
    --with-fontconfig-include="$work/headers/usr/include"
    --with-extra-cflags="$flags"
    --with-extra-cxxflags="$flags"
    --with-extra-ldflags="-L$work/link-shims"
    CC="$ndk_bin/$target$API-clang"
    CXX="$ndk_bin/$target$API-clang++"
    AR="$ndk_bin/llvm-ar"
    NM="$ndk_bin/llvm-nm"
    OBJCOPY="$ndk_bin/llvm-objcopy"
    OBJDUMP="$ndk_bin/llvm-objdump"
    STRIP="$ndk_bin/llvm-strip"
    CXXFILT="$ndk_bin/llvm-cxxfilt"
    BUILD_CC="$HOST_CC"
    BUILD_CXX="$HOST_CXX"
    BUILD_AR="$ndk_bin/llvm-ar"
    BUILD_NM="$ndk_bin/llvm-nm"
    BUILD_OBJCOPY="$ndk_bin/llvm-objcopy"
    BUILD_STRIP="$ndk_bin/llvm-strip"
  )
  mkdir -p "$work/logs"
  local log=$work/logs/$abi
  if [ "$(cat "$build/configured-with" 2> /dev/null)" != "${args[*]}" ]; then
    say "$abi: configure (log $log-configure.log)"
    (cd "$work/jdk" && bash configure "${args[@]}") > "$log-configure.log" 2>&1 ||
      { tail -30 "$log-configure.log"; die "$abi: configure failed"; }
    printf '%s\n' "${args[*]}" > "$build/configured-with"
  fi
  say "$abi: make images (log $log-make.log)"
  make -C "$build" images > "$log-make.log" 2>&1 || { grep -E "error|Error" "$log-make.log" | tail -30; die "$abi: make failed"; }

  say "$abi: jlink $MODULES"
  local runtime=$work/runtime/$abi
  rm -rf "$runtime"
  mkdir -p "$work/runtime"
  # The classes' debug attributes only: the libraries are built without debug symbols, and
  # --strip-debug would also run the host's objcopy over them, which knows no other ABI.
  "$build/buildjdk/jdk/bin/jlink" --module-path "$build/images/jdk/jmods" --add-modules "$MODULES" \
    --strip-java-debug-attributes --no-header-files --no-man-pages --output "$runtime"
  # The debug sections that the assembly and the NDK's own libraries bring along, with the
  # NDK's strip; the symbol tables stay, for the names in a crash's backtrace.
  find "$runtime/bin" "$runtime/lib" -type f \( -name '*.so' -o -perm -u+x \) \
    -exec "$ndk_bin/llvm-strip" --strip-debug {} +
  write_source "$runtime/SOURCE.txt" "$abi" "${args[*]}"
  # jlink links the legal notices that modules share; the copy has the files themselves,
  # which every file system and the APK's assets keep.
  rm -rf "$out/$abi.new"
  cp -rL "$runtime" "$out/$abi.new"
  rm -rf "$out/$abi"
  mv "$out/$abi.new" "$out/$abi"
  say "$abi: $out/$abi, $(du -sh "$out/$abi" | cut -f1), $(file -b "$out/$abi/lib/server/libjvm.so" | cut -d, -f1-2)"
}

# What the runtime is built from, and how, for its SOURCE.txt and the source bundle.
write_source() { # <file> [<abi> <configure arguments>]
  {
    echo "The Java runtime the FAF Rust client's Android app runs the map generator on."
    echo
    echo "OpenJDK $JDK_TAG, GPL-2.0 with the Classpath Exception (legal/ names every"
    echo "part's license), built from source by scripts/android-java/build-runtime.sh:"
    echo
    echo "- source: $JDK_URL"
    echo "  sha256 $JDK_SHA256"
    echo "- Termux's Android patches, $TERMUX_URL,"
    echo "  under the license of the package they patch (termux-packages' LICENSE.md):"
    printf '%s\n' "$TERMUX_PATCHES" | sed '/^$/d; s/^\([0-9a-f]*\) \(.*\)/  \2 (git blob \1)/'
    echo "- ours, in scripts/android-java/patches:"
    local p
    for p in "${ours[@]}"; do echo "  $(basename "$p") (sha256 $(sha256sum "$p" | cut -d' ' -f1))"; done
    echo "- compiled with $NDK_URL (sha1 $NDK_SHA1), $("$ndk_bin/clang" --version | head -1),"
    echo "  for Android API $API; the boot JDK $BOOT_JDK_URL (sha256 $BOOT_JDK_SHA256);"
    echo "  the headers of CUPS and fontconfig from Ubuntu 24.04:"
    printf '%s\n' "$HEADER_DEBS" | sed '/^$/d; s/^\([0-9a-f]*\) \(.*\)/  \2 (sha256 \1)/'
    echo "- jlink: --add-modules $MODULES --strip-java-debug-attributes --no-header-files --no-man-pages,"
    echo "  then llvm-strip --strip-debug on its libraries and programs"
    if [ $# -ge 3 ]; then
      echo
      echo "$2, configured with:"
      echo "$3" | sed 's#'"$work"'#<work>#g' | tr ' ' '\n' | sed 's/^/  /'
    fi
  } > "$1"
}

for abi in "${abis[@]}"; do build_abi "$abi"; done

say "source bundle"
bundle=$work/bundle
rm -rf "$bundle"
mkdir -p "$bundle/neroxis-java/patches" "$bundle/neroxis-java/termux-openjdk-25"
cp "$0" "$bundle/neroxis-java/"
cp "${ours[@]}" "$bundle/neroxis-java/patches/"
cp "${patches[@]}" "$(pinned build.sh)" "$bundle/neroxis-java/termux-openjdk-25/"
write_source "$bundle/neroxis-java/SOURCE.txt"
tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -C "$bundle" -cJf "$out/neroxis-java-source.tar.xz" neroxis-java
say "done: $out"
