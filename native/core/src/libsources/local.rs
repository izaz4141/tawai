use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::Result;
use sha2::{Digest, Sha256};
use std::io::Read;
use walkdir::WalkDir;

use crate::audio::fingerprint::{compute_fingerprint, fingerprint_supported_format};
use crate::audio::tags;
use crate::libsources::{ParsedTrack, ScanDiff};
use crate::utils::logger;

pub fn walk_directory(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();

    if !dir.is_dir() {
        return files;
    }

    for entry in WalkDir::new(dir)
        .follow_links(true)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            if tags::supported_lofty_format(ext) {
                files.push(path.to_path_buf());
            }
        }
    }

    files.sort();
    files
}

pub fn hash_file(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0; 8192];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

pub fn scan_file(path: &Path, read_only: bool) -> Result<ParsedTrack> {
    let (mut tag, duration_secs, sample_rate, bitrate) = tags::read_audio_tags(path)?;

    if tag.acoust_id_fingerprint.is_none() {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if fingerprint_supported_format(ext) {
            if let Ok(result) = compute_fingerprint(path) {
                tag.acoust_id_fingerprint = Some(result.fingerprint);
                if !read_only {
                    if let Err(e) =
                        tags::write_audio_tags(path, &tag, tags::TagWritePolicy::patch())
                    {
                        logger::warn(&format!(
                            "Failed to write acoust_id_fingerprint to {}: {}",
                            path.display(),
                            e
                        ));
                    }
                }
            }
        }
    }

    // Hash AFTER any in-place tag write: the optional fingerprint embed just
    // rewrote the file's bytes, so a hash captured before it would never match
    // the on-disk file (and what remote tawai peers stream).
    let file_hash = hash_file(path)?;
    let file_size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);

    Ok(ParsedTrack {
        tag,
        file_path: path.to_string_lossy().to_string(),
        file_hash: Some(file_hash),
        duration_secs,
        sample_rate,
        bitrate,
        file_size,
    })
}

/// Physically removes a local audio file. Missing files are treated as
/// already-deleted (idempotent).
pub fn delete_file(path: &str) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Cheap enumeration: walk directory and return sorted audio file paths.
/// No tag reading, no hashing.
pub fn enumerate_paths(url: &str) -> Result<Vec<String>> {
    let dir = Path::new(url);
    Ok(walk_directory(dir)
        .into_iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect())
}

/// Base scan delta: enumerated paths are present, so scan what's new and
/// delete what's no longer enumerated.
pub fn detect_difference(
    enumerated: &HashSet<String>,
    db_paths: &HashSet<String>,
) -> Result<ScanDiff> {
    Ok(ScanDiff {
        to_scan: enumerated.difference(db_paths).cloned().collect(),
        to_delete: db_paths.difference(enumerated).cloned().collect(),
        ..Default::default()
    })
}

/// Expensive: parse tags + hashes only for the given subset of paths.
/// `paths` must be a subset of what `enumerate_paths` would return.
pub fn scan_paths(url: &str, paths: &[String], read_only: bool) -> Result<Vec<ParsedTrack>> {
    let wanted: HashSet<&str> = paths.iter().map(|s| s.as_str()).collect();
    let dir = Path::new(url);
    let mut tracks = Vec::new();
    for file_path in walk_directory(dir) {
        let path_str = file_path.to_string_lossy().to_string();
        if !wanted.contains(path_str.as_str()) {
            continue;
        }
        match scan_file(&file_path, read_only) {
            Ok(track) => tracks.push(track),
            Err(e) => {
                logger::warn(&format!("Failed to scan {}: {}", file_path.display(), e));
            }
        }
    }
    Ok(tracks)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav_bytes(seconds: u32) -> Vec<u8> {
        let sample_rate = 44_100u32;
        let samples = sample_rate * seconds;
        let data_len = samples * 2;
        let mut out = Vec::with_capacity(44 + data_len as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for i in 0..samples {
            let phase = 2.0 * std::f32::consts::PI * 440.0 * i as f32 / sample_rate as f32;
            let sample = (phase.sin() * 8000.0) as i16;
            out.extend_from_slice(&sample.to_le_bytes());
        }
        out
    }

    #[test]
    fn read_only_scan_keeps_file_bytes_unchanged() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("tone.wav");
        std::fs::write(&path, wav_bytes(8)).expect("write wav");
        let before = std::fs::read(&path).expect("read before");
        let parsed = scan_file(&path, true).expect("scan");
        let after = std::fs::read(&path).expect("read after");
        assert!(parsed.tag.acoust_id_fingerprint.is_some());
        assert_eq!(before, after);
    }
}
