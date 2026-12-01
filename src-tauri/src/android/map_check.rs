//! A map generator test build's check of the generator on the device (the
//! `map_check_build` cfg in build.rs). The corpus beside this file is made map by map,
//! with the client's own generator and the Java runtime the build packs, into the app's
//! cache, and each map compared by `faf_app::infra::map_check` with the files the
//! desktop made. It runs when the player starts it in Settings, and what it found leaves
//! the device only in an export the player shares. The first map that came out the same
//! is kept, for the game app to play: handed over as a replay's generated map would be.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use faf_app::infra::map_check::{self, CorpusMap, MapResult, Tally, Verdict};
use faf_app::infra::map_generator::{MapGeneratorConfig, NeroxisMapGenerator};
use faf_app::ports::game_app::{contract_map_name, GameAppStart};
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
    /// The first map that came out the same, and its folder, kept to play.
    kept: Option<(String, PathBuf)>,
    /// The kept map's game in the game app runs.
    playing: bool,
    /// How its last start in the game app went.
    play: Option<String>,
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

/// Start the check, making its maps in `work`, unless it runs.
pub(crate) fn start(work: PathBuf) {
    let corpus = match map_check::parse_corpus(CORPUS) {
        Ok(corpus) => corpus,
        Err(problem) => return with(|check| check.problem = Some(problem)),
    };
    let begun = with(|check| {
        // A new run clears the kept map, which a game in the game app may play.
        if check.running || check.playing {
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
        // The hashes are kept, not the maps: the corpus's maps are some 700 MB. The first
        // that came out the same stays, to play.
        let keep = result.verdict == Verdict::Same && with(|check| check.kept.is_none());
        if keep {
            with(|check| check.kept = Some((map.name.clone(), folder.clone())));
        } else {
            let _ = tokio::fs::remove_dir_all(&folder).await;
        }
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
