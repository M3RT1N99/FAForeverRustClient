//! What the client needs from Android itself, through its own Kotlin in
//! `gen/android`: the browser for sign-in, a store for the remembered sign-in
//! (`crate::keystore`), the share sheet and the device's make for the logs
//! and a problem report, and the FAF game app with its updates. And the
//! page's renderer dying ([`renderer`]), and the app's own folders, which
//! the client's files go in ([`adopt_app_folders`]).

#[cfg(faf_uid_test_build)]
pub(crate) mod faf_uid_check;
#[cfg(map_check_build)]
mod map_check;
mod renderer;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use faf_app::infra::game_app_release::{GameAppRelease, GameAppReleases};
use faf_app::infra::log_export::export_client_logs;
use faf_app::infra::log_scrub::Scrubber;
use faf_app::ports::game_app::{GameAppPort, GameAppRun, GameAppStart};
use faf_app::ports::GameExit;
use faf_ipc::shell::{
    GameAppEnd, GameAppInstall, GameAppLaunch, GameAppStatus, GameAppUpdate, ReportContext,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
use tauri::{Manager, Wry};
use tauri_plugin_opener::OpenerExt;

/// The app's Kotlin package.
const APP_PACKAGE: &str = "com.faforever.rustclient";

/// The app's `DiagnosticsPlugin`: the share sheet and the device's make.
pub(crate) struct Diagnostics(PluginHandle<Wry>);

/// The app's `GameAppPlugin`: the FAF game app's status, setup and start.
pub(crate) struct GameApp(PluginHandle<Wry>);

/// One Tauri plugin for each of the app's Kotlin plugin classes. Tauri keeps
/// a mobile plugin under its Tauri plugin's name, so classes registered under
/// one name shared a slot, and every call went to whichever registered last.
pub(crate) fn plugins(builder: tauri::Builder<Wry>) -> tauri::Builder<Wry> {
    builder
        // Before anything reads a secret: keyring builds an entry's
        // credential from the store set when the entry is made.
        .plugin(kotlin_plugin(
            "android-secure-store",
            "SecureStorePlugin",
            |_, store| {
                keyring::set_default_credential_builder(Box::new(
                    crate::keystore::KeystoreCredentials(store),
                ));
                Ok(())
            },
        ))
        .plugin(kotlin_plugin(
            "android-browser-wait",
            "BrowserWaitPlugin",
            open_browser_with,
        ))
        .plugin(kotlin_plugin(
            "android-diagnostics",
            "DiagnosticsPlugin",
            |app, diagnostics| {
                app.manage(Diagnostics(diagnostics));
                Ok(())
            },
        ))
        .plugin(kotlin_plugin(
            "android-game-app",
            "GameAppPlugin",
            |app, game_app| {
                let cache = app.path().app_cache_dir()?;
                faf_app::infra::game_app::set_game_app(Arc::new(GameAppLauncher {
                    plugin: game_app.clone(),
                    replays: cache.join("replays"),
                    maps: cache.join("maps-for-the-game-app"),
                }));
                app.manage(GameApp(game_app));
                app.manage(GameAppUpdates::faf());
                Ok(())
            },
        ))
}

/// Put the app's own folders in the client's environment, as `HOME` and
/// `TMPDIR` ([`faf_app::infra::paths::android_folders`] says which and why).
/// Before anything resolves a path: every default the client writes is below
/// them.
pub(crate) fn adopt_app_folders(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let path = app.path();
    let folders =
        faf_app::infra::paths::android_folders(&path.app_data_dir()?, &path.app_cache_dir()?)?;
    for (variable, folder) in folders {
        std::fs::create_dir_all(&folder)?;
        std::env::set_var(variable, folder);
    }
    Ok(())
}

/// A Tauri plugin of its own name for the Kotlin plugin `class`, handed to
/// `setup` once Android has it.
fn kotlin_plugin(
    name: &'static str,
    class: &'static str,
    setup: impl FnOnce(&tauri::AppHandle<Wry>, PluginHandle<Wry>) -> Result<(), Box<dyn std::error::Error>>
        + Send
        + 'static,
) -> TauriPlugin<Wry> {
    Builder::new(name)
        .setup(move |app, api| setup(app, api.register_android_plugin(APP_PACKAGE, class)?))
        .build()
}

/// Sign-in's browser.
///
/// Android has no launcher command for a URL, only the intent the opener
/// plugin sends. It also freezes a process whose page the browser covers,
/// which would leave the sign-in's redirect unanswered until the player came
/// back. So the client is first kept running (a short foreground service the
/// Kotlin ends once the player is back), then the page opens in a Custom Tab,
/// which closing returns from to the client.
fn open_browser_with(
    app: &tauri::AppHandle<Wry>,
    wait: PluginHandle<Wry>,
) -> Result<(), Box<dyn std::error::Error>> {
    let app = app.clone();
    faf_app::infra::set_browser_opener(move |url| {
        // Before the browser covers the page: Android starts a foreground
        // service only for an app in the foreground.
        if let Err(error) = wait.run_mobile_plugin::<()>("hold", ()) {
            tracing::warn!(%error, "could not keep the client running for the browser");
        }
        let opened = app
            .opener()
            .open_url(url, Some("inAppBrowser"))
            .map_err(std::io::Error::other);
        // No browser, so the client stays in front and never comes back to
        // end the wait: it ends here.
        if opened.is_err() {
            let _ = wait.run_mobile_plugin::<()>("release", ());
        }
        opened
    });
    Ok(())
}

/// What `DiagnosticsPlugin.deviceInfo` answers.
#[derive(Deserialize)]
struct DeviceInfo {
    release: String,
    sdk: i32,
    manufacturer: String,
    model: String,
}

/// What `DiagnosticsPlugin.backgroundLimits` answers: what Android may hold
/// against the client in the back. The last two Android 9 and later say.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackgroundLimits {
    data_saver: String,
    battery_optimized: bool,
    battery_saver: bool,
    background_restricted: Option<bool>,
    standby_bucket: Option<String>,
}

/// Into the client's log once a start: what Android may hold against the
/// client in the back, where a phone run saw chat's network gone. A battery
/// optimisation or a background restriction then says why, which a phone run
/// cannot otherwise tell from a dead server. From the app's setup, once the
/// log is there: the plugin's own setup comes before it, and its answer went
/// nowhere.
pub(crate) fn log_background_limits(app: &tauri::AppHandle) {
    let Some(diagnostics) = app.try_state::<Diagnostics>() else {
        tracing::warn!("could not read what Android may hold against the client in the back: no diagnostics plugin");
        return;
    };
    let diagnostics = diagnostics.0.clone();
    tauri::async_runtime::spawn(async move {
        match call::<_, BackgroundLimits>(&diagnostics, "backgroundLimits", ()).await {
            Ok(limits) => tracing::info!(
                data_saver = %limits.data_saver,
                battery_optimized = limits.battery_optimized,
                battery_saver = limits.battery_saver,
                background_restricted = ?limits.background_restricted,
                standby_bucket = ?limits.standby_bucket,
                "what Android may hold against the client in the back"
            ),
            Err(error) => tracing::warn!(
                %error,
                "could not read what Android may hold against the client in the back"
            ),
        }
    });
}

/// What `DiagnosticsPlugin.share` takes.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShareArgs {
    path: String,
    mime: &'static str,
    title: String,
    /// The game app's logs beside the file: the client's logs take them.
    game_logs: bool,
}

/// What `DiagnosticsPlugin.share` answers: the game app's reason, when it
/// gave one, for its logs not being in the share.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Shared {
    game_logs_missing: Option<String>,
}

fn context_of(plugin: &PluginHandle<Wry>) -> Result<ReportContext, String> {
    let device: DeviceInfo = plugin
        .run_mobile_plugin("deviceInfo", ())
        .map_err(|error| format!("could not read the device: {error}"))?;
    Ok(ReportContext {
        version: crate::diagnostics::VERSION.to_string(),
        commit: crate::diagnostics::COMMIT.to_string(),
        system: format!("Android {} (API {})", device.release, device.sdk),
        device: format!("{} {}", device.manufacturer, device.model),
    })
}

/// The hosts of a server the client was pointed at instead of FAF's. A test
/// server's address must not leave the device in a log.
fn test_servers() -> Vec<String> {
    const OVERRIDES: [&str; 7] = [
        "FAF_API_BASE",
        "FAF_HYDRA_BASE",
        "FAF_LOBBY_URL",
        "FAF_USER_API_BASE",
        "FAF_CONTENT_BASE",
        "FAF_REPLAY_VAULT_BASE",
        "FAF_IRC_HOST",
    ];
    OVERRIDES
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .filter_map(|value| match tauri::Url::parse(&value) {
            Ok(url) => url.host_str().map(str::to_owned),
            // `FAF_IRC_HOST` is a bare host.
            Err(_) => Some(value.trim().to_owned()),
        })
        .filter(|host| !host.is_empty() && !host.ends_with("faforever.com"))
        .collect()
}

/// The layout the page took (`ui/src/shared/androidViewport.ts`), sent each
/// time it takes a new one. Sizes are CSS px at 100 %, which is dp. A phone's
/// screenshot does not say which density, font size or interface scale drew
/// it, so the log does. Nothing in it is the player's.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LayoutReport {
    screen_width: f64,
    screen_height: f64,
    device_pixel_ratio: f64,
    webview_width: f64,
    webview_height: f64,
    /// The page's own size when the layout was chosen, the one before it.
    inner_width: f64,
    inner_height: f64,
    /// The system's font scale and the webview's text zoom MainActivity set
    /// from it, in percent; absent where it could not hand them over.
    font_scale: Option<f64>,
    text_zoom: Option<f64>,
    interface_scale: f64,
    layout_width: f64,
    layout_scale: f64,
    /// A phone lying down's layout at 100 %, rather than the fit.
    phone: bool,
}

#[tauri::command]
pub(crate) fn report_layout(layout: LayoutReport) {
    tracing::info!(
        phone = layout.phone,
        layout_width = layout.layout_width,
        layout_scale = layout.layout_scale,
        interface_scale = layout.interface_scale,
        font_scale = layout.font_scale,
        text_zoom = layout.text_zoom,
        webview_width = layout.webview_width,
        webview_height = layout.webview_height,
        inner_width = layout.inner_width,
        inner_height = layout.inner_height,
        screen_width = layout.screen_width,
        screen_height = layout.screen_height,
        device_pixel_ratio = layout.device_pixel_ratio,
        "the page's layout on Android"
    );
}

/// Which build on which device, for a problem report's form.
#[tauri::command]
pub(crate) async fn report_context(
    diagnostics: tauri::State<'_, Diagnostics>,
) -> Result<ReportContext, String> {
    let plugin = diagnostics.0.clone();
    tauri::async_runtime::spawn_blocking(move || context_of(&plugin))
        .await
        .map_err(|_| "the device lookup stopped".to_string())?
}

/// Zip the client's logs, scrubbed (`faf_app::infra::log_scrub`), into the
/// app's cache and hand the zip to Android's share sheet under `title`, with
/// the game app's own beside it where it gives them. Answers the game app's
/// reason when it could write none.
#[tauri::command]
pub(crate) async fn share_client_logs(
    title: String,
    app: tauri::AppHandle,
    core: tauri::State<'_, crate::Core>,
    diagnostics: tauri::State<'_, Diagnostics>,
    game_app: tauri::State<'_, GameApp>,
) -> Result<Option<String>, String> {
    let log_dir = crate::commands::log_directory("client", &app)?;
    // Which game app the logs were written beside, from its status provider.
    let game_app_status = game_app_status_of(&game_app).await;
    let game_app_line =
        crate::game_app::report_line(game_app_status.as_ref().map_err(String::as_str));
    // The cache, which the app's FileProvider shares (`res/xml/file_paths.xml`).
    let out_dir = app
        .path()
        .app_cache_dir()
        .map_err(|error| format!("could not find the cache folder: {error}"))?
        .join("exports");
    let own_login = core
        .0
        .with_state(|state| state.auth.player.as_ref().map(|player| player.name.clone()));
    let plugin = diagnostics.0.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let context = context_of(&plugin)?;
        let report = crate::diagnostics::report_text(&context, &game_app_line);
        // A faf-uid test build's check: its line in the report, and faf-uid's
        // output as it is, in a file of its own.
        #[cfg(faf_uid_test_build)]
        let report = report + &faf_uid_check::report_line();
        let notes: &[(&str, &[u8])] = &[
            ("report.txt", report.as_bytes()),
            #[cfg(faf_uid_test_build)]
            (faf_uid_check::OUTPUT_FILE, faf_uid_check::output()),
        ];
        let home = std::env::var("HOME").ok();
        let mut scrubber = Scrubber::new(own_login.as_deref(), home.as_deref(), test_servers());
        let path = export_client_logs(&log_dir, &out_dir, "faf-client-logs", notes, &mut scrubber)?;
        plugin
            .run_mobile_plugin::<Shared>(
                "share",
                ShareArgs {
                    path: path.to_string_lossy().into_owned(),
                    mime: "application/zip",
                    title,
                    game_logs: true,
                },
            )
            .map(|shared| shared.game_logs_missing)
            .map_err(|error| format!("could not share the logs: {error}"))
    })
    .await
    .map_err(|_| "the log export stopped".to_string())?
}

/// The map generator's check of a test build that packs a Java runtime
/// ([`map_check`]).
#[cfg(map_check_build)]
#[tauri::command]
pub(crate) fn map_check() -> faf_ipc::shell::MapCheck {
    map_check::status()
}

/// In any build without the check, one that is not available.
#[cfg(not(map_check_build))]
#[tauri::command]
pub(crate) fn map_check() -> faf_ipc::shell::MapCheck {
    faf_ipc::shell::MapCheck::default()
}

/// Start the map generator's check, in the app's cache, unless it runs.
#[tauri::command]
pub(crate) fn map_check_start(
    app: tauri::AppHandle,
    diagnostics: tauri::State<'_, Diagnostics>,
) -> Result<(), String> {
    #[cfg(map_check_build)]
    {
        let cache = app
            .path()
            .app_cache_dir()
            .map_err(|error| format!("could not find the cache folder: {error}"))?;
        map_check::start(cache.join("map-check"), diagnostics.0.clone());
        Ok(())
    }
    #[cfg(not(map_check_build))]
    {
        let _ = (app, diagnostics);
        Err("this build has no check of the map generator".to_string())
    }
}

/// Play the map the map generator's check kept in the game app, as an offline
/// game on it, handed over first where the game app takes maps.
#[tauri::command]
pub(crate) async fn map_check_play() -> Result<(), String> {
    #[cfg(map_check_build)]
    {
        map_check::play().await
    }
    #[cfg(not(map_check_build))]
    {
        Err("this build has no check of the map generator".to_string())
    }
}

/// Stop the map generator's check after the map it makes now.
#[tauri::command]
pub(crate) fn map_check_stop() {
    #[cfg(map_check_build)]
    map_check::stop();
}

/// Zip what the map generator's check found into the app's cache and hand the
/// zip to Android's share sheet under `title`.
#[tauri::command]
pub(crate) async fn share_map_check(
    title: String,
    app: tauri::AppHandle,
    diagnostics: tauri::State<'_, Diagnostics>,
) -> Result<(), String> {
    #[cfg(map_check_build)]
    {
        let out_dir = app
            .path()
            .app_cache_dir()
            .map_err(|error| format!("could not find the cache folder: {error}"))?
            .join("exports");
        let plugin = diagnostics.0.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let context = context_of(&plugin)?;
            let header = format!(
                "Map generator check: FAF client {} ({}) on {}, {}",
                context.version, context.commit, context.device, context.system
            );
            let path = map_check::export(&out_dir, &header)?;
            plugin
                .run_mobile_plugin::<Shared>(
                    "share",
                    ShareArgs {
                        path: path.to_string_lossy().into_owned(),
                        mime: "application/zip",
                        title,
                        game_logs: false,
                    },
                )
                .map(|_| ())
                .map_err(|error| format!("could not share the check's results: {error}"))
        })
        .await
        .map_err(|_| "the check's export stopped".to_string())?
    }
    #[cfg(not(map_check_build))]
    {
        let _ = (title, app, diagnostics);
        Err("this build has no check of the map generator".to_string())
    }
}

/// Call `command` on a Kotlin plugin, off the async runtime: the call blocks
/// until the plugin answers, which for a start, the setup screen or an
/// install is when the player is back.
async fn call<A, R>(plugin: &PluginHandle<Wry>, command: &'static str, args: A) -> Result<R, String>
where
    A: Serialize + Send + 'static,
    R: DeserializeOwned + Send + 'static,
{
    let plugin = plugin.clone();
    tauri::async_runtime::spawn_blocking(move || {
        plugin
            .run_mobile_plugin::<R>(command, args)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|_| format!("the app's {command} stopped"))?
}

async fn game_app_status_of(game_app: &GameApp) -> Result<GameAppStatus, String> {
    let raw = call(&game_app.0, "status", ())
        .await
        .map_err(|error| format!("could not ask the game app: {error}"))?;
    crate::game_app::status_from(raw)
}

/// The licences of everything this app is built from: the NOTICE its build
/// writes into the APK's assets, or `None` for a build without one.
#[tauri::command]
pub(crate) async fn client_notices(
    diagnostics: tauri::State<'_, Diagnostics>,
) -> Result<Option<String>, String> {
    #[derive(Deserialize)]
    struct Notices {
        text: Option<String>,
    }
    let notices: Notices = call(&diagnostics.0, "notices", ())
        .await
        .map_err(|error| format!("could not read the licences: {error}"))?;
    Ok(notices.text)
}

/// The FAF game app: whether it is there, whether it lets this client in, and
/// its game data.
#[tauri::command]
pub(crate) async fn game_app_status(
    game_app: tauri::State<'_, GameApp>,
) -> Result<GameAppStatus, String> {
    game_app_status_of(&game_app).await
}

/// Open the game app's own screen for its game data, `scfa`, the player's
/// Supreme Commander, or `game_files`, FAF's newest, and wait until the
/// player is back from it.
#[tauri::command]
pub(crate) async fn game_app_setup(
    step: String,
    game_app: tauri::State<'_, GameApp>,
) -> Result<GameAppEnd, String> {
    if !matches!(step.as_str(), "scfa" | "game_files") {
        return Err(format!("no such setup step: {step}"));
    }
    #[derive(Serialize)]
    struct Setup {
        step: String,
    }
    call(&game_app.0, "setup", Setup { step })
        .await
        .map(crate::game_app::end_from)
        .map_err(|error| format!("could not open the game app's setup: {error}"))
}

/// Start a game in the game app and wait until it ends, or until the game
/// app says why it did not start one.
#[tauri::command]
pub(crate) async fn game_app_play(
    launch: GameAppLaunch,
    game_app: tauri::State<'_, GameApp>,
) -> Result<GameAppEnd, String> {
    call(&game_app.0, "play", launch)
        .await
        .map(crate::game_app::end_from)
        .map_err(|error| format!("could not start the game app: {error}"))
}

/// The game app as `faf_app` starts games and replays in it: its PLAY, with
/// a replay file handed over through this app's file provider, and a
/// generated map through the game app's own inbox before it.
struct GameAppLauncher {
    plugin: PluginHandle<Wry>,
    /// Where a replay waits for the game app to read it: the cache, which the
    /// file provider shares (`res/xml/file_paths.xml`).
    replays: PathBuf,
    /// Where a generated map's zip is made, in the cache, until the game app
    /// has it.
    maps: PathBuf,
}

/// How often the game app's status is asked while a start is handed over.
const TAKEOVER_POLL: Duration = Duration::from_millis(500);
/// How long a start may take to be handed over before the client stops
/// waiting: the game app's game process is up within a second or two.
const TAKEOVER_TIMEOUT: Duration = Duration::from_secs(60);

/// How far before the start the status provider's row of it may say it
/// began: the two read one clock, which may be set back a little meanwhile.
const CLOCK_SLACK_MS: f64 = 5_000.0;

impl GameAppLauncher {
    /// Copy `replay` where the file provider shares it, as the only replay
    /// there: the game app copies it when its game starts, and no start is
    /// handed over while a game runs.
    async fn hand_over(&self, replay: &Path) -> Result<String, String> {
        let _ = tokio::fs::remove_dir_all(&self.replays).await;
        tokio::fs::create_dir_all(&self.replays)
            .await
            .map_err(|error| format!("could not make the replay's folder: {error}"))?;
        let copy = self.replays.join("replay.scfareplay");
        tokio::fs::copy(replay, &copy)
            .await
            .map_err(|error| format!("could not hand the replay over: {error}"))?;
        Ok(copy.to_string_lossy().into_owned())
    }

    /// Bring the game app the generated map `start` plays, from `folder`,
    /// where it lacks it and takes maps from the client (contract 2's
    /// `start_needs` and *The files*): its zip, begun, written and committed.
    /// A game app that takes none gets the start as it is, and answers it with
    /// `NO_MAP` where its own vault lacks the map.
    async fn bring_map(
        &self,
        status: &GameAppStatus,
        start: &GameAppStart,
        folder: &Path,
    ) -> Result<(), String> {
        let Some(map) = start.map.clone() else {
            return Ok(());
        };
        if !crate::game_app::takes_files(status, "maps") {
            tracing::info!(%map, "FAF's game app takes no maps from the client: the start goes as it is");
            return Ok(());
        }
        let needs = self.start_needs(start).await?;
        tracing::info!(%map, answer = %needs, "FAF's game app's start_needs");
        if crate::game_app::map_ready_from(needs)? {
            tracing::info!(%map, "FAF's game app has the generated map");
            return Ok(());
        }
        // What the game app says of its room, for the log: its begin claims it.
        match call::<_, serde_json::Value>(&self.plugin, "room", ()).await {
            Ok(room) => tracing::info!(answer = %room, "FAF's game app's room"),
            Err(reason) => tracing::warn!(%reason, "could not ask FAF's game app for its room"),
        }
        let zip = self.maps.join(format!("{map}.zip"));
        let (from, to) = (folder.to_owned(), zip.clone());
        let zipped =
            tokio::task::spawn_blocking(move || faf_app::infra::game_app::zip_map(&from, &to))
                .await
                .map_err(|_| "zipping the map stopped".to_owned())??;
        let file = crate::game_app::FileArgs {
            version: 0,
            entry: format!("maps/{map}.zip"),
            path: zip.to_string_lossy().into_owned(),
            size: i64::try_from(zipped.size).unwrap_or(i64::MAX),
            md5: zipped.md5,
            proof: cfg!(map_check_build),
        };
        let handed: Result<serde_json::Value, String> =
            call(&self.plugin, "handOverFile", file).await;
        let _ = tokio::fs::remove_file(&zip).await;
        let handed =
            handed.map_err(|error| format!("could not hand the map to FAF's game app: {error}"))?;
        tracing::info!(%map, bytes = zipped.size, answer = %handed, "FAF's game app's answer to the map");
        crate::game_app::handed_from(handed)?;
        // A commit that passed puts the map in the game app's vault: asked again,
        // the start has it, else PLAY would only end in NO_MAP.
        let after = self.start_needs(start).await?;
        tracing::info!(%map, answer = %after, "FAF's game app's start_needs after the hand-over");
        if !crate::game_app::map_ready_from(after)? {
            return Err(
                "FAF's game app took the map, but does not have it for the start".to_owned(),
            );
        }
        Ok(())
    }

    /// What the game app says `start` needs (contract 2's `start_needs`).
    async fn start_needs(&self, start: &GameAppStart) -> Result<serde_json::Value, String> {
        call(
            &self.plugin,
            "startNeeds",
            crate::game_app::play_start(start.clone(), None),
        )
        .await
        .map_err(|error| format!("could not ask FAF's game app what the start needs: {error}"))
    }

    async fn game_running(&self) -> bool {
        let status: Result<serde_json::Value, String> = call(&self.plugin, "status", ()).await;
        status
            .and_then(crate::game_app::status_from)
            .is_ok_and(|status| status.game_data.is_some_and(|data| data.game_running))
    }
}

/// How a PLAY ended, as `faf_app` reads it: how its game ended, which the
/// status provider says once the start answered, or why it did not run.
async fn outcome_of(
    plugin: &PluginHandle<Wry>,
    answered: Result<Result<serde_json::Value, String>, tokio::task::JoinError>,
    started_after: f64,
) -> Result<GameExit, String> {
    match answered {
        Ok(Ok(raw)) => match crate::game_app::end_from(raw) {
            GameAppEnd::Ended => {
                let status: Result<serde_json::Value, String> = call(plugin, "status", ()).await;
                let last_game = match status.and_then(crate::game_app::status_from) {
                    Ok(status) => status.last_game,
                    Err(reason) => {
                        tracing::warn!(%reason, "could not ask how the game app's game ended");
                        None
                    }
                };
                Ok(crate::game_app::exit_from(
                    last_game.as_ref(),
                    started_after,
                ))
            }
            GameAppEnd::Failed { failure, message } => {
                Err(crate::game_app::failure_reason(&failure, &message))
            }
        },
        Ok(Err(error)) => Err(format!("could not start FAF's game app: {error}")),
        Err(_) => Err("the start in FAF's game app stopped".to_owned()),
    }
}

/// Milliseconds since 1970 on this device's clock, the status provider's.
fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |since| since.as_millis() as f64)
}

#[async_trait::async_trait]
impl GameAppPort for GameAppLauncher {
    /// The start is the game app's once its game process runs, which its
    /// status says, or once it answered, which it does at once when it
    /// refuses. The answer that ends the game resolves the run's `ended`.
    ///
    /// Right before PLAY, while the client is still in front, the Kotlin
    /// starts the service that keeps the client running for an online game
    /// or a live replay; the answer ends it, and so does the run's `ended`
    /// dropped by a caller that stops waiting.
    async fn start(&self, start: GameAppStart) -> Result<GameAppRun, String> {
        let raw = call(&self.plugin, "status", ())
            .await
            .map_err(|error| format!("could not ask FAF's game app: {error}"))?;
        let status = crate::game_app::status_from(raw)?;
        // Which game app is asked. What it is asked to play is logged by the
        // caller, which knows the game, and so is a refusal, this one's or
        // the game app's own.
        tracing::info!(
            game_app = %status.version_name,
            game_app_code = status.version_code,
            contract = ?status.contract,
            replay = start.replay.is_some(),
            "starting in FAF's game app"
        );
        if let Some(refusal) = crate::game_app::refusal_before_start(&status) {
            return Err(refusal.to_owned());
        }
        if let Some(folder) = &start.generated_map {
            self.bring_map(&status, &start, folder).await?;
        }
        let replay_path = match &start.replay {
            Some(replay) => Some(self.hand_over(replay).await?),
            None => None,
        };
        let play = crate::game_app::play_start(start, replay_path);
        let handed_over = tokio::time::Instant::now();
        let started_after = now_ms() - CLOCK_SLACK_MS;
        let plugin = self.plugin.clone();
        let mut answer = tokio::spawn(async move { call(&plugin, "play", play).await });
        let (mut sender, ended) = tokio::sync::oneshot::channel();
        let deadline = tokio::time::Instant::now() + TAKEOVER_TIMEOUT;
        loop {
            tokio::select! {
                answered = &mut answer => {
                    // Refused, or over before its game was seen running.
                    let exit = outcome_of(&self.plugin, answered, started_after).await?;
                    tracing::info!(?exit, "the game app's game ended before it was seen running");
                    let _ = sender.send(Ok(exit));
                    return Ok(GameAppRun { ended });
                }
                () = tokio::time::sleep(TAKEOVER_POLL) => {
                    let running = self.game_running().await;
                    if running || tokio::time::Instant::now() >= deadline {
                        let waited_ms = handed_over.elapsed().as_millis() as u64;
                        if running {
                            tracing::info!(waited_ms, "FAF's game app runs the game");
                        } else {
                            tracing::warn!(waited_ms, "FAF's game app was not seen running the game; the start is left to it");
                        }
                        let plugin = self.plugin.clone();
                        tokio::spawn(async move {
                            tokio::select! {
                                answered = answer => {
                                    let outcome = outcome_of(&plugin, answered, started_after).await;
                                    match &outcome {
                                        Ok(exit) => tracing::info!(?exit, "the game app's game ended"),
                                        Err(reason) => tracing::warn!(%reason, "the game app gave a start up"),
                                    }
                                    let _ = sender.send(outcome);
                                }
                                // Nobody waits for the game any more: the
                                // client need not keep running for it.
                                () = sender.closed() => {
                                    let released: Result<(), String> = call(&plugin, "release", ()).await;
                                    if let Err(reason) = released {
                                        tracing::warn!(%reason, "could not let the client go for the game");
                                    }
                                }
                            }
                        });
                        return Ok(GameAppRun { ended });
                    }
                }
            }
        }
    }
}

/// The game app's releases, and the newest the last check found, which is
/// the one an update installs.
pub(crate) struct GameAppUpdates {
    releases: GameAppReleases,
    newest: Mutex<Option<GameAppRelease>>,
}

impl GameAppUpdates {
    fn faf() -> Self {
        Self {
            releases: GameAppReleases::faf(),
            newest: Mutex::default(),
        }
    }
}

/// Look for a release of the game app newer than the one on this device.
#[tauri::command]
pub(crate) async fn game_app_update_check(
    game_app: tauri::State<'_, GameApp>,
    updates: tauri::State<'_, GameAppUpdates>,
) -> Result<Option<GameAppUpdate>, String> {
    let status = game_app_status_of(&game_app).await?;
    let newest = updates.releases.newest().await?;
    *updates
        .newest
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = newest.clone();
    let Some(newest) =
        newest.filter(|release| crate::game_app::is_newer(&release.version, &status))
    else {
        return Ok(None);
    };
    #[derive(Deserialize)]
    struct Network {
        metered: bool,
    }
    let network: Network = call(&game_app.0, "network", ())
        .await
        .map_err(|error| format!("could not ask about the network: {error}"))?;
    Ok(Some(GameAppUpdate {
        version: newest.version,
        metered: network.metered,
    }))
}

/// Download the release `version` the last check found, and have Android
/// install it once its APK has the published checksum, the game app's name,
/// its signer and a higher version code. Never under a game: Android ends
/// the game app's process to update it.
#[tauri::command]
pub(crate) async fn game_app_update_install(
    version: String,
    app: tauri::AppHandle,
    game_app: tauri::State<'_, GameApp>,
    updates: tauri::State<'_, GameAppUpdates>,
) -> Result<GameAppInstall, String> {
    let release = updates
        .newest
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
        .filter(|release| release.version == version)
        .ok_or_else(|| format!("version {version} of the game app was not found; look again"))?;
    // Asked before the download too, which a game makes pointless; the
    // plugin asks again right before the install, which is what counts.
    let status = game_app_status_of(&game_app).await?;
    if status.game_data.is_some_and(|data| data.game_running) {
        return Ok(GameAppInstall::Failed {
            failure: "RUNNING".into(),
            message: String::new(),
        });
    }
    let folder = app
        .path()
        .app_cache_dir()
        .map_err(|error| format!("could not find the cache folder: {error}"))?
        .join("game-app");
    let apk = updates.releases.download(&release, &folder).await?;
    #[derive(Serialize)]
    struct Install {
        path: String,
    }
    let path = apk.to_string_lossy().into_owned();
    let installed = call(&game_app.0, "installUpdate", Install { path })
        .await
        .map(crate::game_app::install_from)
        .map_err(|error| format!("could not install the game app: {error}"))?;
    // Kept otherwise, so a second try after a refusal (the player said no
    // to Android's question) needs no second download.
    if installed == GameAppInstall::Installed {
        let _ = tokio::fs::remove_file(&apk).await;
    }
    Ok(installed)
}
