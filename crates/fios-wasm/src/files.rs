//! The files of an app as the page hands them over: first every path, then
//! the bytes of the few files the rules ask for.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use fios_inspect::AppFiles;
use fios_inspect::macho::{self, BinaryInfo};

enum Given {
    Plist(Vec<u8>),
    /// Only what was read from it: an app's binary can be hundreds of MB.
    Binary(Option<BinaryInfo>),
}

pub struct GivenFiles {
    paths: BTreeSet<String>,
    given: BTreeMap<String, Given>,
    /// Files that exist and were asked for, but were not given yet.
    needed: RefCell<BTreeSet<String>>,
}

impl GivenFiles {
    pub const fn new() -> Self {
        Self { paths: BTreeSet::new(), given: BTreeMap::new(), needed: RefCell::new(BTreeSet::new()) }
    }

    pub fn with_paths<'a>(paths: impl Iterator<Item = &'a str>) -> Self {
        Self { paths: paths.map(String::from).collect(), ..Self::new() }
    }

    pub fn add(&mut self, path: &str, bytes: &[u8]) {
        let given =
            if path.ends_with(".plist") { Given::Plist(bytes.to_vec()) } else { Given::Binary(macho::read(bytes)) };
        self.given.insert(path.to_string(), given);
    }

    pub fn take_needed(&self) -> BTreeSet<String> {
        self.needed.take()
    }

    fn get(&self, path: &str) -> Option<&Given> {
        let given = self.given.get(path);
        if given.is_none() && self.paths.contains(path) {
            self.needed.borrow_mut().insert(path.to_string());
        }
        given
    }
}

impl AppFiles for GivenFiles {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        match self.get(path)? {
            Given::Plist(bytes) => Some(bytes.clone()),
            Given::Binary(_) => None,
        }
    }

    fn list(&self, folder: &str) -> Vec<String> {
        let names: BTreeSet<&str> = self
            .paths
            .iter()
            .filter_map(|p| p.strip_prefix(folder)?.strip_prefix('/')?.split('/').next())
            .filter(|name| !name.is_empty())
            .collect();
        names.into_iter().map(String::from).collect()
    }

    fn binary(&self, path: &str) -> Option<BinaryInfo> {
        match self.get(path)? {
            Given::Binary(info) => info.clone(),
            Given::Plist(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// Asked file by file as the page does it, an app gives the facts the
    /// command reads from disk.
    #[test]
    fn same_facts_as_from_disk() {
        let app = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/Sample.app");
        let all = ["Info.plist", "PlugIns/Widget.appex/Info.plist", "Assets/unused.plist"];
        let on_disk: Vec<&str> = all.into_iter().filter(|p| app.join(p).exists()).collect();
        let mut files = GivenFiles::with_paths(on_disk.into_iter().chain(["Assets/unused.plist"]));
        let mut asked = Vec::new();
        let facts = loop {
            let facts = fios_inspect::inspect_files(&app.display().to_string(), &files);
            let needed = files.take_needed();
            if needed.is_empty() {
                break facts;
            }
            for path in needed {
                files.add(&path, &std::fs::read(app.join(&path)).unwrap());
                asked.push(path);
            }
        };
        assert_eq!(facts, Some(fios_inspect::inspect(&app).unwrap()));
        assert!(!asked.iter().any(|p| p.starts_with("Assets")), "{asked:?}");
    }
}
