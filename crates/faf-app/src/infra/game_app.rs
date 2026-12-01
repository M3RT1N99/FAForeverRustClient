//! The game app the shell handed over, where the game is an app of its own
//! (see [`crate::ports::game_app`]). Launches look it up when they start, so
//! the order of start-up does not matter.

use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, OnceLock};

use crate::ports::game_app::GameAppPort;

static GAME_APP: OnceLock<Arc<dyn GameAppPort>> = OnceLock::new();

/// Start games and replays in `game_app` from now on. Set once at start-up,
/// by the Android shell; a later call is ignored.
pub fn set_game_app(game_app: Arc<dyn GameAppPort>) {
    let _ = GAME_APP.set(game_app);
}

/// The game app, where the game is an app of its own.
pub fn game_app() -> Option<Arc<dyn GameAppPort>> {
    GAME_APP.get().cloned()
}

/// A map's zip as [`zip_map`] wrote it: its length and MD5, which the begin of
/// its hand-over names (contract 2's `files_begin`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapZip {
    pub size: u64,
    pub md5: String,
}

/// Zip the map `folder` into `zip` as the game app takes a map
/// (`maps/<folder>.zip`): the folder itself is the zip's root, and every file
/// is deflated at level 1, as the zip never leaves the device. Blocking.
pub fn zip_map(folder: &Path, zip: &Path) -> Result<MapZip, String> {
    let name = folder
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("{} is no map folder", folder.display()))?;
    let mut files = Vec::new();
    let mut pending = vec![folder.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory)
            .map_err(|error| format!("could not read the map's folder: {error}"))?
        {
            let path = entry
                .map_err(|error| format!("could not read the map's folder: {error}"))?
                .path();
            if path.is_dir() {
                pending.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    if let Some(parent) = zip.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("could not make {}: {error}", parent.display()))?;
    }
    let write = || -> zip::result::ZipResult<()> {
        let mut out = zip::ZipWriter::new(File::create(zip)?);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .compression_level(Some(1));
        for file in &files {
            let relative = file
                .strip_prefix(folder)
                .map_err(|_| std::io::Error::other("a file outside the map's folder"))?;
            let inner = relative
                .components()
                .map(|component| component.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            out.start_file(format!("{name}/{inner}"), options)?;
            std::io::copy(&mut File::open(file)?, &mut out)?;
        }
        out.finish()?.flush()?;
        Ok(())
    };
    write().map_err(|error| format!("could not zip the map: {error}"))?;
    let mut context = md5::Context::new();
    let mut size = 0_u64;
    let mut buffer = vec![0; 1 << 16];
    let mut written =
        File::open(zip).map_err(|error| format!("could not read the map's zip: {error}"))?;
    loop {
        let read = written
            .read(&mut buffer)
            .map_err(|error| format!("could not read the map's zip: {error}"))?;
        if read == 0 {
            break;
        }
        context.consume(&buffer[..read]);
        size += read as u64;
    }
    Ok(MapZip {
        size,
        md5: format!("{:x}", context.compute()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_map_s_zip_has_its_folder_as_its_root() {
        let dir = tempfile::tempdir().unwrap();
        let name = "neroxis_map_generator_1.22.2_aaaaaaaaaaaaw_aicae";
        let folder = dir.path().join(name);
        std::fs::create_dir_all(folder.join("env/decals")).unwrap();
        std::fs::write(folder.join(format!("{name}_scenario.lua")), b"scenario").unwrap();
        std::fs::write(folder.join("env/decals/map_normal.dds"), b"dds").unwrap();
        let path = dir.path().join("out").join(format!("{name}.zip"));

        let zipped = zip_map(&folder, &path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(zipped.size, bytes.len() as u64);
        assert_eq!(zipped.md5, format!("{:x}", md5::compute(&bytes)));

        let mut archive = zip::ZipArchive::new(File::open(&path).unwrap()).unwrap();
        let mut names: Vec<String> = (0..archive.len())
            .map(|index| archive.by_index(index).unwrap().name().unwrap().to_string())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                format!("{name}/env/decals/map_normal.dds"),
                format!("{name}/{name}_scenario.lua"),
            ]
        );
        let mut scenario = String::new();
        archive
            .by_name(&format!("{name}/{name}_scenario.lua"))
            .unwrap()
            .read_to_string(&mut scenario)
            .unwrap();
        assert_eq!(scenario, "scenario");
    }
}
