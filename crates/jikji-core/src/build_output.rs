//! Build output and git-ignored files are left out of an index by default.
//!
//! A `target/`, `dist/` or `build/` folder next to a project file (`Cargo.toml`, `package.json`, ...)
//! holds what a build wrote: thousands of copies and intermediate files that crowd the real source
//! out of every result. Inside a git work tree the repository's own `.gitignore` files say what is
//! generated. A folder named `build` that holds someone's documents, with no project file beside it,
//! is kept. `PrepareOptions::include_build_output` turns all of this off.
//!
//! The scan that builds an index and the walk that checks whether it is still fresh use the same
//! rules, so a skipped folder never makes an index look out of date.

use std::path::{Path, PathBuf};

use ignore::Match;
use ignore::gitignore::{Gitignore, GitignoreBuilder};

/// Folder names a build tool writes into, skipped when a project file sits next to them.
const BUILD_DIR_NAMES: &[&str] = &["target", "dist", "build", "out", ".next", ".nuxt"];

/// Files that mark the folder holding them as a code project.
const PROJECT_MARKERS: &[&str] = &[
    "Cargo.toml",
    "package.json",
    "pyproject.toml",
    "setup.py",
    "go.mod",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "settings.gradle.kts",
    "CMakeLists.txt",
    "Makefile",
    "meson.build",
    "tsconfig.json",
    "deno.json",
    "composer.json",
    "Gemfile",
    "mix.exs",
    "pubspec.yaml",
    "Package.swift",
];

/// Decides, folder by folder while a tree is walked from its root, what is build output.
pub struct BuildOutputFilter {
    enabled: bool,
    /// `.gitignore` matchers of the folders on the current walk path, outermost first, each with
    /// the folder it was read from. Only folders inside a git work tree have one.
    gitignores: Vec<(PathBuf, Gitignore)>,
    /// Whether the folder being walked is inside a git work tree.
    in_work_tree: bool,
}

/// What `enter_dir` changed, to undo with `leave_dir` once the folder is done.
#[derive(Debug, Clone, Copy, Default)]
pub struct DirRules {
    added_matcher: bool,
    entered_work_tree: bool,
}

impl BuildOutputFilter {
    /// `include_build_output = true` keeps everything (the behaviour before this filter existed).
    /// `root` itself is read by the first `enter_dir(root)`; the `.gitignore` files of the folders
    /// above it, up to the top of its git work tree, are read here.
    pub fn new(root: &Path, include_build_output: bool) -> Self {
        let mut filter = Self {
            enabled: !include_build_output,
            gitignores: Vec::new(),
            in_work_tree: false,
        };
        if filter.enabled
            && let Some(top) = git_work_tree_top(root)
        {
            filter.in_work_tree = true;
            let mut chain: Vec<PathBuf> = root
                .ancestors()
                .skip(1)
                .take_while(|dir| dir.starts_with(&top))
                .map(Path::to_path_buf)
                .collect();
            chain.reverse();
            for dir in chain {
                filter.push_dir_rules(&dir);
            }
        }
        filter
    }

    /// Reads the `.gitignore` of `dir` before its entries are judged, when `dir` is inside a git
    /// work tree (a folder holding `.git` starts one). Pass the result to `leave_dir`.
    pub fn enter_dir(&mut self, dir: &Path) -> DirRules {
        if !self.enabled {
            return DirRules::default();
        }
        let entered_work_tree = !self.in_work_tree && dir.join(".git").exists();
        if entered_work_tree {
            self.in_work_tree = true;
        }
        let added_matcher = self.in_work_tree && self.push_dir_rules(dir);
        DirRules {
            added_matcher,
            entered_work_tree,
        }
    }

    pub fn leave_dir(&mut self, rules: DirRules) {
        if rules.added_matcher {
            self.gitignores.pop();
        }
        if rules.entered_work_tree {
            self.in_work_tree = false;
        }
    }

    /// True when the entry `name` inside `parent` is build output or git-ignored.
    pub fn skips(&self, parent: &Path, name: &str, is_dir: bool) -> bool {
        if !self.enabled {
            return false;
        }
        if is_dir && BUILD_DIR_NAMES.contains(&name) && is_project_dir(parent) {
            return true;
        }
        let path = parent.join(name);
        // The innermost `.gitignore` that has an opinion wins, as in git.
        for (dir, matcher) in self.gitignores.iter().rev() {
            let Ok(relative) = path.strip_prefix(dir) else {
                continue;
            };
            match matcher.matched(relative, is_dir) {
                Match::Ignore(_) => return true,
                Match::Whitelist(_) => return false,
                Match::None => {}
            }
        }
        false
    }

    fn push_dir_rules(&mut self, dir: &Path) -> bool {
        let file = dir.join(".gitignore");
        if !file.is_file() {
            return false;
        }
        let mut builder = GitignoreBuilder::new(dir);
        // A malformed line is skipped; the other lines still apply.
        let _ = builder.add(&file);
        match builder.build() {
            Ok(matcher) if !matcher.is_empty() => {
                self.gitignores.push((dir.to_path_buf(), matcher));
                true
            }
            _ => false,
        }
    }
}

fn is_project_dir(dir: &Path) -> bool {
    PROJECT_MARKERS
        .iter()
        .any(|marker| dir.join(marker).is_file())
}

/// The top folder of the git work tree holding `dir`, if any (a `.git` folder or file).
fn git_work_tree_top(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find(|candidate| candidate.join(".git").exists())
        .map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_build_folder_beside_a_project_file_is_skipped_and_a_document_folder_is_not() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("app");
        fs::create_dir_all(project.join("target")).unwrap();
        fs::write(project.join("Cargo.toml"), "[package]").unwrap();
        let papers = temp.path().join("papers");
        fs::create_dir_all(papers.join("build")).unwrap();

        let filter = BuildOutputFilter::new(temp.path(), false);
        assert!(filter.skips(&project, "target", true));
        assert!(
            !filter.skips(&project, "target", false),
            "a file named target"
        );
        assert!(
            !filter.skips(&papers, "build", true),
            "no project file beside it"
        );
        assert!(!filter.skips(&project, "src", true));

        let keep_all = BuildOutputFilter::new(temp.path(), true);
        assert!(!keep_all.skips(&project, "target", true));
    }

    #[test]
    fn gitignore_rules_apply_inside_a_work_tree_with_negation_and_nesting() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir_all(repo.join("logs")).unwrap();
        fs::create_dir_all(repo.join("sub")).unwrap();
        fs::write(repo.join(".gitignore"), "logs/\n*.tmp\n!keep.tmp\n").unwrap();
        fs::write(repo.join("sub/.gitignore"), "local.txt\n").unwrap();

        let mut filter = BuildOutputFilter::new(&repo, false);
        let added = filter.enter_dir(&repo);
        assert!(filter.skips(&repo, "logs", true));
        assert!(filter.skips(&repo, "a.tmp", false));
        assert!(!filter.skips(&repo, "keep.tmp", false));
        assert!(!filter.skips(&repo, "notes.md", false));

        let sub = repo.join("sub");
        let added_sub = filter.enter_dir(&sub);
        assert!(filter.skips(&sub, "local.txt", false));
        assert!(
            filter.skips(&sub, "b.tmp", false),
            "outer rules still apply"
        );
        filter.leave_dir(added_sub);
        assert!(
            !filter.skips(&repo, "local.txt", false),
            "inner rules end with the folder"
        );
        filter.leave_dir(added);
    }

    #[test]
    fn gitignore_files_outside_a_work_tree_are_not_rules() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join(".gitignore"), "*.md\n").unwrap();
        let mut filter = BuildOutputFilter::new(temp.path(), false);
        filter.enter_dir(temp.path());
        assert!(!filter.skips(temp.path(), "notes.md", false));
    }

    #[test]
    fn a_root_below_the_top_of_a_work_tree_inherits_its_gitignore() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let inner = repo.join("pkg");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir_all(&inner).unwrap();
        fs::write(repo.join(".gitignore"), "*.gen\n").unwrap();
        let mut filter = BuildOutputFilter::new(&inner, false);
        filter.enter_dir(&inner);
        assert!(filter.skips(&inner, "x.gen", false));
    }

    #[test]
    fn an_unreadable_or_malformed_gitignore_does_not_fail_the_walk() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::write(repo.join(".gitignore"), "[\n\u{0}\nok.log\n").unwrap();
        let mut filter = BuildOutputFilter::new(&repo, false);
        filter.enter_dir(&repo);
        assert!(filter.skips(&repo, "ok.log", false));
    }
}
