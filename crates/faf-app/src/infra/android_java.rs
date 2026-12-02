//! The Java runtime the map generator runs on where the client is an Android app.
//!
//! A test build packs one (`scripts/ensure-neroxis-android.mjs`): its files are assets of
//! the APK, `assets/neroxis-java/<abi>/`, with `runtime.sha256` beside them, each file's
//! SHA-256, size and path. They are unpacked once into the map generator's folder, as
//! `java/<runtime>/`, named after the list's own SHA-256, and checked against the list as
//! they are written. Android runs an app's own programs only from its native library
//! folder, so the runtime's `java` is the launcher packed there (`libneroxis_java.so`),
//! which loads the unpacked runtime's libraries.

use std::ffi::OsString;
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use sha2::{Digest, Sha256};

/// The launcher, in the app's native library folder.
const LAUNCHER: &str = "libneroxis_java.so";
/// The list of the runtime's files, beside them in the APK.
const LIST: &str = "runtime.sha256";
/// Written last into an unpacked runtime: without it, the folder is no runtime.
const COMPLETE: &str = ".complete";

/// Why a generated map cannot be made in an app that packs no runtime.
pub(crate) const NOT_PACKED: &str =
    "this build of the app packs no Java runtime, which the map generator needs";

/// The runtime's `java`, the runtime, and where its libraries find theirs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AndroidJava {
    /// `libneroxis_java.so` in the app's native library folder.
    pub(crate) launcher: PathBuf,
    /// The unpacked runtime: the launcher's `JAVA_HOME`.
    pub(crate) home: PathBuf,
    /// The launcher's `LD_LIBRARY_PATH`: the runtime's `lib/server` and `lib`, and the
    /// native library folder, where the build puts `libc++_shared.so` for a runtime
    /// whose libraries need it. `lib/server` comes first: else the launcher's own code
    /// would set it so and start the launcher again.
    pub(crate) library_path: OsString,
}

impl AndroidJava {
    /// What the launcher needs in its environment.
    pub(crate) fn environment(&self) -> [(&'static str, OsString); 2] {
        [
            ("JAVA_HOME", self.home.clone().into_os_string()),
            ("LD_LIBRARY_PATH", self.library_path.clone()),
        ]
    }
}

/// The runtime this app packs, unpacked into `java_dir` and checked, from the APK and the
/// native library folder MainActivity passes (`FAF_APK_PATH`, `FAF_NATIVE_LIBRARY_DIR`).
///
/// Blocking: the first use after an install unpacks some 150 MB.
pub(crate) fn bundled(java_dir: &Path) -> Result<AndroidJava, String> {
    let variable = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| format!("the app passed no {name}"))
    };
    prepare(
        &variable("FAF_APK_PATH")?,
        &variable("FAF_NATIVE_LIBRARY_DIR")?,
        java_dir,
        abi(),
    )
}

/// The ABI folder of this build's code, as Android and the APK name it.
fn abi() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64-v8a"
    } else if cfg!(target_arch = "arm") {
        "armeabi-v7a"
    } else if cfg!(target_arch = "x86") {
        "x86"
    } else {
        "x86_64"
    }
}

/// One line of the runtime's list.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Packed {
    sha256: String,
    size: u64,
    path: String,
}

/// The runtime `apk` packs for `abi`, unpacked into a folder of its own below `java_dir`
/// unless it is there already.
fn prepare(apk: &Path, native: &Path, java_dir: &Path, abi: &str) -> Result<AndroidJava, String> {
    // One at a time: two generators starting together would unpack the same runtime twice.
    static UNPACKING: Mutex<()> = Mutex::new(());
    let _unpacking = UNPACKING.lock().unwrap_or_else(PoisonError::into_inner);

    let launcher = native.join(LAUNCHER);
    if !launcher.is_file() {
        return Err(NOT_PACKED.to_string());
    }
    let file = File::open(apk).map_err(|error| format!("could not open the app's APK: {error}"))?;
    let mut archive = zip::ZipArchive::new(BufReader::new(file))
        .map_err(|error| format!("could not read the app's APK: {error}"))?;
    let prefix = format!("assets/neroxis-java/{abi}/");
    let list = match archive.by_name(&format!("{prefix}{LIST}")) {
        Ok(mut entry) => {
            let mut text = String::new();
            entry
                .read_to_string(&mut text)
                .map_err(|error| format!("could not read the runtime's list: {error}"))?;
            text
        }
        Err(zip::result::ZipError::FileNotFound) => return Err(NOT_PACKED.to_string()),
        Err(error) => return Err(format!("could not read the runtime's list: {error}")),
    };
    let files = parse_list(&list)?;
    let runtime = format!("{:x}", Sha256::digest(list.as_bytes()))[..16].to_string();
    let home = java_dir.join(&runtime);
    let java = AndroidJava {
        launcher,
        library_path: library_path(&home, native),
        home: home.clone(),
    };
    if is_complete(&home, &files) {
        return Ok(java);
    }

    std::fs::create_dir_all(java_dir)
        .map_err(|error| format!("could not make the runtime's folder: {error}"))?;
    // Unpacked beside it and then moved into place, so that a runtime cut off half way
    // is never taken for one.
    let staging = java_dir.join(format!(".unpack-{:016x}", rand::random::<u64>()));
    if let Err(error) = unpack(&mut archive, &prefix, &files, &staging) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error);
    }
    // A folder of this name that failed the check above: its files are not the list's.
    if home.exists() {
        std::fs::remove_dir_all(&home)
            .map_err(|error| format!("could not clear the runtime's folder: {error}"))?;
    }
    std::fs::rename(&staging, &home)
        .map_err(|error| format!("could not put the runtime in place: {error}"))?;
    // Earlier builds' runtimes, and what an unpacking cut off left: nothing runs them now.
    if let Ok(entries) = std::fs::read_dir(java_dir) {
        for entry in entries.flatten() {
            if entry.file_name() != runtime.as_str() {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
    tracing::info!(
        runtime,
        files = files.len(),
        "unpacked the map generator's Java runtime"
    );
    Ok(java)
}

fn library_path(home: &Path, native: &Path) -> OsString {
    let mut path = home.join("lib").join("server").into_os_string();
    path.push(":");
    path.push(home.join("lib"));
    path.push(":");
    path.push(native);
    path
}

/// The runtime's list: `<sha256> <size> <path>` a line, each path relative and within.
fn parse_list(list: &str) -> Result<Vec<Packed>, String> {
    let files = list
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            let mut fields = line.splitn(3, ' ');
            let (Some(sha256), Some(size), Some(path)) =
                (fields.next(), fields.next(), fields.next())
            else {
                return Err(format!(
                    "the runtime's list has a line of another form: {line}"
                ));
            };
            let within = Path::new(path)
                .components()
                .all(|component| matches!(component, Component::Normal(_)));
            if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) || !within
            {
                return Err(format!(
                    "the runtime's list has a line of another form: {line}"
                ));
            }
            let size = size
                .parse()
                .map_err(|_| format!("the runtime's list has a line of another form: {line}"))?;
            Ok(Packed {
                sha256: sha256.to_ascii_lowercase(),
                size,
                path: path.to_string(),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    if files.is_empty() {
        return Err("the runtime's list is empty".to_string());
    }
    Ok(files)
}

/// Whether `home` is a runtime that was unpacked to its end, with each listed file there
/// and as long as listed. Its contents were checked as they were written.
fn is_complete(home: &Path, files: &[Packed]) -> bool {
    home.join(COMPLETE).is_file()
        && files.iter().all(|file| {
            std::fs::metadata(home.join(&file.path)).is_ok_and(|found| found.len() == file.size)
        })
}

/// Write each listed file from the APK into `staging`, checking it against the list.
fn unpack<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    prefix: &str,
    files: &[Packed],
    staging: &Path,
) -> Result<(), String> {
    let mut buffer = vec![0; 1 << 16];
    for file in files {
        let target = staging.join(&file.path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("could not unpack the runtime: {error}"))?;
        }
        let mut entry = archive
            .by_name(&format!("{prefix}{}", file.path))
            .map_err(|error| format!("the app's APK lacks the runtime's {}: {error}", file.path))?;
        let mut out = File::create(&target)
            .map_err(|error| format!("could not unpack the runtime: {error}"))?;
        let mut hasher = Sha256::new();
        let mut written = 0_u64;
        loop {
            let read = entry
                .read(&mut buffer)
                .map_err(|error| format!("could not read the runtime's {}: {error}", file.path))?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
            out.write_all(&buffer[..read])
                .map_err(|error| format!("could not unpack the runtime: {error}"))?;
            written += read as u64;
        }
        if written != file.size || format!("{:x}", hasher.finalize()) != file.sha256 {
            return Err(format!(
                "the runtime's {} in the app's APK is not the file its list names",
                file.path
            ));
        }
    }
    File::create(staging.join(COMPLETE))
        .map_err(|error| format!("could not unpack the runtime: {error}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An APK with a runtime of `files` for x86_64, its list made from them unless `list`.
    fn apk(dir: &Path, files: &[(&str, &[u8])], list: Option<String>) -> PathBuf {
        let path = dir.join("base.apk");
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        let made = files
            .iter()
            .map(|(name, bytes)| format!("{:x} {} {name}\n", Sha256::digest(bytes), bytes.len()))
            .collect::<String>();
        zip.start_file("assets/neroxis-java/x86_64/runtime.sha256", options)
            .unwrap();
        zip.write_all(list.unwrap_or(made).as_bytes()).unwrap();
        for (name, bytes) in files {
            zip.start_file(format!("assets/neroxis-java/x86_64/{name}"), options)
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    fn native(dir: &Path) -> PathBuf {
        let native = dir.join("lib");
        std::fs::create_dir_all(&native).unwrap();
        std::fs::write(native.join(LAUNCHER), b"\x7fELF").unwrap();
        native
    }

    const RUNTIME: &[(&str, &[u8])] = &[
        ("release", b"JAVA_VERSION=\"25.0.5\"\n"),
        ("lib/libjli.so", b"jli"),
        ("lib/server/libjvm.so", b"jvm"),
    ];

    #[test]
    fn a_runtime_is_unpacked_once_and_found_again() {
        let dir = tempfile::tempdir().unwrap();
        let apk = apk(dir.path(), RUNTIME, None);
        let native = native(dir.path());
        let java_dir = dir.path().join("java");
        let java = prepare(&apk, &native, &java_dir, "x86_64").unwrap();
        assert_eq!(java.launcher, native.join(LAUNCHER));
        assert_eq!(
            std::fs::read(java.home.join("lib/server/libjvm.so")).unwrap(),
            b"jvm"
        );
        let expected_path = format!(
            "{}:{}:{}",
            java.home.join("lib").join("server").display(),
            java.home.join("lib").display(),
            native.display()
        );
        assert_eq!(java.library_path, OsString::from(expected_path));

        // Found again, not unpacked again: a file changed in place stays as it is.
        std::fs::write(java.home.join("lib/libjli.so"), b"JLI").unwrap();
        assert_eq!(prepare(&apk, &native, &java_dir, "x86_64").unwrap(), java);
        assert_eq!(
            std::fs::read(java.home.join("lib/libjli.so")).unwrap(),
            b"JLI"
        );

        // A file gone or cut short: unpacked anew.
        std::fs::write(java.home.join("lib/libjli.so"), b"j").unwrap();
        prepare(&apk, &native, &java_dir, "x86_64").unwrap();
        assert_eq!(
            std::fs::read(java.home.join("lib/libjli.so")).unwrap(),
            b"jli"
        );
    }

    #[test]
    fn another_build_s_runtime_replaces_the_one_before() {
        let dir = tempfile::tempdir().unwrap();
        let native = native(dir.path());
        let java_dir = dir.path().join("java");
        let first = prepare(
            &apk(dir.path(), RUNTIME, None),
            &native,
            &java_dir,
            "x86_64",
        )
        .unwrap();
        let newer: &[(&str, &[u8])] = &[
            ("release", b"JAVA_VERSION=\"25.0.6\"\n"),
            ("lib/libjli.so", b"jli2"),
        ];
        let second = prepare(&apk(dir.path(), newer, None), &native, &java_dir, "x86_64").unwrap();
        assert_ne!(first.home, second.home);
        assert!(!first.home.exists(), "the earlier runtime is removed");
        assert_eq!(std::fs::read_dir(&java_dir).unwrap().count(), 1);
    }

    #[test]
    fn a_file_that_is_not_the_listed_one_is_refused_and_nothing_stays() {
        let dir = tempfile::tempdir().unwrap();
        let list = format!("{:x} 3 lib/libjli.so\n", Sha256::digest(b"JLI"));
        let apk = apk(dir.path(), &[("lib/libjli.so", b"jli")], Some(list));
        let java_dir = dir.path().join("java");
        let error = prepare(&apk, &native(dir.path()), &java_dir, "x86_64").unwrap_err();
        assert!(error.contains("not the file its list names"), "{error}");
        assert_eq!(
            std::fs::read_dir(&java_dir).unwrap().count(),
            0,
            "no folder is left"
        );
    }

    #[test]
    fn an_app_without_a_runtime_or_launcher_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let apk = apk(dir.path(), RUNTIME, None);
        let no_launcher = dir.path().join("empty");
        std::fs::create_dir_all(&no_launcher).unwrap();
        assert_eq!(
            prepare(&apk, &no_launcher, &dir.path().join("java"), "x86_64").unwrap_err(),
            NOT_PACKED
        );
        assert_eq!(
            prepare(
                &apk,
                &native(dir.path()),
                &dir.path().join("java"),
                "arm64-v8a"
            )
            .unwrap_err(),
            NOT_PACKED,
            "an APK with another ABI's runtime alone has none for this one"
        );
    }

    #[test]
    fn a_list_line_that_leaves_the_runtime_or_is_malformed_is_refused() {
        let hash = "a".repeat(64);
        for line in [
            format!("{hash} 1 ../escape"),
            format!("{hash} 1 /absolute"),
            format!("{hash} x lib/a"),
            "short 1 lib/a".to_string(),
            format!("{hash} 1"),
        ] {
            assert!(parse_list(&line).is_err(), "{line}");
        }
        assert!(parse_list("").is_err());
        assert_eq!(
            parse_list(&format!("{hash} 7 lib/server/libjvm.so\n")).unwrap(),
            vec![Packed {
                sha256: hash,
                size: 7,
                path: "lib/server/libjvm.so".into()
            }]
        );
    }
}
