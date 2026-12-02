//! A check of the map generator on this device against the files the desktop made.
//!
//! Its corpus is a list of generated maps, each with the SHA-256 and path of every file
//! the desktop made of it. Each map is made by name, as the client makes a replay's map,
//! and each of its files compared with the desktop's: a map whose files all match is the
//! map the desktop players had, and a replay on it plays as theirs. The Android test
//! builds that pack a Java runtime run it from Settings (the shell's
//! `android::map_check`), and its results leave the device in an export of their own.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use faf_domain::state::GeneratorStatus;
use sha2::{Digest, Sha256};

use crate::infra::map_generator::{KILLED_REASON, OUT_OF_MEMORY_REASON};
use crate::ports::{GeneratorUpdate, MapGeneratorPort};

/// One map of the corpus: its name, and its files' SHA-256 by their paths in its folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorpusMap {
    pub name: String,
    pub files: BTreeMap<String, String>,
    /// It has civilians, whose bases the generator places in a race of two of its
    /// steps (`android_jvm_options` in [`crate::infra::map_generator`]).
    pub civilians: bool,
}

/// The corpus: a map's name on a line of its own, `civilians` after it for a map that
/// has them, then each of its files as `  <sha256>  <path>`. Lines starting with `#` say
/// what it is.
pub fn parse_corpus(text: &str) -> Result<Vec<CorpusMap>, String> {
    let mut maps: Vec<CorpusMap> = Vec::new();
    for line in text
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        if let Some(file) = line.strip_prefix("  ") {
            let (Some(map), Some((sha256, path))) = (maps.last_mut(), file.split_once("  ")) else {
                return Err(format!("the corpus has a file of no map: {line}"));
            };
            if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err(format!("the corpus has a line of another form: {line}"));
            }
            map.files
                .insert(path.to_string(), sha256.to_ascii_lowercase());
        } else {
            let (name, civilians) = match line.split_once(' ') {
                None => (line, false),
                Some((name, "civilians")) => (name, true),
                Some(_) => {
                    return Err(format!("the corpus has a map line of another form: {line}"))
                }
            };
            maps.push(CorpusMap {
                name: name.to_string(),
                files: BTreeMap::new(),
                civilians,
            });
        }
    }
    if let Some(empty) = maps.iter().find(|map| map.files.is_empty()) {
        return Err(format!("the corpus has no files for {}", empty.name));
    }
    Ok(maps)
}

/// What became of one map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Every file is the desktop's, and there is no other.
    Same,
    /// A file differs, is missing or is one the desktop did not make.
    Differs,
    /// The device had too little memory for it: the generator's reason.
    Memory(String),
    /// The generator failed for another reason: its reason.
    Failed(String),
    /// The check was stopped while the map was being made.
    Stopped,
}

/// How one file compares with the desktop's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileVerdict {
    Same,
    Differs,
    /// The desktop made it, the device did not.
    Missing,
    /// The device made it, the desktop did not.
    Extra,
}

impl FileVerdict {
    fn word(self) -> &'static str {
        match self {
            FileVerdict::Same => "same",
            FileVerdict::Differs => "DIFFERS",
            FileVerdict::Missing => "MISSING",
            FileVerdict::Extra => "EXTRA",
        }
    }
}

/// One map's result.
#[derive(Debug, Clone, PartialEq)]
pub struct MapResult {
    pub name: String,
    pub verdict: Verdict,
    pub seconds: f64,
    /// Each file's verdict, by path; empty when no map was made.
    pub files: Vec<(String, FileVerdict)>,
    /// The device's SHA-256 of each file it made, by path.
    pub device: BTreeMap<String, String>,
}

/// Make `name` with `generator`, to the end of its run: `Err` with why it made none.
pub async fn make_named(generator: &dyn MapGeneratorPort, name: &str) -> Result<(), Verdict> {
    let mut updates = generator.generate_named(name.to_string()).await;
    let mut end = Err(Verdict::Failed(
        "the generator ended without a word".to_string(),
    ));
    while let Some(GeneratorUpdate::Status(status)) = updates.recv().await {
        end = match status {
            GeneratorStatus::Generated { .. } => Ok(()),
            GeneratorStatus::Cancelled => Err(Verdict::Stopped),
            GeneratorStatus::Failed { reason } => Err(
                if reason.starts_with(OUT_OF_MEMORY_REASON) || reason.starts_with(KILLED_REASON) {
                    Verdict::Memory(reason)
                } else {
                    Verdict::Failed(reason)
                },
            ),
            _ => continue,
        };
    }
    end
}

/// The result of a map the generator made into `folder`, its files against the corpus's.
/// Blocking: it reads every file.
pub fn compare(map: &CorpusMap, folder: &Path, seconds: f64) -> MapResult {
    let device = match hash_folder(folder) {
        Ok(device) => device,
        Err(reason) => return failed(map, Verdict::Failed(reason), seconds),
    };
    let mut files: Vec<(String, FileVerdict)> = map
        .files
        .iter()
        .map(|(path, sha256)| {
            let verdict = match device.get(path) {
                Some(found) if found == sha256 => FileVerdict::Same,
                Some(_) => FileVerdict::Differs,
                None => FileVerdict::Missing,
            };
            (path.clone(), verdict)
        })
        .collect();
    files.extend(
        device
            .keys()
            .filter(|path| !map.files.contains_key(*path))
            .map(|path| (path.clone(), FileVerdict::Extra)),
    );
    let verdict = if files
        .iter()
        .all(|(_, verdict)| *verdict == FileVerdict::Same)
    {
        Verdict::Same
    } else {
        Verdict::Differs
    };
    MapResult {
        name: map.name.clone(),
        verdict,
        seconds,
        files,
        device,
    }
}

/// The result of a map that was not made.
pub fn failed(map: &CorpusMap, verdict: Verdict, seconds: f64) -> MapResult {
    MapResult {
        name: map.name.clone(),
        verdict,
        seconds,
        files: Vec::new(),
        device: BTreeMap::new(),
    }
}

/// The CPUs a list of the kernel's names, such as `0-3,6-7`
/// (`/sys/devices/system/cpu/online`).
pub fn cpu_count(list: &str) -> Option<usize> {
    list.trim().split(',').try_fold(0, |count, range| {
        let (first, last) = range.split_once('-').unwrap_or((range, range));
        let (first, last): (usize, usize) = (first.parse().ok()?, last.parse().ok()?);
        Some(count + last.checked_sub(first)? + 1)
    })
}

/// The lines of the probe of a Java runtime's arithmetic (scripts/android-java/
/// MathProbe.java), each with `SAME` or `DIFFERS` against `desktop`'s line of its tier
/// and function; its `jvm` lines, and those that are none, as they are.
pub fn compare_math(lines: &[String], desktop: &str) -> Vec<String> {
    // "math <tier> <Class.function>" to the rest of its line.
    let key = |line: &str| -> Option<(String, String)> {
        let mut words = line.splitn(4, ' ');
        let (math, tier, function, rest) =
            (words.next()?, words.next()?, words.next()?, words.next()?);
        (math == "math" && function.contains('.'))
            .then(|| (format!("{tier} {function}"), rest.to_string()))
    };
    let desktop: BTreeMap<String, String> = desktop.lines().filter_map(key).collect();
    lines
        .iter()
        .map(|line| match key(line) {
            Some((name, rest)) => match desktop.get(&name) {
                Some(theirs) if *theirs == rest => format!("{line} SAME"),
                Some(theirs) => format!("{line} DIFFERS (the desktop's: {theirs})"),
                None => format!("{line} (the desktop has no line for it)"),
            },
            None => line.clone(),
        })
        .collect()
}

/// The SHA-256 of a file, as lowercase hex. Blocking: it reads the file.
pub fn file_sha256(path: &Path) -> Result<String, String> {
    sha256_of(path, &mut vec![0; 1 << 16])
}

fn sha256_of(path: &Path, buffer: &mut [u8]) -> Result<String, String> {
    let mut file =
        File::open(path).map_err(|error| format!("could not read {}: {error}", path.display()))?;
    let mut hasher = Sha256::new();
    loop {
        let read = file
            .read(buffer)
            .map_err(|error| format!("could not read {}: {error}", path.display()))?;
        if read == 0 {
            return Ok(format!("{:x}", hasher.finalize()));
        }
        hasher.update(&buffer[..read]);
    }
}

/// The SHA-256 of each file below `folder`, by its path there with `/` between folders.
fn hash_folder(folder: &Path) -> Result<BTreeMap<String, String>, String> {
    let mut found = BTreeMap::new();
    let mut pending = vec![folder.to_path_buf()];
    let mut buffer = vec![0; 1 << 16];
    while let Some(directory) = pending.pop() {
        let entries = std::fs::read_dir(&directory)
            .map_err(|error| format!("could not read the map's folder: {error}"))?;
        for entry in entries {
            let path = entry
                .map_err(|error| format!("could not read the map's folder: {error}"))?
                .path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            let sha256 = sha256_of(&path, &mut buffer)?;
            let relative = path
                .strip_prefix(folder)
                .map_err(|_| "a file outside the map's folder".to_string())?
                .components()
                .map(|component| component.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            found.insert(relative, sha256);
        }
    }
    Ok(found)
}

/// The counts of a list of results, for the page and the report's last line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    pub same: u32,
    pub differ: u32,
    pub memory: u32,
    pub failed: u32,
}

impl Tally {
    pub fn of(results: &[MapResult]) -> Self {
        let mut tally = Tally::default();
        for result in results {
            match result.verdict {
                Verdict::Same => tally.same += 1,
                Verdict::Differs => tally.differ += 1,
                Verdict::Memory(_) => tally.memory += 1,
                Verdict::Failed(_) | Verdict::Stopped => tally.failed += 1,
            }
        }
        tally
    }
}

/// The results as text: `header`, then a line for each map and one for each of its
/// files, and the counts.
pub fn report(header: &str, results: &[MapResult], total: usize) -> String {
    let mut text = format!("{}\n\n", header.trim_end());
    for result in results {
        let verdict = match &result.verdict {
            Verdict::Same => "SAME".to_string(),
            Verdict::Differs => "DIFFERS".to_string(),
            Verdict::Memory(reason) => format!("MEMORY ({reason})"),
            Verdict::Failed(reason) => format!("FAILED ({reason})"),
            Verdict::Stopped => "STOPPED".to_string(),
        };
        text.push_str(&format!(
            "{verdict} {} {:.1}s\n",
            result.name, result.seconds
        ));
        for (path, file) in &result.files {
            text.push_str(&format!("  {} {path}\n", file.word()));
        }
    }
    let tally = Tally::of(results);
    text.push_str(&format!(
        "\n{} of {total} maps checked: {} same, {} differ, {} too little memory, {} failed\n",
        results.len(),
        tally.same,
        tally.differ,
        tally.memory,
        tally.failed
    ));
    text
}

/// Zip the report, the device's SHA-256 of each map each pass made
/// (`device/<pass>/<map>.sha256`, as the corpus lists them, and `<map>-2.sha256` on for a
/// map the pass made again) and `extra` into `out_dir` as `<stem>.zip`.
pub fn export(
    out_dir: &Path,
    stem: &str,
    report: &str,
    passes: &[(&str, &[MapResult])],
    extra: &[(&str, Vec<u8>)],
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(out_dir)
        .map_err(|error| format!("could not make {}: {error}", out_dir.display()))?;
    let path = out_dir.join(format!("{stem}.zip"));
    // Written aside and moved into place, so a share never picks up half a zip.
    let partial = out_dir.join(format!("{stem}.zip.partial"));
    let write = || -> zip::result::ZipResult<()> {
        let mut zip = zip::ZipWriter::new(File::create(&partial)?);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("results.txt", options)?;
        zip.write_all(report.as_bytes())?;
        for (pass, results) in passes {
            let mut made: BTreeMap<&str, u32> = BTreeMap::new();
            for result in results.iter().filter(|result| !result.device.is_empty()) {
                let times = made.entry(&result.name).or_default();
                *times += 1;
                let name = match *times {
                    1 => format!("device/{pass}/{}.sha256", result.name),
                    n => format!("device/{pass}/{}-{n}.sha256", result.name),
                };
                zip.start_file(name, options)?;
                for (file, sha256) in &result.device {
                    zip.write_all(format!("{sha256}  {file}\n").as_bytes())?;
                }
            }
        }
        for (name, bytes) in extra {
            zip.start_file(*name, options)?;
            zip.write_all(bytes)?;
        }
        zip.finish()?;
        Ok(())
    };
    write().map_err(|error| format!("could not write the check's export: {error}"))?;
    std::fs::rename(&partial, &path)
        .map_err(|error| format!("could not write the check's export: {error}"))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAME: &str = "a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2";

    fn sha(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    fn corpus_of(files: &[(&str, &[u8])]) -> CorpusMap {
        let mut text =
            "# made by a test\nneroxis_map_generator_1.22.2_aaaaaaaaaaaaw_aicae\n".to_string();
        for (path, bytes) in files {
            text.push_str(&format!("  {}  {path}\n", sha(bytes)));
        }
        parse_corpus(&text).unwrap().remove(0)
    }

    fn folder_with(files: &[(&str, &[u8])]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, bytes) in files {
            let target = dir.path().join(path);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(target, bytes).unwrap();
        }
        dir
    }

    #[test]
    fn the_corpus_names_each_map_and_its_files() {
        let text = format!("# a\nmap_a\n  {SAME}  x.scmap\n  {SAME}  env/decals/map_normal.dds\nmap_b civilians\n  {SAME}  y\n");
        let maps = parse_corpus(&text).unwrap();
        assert_eq!(maps.len(), 2);
        assert_eq!(maps[0].name, "map_a");
        assert_eq!(
            (maps[1].name.as_str(), maps[0].civilians, maps[1].civilians),
            ("map_b", false, true)
        );
        assert!(
            parse_corpus(&format!("map_a soldiers\n  {SAME}  x\n")).is_err(),
            "a word after the name that means nothing"
        );
        assert_eq!(
            maps[0]
                .files
                .get("env/decals/map_normal.dds")
                .map(String::as_str),
            Some(SAME)
        );
        assert!(
            parse_corpus(&format!("  {SAME}  x\n")).is_err(),
            "a file of no map"
        );
        assert!(parse_corpus("map_a\n").is_err(), "a map of no files");
        assert!(
            parse_corpus("map_a\n  abc  x\n").is_err(),
            "a line of another form"
        );
    }

    #[test]
    fn the_shipped_corpus_reads() {
        let maps = parse_corpus(include_str!(
            "../../../../src-tauri/src/android/map_check_corpus.txt"
        ))
        .unwrap();
        assert_eq!(maps.len(), 51);
        assert!(maps
            .iter()
            .all(|map| faf_domain::protocol::map_generator::is_generated_map(&map.name)));
        // Of every release: 1.20.1, 1.21.2 and 1.22.2.
        let civilians: Vec<&str> = maps
            .iter()
            .filter(|map| map.civilians)
            .map(|map| map.name.as_str())
            .collect();
        assert_eq!(civilians.len(), 12, "{civilians:?}");
        for release in ["1.20.1", "1.21.2", "1.22.2"] {
            assert!(
                civilians.iter().any(|name| name.contains(release)),
                "{release}"
            );
        }
    }

    #[test]
    fn a_kernel_cpu_list_counts_its_ranges() {
        assert_eq!(cpu_count("0-7\n"), Some(8));
        assert_eq!(cpu_count("0-3,6-7"), Some(6));
        assert_eq!(cpu_count("0"), Some(1));
        assert_eq!(cpu_count(""), None);
        assert_eq!(cpu_count("3-1"), None);
    }

    #[test]
    fn a_probe_line_is_compared_with_the_desktop_s_of_its_tier_and_function() {
        let desktop = "# the desktop\nmath c2 jvm 25+36 amd64\nmath c2 Math.sin 4131 3e8db9e5 130\nmath c2 Math.cos 4131 f943aa7d 135\n";
        let lines = [
            "math c2 jvm 25.0.5.1 aarch64",
            "math c2 Math.sin 4131 3e8db9e5 130",
            "math c2 Math.cos 4131 0123abcd 2",
            "math c2 Math.tan 4131 4ab08fb6 155",
            "math c1: the probe took longer than 120 s",
        ]
        .map(str::to_owned);
        assert_eq!(
            compare_math(&lines, desktop),
            [
                "math c2 jvm 25.0.5.1 aarch64",
                "math c2 Math.sin 4131 3e8db9e5 130 SAME",
                "math c2 Math.cos 4131 0123abcd 2 DIFFERS (the desktop's: 4131 f943aa7d 135)",
                "math c2 Math.tan 4131 4ab08fb6 155 (the desktop has no line for it)",
                "math c1: the probe took longer than 120 s",
            ]
        );
    }

    #[test]
    fn the_shipped_probe_lines_have_every_tier_and_function() {
        let desktop = include_str!("../../../../src-tauri/src/android/map_check_math.txt");
        let lines: Vec<&str> = desktop
            .lines()
            .filter(|line| line.starts_with("math ") && !line.contains(" jvm "))
            .collect();
        assert_eq!(lines.len(), 3 * 20, "{lines:?}");
        for tier in ["interpreter", "c1", "c2"] {
            let of_tier: Vec<&str> = lines
                .iter()
                .filter_map(|line| line.strip_prefix(&format!("math {tier} ")))
                .collect();
            assert_eq!(of_tier.len(), 20, "{tier}");
            // The same results in every tier: the desktop's Java computes each function
            // with the same code in all three.
            let interpreter: Vec<&str> = lines
                .iter()
                .filter_map(|line| line.strip_prefix("math interpreter "))
                .collect();
            assert_eq!(of_tier, interpreter, "{tier}");
        }
    }

    #[test]
    fn a_file_s_sha256_is_its_content_s() {
        let folder = folder_with(&[("a.scmap", b"map")]);
        assert_eq!(
            file_sha256(&folder.path().join("a.scmap")).unwrap(),
            sha(b"map")
        );
        assert!(file_sha256(&folder.path().join("none")).is_err());
    }

    #[test]
    fn a_map_of_the_desktop_s_files_is_the_same() {
        let files: &[(&str, &[u8])] = &[("a.scmap", b"map"), ("env/decals/map_normal.dds", b"dds")];
        let folder = folder_with(files);
        let result = compare(&corpus_of(files), folder.path(), 1.5);
        assert_eq!(result.verdict, Verdict::Same);
        assert_eq!(
            result.device.get("env/decals/map_normal.dds"),
            Some(&sha(b"dds"))
        );
    }

    #[test]
    fn a_changed_missing_or_extra_file_is_named() {
        let map = corpus_of(&[
            ("a.scmap", b"map"),
            ("b_save.lua", b"save"),
            ("c.lua", b"c"),
        ]);
        let folder = folder_with(&[
            ("a.scmap", b"map"),
            ("b_save.lua", b"SAVE"),
            ("d.png", b"d"),
        ]);
        let result = compare(&map, folder.path(), 2.0);
        assert_eq!(result.verdict, Verdict::Differs);
        assert_eq!(
            result.files,
            vec![
                ("a.scmap".to_string(), FileVerdict::Same),
                ("b_save.lua".to_string(), FileVerdict::Differs),
                ("c.lua".to_string(), FileVerdict::Missing),
                ("d.png".to_string(), FileVerdict::Extra),
            ]
        );
        let text = report("check", &[result], 51);
        assert!(
            text.contains("DIFFERS neroxis_map_generator_1.22.2_aaaaaaaaaaaaw_aicae 2.0s"),
            "{text}"
        );
        assert!(
            text.contains("  DIFFERS b_save.lua\n")
                && text.contains("  MISSING c.lua\n")
                && text.contains("  EXTRA d.png\n")
        );
        assert!(
            text.ends_with(
                "1 of 51 maps checked: 0 same, 1 differ, 0 too little memory, 0 failed\n"
            ),
            "{text}"
        );
    }

    #[tokio::test]
    async fn a_run_s_end_is_its_last_status() {
        let generator = crate::infra::map_generator::FakeMapGenerator;
        assert_eq!(
            make_named(&generator, "neroxis_map_generator_1.22.2_x_y").await,
            Ok(())
        );
    }

    #[test]
    fn the_export_has_the_report_and_the_device_s_lists() {
        let files: &[(&str, &[u8])] = &[("a.scmap", b"map")];
        let folder = folder_with(files);
        let map = corpus_of(files);
        let results = vec![
            compare(&map, folder.path(), 1.0),
            failed(&map, Verdict::Memory(OUT_OF_MEMORY_REASON.to_string()), 3.0),
        ];
        // A pass that makes the same map twice lists it twice.
        let again = vec![
            compare(&map, folder.path(), 1.0),
            compare(&map, folder.path(), 1.1),
        ];
        let text = report("check", &results, 2);
        let out = tempfile::tempdir().unwrap();
        let path = export(
            out.path(),
            "map-check",
            &text,
            &[("corpus", &results), ("load", &again)],
            &[("runtime.txt", b"25".to_vec())],
        )
        .unwrap();
        let mut zip = zip::ZipArchive::new(File::open(path).unwrap()).unwrap();
        let mut names: Vec<String> = (0..zip.len())
            .map(|i| zip.by_index(i).unwrap().name().unwrap().to_string())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "device/corpus/neroxis_map_generator_1.22.2_aaaaaaaaaaaaw_aicae.sha256",
                "device/load/neroxis_map_generator_1.22.2_aaaaaaaaaaaaw_aicae-2.sha256",
                "device/load/neroxis_map_generator_1.22.2_aaaaaaaaaaaaw_aicae.sha256",
                "results.txt",
                "runtime.txt"
            ]
        );
        let mut listed = String::new();
        zip.by_name("device/corpus/neroxis_map_generator_1.22.2_aaaaaaaaaaaaw_aicae.sha256")
            .unwrap()
            .read_to_string(&mut listed)
            .unwrap();
        assert_eq!(listed, format!("{}  a.scmap\n", sha(b"map")));
        assert!(
            text.contains("MEMORY (the map generator ran out of memory"),
            "{text}"
        );
    }
}
