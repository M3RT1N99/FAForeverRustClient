//! A map generator test build's check of the generator on the device (the
//! `map_check_build` cfg in build.rs). The corpus beside this file is made map by map,
//! with the client's own generator and the Java runtime the build packs, into the app's
//! cache, and each map compared by `faf_app::infra::map_check` with the files the
//! desktop made. It runs when the player starts it in Settings, and what it found leaves
//! the device only in an export the player shares.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use faf_app::infra::map_check::{self, CorpusMap, MapResult, Tally, Verdict};
use faf_app::infra::map_generator::{MapGeneratorConfig, NeroxisMapGenerator};
use faf_app::ports::MapGeneratorPort;
use faf_ipc::shell::MapCheck;

/// The maps, and the SHA-256 of each file the desktop made of them.
const CORPUS: &str = include_str!("map_check_corpus.txt");

#[derive(Default)]
struct Check {
    running: bool,
    stopping: bool,
    total: usize,
    current: Option<String>,
    results: Vec<MapResult>,
    problem: Option<String>,
    /// The run's generator, for a stop to cancel the map it makes.
    generator: Option<Arc<NeroxisMapGenerator>>,
}

static CHECK: Mutex<Option<Check>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Check) -> R) -> R {
    let mut check = CHECK.lock().unwrap_or_else(PoisonError::into_inner);
    f(check.get_or_insert_with(Check::default))
}

/// How far the check is, for the page.
pub(crate) fn status() -> MapCheck {
    with(|check| {
        let tally = Tally::of(&check.results);
        MapCheck {
            available: true,
            running: check.running,
            checked: check.results.len() as u32,
            total: check.total as u32,
            same: tally.same,
            differ: tally.differ,
            memory: tally.memory,
            failed: tally.failed,
            current: check.current.clone(),
            problem: check.problem.clone(),
        }
    })
}

/// Start the check, making its maps in `work`, unless it runs.
pub(crate) fn start(work: PathBuf) {
    let corpus = match map_check::parse_corpus(CORPUS) {
        Ok(corpus) => corpus,
        Err(problem) => return with(|check| check.problem = Some(problem)),
    };
    let begun = with(|check| {
        if check.running {
            return false;
        }
        *check = Check {
            running: true,
            total: corpus.len(),
            ..Check::default()
        };
        true
    });
    if begun {
        tauri::async_runtime::spawn(run(corpus, work));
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

async fn run(corpus: Vec<CorpusMap>, work: PathBuf) {
    let maps = work.join("maps");
    let _ = tokio::fs::remove_dir_all(&maps).await;
    let generator = Arc::new(NeroxisMapGenerator::new(MapGeneratorConfig {
        maps_dir: Some(maps.clone()),
        ..MapGeneratorConfig::faf()
    }));
    with(|check| check.generator = Some(generator.clone()));
    tracing::info!(maps = corpus.len(), "map check: started");
    for map in corpus {
        if with(|check| {
            check.current = Some(map.name.clone());
            check.stopping
        }) {
            break;
        }
        let folder = maps.join(&map.name);
        let started = Instant::now();
        let made = map_check::make_named(generator.as_ref(), &map.name).await;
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
                        &map,
                        Verdict::Failed("the comparison stopped".into()),
                        seconds,
                    )
                })
            }
            Err(verdict) => map_check::failed(&map, verdict, seconds),
        };
        // The hashes are kept, not the maps: the corpus's maps are some 700 MB.
        let _ = tokio::fs::remove_dir_all(&folder).await;
        tracing::info!(
            map = %result.name,
            verdict = ?result.verdict,
            seconds = %format!("{seconds:.1}"),
            "map check"
        );
        let stopped = result.verdict == Verdict::Stopped;
        with(|check| check.results.push(result));
        if stopped {
            break;
        }
    }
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

/// Zip what the check found into `out_dir`: its results under `header`, the device's
/// SHA-256 of each map it made, the generator's log, and the `release` file of the
/// runtime the maps were made on.
pub(crate) fn export(out_dir: &Path, header: &str) -> Result<PathBuf, String> {
    let (results, total) = with(|check| (check.results.clone(), check.total));
    if results.is_empty() {
        return Err("the check has made no map yet".to_string());
    }
    let report = map_check::report(header, &results, total);
    let generator_dir = faf_app::infra::map_generator::generator_dir();
    let mut extra = Vec::new();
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
    map_check::export(out_dir, "faf-map-check", &report, &results, &extra)
}
