//! A map generator test build's check of the generator on the device (the
//! `map_check_build` cfg in build.rs). The corpus beside this file is made map by map,
//! with the client's own generator and the Java runtime the build packs, into the app's
//! cache, and each map compared by `faf_app::infra::map_check` with the files the
//! desktop made, in three passes:
//!
//! 1. every map of the corpus once, with the app's JVM options;
//! 2. the maps with civilians five times each, while the app keeps every CPU busy: where
//!    their bases go is a race in the generator (`android_jvm_options` in
//!    `faf_app::infra::map_generator`), and timing is what a race turns on;
//! 3. the maps with civilians once each, with the device's own processor count rather
//!    than the pinned eight.
//!
//! First it fetches the generator's JARs as the client does and makes no map unless they
//! are the desktop's; last it probes the runtime's own arithmetic
//! (scripts/android-java/MathProbe.java). What it learns of the device goes into
//! `device.txt`. It runs when the player starts it in Settings, and what it found leaves
//! the device only in an export the player shares. The first map of the corpus that came
//! out the same is kept, for the game app to play: handed over as a replay's generated
//! map would be.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use faf_app::infra::map_check::{self, CorpusMap, MapResult, Tally, Verdict};
use faf_app::infra::map_generator::{MapGeneratorConfig, NeroxisMapGenerator};
use faf_app::ports::game_app::{contract_map_name, GameAppStart};
use faf_app::ports::MapGeneratorPort;
use faf_ipc::shell::MapCheck;
use serde::{Deserialize, Serialize};
use tauri::plugin::PluginHandle;
use tauri::Wry;

/// The maps, and the SHA-256 of each file the desktop made of them.
const CORPUS: &str = include_str!("map_check_corpus.txt");
/// The generator releases the corpus was made with, and their JARs' SHA-256 then: the
/// check makes no map with another.
const JARS: [(&str, &str); 3] = [
    (
        "1.20.1",
        "25b2d735f288febe984aa136d235d4f131c715e405e3f35d7c081491f93b206a",
    ),
    (
        "1.21.2",
        "5b8870f36667ba7676f398dfcda29fcf9f532add6f77f8783a73bb67ca68ac03",
    ),
    (
        "1.22.2",
        "5bd4033d8e8bad7de7c7d4de950227f79cc29946a7d2d1b349ddfe8e424b8933",
    ),
];
/// How often the load pass makes each map with civilians.
const LOAD_REPEATS: usize = 5;
/// The probe of the runtime's arithmetic, compiled by build.rs.
const MATH_PROBE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/MathProbe.class"));
/// The probe's lines on the desktop, which the device's should match.
const MATH_DESKTOP: &str = include_str!("map_check_math.txt");
/// The tiers the probe runs in, by its name for each and the JVM options that make it.
const MATH_TIERS: [(&str, &[&str]); 3] = [
    ("interpreter", &["-Xint"]),
    (
        "c1",
        &[
            "-Xcomp",
            "-XX:TieredStopAtLevel=1",
            "-XX:CompileCommand=quiet",
            "-XX:CompileCommand=compileonly,MathProbe::*",
        ],
    ),
    (
        "c2",
        &[
            "-Xcomp",
            "-XX:-TieredCompilation",
            "-XX:CompileCommand=quiet",
            "-XX:CompileCommand=compileonly,MathProbe::*",
        ],
    ),
];
/// How long one tier of the probe may take, compiling all its methods first.
const MATH_DEADLINE: Duration = Duration::from_secs(120);

/// A pass of the check over a list of maps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pass {
    Corpus,
    Load,
    Unpinned,
}

impl Pass {
    const ALL: [Pass; 3] = [Pass::Corpus, Pass::Load, Pass::Unpinned];

    /// Its folder in the export, and the name its maps are made under.
    fn name(self) -> &'static str {
        match self {
            Pass::Corpus => "corpus",
            Pass::Load => "load",
            Pass::Unpinned => "unpinned",
        }
    }

    fn header(self) -> &'static str {
        match self {
            Pass::Corpus => "Pass 1, corpus: every map once, with the app's JVM options",
            Pass::Load => {
                "Pass 2, load: the maps with civilians five times each, every CPU kept busy"
            }
            Pass::Unpinned => {
                "Pass 3, unpinned: the maps with civilians once each, with the device's own \
                 processor count"
            }
        }
    }
}

#[derive(Default)]
struct Check {
    running: bool,
    stopping: bool,
    /// The maps each pass makes, by `Pass::ALL`'s order.
    totals: [usize; 3],
    current: Option<String>,
    results: Vec<MapResult>,
    /// The pass of each of `results`.
    passes: Vec<Pass>,
    problem: Option<String>,
    /// The generator of the pass that runs, for a stop to cancel the map it makes.
    generator: Option<Arc<NeroxisMapGenerator>>,
    /// The first map that came out the same, and its folder, kept to play.
    kept: Option<(String, PathBuf)>,
    /// The kept map's game in the game app runs.
    playing: bool,
    /// How its last start in the game app went.
    play: Option<String>,
    /// `device.txt`'s lines: the device, the JARs and the runtime's arithmetic.
    device: Vec<String>,
}

static CHECK: Mutex<Option<Check>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Check) -> R) -> R {
    let mut check = CHECK.lock().unwrap_or_else(PoisonError::into_inner);
    f(check.get_or_insert_with(Check::default))
}

fn note(lines: impl IntoIterator<Item = String>) {
    with(|check| check.device.extend(lines));
}

/// How far the check is, for the page.
pub(crate) fn status() -> MapCheck {
    with(|check| {
        let tally = Tally::of(&check.results);
        MapCheck {
            available: true,
            running: check.running,
            checked: check.results.len() as u32,
            total: check.totals.iter().sum::<usize>() as u32,
            same: tally.same,
            differ: tally.differ,
            memory: tally.memory,
            failed: tally.failed,
            current: check.current.clone(),
            problem: check.problem.clone(),
            kept: check.kept.as_ref().map(|(name, _)| name.clone()),
            playing: check.playing,
            play: check.play.clone(),
        }
    })
}

/// Play the kept map in the game app, as an offline game on it: the game app
/// gets the map first, where it takes maps from the client and lacks it.
/// Resolves once the game app has the start, and its end comes to the status.
pub(crate) async fn play() -> Result<(), String> {
    let Some((name, folder)) = with(|check| {
        (!check.running && !check.playing)
            .then(|| check.kept.clone())
            .flatten()
    }) else {
        return Err("the check has kept no map to play, or it runs".to_string());
    };
    let game_app = faf_app::infra::game_app::game_app()
        .ok_or_else(|| "the client has no game app to start".to_string())?;
    let start = GameAppStart {
        map: contract_map_name(&name),
        generated_map: Some(folder),
        ..GameAppStart::default()
    };
    with(|check| {
        check.playing = true;
        check.play = Some(format!("{name}: handing it to the game app"));
    });
    tracing::info!(map = %name, "map check: playing the kept map in the game app");
    match game_app.start(start).await {
        Ok(run) => {
            with(|check| check.play = Some(format!("{name}: the game app runs it")));
            tauri::async_runtime::spawn(async move {
                let end = match run.ended.await {
                    Ok(Ok(exit)) => format!("{name}: the game ended ({exit:?})"),
                    Ok(Err(reason)) => format!("{name}: the game app gave it up: {reason}"),
                    Err(_) => format!("{name}: the client stopped waiting for the game"),
                };
                tracing::info!(%end, "map check: the kept map's game");
                with(|check| {
                    check.playing = false;
                    check.play = Some(end);
                });
            });
            Ok(())
        }
        Err(reason) => {
            tracing::warn!(%reason, "map check: the game app did not start the kept map");
            with(|check| {
                check.playing = false;
                check.play = Some(format!("{name}: {reason}"));
            });
            Err(reason)
        }
    }
}

/// Start the check, making its maps in `work`, unless it runs. `diagnostics` is the
/// app's `DiagnosticsPlugin`, which knows the device's chip and how hot it runs.
pub(crate) fn start(work: PathBuf, diagnostics: PluginHandle<Wry>) {
    let corpus = match map_check::parse_corpus(CORPUS) {
        Ok(corpus) => corpus,
        Err(problem) => return with(|check| check.problem = Some(problem)),
    };
    let civilians: Vec<CorpusMap> = corpus.iter().filter(|map| map.civilians).cloned().collect();
    let begun = with(|check| {
        // A new run clears the kept map, which a game in the game app may play.
        if check.running || check.playing {
            return false;
        }
        *check = Check {
            running: true,
            totals: [
                corpus.len(),
                civilians.len() * LOAD_REPEATS,
                civilians.len(),
            ],
            ..Check::default()
        };
        true
    });
    if begun {
        tauri::async_runtime::spawn(run(corpus, civilians, work, diagnostics));
    }
}

/// Stop the check: the map it makes now is cancelled, and no other starts.
pub(crate) fn stop() {
    with(|check| {
        check.stopping = true;
        if let Some(generator) = &check.generator {
            generator.cancel();
        }
    });
}

async fn run(
    corpus: Vec<CorpusMap>,
    civilians: Vec<CorpusMap>,
    work: PathBuf,
    diagnostics: PluginHandle<Wry>,
) {
    tracing::info!(maps = corpus.len(), "map check: started");
    keep_screen_on(&diagnostics, true).await;
    note(describe_device(&diagnostics, "start").await);
    // Each pass makes its maps in a folder of its own, so the kept map stays as it is.
    let maps_of = |pass: Pass| work.join("maps").join(pass.name());
    let generator_of = |pass: Pass| {
        Arc::new(NeroxisMapGenerator::new(MapGeneratorConfig {
            maps_dir: Some(maps_of(pass)),
            pin_android_processors: pass != Pass::Unpinned,
            ..MapGeneratorConfig::faf()
        }))
    };
    let _ = tokio::fs::remove_dir_all(work.join("maps")).await;
    let corpus_generator = generator_of(Pass::Corpus);

    // No map unless the JARs are the desktop's.
    let mut stopped = match check_jars(&corpus_generator).await {
        Ok(lines) => {
            note(lines);
            false
        }
        Err(problem) => {
            with(|check| check.problem = Some(problem));
            true
        }
    };
    let plan = [
        (Pass::Corpus, &corpus, 1),
        (Pass::Load, &civilians, LOAD_REPEATS),
        (Pass::Unpinned, &civilians, 1),
    ];
    'passes: for (pass, maps, repeats) in plan {
        if stopped {
            break;
        }
        let generator = if pass == Pass::Corpus {
            corpus_generator.clone()
        } else {
            generator_of(pass)
        };
        with(|check| check.generator = Some(generator.clone()));
        let _load = (pass == Pass::Load).then(Load::start);
        for map in maps {
            for _ in 0..repeats {
                if with(|check| {
                    check.current = Some(format!("{}: {}", pass.name(), map.name));
                    check.stopping
                }) {
                    stopped = true;
                    break 'passes;
                }
                let result = make_and_compare(&generator, map, pass, &maps_of(pass)).await;
                stopped = result.verdict == Verdict::Stopped;
                with(|check| {
                    check.results.push(result);
                    check.passes.push(pass);
                });
                if stopped {
                    break 'passes;
                }
            }
        }
    }
    if !stopped {
        with(|check| check.current = Some("the runtime's arithmetic".into()));
        note(probe_math(&corpus_generator, &work).await);
    }
    note(describe_device(&diagnostics, "end").await);
    keep_screen_on(&diagnostics, false).await;
    let tally = with(|check| {
        check.running = false;
        check.stopping = false;
        check.current = None;
        check.generator = None;
        Tally::of(&check.results)
    });
    tracing::info!(
        same = tally.same,
        differ = tally.differ,
        memory = tally.memory,
        failed = tally.failed,
        "map check: ended"
    );
}

/// Make one map with `generator`, which makes its maps in `maps`, and compare it with the
/// desktop's. The first of the corpus pass that came out the same is kept; of every other
/// only the hashes stay: the corpus's maps are some 700 MB.
async fn make_and_compare(
    generator: &NeroxisMapGenerator,
    map: &CorpusMap,
    pass: Pass,
    maps: &Path,
) -> MapResult {
    let folder = maps.join(&map.name);
    let started = Instant::now();
    let made = map_check::make_named(generator, &map.name).await;
    let seconds = started.elapsed().as_secs_f64();
    let result = match made {
        Ok(()) => {
            let (checked, made_in) = (map.clone(), folder.clone());
            tauri::async_runtime::spawn_blocking(move || {
                map_check::compare(&checked, &made_in, seconds)
            })
            .await
            .unwrap_or_else(|_| {
                map_check::failed(
                    map,
                    Verdict::Failed("the comparison stopped".into()),
                    seconds,
                )
            })
        }
        Err(verdict) => map_check::failed(map, verdict, seconds),
    };
    let keep = pass == Pass::Corpus
        && result.verdict == Verdict::Same
        && with(|check| check.kept.is_none());
    if keep {
        with(|check| check.kept = Some((map.name.clone(), folder.clone())));
    } else {
        let _ = tokio::fs::remove_dir_all(&folder).await;
    }
    tracing::info!(
        pass = pass.name(),
        map = %result.name,
        verdict = ?result.verdict,
        seconds = %format!("{seconds:.1}"),
        "map check"
    );
    result
}

/// Fetch each of [`JARS`] as a map of its release would have it, and check it is the
/// desktop's: `device.txt`'s lines for them, or why the check makes no map.
async fn check_jars(generator: &NeroxisMapGenerator) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    for (version, desktop) in JARS {
        with(|check| check.current = Some(format!("the generator {version}")));
        let jar = generator.fetch_jar(version).await?;
        let found = tauri::async_runtime::spawn_blocking(move || map_check::file_sha256(&jar))
            .await
            .map_err(|_| "hashing the generator's JAR stopped".to_string())??;
        if found != desktop {
            return Err(format!(
                "the generator {version}'s JAR is not the one the corpus was made with: its \
                 SHA-256 is {found}, not {desktop}"
            ));
        }
        lines.push(format!("jar {version} {found} (the corpus's)"));
    }
    Ok(lines)
}

/// Run the probe of the runtime's arithmetic in each tier, on the runtime the generator
/// runs on, and its lines, each with SAME or DIFFERS against the desktop's.
async fn probe_math(generator: &NeroxisMapGenerator, work: &Path) -> Vec<String> {
    let dir = work.join("probe");
    let written = async {
        tokio::fs::create_dir_all(&dir).await?;
        tokio::fs::write(dir.join("MathProbe.class"), MATH_PROBE).await
    };
    if let Err(error) = written.await {
        return vec![format!("math: could not write the probe: {error}")];
    }
    let mut lines = Vec::new();
    for (tier, options) in MATH_TIERS {
        let mut command = match generator.java().await {
            Ok(command) => command,
            Err(reason) => return vec![format!("math: no runtime to run it on: {reason}")],
        };
        command
            .args(options)
            .args(["-Xmx64m", "-cp"])
            .arg(&dir)
            .args(["MathProbe", tier])
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        match tokio::time::timeout(MATH_DEADLINE, command.output()).await {
            Ok(Ok(output)) if output.status.success() => lines.extend(
                String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .filter(|line| line.starts_with("math "))
                    .map(str::to_owned),
            ),
            Ok(Ok(output)) => lines.push(format!(
                "math {tier}: the probe failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )),
            Ok(Err(error)) => lines.push(format!("math {tier}: the probe did not start: {error}")),
            Err(_) => lines.push(format!(
                "math {tier}: the probe took longer than {} s",
                MATH_DEADLINE.as_secs()
            )),
        }
    }
    map_check::compare_math(&lines, MATH_DESKTOP)
}

/// What the device says of itself at the `when` of the run, for `device.txt`.
async fn describe_device(diagnostics: &PluginHandle<Wry>, when: &str) -> Vec<String> {
    let plugin = diagnostics.clone();
    let device = tauri::async_runtime::spawn_blocking(move || {
        plugin.run_mobile_plugin::<CheckDevice>("mapCheckDevice", ())
    })
    .await;
    let mut lines = Vec::new();
    let device = match device {
        Ok(Ok(device)) => device,
        Ok(Err(error)) => {
            lines.push(format!("{when}: the device did not answer: {error}"));
            CheckDevice::default()
        }
        Err(_) => {
            lines.push(format!("{when}: asking the device stopped"));
            CheckDevice::default()
        }
    };
    let thermal = device.thermal_status.map_or("unknown", thermal_status);
    lines.push(format!("{when}: thermal status {thermal}"));
    if when == "start" {
        let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
        let online = read("/sys/devices/system/cpu/online");
        let allowed = read("/proc/self/status")
            .lines()
            .find_map(|line| line.strip_prefix("Cpus_allowed_list:"))
            .map(str::trim)
            .unwrap_or("unknown")
            .to_string();
        let total = read("/proc/meminfo")
            .lines()
            .find_map(|line| line.strip_prefix("MemTotal:"))
            .map(str::trim)
            .unwrap_or("unknown")
            .to_string();
        let soc = match (&device.soc_manufacturer, &device.soc_model) {
            (Some(maker), Some(model)) => format!("{maker} {model}"),
            _ => "unknown (Android 11 or older)".to_string(),
        };
        let unknown = || "unknown".to_string();
        lines.extend([
            format!("soc: {soc}"),
            format!(
                "hardware: {}, board: {}",
                device.hardware.unwrap_or_else(unknown),
                device.board.unwrap_or_else(unknown)
            ),
            format!("abis: {}", device.abis.unwrap_or_else(unknown)),
            format!(
                "cpus online: {} ({})",
                online.trim(),
                map_check::cpu_count(&online).map_or_else(unknown, |count| count.to_string())
            ),
            format!("cpus the app may use: {allowed}"),
            format!("memory: {total}"),
            format!(
                "heap for a 1024 map: {} MiB",
                faf_app::infra::map_generator::android_heap_mib(Some(1024))
            ),
        ]);
    }
    lines
}

/// Keep the screen on while the check runs, or let it go off again: with the screen off,
/// the phone may sleep and Android hold the generator back.
async fn keep_screen_on(diagnostics: &PluginHandle<Wry>, on: bool) {
    let plugin = diagnostics.clone();
    let done = tauri::async_runtime::spawn_blocking(move || {
        plugin.run_mobile_plugin::<()>("keepScreenOn", KeepScreenOn { on })
    })
    .await;
    if !matches!(done, Ok(Ok(()))) {
        tracing::warn!(on, "map check: the app did not set the screen to stay on");
    }
}

/// What `DiagnosticsPlugin.keepScreenOn` takes.
#[derive(Serialize)]
struct KeepScreenOn {
    on: bool,
}

/// What `DiagnosticsPlugin.mapCheckDevice` answers.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct CheckDevice {
    hardware: Option<String>,
    board: Option<String>,
    abis: Option<String>,
    soc_manufacturer: Option<String>,
    soc_model: Option<String>,
    thermal_status: Option<i32>,
}

/// Android's name of a `PowerManager.THERMAL_STATUS_*`.
fn thermal_status(status: i32) -> &'static str {
    match status {
        0 => "none",
        1 => "light",
        2 => "moderate",
        3 => "severe",
        4 => "critical",
        5 => "emergency",
        6 => "shutdown",
        _ => "of no known name",
    }
}

/// Threads that keep every online CPU busy at the app's own priority, until dropped: as
/// the other apps of a phone that the generator shares its cores with would.
struct Load {
    stop: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Load {
    fn start() -> Self {
        let count = std::fs::read_to_string("/sys/devices/system/cpu/online")
            .ok()
            .and_then(|online| map_check::cpu_count(&online))
            .unwrap_or(1);
        let stop = Arc::new(AtomicBool::new(false));
        let threads = (0..count)
            .map(|_| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    let mut state = 1u64;
                    while !stop.load(Ordering::Relaxed) {
                        for _ in 0..4096 {
                            state = std::hint::black_box(
                                state
                                    .wrapping_mul(6_364_136_223_846_793_005)
                                    .wrapping_add(1_442_695_040_888_963_407),
                            );
                        }
                    }
                })
            })
            .collect();
        tracing::info!(threads = count, "map check: every CPU busy");
        Load { stop, threads }
    }
}

impl Drop for Load {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// Zip what the check found into `out_dir`: its results under `header`, each pass's,
/// the device's SHA-256 of each map it made, `device.txt`, the generator's log, and the
/// `release` file of the runtime the maps were made on.
pub(crate) fn export(out_dir: &Path, header: &str) -> Result<PathBuf, String> {
    let (results, passes, totals, device) = with(|check| {
        (
            check.results.clone(),
            check.passes.clone(),
            check.totals,
            check.device.clone(),
        )
    });
    if results.is_empty() {
        return Err("the check has made no map yet".to_string());
    }
    let mut report = format!("{}\n\n", header.trim_end());
    let mut by_pass = Vec::new();
    for (index, pass) in Pass::ALL.into_iter().enumerate() {
        let of_pass: Vec<MapResult> = results
            .iter()
            .zip(&passes)
            .filter(|(_, of)| **of == pass)
            .map(|(result, _)| result.clone())
            .collect();
        if !of_pass.is_empty() {
            report.push_str(&map_check::report(pass.header(), &of_pass, totals[index]));
            report.push('\n');
            by_pass.push((pass.name(), of_pass));
        }
    }
    let generator_dir = faf_app::infra::map_generator::generator_dir();
    let mut extra = vec![(
        "device.txt",
        format!("{}\n\n{}\n", header.trim_end(), device.join("\n")).into_bytes(),
    )];
    if let Ok(log) = std::fs::read(generator_dir.join("map_generator.log")) {
        extra.push(("map_generator.log", log));
    }
    // One runtime is unpacked at a time (`faf_app::infra::android_java`).
    let release = std::fs::read_dir(generator_dir.join("java"))
        .into_iter()
        .flatten()
        .flatten()
        .find_map(|runtime| std::fs::read(runtime.path().join("release")).ok());
    if let Some(release) = release {
        extra.push(("runtime-release.txt", release));
    }
    let by_pass: Vec<(&str, &[MapResult])> = by_pass
        .iter()
        .map(|(name, results)| (*name, results.as_slice()))
        .collect();
    map_check::export(out_dir, "faf-map-check", &report, &by_pass, &extra)
}
