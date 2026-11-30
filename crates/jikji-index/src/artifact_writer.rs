use std::fs;

use jikji_core::storage::{database_path, replace_artifacts, root_storage_dir};
use jikji_core::{
    OWNED_GENERATED_PATHS, PrepareOptions, RETIRED_GENERATED_PATHS, ROOT_AGENT_MAP, Result,
    io_error,
};
use jikji_search::SearchArtifactStats;
use serde_json::{Value, json};

use crate::artifact_rows::native_text_extensions;
use crate::doc_cache::{DOCUMENT_EXTENSIONS, DocumentBuild};
use crate::doc_media::MEDIA_EXTENSIONS;
use crate::file_io::{extension, unix_seconds_now, write_json};
use crate::scan::{ScanResult, rel_path};

const SEARCH_SCHEMA_VERSION: u8 = 3;
const CACHE_KEY_POLICY: &str =
    "sha256, recomputed only when size or mtime_ns changed or cache is missing";

pub(crate) fn write_static_artifacts(
    scan: &ScanResult,
    options: &PrepareOptions,
    docs: &DocumentBuild,
    search_stats: SearchArtifactStats,
) -> Result<()> {
    let index_dir = root_storage_dir(&scan.root)?;
    let media_files = scan
        .files
        .iter()
        .filter(|path| MEDIA_EXTENSIONS.contains(&extension(path).as_str()))
        .count();
    let manifest = json!({
        "schema_version": 1,
        "search_index_schema_version": SEARCH_SCHEMA_VERSION,
        "generated_at": unix_seconds_now(),
        "root": scan.root,
        "files": scan.signature.files,
        "folders": scan.signature.folders,
        "documents": docs.rows.len(),
        "chunks": docs.chunk_rows.len(),
        "docs_parsed": docs.parsed,
        "docs_reused": 0,
        "docs_failed": docs.failed,
        "parse_errors": 0,
        "deleted_since_last_index": 0,
        "mode": "agent_search",
        "non_destructive": true,
        "cache_key_policy": CACHE_KEY_POLICY,
        "owned_paths": OWNED_GENERATED_PATHS,
        "retired_cleanup_paths": RETIRED_GENERATED_PATHS,
        "parser_required_extensions": DOCUMENT_EXTENSIONS.iter().map(|ext| format!(".{ext}")).collect::<Vec<_>>(),
        "native_text_extensions": native_text_extensions(),
        "media_index": {
            "enabled": options.enable_media_index,
            "status": media_status(options.enable_media_index, media_files),
            "media_files": media_files,
            "max_mb": options.media_index_max_mb,
            "note": "image/audio/video OCR-ASR is opt-in; metadata is recorded by default"
        },
        "source_tree_signature": scan.signature,
        "build_output": {"excluded": !options.include_build_output},
        "search_index_bytes": search_index_bytes(&index_dir),
        "index_dir": index_dir,
        "database": database_path()?,
        "llm_wiki": index_dir.join("wiki/index.md"),
        "knowledge_graph": index_dir.join("knowledge_graph.json"),
        "graph_routes": index_dir.join("graph_routes.jsonl"),
        "llm_wiki_schema": index_dir.join("llm_wiki_schema.md"),
        "llm_wiki_sources": search_stats.rows,
        "knowledge_graph_nodes": search_stats.graph_nodes,
        "knowledge_graph_edges": search_stats.graph_edges,
    });
    replace_artifacts(
        &scan.root,
        &[
            ("manifest", manifest.clone()),
            ("corpus_profile", json!({"schema_version": 1})),
            ("intent_taxonomy", json!({})),
            ("autorag_manifest", json!({"schema_version": 1})),
        ],
    )?;
    write_json(index_dir.join("manifest.json"), &manifest)?;
    write_json(
        index_dir.join("corpus_profile.json"),
        &json!({"schema_version": 1}),
    )?;
    write_json(index_dir.join("intent_taxonomy.json"), &json!({}))?;
    write_json(
        index_dir.join("autorag_manifest.json"),
        &json!({"schema_version": 1}),
    )?;
    write_markdown_files(scan, &manifest, options.skip_root_map)
}

const DISCOVERY_SCOPE: &str = "Apply Jikji only when ALL conditions hold: local file/folder/document discovery intent, an unknown target path or corpus content search, and an explicit or inferred bounded root. Exclude general QA, explanations, coding advice, web search, known-path reads or edits, stat/process/git/build/test/package commands, directory listings, and LSP symbols. Root existence or words file/search alone are not triggers. In mixed tasks only the discovery substep is routed. Retry, fallback, and stop rules apply only to discovery, not later reading, editing, or testing. Explicit Jikji administration requests are separate.";
const LLM_WIKI_SCHEMA: &str = "# Jikji LLM Wiki Schema\n\nAll paths are relative to this index directory.\n\n- `wiki/index.md`: wiki entry point.\n- `knowledge_graph.json`: corpus/source/folder/term graph.\n- `graph_routes.jsonl`: one low-token route row per source.\n";

fn write_markdown_files(scan: &ScanResult, manifest: &Value, skip_root_map: bool) -> Result<()> {
    let index_dir = root_storage_dir(&scan.root)?;
    let map = agent_map(scan, manifest);
    replace_artifacts(&scan.root, &[("agent_map", json!({"markdown": map}))])?;
    fs::write(index_dir.join("agent_map.md"), &map)
        .map_err(|source| io_error(index_dir.join("agent_map.md"), source))?;
    if !skip_root_map {
        fs::write(scan.root.join(ROOT_AGENT_MAP), &map)
            .map_err(|source| io_error(scan.root.join(ROOT_AGENT_MAP), source))?;
    }
    fs::write(
        index_dir.join("agent_routes.md"),
        format!("# Jikji Agent Routes\n\n{DISCOVERY_SCOPE}\nFor in-scope discovery, use `jikji find ROOT QUERY --json` first and follow handoff_action.\n"),
    )
    .map_err(|source| io_error(index_dir.join("agent_routes.md"), source))?;
    fs::write(
        index_dir.join("agent_skill_context.md"),
        format!("# Jikji Agent Skill Context\n\n{DISCOVERY_SCOPE}\n"),
    )
    .map_err(|source| io_error(index_dir.join("agent_skill_context.md"), source))?;
    fs::write(
        index_dir.join("human_guide.md"),
        "# Jikji Human Guide\n\nOriginal files were not moved, renamed, or deleted.\n",
    )
    .map_err(|source| io_error(index_dir.join("human_guide.md"), source))?;
    fs::write(index_dir.join("llm_wiki_schema.md"), LLM_WIKI_SCHEMA)
        .map_err(|source| io_error(index_dir.join("llm_wiki_schema.md"), source))?;
    Ok(())
}

fn agent_map(scan: &ScanResult, manifest: &Value) -> String {
    let mut lines = vec![
        "# Jikji Agent Map".to_owned(),
        String::new(),
        "Original files were not moved, renamed, or deleted.".to_owned(),
        DISCOVERY_SCOPE.to_owned(),
        format!("- Root: {}", scan.root.display()),
        format!("- Files: {}", manifest["files"]),
        format!("- Folders: {}", manifest["folders"]),
        String::new(),
        "## Files".to_owned(),
    ];
    lines.extend(
        scan.files
            .iter()
            .map(|path| format!("- {}", rel_path(&scan.root, path))),
    );
    lines.push(String::new());
    lines.join("\n")
}

fn media_status(enabled: bool, media_files: usize) -> &'static str {
    match (enabled, media_files) {
        (true, _) => "enabled_bounded",
        (false, 0) => "no_media_files",
        (false, _) => "metadata_only_opt_in_available",
    }
}

fn search_index_bytes(_index_dir: &std::path::Path) -> u64 {
    0
}
