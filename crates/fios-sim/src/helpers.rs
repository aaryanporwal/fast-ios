//! Small Objective-C programs fast-ios brings as source and compiles on this
//! Mac with Xcode, once per version of the source.

use std::path::PathBuf;
use std::time::Duration;

use fios_core::FiosError;
use fios_host::shell::{self, Cmd};
use sha2::{Digest, Sha256};

use crate::leftovers;

/// The compiled program, from the cache when this source already was.
/// `clang` is what follows `xcrun`, without the input and output files.
pub async fn compiled(name: &str, source: &str, clang: &[&str]) -> Result<PathBuf, FiosError> {
    // Under a test's fake Mac nothing compiles, and the real cache stays out of it.
    if shell::is_faked() {
        return Ok(PathBuf::from(name));
    }
    let hash = hex::encode(&Sha256::digest(source.as_bytes())[..6]);
    let dir = leftovers::cache_folder().join(name).join(hash);
    let binary = dir.join(name);
    if binary.exists() {
        return Ok(binary);
    }
    std::fs::create_dir_all(&dir)?;
    // Two agents may compile at once: each writes its own files.
    let unique = uuid::Uuid::new_v4().simple().to_string();
    let source_file = dir.join(format!("{unique}.m"));
    let temporary = dir.join(&unique);
    std::fs::write(&source_file, source)?;
    let (source_arg, out) = (source_file.to_string_lossy(), temporary.to_string_lossy());
    let compile = Cmd::new("/usr/bin/xcrun")
        .args(clang.iter().copied())
        .args([source_arg.as_ref(), "-o", out.as_ref()])
        .timeout(Duration::from_secs(120));
    let built = async {
        shell::run(compile).await?;
        shell::run(Cmd::new("/usr/bin/codesign").args(["-f", "-s", "-", out.as_ref()])).await
    }
    .await;
    let _ = std::fs::remove_file(&source_file);
    built?;
    std::fs::rename(&temporary, &binary)?;
    Ok(binary)
}
