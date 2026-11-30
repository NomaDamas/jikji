use std::fs;
use std::sync::{Mutex, MutexGuard};

use jikji_core::PrepareOptions;
use jikji_core::storage::{clear_artifact, load_artifacts, open_database, register_root};
use jikji_index::{CleanOptions, clean, doctor, prepare, reindex_search};
use jikji_search::{IndexStatus, search_index_status};

static DATA_DIR_LOCK: Mutex<()> = Mutex::new(());

fn isolate_data_dir() -> (MutexGuard<'static, ()>, tempfile::TempDir) {
    let guard = DATA_DIR_LOCK.lock().expect("data dir lock");
    let data = tempfile::tempdir().unwrap();
    unsafe { std::env::set_var("JIKJI_DATA_DIR", data.path()) };
    (guard, data)
}

#[test]
fn library_prepare_persists_documents_and_clean_removes_central_root() {
    let temp = tempfile::tempdir().unwrap();
    let (_lock, _data) = isolate_data_dir();
    fs::write(temp.path().join("document.txt"), "parser body marker").unwrap();

    let result = prepare(temp.path(), &PrepareOptions::default()).unwrap();
    assert_eq!(result.files, 1);
    assert!(!temp.path().join(".jikji").exists());
    let files = load_artifacts(temp.path(), "files").unwrap();
    assert_eq!(files[0]["path"], "document.txt");
    assert!(doctor(temp.path()).unwrap().ok);

    let cleaned = clean(
        temp.path(),
        CleanOptions {
            dry_run: false,
            force: false,
        },
    )
    .unwrap();
    assert!(cleaned.ok);
    let connection = open_database().unwrap();
    let count: i64 = connection
        .query_row("SELECT COUNT(*) FROM roots", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
    for table in [
        "artifacts",
        "search_meta",
        "search_docs",
        "search_terms",
        "search_filename_keys",
        "search_idf",
        "search_field_terms",
        "search_field_lengths",
        "search_field_idf",
        "search_field_avg",
    ] {
        let remaining: i64 = connection
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(remaining, 0, "table {table}");
    }
    assert!(temp.path().join("document.txt").is_file());
}

#[test]
fn prepare_rejects_new_overlapping_root_but_allows_exact_refresh() {
    let temp = tempfile::tempdir().unwrap();
    let (_lock, _data) = isolate_data_dir();
    let child = temp.path().join("child");
    fs::create_dir(&child).unwrap();
    fs::write(child.join("document.txt"), "parent body").unwrap();

    prepare(temp.path(), &PrepareOptions::default()).unwrap();
    prepare(temp.path(), &PrepareOptions::default()).unwrap();
    let error = prepare(&child, &PrepareOptions::default()).expect_err("overlap guard");
    assert!(
        error
            .to_string()
            .contains("prepare root overlaps existing indexed root"),
        "{error}"
    );
}

#[test]
fn empty_registered_root_does_not_block_nested_prepare() {
    let temp = tempfile::tempdir().unwrap();
    let (_lock, _data) = isolate_data_dir();
    let child = temp.path().join("child");
    fs::create_dir(&child).unwrap();
    fs::write(child.join("document.txt"), "child body").unwrap();

    register_root(temp.path()).unwrap();
    prepare(&child, &PrepareOptions::default()).unwrap();
    let connection = open_database().unwrap();
    let roots: i64 = connection
        .query_row("SELECT COUNT(*) FROM roots", [], |row| row.get(0))
        .unwrap();
    assert_eq!(roots, 2);
}

#[test]
fn sibling_prefix_roots_are_not_treated_as_overlapping() {
    let temp = tempfile::tempdir().unwrap();
    let (_lock, _data) = isolate_data_dir();
    let first = temp.path().join("root");
    let second = temp.path().join("root-copy");
    fs::create_dir(&first).unwrap();
    fs::create_dir(&second).unwrap();
    fs::write(first.join("one.txt"), "one").unwrap();
    fs::write(second.join("two.txt"), "two").unwrap();

    prepare(&first, &PrepareOptions::default()).unwrap();
    prepare(&second, &PrepareOptions::default()).unwrap();
    let connection = open_database().unwrap();
    let roots: i64 = connection
        .query_row("SELECT COUNT(*) FROM roots", [], |row| row.get(0))
        .unwrap();
    assert_eq!(roots, 2);
}

#[test]
fn search_only_rebuilds_search_docs_from_existing_artifacts() {
    let temp = tempfile::tempdir().unwrap();
    let (_lock, _data) = isolate_data_dir();
    fs::write(temp.path().join("resume.txt"), "정철현 이력서 body").unwrap();

    prepare(temp.path(), &PrepareOptions::default()).unwrap();
    let connection = open_database().unwrap();
    let root_id: i64 = connection
        .query_row("SELECT id FROM roots LIMIT 1", [], |row| row.get(0))
        .unwrap();
    connection
        .execute("DELETE FROM search_docs WHERE root_id=?1", [root_id])
        .unwrap();
    let empty: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM search_docs WHERE root_id=?1",
            [root_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(empty, 0);

    let stats = reindex_search(temp.path()).unwrap();
    assert!(stats.rows >= 1, "search rows {}", stats.rows);
    let restored: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM search_docs WHERE root_id=?1",
            [root_id],
            |row| row.get(0),
        )
        .unwrap();
    assert!(restored >= 1, "restored search_docs {restored}");
    clear_artifact(temp.path(), "manifest").unwrap();
    let status = search_index_status(temp.path(), 86_400);
    assert_eq!(status.status, IndexStatus::Ready);
    assert!(!status.should_prepare);
}

#[test]
fn search_only_refuses_empty_files_artifacts_without_wiping_search_docs() {
    let temp = tempfile::tempdir().unwrap();
    let (_lock, _data) = isolate_data_dir();
    fs::write(temp.path().join("resume.txt"), "정철현 이력서 body").unwrap();

    prepare(temp.path(), &PrepareOptions::default()).unwrap();
    let connection = open_database().unwrap();
    let root_id: i64 = connection
        .query_row("SELECT id FROM roots LIMIT 1", [], |row| row.get(0))
        .unwrap();
    let before: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM search_docs WHERE root_id=?1",
            [root_id],
            |row| row.get(0),
        )
        .unwrap();
    assert!(before >= 1, "prepared search_docs {before}");

    clear_artifact(temp.path(), "files").unwrap();
    let error = reindex_search(temp.path()).expect_err("empty files artifacts");
    assert!(
        error
            .to_string()
            .contains("search-only requires existing files artifacts"),
        "{error}"
    );
    let after: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM search_docs WHERE root_id=?1",
            [root_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(after, before);
}

#[test]
fn search_index_status_ready_without_canonicalizing_missing_registered_root() {
    let temp = tempfile::tempdir().unwrap();
    let (_lock, _data) = isolate_data_dir();
    fs::write(temp.path().join("resume.txt"), "정철현 이력서 body").unwrap();

    prepare(temp.path(), &PrepareOptions::default()).unwrap();
    let connection = open_database().unwrap();
    let missing = temp.path().join("missing-GoogleDrive/마커");
    assert!(!missing.exists());
    connection
        .execute(
            "UPDATE roots SET canonical_root=?1",
            [missing.to_string_lossy().as_ref()],
        )
        .unwrap();
    clear_artifact(&missing, "manifest").unwrap();
    let status = search_index_status(&missing, 86_400);
    assert_eq!(status.status, IndexStatus::Ready);
    assert!(!status.should_prepare);
}

#[cfg(unix)]
#[test]
fn search_only_finds_registered_root_via_symlink_without_canonicalizing() {
    let temp = tempfile::tempdir().unwrap();
    let (_lock, _data) = isolate_data_dir();
    fs::write(temp.path().join("resume.txt"), "정철현 이력서 body").unwrap();

    prepare(temp.path(), &PrepareOptions::default()).unwrap();
    let connection = open_database().unwrap();
    let root_id: i64 = connection
        .query_row("SELECT id FROM roots LIMIT 1", [], |row| row.get(0))
        .unwrap();
    let target = temp.path().join("resolved-GoogleDrive/마커");
    let link = temp.path().join("Drive");
    assert!(!target.exists());
    std::os::unix::fs::symlink(&target, &link).unwrap();
    connection
        .execute(
            "UPDATE roots SET canonical_root=?1",
            [target.to_string_lossy().as_ref()],
        )
        .unwrap();
    clear_artifact(&link, "manifest").unwrap();
    let status = search_index_status(&link, 86_400);
    assert_eq!(status.status, IndexStatus::Ready);
    assert!(!status.should_prepare);

    let stats = reindex_search(&link).unwrap();
    assert!(stats.rows >= 1, "search rows {}", stats.rows);
    let same_id: i64 = connection
        .query_row(
            "SELECT id FROM roots WHERE canonical_root=?1",
            [target.to_string_lossy().as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(same_id, root_id);
    let count: i64 = connection
        .query_row("SELECT COUNT(*) FROM roots", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn clean_reindex_rebuilds_without_tombstones_or_source_deletion() {
    let temp = tempfile::tempdir().unwrap();
    let (_lock, _data) = isolate_data_dir();
    let source = temp.path().join("keep.txt");
    fs::write(&source, "stable source").unwrap();
    let options = PrepareOptions {
        clean_reindex: true,
        ..PrepareOptions::default()
    };
    prepare(temp.path(), &options).unwrap();
    fs::write(temp.path().join("transient.txt"), "transient").unwrap();
    prepare(temp.path(), &options).unwrap();
    let rows = load_artifacts(temp.path(), "files").unwrap();
    assert_eq!(
        rows.iter().filter(|row| row["path"] == "keep.txt").count(),
        1
    );
    assert_eq!(
        rows.iter()
            .filter(|row| row["path"] == "transient.txt")
            .count(),
        1
    );
    assert_eq!(fs::read_to_string(source).unwrap(), "stable source");
}

#[test]
fn a_folder_the_parent_index_does_not_hold_may_be_indexed_but_one_it_holds_may_not() {
    // A project created after its parent was indexed (or skipped by it) has nothing in the parent
    // index. It must be indexable by itself, or every search of it stays empty for good.
    let temp = tempfile::tempdir().unwrap();
    let (_lock, _data) = isolate_data_dir();
    let held = temp.path().join("held");
    let later = temp.path().join("created-later");
    fs::create_dir(&held).unwrap();
    fs::write(held.join("document.txt"), "held body").unwrap();
    prepare(temp.path(), &PrepareOptions::default()).unwrap();
    fs::create_dir(&later).unwrap();
    fs::write(later.join("document.txt"), "later body").unwrap();

    let refused = prepare(&held, &PrepareOptions::default()).expect_err("parent holds it");
    assert!(
        refused
            .to_string()
            .contains("prepare root overlaps existing indexed root"),
        "{refused}"
    );
    let result = prepare(&later, &PrepareOptions::default()).expect("parent does not hold it");
    assert_eq!(result.files, 1);
    // Still refreshable on its own, twice.
    prepare(&later, &PrepareOptions::default()).expect("exact refresh");
}

fn indexed_paths(root: &std::path::Path) -> Vec<String> {
    let mut paths: Vec<String> = load_artifacts(root, "files")
        .unwrap()
        .iter()
        // A file that leaves the index is kept as a `deleted` record; count live files only.
        .filter(|row| row["status"] != "deleted")
        .filter_map(|row| row["path"].as_str().map(str::to_owned))
        .collect();
    paths.sort();
    paths
}

/// A git repository with source, a Cargo build folder, a git-ignored log folder and a folder named
/// `build` that is somebody's documents (no project file beside it).
fn build_output_fixture(temp: &std::path::Path) -> std::path::PathBuf {
    let repo = temp.join("repo");
    for dir in [".git", "src", "target/debug", "logs", "papers/build"] {
        fs::create_dir_all(repo.join(dir)).unwrap();
    }
    fs::write(repo.join("Cargo.toml"), "[package]\nname='x'").unwrap();
    fs::write(repo.join(".gitignore"), "logs/\n").unwrap();
    fs::write(repo.join("src/main.rs"), "fn main() {}").unwrap();
    fs::write(repo.join("target/debug/main.d"), "generated").unwrap();
    fs::write(repo.join("logs/run.log"), "noise").unwrap();
    fs::write(repo.join("papers/build/report.txt"), "my report").unwrap();
    repo
}

#[test]
fn build_output_and_git_ignored_files_are_left_out_unless_asked_for() {
    let temp = tempfile::tempdir().unwrap();
    let (_lock, _data) = isolate_data_dir();
    let repo = build_output_fixture(temp.path());

    prepare(&repo, &PrepareOptions::default()).unwrap();
    assert_eq!(
        indexed_paths(&repo),
        ["Cargo.toml", "papers/build/report.txt", "src/main.rs"]
    );
    // A rebuild writes into the skipped folders: the index does not look changed.
    fs::write(repo.join("target/debug/other.d"), "more generated").unwrap();
    fs::write(repo.join("logs/run2.log"), "more noise").unwrap();
    assert_eq!(
        search_index_status(&repo, 86_400).status,
        IndexStatus::Ready
    );
    // A real source change still does.
    fs::write(repo.join("src/lib.rs"), "pub fn x() {}").unwrap();
    assert_eq!(
        search_index_status(&repo, 86_400).status,
        IndexStatus::ChangedUsingPreviousIndex
    );

    // Asked for explicitly, everything is indexed and compared again.
    let all = PrepareOptions {
        include_build_output: true,
        ..PrepareOptions::default()
    };
    prepare(&repo, &all).unwrap();
    let paths = indexed_paths(&repo);
    assert!(
        paths.contains(&"target/debug/main.d".to_owned()),
        "{paths:?}"
    );
    assert!(paths.contains(&"logs/run.log".to_owned()), "{paths:?}");
    assert_eq!(
        search_index_status(&repo, 86_400).status,
        IndexStatus::Ready
    );
    fs::write(repo.join("target/debug/third.d"), "x").unwrap();
    assert_eq!(
        search_index_status(&repo, 86_400).status,
        IndexStatus::ChangedUsingPreviousIndex,
        "an index that holds build output is compared with build output"
    );
}

#[test]
fn an_index_built_before_build_output_was_left_out_is_compared_by_its_own_rule() {
    // Indexes made by older releases have no `build_output` field and do hold `target/`. Comparing
    // them without `target/` would call every one of them changed on the first search.
    let temp = tempfile::tempdir().unwrap();
    let (_lock, _data) = isolate_data_dir();
    let repo = build_output_fixture(temp.path());
    let all = PrepareOptions {
        include_build_output: true,
        ..PrepareOptions::default()
    };
    prepare(&repo, &all).unwrap();
    let mut manifest = jikji_core::storage::load_artifact(&repo, "manifest")
        .unwrap()
        .unwrap();
    manifest.as_object_mut().unwrap().remove("build_output");
    jikji_core::storage::replace_artifacts(&repo, &[("manifest", manifest)]).unwrap();
    assert_eq!(
        search_index_status(&repo, 86_400).status,
        IndexStatus::Ready
    );
    // The next prepare (default options) leaves build output out and records it.
    prepare(&repo, &PrepareOptions::default()).unwrap();
    assert!(
        !indexed_paths(&repo)
            .iter()
            .any(|path| path.starts_with("target/"))
    );
    assert_eq!(
        search_index_status(&repo, 86_400).status,
        IndexStatus::Ready
    );
}
