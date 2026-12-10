//! Resolve portable recipe references with game files already on this PC.
use anyhow::{Context, Result, ensure};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use victory_core::{Config, policy};
use victory_hle::known_pipelines::seed::Seed;

const FILES: &[&str] = &["known-shaders.bin", "static-samplers.txt", "early-pipelines.txt", "known-pipelines.bin"];

fn image(game: &Path) -> Result<[u8; 32]> {
    let mut h = blake3::Hasher::new();
    h.update_reader(File::open(game.join("game_scarlett_master.exe")).context("Open the installed game executable")?)?;
    Ok(*h.finalize().as_bytes())
}

pub fn export(file: &Path) -> Result<()> {
    let cfg = Config::load()?;
    policy::ensure_outside_repo(file)?;
    let dir = cfg.cache_dir.join("pipelines");
    policy::ensure_outside_repo(&dir)?;
    let (seed, skipped) = Seed::capture(&dir, image(cfg.require_game_dir()?)?)?;
    ensure!(!seed.recipes.is_empty(), "No portable recipes to export yet. Play a scene first.");
    let parent = file.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    let mut writer = BufWriter::new(staged.as_file_mut());
    seed.write(&mut writer)?;
    writer.flush()?;
    drop(writer);
    staged.persist(file)?;
    println!("Exported {} recipes without shader code ({skipped} unsupported records skipped).", seed.recipes.len());
    Ok(())
}

pub fn import(file: &Path) -> Result<()> {
    let cfg = Config::load()?;
    let game = cfg.require_game_dir()?;
    let dir = cfg.cache_dir.join("pipelines");
    policy::ensure_outside_repo(&dir)?;
    ensure!(!dir.join("known-pipelines.bin").try_exists()? && !dir.join("known-shaders.bin").try_exists()?,
        "This profile already has a local pipeline catalog. It was not changed.");
    let seed = Seed::read(BufReader::new(File::open(file)?))?;
    ensure!(seed.image == image(game)?, "This recipe pack is for a different game build. Your cache was not changed.");
    let wanted: HashMap<_, _> = seed.recipes.iter().flat_map(|(r, _)| r.shaders.iter().map(|(stage, hash)| (*hash, *stage))).collect();
    fs::create_dir_all(&cfg.cache_dir)?;
    let stage = tempfile::tempdir_in(&cfg.cache_dir)?;
    let mut found = resolve(game, &wanted, stage.path())?;
    let (count, missing) = (seed.recipes.len(), wanted.len() - found.len());
    let ready = seed.write_resolved(stage.path(), &found)?;
    found.clear();
    ensure!(ready != 0, "None of the recipes could be rebuilt from this installation ({missing} unresolved shader references). Your cache was not changed.");
    install(stage.path(), &dir)?;
    println!("Added {ready} of {count} pipeline recipes from your game files. {missing} shader references were not found; affected recipes were skipped.");
    Ok(())
}

fn install(stage: &Path, dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    // Hard-link from a stage on the same volume: never replace existing files,
    // and publish the book last. Keep the local sampler order if one exists.
    let mut published = Vec::new();
    for name in FILES {
        let target = dir.join(name);
        if matches!(*name, "static-samplers.txt" | "early-pipelines.txt") && target.try_exists()? { continue; }
        if let Err(e) = fs::hard_link(stage.join(name), &target) {
            for file in published { let _ = fs::remove_file(file); }
            return Err(e).with_context(|| format!("Could not add {} without replacing local data", target.display()));
        }
        published.push(target);
    }
    Ok(())
}

fn resolve(game: &Path, wanted: &HashMap<[u8; 32],u8>, stage: &Path) -> Result<HashSet<[u8;32]>> {
    let mut files: Vec<PathBuf> = walkdir::WalkDir::new(game).into_iter().filter_map(Result::ok)
        .filter(|e| e.file_type().is_file() && e.metadata().is_ok_and(|m| m.len() <= crate::shader::MAX_FILE))
        .map(|e| e.into_path()).filter(|p| {
            p == &game.join("shaders.rpf") || p.extension().and_then(|e| e.to_str()).is_some_and(|e|
                ["sgd5", "dxbc"].iter().any(|x| e.eq_ignore_ascii_case(x)) ||
                p.parent() == Some(game) && ["exe", "dll"].iter().any(|x| e.eq_ignore_ascii_case(x)))
        }).collect();
    files.sort_by_key(|p| (p != &game.join("shaders.rpf"), p.clone()));
    let out = BufWriter::new(File::create(stage.join("known-shaders.bin"))?);
    let state = Mutex::new(Ok::<_, std::io::Error>((out, HashSet::new())));
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    for file in files {
        if state.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_ok_and(|(_, found)| found.len() == wanted.len()) { break; }
        let data = fs::read(&file).with_context(|| format!("Reading {}", file.display()))?;
        crate::translate::for_sources(&crate::shader::sources(&data), threads, |source| {
            let Some(bytes) = source.bytes() else { return };
            let hash = *blake3::hash(&bytes).as_bytes();
            let Some(&stage) = wanted.get(&hash) else { return };
            let Ok(size) = u32::try_from(bytes.len()) else { return };
            let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
            let Ok((out, found)) = &mut *state else { return };
            if !found.insert(hash) { return; }
            if let Err(e) = out.write_all(&[stage]).and_then(|()| out.write_all(&hash)).and_then(|()| out.write_all(&size.to_le_bytes())).and_then(|()| out.write_all(&bytes)) { *state = Err(e); }
        });
    }
    let (mut out, found) = state.into_inner().unwrap_or_else(|e| e.into_inner())?;
    out.flush()?;
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn seed_round_trip_resolves_only_local_shader_bytes() {
        let box_dir=tempfile::tempdir().unwrap();
        let dir=box_dir.path(); let local=dir.join("local"); let cache=dir.join("catalog");
        let stage=dir.join("staging");
        for p in [&local,&cache,&stage] {fs::create_dir(p).unwrap();}
        let mut shader = [0u8; 32];
        shader[..4].copy_from_slice(b"DXBC");
        shader[20] = 1;
        shader[24] = 32;
        fs::write(local.join("game_scarlett_master.exe"), shader).unwrap();
        let hash = *blake3::hash(&shader).as_bytes();
        let record = |id, hash: &[u8; 32]| [[id; 16].as_slice(), &[1, 5], hash, &[0]].concat();
        let both = [record(1, &hash), record(2, &[3; 32])];
        let mut book = File::create(cache.join("known-pipelines.bin")).unwrap();
        for r in &both {
            book.write_all(&(r.len() as u32).to_le_bytes()).unwrap();
            book.write_all(r).unwrap();
        }
        drop(book);
        let (seed, skipped) = Seed::capture(&cache, image(&local).unwrap()).unwrap();
        assert_eq!((seed.recipes.len(), skipped), (2, 0));
        let mut pack = Vec::new();
        seed.write(&mut pack).unwrap();
        assert!(!pack.windows(shader.len()).any(|part| part == shader));
        let seed = Seed::read(pack.as_slice()).unwrap();
        pack.push(42);
        assert!(Seed::read(pack.as_slice()).is_err());
        let wanted = seed.recipes.iter().flat_map(|(r, _)| r.shaders.iter().map(|(stage, hash)| (*hash, *stage))).collect();
        let found = resolve(&local, &wanted, &stage).unwrap();
        assert_eq!(found, HashSet::from([hash]));
        assert_eq!(seed.write_resolved(&stage, &found).unwrap(), 1);
        let dest = dir.join("imported");
        install(&stage, &dest).unwrap();
        assert!(install(&stage, &dest).is_err());
        assert_eq!(&fs::read(dest.join("known-shaders.bin")).unwrap()[37..], shader);
        assert_eq!(&fs::read(dest.join("known-pipelines.bin")).unwrap()[4..], both[0]);
    }
}
