//! Loads tray_hook.dll, which sits next to our exe, so its hook procedure
//! can be installed into Explorer.
//!
//! Explorer keeps a hook DLL loaded for a while after the hook is removed,
//! which would lock the build output. So we load a copy named by its content
//! hash from our data directory: a rebuilt DLL gets a new name instead of
//! colliding with a locked one.

use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::WindowsAndMessaging::HOOKPROC;
use windows::core::{HSTRING, PCSTR};

use crate::logging;
use crate::win::{AppResult, Context};

const LIBRARY_FILE_NAME: &str = "tray_hook.dll";
const STAGED_PREFIX: &str = "tray_hook-";
const STAGED_EXTENSION: &str = ".dll";

#[derive(Clone, Copy)]
pub struct HookLibrary {
    pub instance: HINSTANCE,
    pub procedure: HOOKPROC,
}

impl HookLibrary {
    pub fn load() -> AppResult<Self> {
        let path = stage()?;
        let module = unsafe { LoadLibraryW(&HSTRING::from(path.as_path())) }
            .context(&format!("Couldn't load {}", path.display()))?;
        let name = tray_hook::HOOK_PROCEDURE_NAME;
        let address = unsafe { GetProcAddress(module, PCSTR(name.as_ptr().cast())) }
            .ok_or_else(|| format!("{} doesn't export {name:?}.", path.display()))?;
        // GetProcAddress returns a generic function pointer; the export has the HOOKPROC signature.
        let procedure = unsafe {
            std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT,
            >(address)
        };
        log_info!("hook: loaded path=\"{}\"", path.display());
        Ok(Self { instance: HINSTANCE::from(module), procedure: Some(procedure) })
    }
}

fn stage() -> AppResult<PathBuf> {
    let executable = std::env::current_exe().context("Couldn't find our own executable")?;
    let folder = executable.parent().ok_or("Our executable's path has no folder.")?;
    let source = folder.join(LIBRARY_FILE_NAME);
    let contents = fs::read(&source).context(&format!("Couldn't read {}", source.display()))?;

    let mut hasher = DefaultHasher::new();
    contents.hash(&mut hasher);
    let directory = logging::directory();
    fs::create_dir_all(&directory).context(&format!("Couldn't create {}", directory.display()))?;
    let staged = directory.join(format!("{STAGED_PREFIX}{:016x}{STAGED_EXTENSION}", hasher.finish()));
    remove_other_copies(&directory, &staged);
    if staged.exists() {
        return Ok(staged);
    }

    // Written under a temporary name first so a partly written file is never loaded.
    let temporary = directory.join(format!("{STAGED_PREFIX}{}.tmp", std::process::id()));
    fs::write(&temporary, &contents).context(&format!("Couldn't write {}", temporary.display()))?;
    fs::rename(&temporary, &staged).context(&format!("Couldn't rename to {}", staged.display()))?;
    Ok(staged)
}

/// Copies from earlier builds. One that an Explorer still has loaded can't be
/// deleted yet; a later start removes it.
fn remove_other_copies(directory: &Path, keep: &Path) {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) => {
            log_warn!("hook: read_dir failed: {error} path=\"{}\"", directory.display());
            return;
        }
    };
    for entry in entries {
        let path = match entry {
            Ok(entry) => entry.path(),
            Err(error) => {
                log_warn!("hook: read_dir entry failed: {error} path=\"{}\"", directory.display());
                continue;
            }
        };
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
        if path == keep || !name.starts_with(STAGED_PREFIX) || !name.ends_with(STAGED_EXTENSION) {
            continue;
        }
        match fs::remove_file(&path) {
            Ok(()) => log_info!("hook: old copy removed file={name}"),
            Err(error) => log_info!("hook: old copy kept file={name} error={error}"),
        }
    }
}
