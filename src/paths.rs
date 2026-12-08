//! Executable-relative project path resolver.
//!
//! Resolves `interface.json`, `resource/`, `runtime/`, `config/`, `debug/`, and
//! `crash.log` relative to the executable directory rather than the shell's CWD,
//! avoiding broken launches from shortcuts or Explorer file associations.

use std::env;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub root: PathBuf,
}

impl AppPaths {
    /// Resolve the application root directory with the following precedence:
    /// 1. `MAA_5771_ROOT` environment variable (if set and non-empty).
    /// 2. The directory containing `std::env::current_exe()` when it holds `interface.json`
    ///    (normal portable release layout).
    /// 3. In `cargo run` development builds (`target/debug` or `target/release`), walk up to
    ///    the workspace directory that contains `interface.json`.
    /// 4. Current working directory if it contains `interface.json`.
    /// 5. Fallback to executable directory (or CWD).
    pub fn resolve() -> Self {
        if let Ok(explicit) = env::var("MAA_5771_ROOT") {
            let trimmed = explicit.trim();
            if !trimmed.is_empty() {
                return Self {
                    root: PathBuf::from(trimmed),
                };
            }
        }

        let exe_dir = env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));

        if let Some(dir) = &exe_dir {
            if dir.join("interface.json").is_file() {
                return Self { root: dir.clone() };
            }
            // Handle `target/debug/Maa5771` and `target/release/Maa5771` dev runs.
            for ancestor in dir.ancestors().take(4) {
                if ancestor.join("interface.json").is_file() {
                    return Self {
                        root: ancestor.to_path_buf(),
                    };
                }
            }
        }

        if let Ok(cwd) = env::current_dir()
            && cwd.join("interface.json").is_file()
        {
            return Self { root: cwd };
        }

        Self {
            root: exe_dir
                .or_else(|| env::current_dir().ok())
                .unwrap_or_else(|| PathBuf::from(".")),
        }
    }

    pub fn from_root(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn interface_path(&self) -> PathBuf {
        self.root.join("interface.json")
    }

    pub fn config_path(&self) -> PathBuf {
        self.root.join("config").join("config.json")
    }

    pub fn debug_dir(&self) -> PathBuf {
        self.root.join("debug")
    }

    pub fn runtime_dir(&self) -> PathBuf {
        self.root.join("runtime")
    }

    pub fn default_image_dir(&self) -> PathBuf {
        self.root.join("resource").join("base").join("image")
    }

    pub fn crash_log_path(&self) -> PathBuf {
        self.root.join("crash.log")
    }

    /// Platform filename of the main MaaFramework dynamic library.
    pub fn maa_library_filename() -> &'static str {
        if cfg!(target_os = "windows") {
            "MaaFramework.dll"
        } else if cfg!(target_os = "macos") {
            "libMaaFramework.dylib"
        } else {
            "libMaaFramework.so"
        }
    }

    /// Candidate paths searched when dynamically loading MaaFramework.
    pub fn runtime_library_candidates(&self, custom_override: &str) -> Vec<PathBuf> {
        let lib_name = Self::maa_library_filename();
        let mut out = Vec::new();

        let trimmed = custom_override.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                out.push(p);
            } else {
                out.push(p.join(lib_name));
                out.push(p.join("bin").join(lib_name));
                out.push(p.join("lib").join(lib_name));
            }
        }

        out.push(self.runtime_dir().join(lib_name));
        out.push(self.runtime_dir().join("bin").join(lib_name));
        out.push(self.root.join(lib_name));

        if let Ok(sdk) = env::var("MAA_SDK_PATH") {
            let sdk = PathBuf::from(sdk);
            out.push(sdk.join("bin").join(lib_name));
            out.push(sdk.join("lib").join(lib_name));
        }

        out
    }

    /// First existing dynamic library candidate, if any.
    pub fn locate_maa_library(&self, custom_override: &str) -> Option<PathBuf> {
        self.runtime_library_candidates(custom_override)
            .into_iter()
            .find(|p| p.is_file())
    }
}

/// Best-effort open a local folder in the OS file manager without crashing.
pub fn open_in_file_manager(path: &Path) -> Result<(), String> {
    if !path.exists() {
        std::fs::create_dir_all(path)
            .map_err(|err| format!("无法创建目录 {}: {err}", path.display()))?;
    }
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = std::process::Command::new("explorer");
        c.arg(path);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(path);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(path);
        c
    };

    cmd.spawn()
        .map(|_| ())
        .map_err(|err| format!("无法打开目录 {}: {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_prioritize_custom_then_runtime_dir() {
        let paths = AppPaths::from_root("/opt/maa5771");
        let cands = paths.runtime_library_candidates("/custom/sdk");
        let lib = AppPaths::maa_library_filename();
        assert_eq!(cands[0], PathBuf::from("/custom/sdk").join(lib));
        assert_eq!(cands[1], PathBuf::from("/custom/sdk/bin").join(lib));
        assert!(cands.contains(&PathBuf::from("/opt/maa5771/runtime").join(lib)));
        assert!(cands.contains(&PathBuf::from("/opt/maa5771").join(lib)));
    }
}
