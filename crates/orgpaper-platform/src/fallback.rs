//! Fallback for platforms without a v1 implementation (compiles, but OS
//! services report unsupported).

use std::path::{Path, PathBuf};

use super::Platform;

pub struct FallbackPlatform;

const UNSUPPORTED: &str = "unsupported on this platform";

impl Platform for FallbackPlatform {
    fn name(&self) -> &'static str {
        "other"
    }

    fn open_external(&self, _target: &Path) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    fn open_url(&self, _url: &str) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    fn reveal(&self, _path: &Path) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    fn trash(&self, _path: &Path) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    fn hunspell_dirs(&self) -> Vec<PathBuf> {
        vec![PathBuf::from("/usr/share/hunspell")]
    }
}
