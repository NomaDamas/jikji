//! Whether `find` may index a folder by itself on a first search.
//!
//! Indexing writes nothing into the folder (the index lives in Jikji's data folder), but it reads
//! every file. A small project folder is worth it; a home folder, a drive root, a cloud mount, a
//! tree too big to index in the time a search can wait, or a folder that overlaps an indexed root
//! is not, and the user decides about those.

use std::fs;
use std::path::{Path, PathBuf};

use jikji_core::storage::{cloud_drive_path_blocked, ensure_prepare_root_allowed};

/// Files a folder may hold for an automatic first index (about 20 s at the measured speed). Larger
/// trees are asked about first.
pub(crate) const AUTO_PREPARE_MAX_FILES: usize = 5_000;

/// Directories not indexed by default; their files are not counted towards the limit.
const NOT_COUNTED: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "__pycache__",
    ".venv",
    "venv",
    "target",
    "dist",
    "build",
    ".next",
];

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AutoPrepareVerdict {
    /// Small enough: index it and answer.
    Allowed,
    /// Home folder, filesystem root or a folder above the home folder.
    BroadRoot,
    /// A cloud-drive path: contents are read only for folders the user approved.
    CloudDrive,
    /// It holds an indexed root, or sits inside one that already holds its files.
    OverlapsIndexedRoot,
    /// More files than `AUTO_PREPARE_MAX_FILES`.
    TooLarge,
}

impl AutoPrepareVerdict {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::BroadRoot => "broad_root",
            Self::CloudDrive => "cloud_drive",
            Self::OverlapsIndexedRoot => "overlaps_indexed_root",
            Self::TooLarge => "too_large",
        }
    }

    pub(crate) fn explanation(&self) -> &'static str {
        match self {
            Self::Allowed => "This folder can be indexed automatically.",
            Self::BroadRoot => {
                "This is a home folder, a drive root or a folder above one, so it holds many unrelated projects."
            }
            Self::CloudDrive => {
                "This is a cloud-drive folder: its file contents are read only for folders the user approved."
            }
            Self::OverlapsIndexedRoot => {
                "It overlaps a folder that is already indexed; search that folder instead."
            }
            Self::TooLarge => "This folder holds too many files to index while a search waits.",
        }
    }
}

pub(crate) fn judge(root: &Path) -> AutoPrepareVerdict {
    let Ok(canonical) = root.canonicalize() else {
        return AutoPrepareVerdict::Allowed;
    };
    if !canonical.is_dir() {
        return AutoPrepareVerdict::Allowed;
    }
    if cloud_drive_path_blocked(&canonical) || cloud_drive_path_blocked(root) {
        return AutoPrepareVerdict::CloudDrive;
    }
    if is_broad_root(&canonical) {
        return AutoPrepareVerdict::BroadRoot;
    }
    if ensure_prepare_root_allowed(&canonical).is_err() {
        return AutoPrepareVerdict::OverlapsIndexedRoot;
    }
    if exceeds(&canonical, AUTO_PREPARE_MAX_FILES) {
        return AutoPrepareVerdict::TooLarge;
    }
    AutoPrepareVerdict::Allowed
}

/// The home folder itself, a folder above it, or a filesystem root: places that hold many unrelated
/// projects rather than one.
fn is_broad_root(canonical: &Path) -> bool {
    if canonical.parent().is_none() {
        return true;
    }
    home_dirs()
        .into_iter()
        .any(|home| canonical == home || home.starts_with(canonical))
}

fn home_dirs() -> Vec<PathBuf> {
    ["HOME", "USERPROFILE"]
        .iter()
        .filter_map(std::env::var_os)
        .filter(|value| !value.is_empty())
        .filter_map(|value| fs::canonicalize(PathBuf::from(value)).ok())
        .collect()
}

/// True when the tree below `root` holds more than `limit` files, stopping as soon as it does.
/// Folders that are not indexed by default are not counted.
fn exceeds(root: &Path, limit: usize) -> bool {
    let mut seen = 0usize;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                if !name.starts_with('.') && !NOT_COUNTED.contains(&name.as_str()) {
                    stack.push(entry.path());
                }
            } else if file_type.is_file() {
                seen += 1;
                if seen > limit {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_over_the_limit_is_too_large_and_stops_counting_early() {
        let temp = tempfile::tempdir().unwrap();
        for index in 0..30 {
            fs::write(temp.path().join(format!("f{index}.txt")), "x").unwrap();
        }
        assert!(exceeds(temp.path(), 29));
        assert!(!exceeds(temp.path(), 30));
    }

    #[test]
    fn build_dependency_and_hidden_folders_are_not_counted() {
        let temp = tempfile::tempdir().unwrap();
        for dir in ["target", "node_modules", "dist", ".git", "build", ".cache"] {
            fs::create_dir_all(temp.path().join(dir)).unwrap();
            for index in 0..30 {
                fs::write(temp.path().join(dir).join(format!("f{index}")), "x").unwrap();
            }
        }
        fs::write(temp.path().join("main.rs"), "x").unwrap();
        assert!(!exceeds(temp.path(), 5));
    }

    #[test]
    fn a_filesystem_root_is_broad() {
        assert!(is_broad_root(Path::new("/")));
    }

    #[test]
    fn a_missing_folder_is_left_to_the_normal_error_path() {
        assert_eq!(
            judge(Path::new("/no/such/folder/anywhere")),
            AutoPrepareVerdict::Allowed
        );
    }
}
