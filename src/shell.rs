//! Optional Explorer thumbnail registration. Never change a ProgID, UserChoice,
//! default open command or the machine hive. Only the bridge runs in Explorer.
use std::{
    collections::BTreeSet,
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use winreg::{
    enums::{HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE},
    RegKey,
};

const ID: &str = "{D41B48D2-A0F9-4C32-8204-CB8C345E32FA}";
const HANDLER: &str = "{E357FCCD-A995-4576-B01F-234630154E96}";
const BACKUP: &str = r"Software\ImageILite\ThumbnailBackup";
const DLL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ImageIThumb.dll"));

fn com_key() -> String {
    format!(r"Software\Classes\CLSID\{ID}")
}
fn server_key() -> String {
    format!(r"{}\InprocServer32", com_key())
}
fn handler(ext: &str) -> String {
    format!(r"Software\Classes\.{ext}\ShellEx\{HANDLER}")
}

fn optional<T>(value: io::Result<T>) -> io::Result<Option<T>> {
    match value {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
fn normalize(input: &str) -> io::Result<String> {
    let ext = input.strip_prefix('.').unwrap_or(input);
    if ext.is_empty() || ext.len() > 16 || !ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "无效的缩略图扩展名",
        ));
    }
    Ok(ext.to_ascii_lowercase())
}
fn owned(key: &RegKey) -> io::Result<bool> {
    Ok(optional(key.get_value::<String, _>(""))?.is_some_and(|s| s.eq_ignore_ascii_case(ID)))
}

fn journal(root: &RegKey) -> io::Result<Vec<String>> {
    let Some(keys) = optional(root.open_subkey(BACKUP))? else {
        return Ok(vec![]);
    };
    keys.enum_keys().map(|name| normalize(&name?)).collect()
}
fn active(root: &RegKey) -> io::Result<Vec<String>> {
    let mut list = Vec::new();
    for ext in journal(root)? {
        if let Some(key) = optional(root.open_subkey(handler(&ext)))? {
            if owned(&key)? {
                list.push(ext)
            }
        }
    }
    list.sort();
    Ok(list)
}

/// Return the lowercase extension names currently handled by us (no leading dot).
pub fn enabled() -> Vec<String> {
    active(&RegKey::predef(HKEY_CURRENT_USER)).unwrap_or_default()
}

fn default_value(root: &RegKey, key: &str) -> Option<String> {
    root.open_subkey(key).ok()?.get_value("").ok()
}
fn local_path(value: &str) -> bool {
    let value = value.strip_prefix(r"\\?\").unwrap_or(value);
    let bytes = value.as_bytes();
    if bytes.len() < 4
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || bytes[2] != b'\\'
        || value.contains('"')
    {
        return false;
    }
    let root = [bytes[0] as u16, 58, 92, 0];
    // Skip mapped network drives. The bridge applies this check to assets too.
    matches!(
        unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) },
        2 | 3 | 6
    )
}
fn installed(server: &str) -> bool {
    let mut path = server.trim().trim_matches('"').to_owned();
    for var in [
        "SystemRoot",
        "windir",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "LocalAppData",
        "CommonProgramFiles",
    ] {
        let marker = format!("%{var}%");
        if path
            .to_ascii_lowercase()
            .starts_with(&marker.to_ascii_lowercase())
        {
            if let Ok(value) = env::var(var) {
                path.replace_range(..marker.len(), &value);
            }
            break;
        }
    }
    // A non-absolute COM path can be a Windows component found via the loader.
    // Unknown paths are left untouched. Only a confirmed missing local binary
    // permits temporary replacement of an existing provider.
    !local_path(&path)
        || !matches!(fs::metadata(path),Err(ref error) if error.kind()==io::ErrorKind::NotFound)
}
fn existing_provider(root: &RegKey, classes: &RegKey, ext: &str) -> bool {
    let mut types = vec![format!(".{ext}"), format!(r"SystemFileAssociations\.{ext}")];
    if let Some(progid) = default_value(classes, &types[0]) {
        types.push(progid)
    }
    let choice =
        format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.{ext}\UserChoice");
    if let Ok(key) = root.open_subkey(choice) {
        if let Ok(progid) = key.get_value::<String, _>("ProgId") {
            types.push(progid)
        }
    }
    for kind in types {
        let Some(id) = default_value(classes, &format!(r"{kind}\ShellEx\{HANDLER}")) else {
            continue;
        };
        if id.eq_ignore_ascii_case(ID) || id.is_empty() {
            continue;
        }
        if let Some(path) = default_value(classes, &format!(r"CLSID\{id}\InprocServer32")) {
            if installed(&path) {
                return true;
            }
        } else if classes.open_subkey(format!(r"CLSID\{id}")).is_ok() {
            return true;
        }
    }
    false
}

fn attach(root: &RegKey, ext: &str) -> io::Result<()> {
    let path = handler(ext);
    let backup = format!(r"{BACKUP}\{ext}");
    let leaf = optional(root.open_subkey(&path))?;
    if let Some(key) = &leaf {
        if owned(key)? && root.open_subkey(&backup).is_ok() {
            return Ok(());
        }
    }
    // Write the recovery record before touching the binding. Save the original
    // type and bytes, including an explicit empty string vs an absent value.
    let previous = match &leaf {
        Some(key) if !owned(key)? => optional(key.get_raw_value(""))?,
        _ => None,
    };
    let (record, _) = root.create_subkey(backup)?;
    if let Some(value) = &previous {
        record.set_raw_value("Previous", value)?
    } else {
        optional(record.delete_value("Previous"))?;
    }
    record.set_value("Created", &u32::from(leaf.is_none()))?;
    for (flag, ancestor) in [
        ("CreatedShell", format!(r"Software\Classes\.{ext}\ShellEx")),
        ("CreatedExt", format!(r"Software\Classes\.{ext}")),
    ] {
        record.set_value(
            flag,
            &u32::from(optional(root.open_subkey(&ancestor))?.is_none()),
        )?;
    }
    root.create_subkey(path)?.0.set_value("", &ID)
}

fn prune_created(root: &RegKey, record: &RegKey, flag: &str, path: &str) -> io::Result<()> {
    if record.get_value::<u32, _>(flag).unwrap_or_default() == 1 {
        if let Some(key) = optional(root.open_subkey(path))? {
            let info = key.query_info()?;
            if info.sub_keys == 0 && info.values == 0 {
                drop(key);
                optional(root.delete_subkey(path))?;
            }
        }
    }
    Ok(())
}

fn detach(root: &RegKey, ext: &str) -> io::Result<()> {
    let path = handler(ext);
    let backup = format!(r"{BACKUP}\{ext}");
    let record = root.open_subkey(&backup)?;
    if let Some(key) = optional(root.open_subkey_with_flags(&path, KEY_READ | KEY_SET_VALUE))? {
        // If another product took over after activation, leave its binding intact.
        if owned(&key)? {
            if let Some(value) = optional(record.get_raw_value("Previous"))? {
                key.set_raw_value("", &value)?;
            } else {
                key.delete_value("")?;
            }
        }
    }
    // Keep any pre-existing key or new data written by another application.
    prune_created(root, &record, "Created", &path)?;
    prune_created(
        root,
        &record,
        "CreatedShell",
        &format!(r"Software\Classes\.{ext}\ShellEx"),
    )?;
    prune_created(
        root,
        &record,
        "CreatedExt",
        &format!(r"Software\Classes\.{ext}"),
    )?;
    drop(record);
    root.delete_subkey(&backup)
}

fn install_dll(directory: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(directory)?;
    let path = directory.join("ImageIThumb.dll");
    match fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
    {
        Ok(mut file) => {
            if let Err(e) = file.write_all(DLL).and_then(|_| file.sync_all()) {
                drop(file);
                let _ = fs::remove_file(&path);
                return Err(e);
            }
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            if fs::metadata(&path)?.len() != DLL.len() as u64 || fs::read(&path)? != DLL {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "已存在的缩略图组件与此版本不符，请检查本地组件目录",
                ));
            }
        }
        Err(e) => return Err(e),
    }
    Ok(path)
}

fn configure(
    root: &RegKey,
    classes: &RegKey,
    extensions: &[String],
    exe: &Path,
    directory: &Path,
) -> io::Result<String> {
    let requested: BTreeSet<_> = extensions
        .iter()
        .map(|s| normalize(s))
        .collect::<io::Result<_>>()?;
    let (wanted, skipped): (Vec<String>, Vec<String>) = requested
        .into_iter()
        .partition(|ext| !existing_provider(root, classes, ext));
    let before = journal(root)?;
    if !wanted.is_empty() {
        let viewer = exe.to_str().filter(|s| local_path(s)).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "请将程序放在本地磁盘再启用缩略图",
            )
        })?;
        let dll = install_dll(directory)?;
        let (class, _) = root.create_subkey(com_key())?;
        class.set_value("", &"Image I Lite Thumbnail Provider")?;
        // File paths are necessary for sidecar previews. Explorer cannot marshal
        // IInitializeWithFile to its stream-only surrogate. Pixels are still
        // decoded in our own bounded child process, never in the COM host.
        class.set_value("DisableProcessIsolation", &1u32)?;
        let (server, _) = class.create_subkey("InprocServer32")?;
        server.set_value("Viewer", &viewer)?;
        server.set_value("ThreadingModel", &"Apartment")?;
        server.set_value("", &dll.as_os_str())?;
        for ext in &wanted {
            attach(root, ext)?
        }
    }
    for ext in before {
        if !wanted.contains(&ext) {
            detach(root, &ext)?
        }
    }
    if wanted.is_empty() {
        optional(root.delete_subkey_all(com_key()))?;
        optional(root.delete_subkey(BACKUP))?;
    }
    let mut message = if wanted.is_empty() {
        "本工具缩略图扩展已关闭".to_string()
    } else {
        format!("已启用 {} 种格式的缩略图", wanted.len())
    };
    if !skipped.is_empty() {
        message.push_str(&format!("，保留已有处理器（{}）", skipped.join("、")));
    }
    if wanted.is_empty() {
        let path = directory.join("ImageIThumb.dll");
        if fs::metadata(&path).is_ok_and(|m| m.len() == DLL.len() as u64)
            && fs::read(&path).is_ok_and(|b| b == DLL)
        {
            if fs::remove_file(path).is_err() {
                message.push_str("。组件仍在使用，注销后可再次清理")
            } else {
                let _ = fs::remove_dir(directory);
            }
        }
    }
    Ok(message)
}

fn local_directory() -> io::Result<PathBuf> {
    let appdata = env::var_os("LOCALAPPDATA")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "找不到本地应用数据目录"))?;
    Ok(PathBuf::from(appdata)
        .join("ImageILite")
        .join("Shell")
        .join(env!("CARGO_PKG_VERSION")))
}

/// An explicit empty selection removes only our own registration.
pub fn apply(extensions: &[String]) -> Result<String, String> {
    let result = (|| {
        configure(
            &RegKey::predef(HKEY_CURRENT_USER),
            &RegKey::predef(HKEY_CLASSES_ROOT),
            extensions,
            &env::current_exe()?,
            &local_directory()?,
        )
    })();
    crate::notify_associations_changed();
    result.map_err(|e| format!("更改缩略图设置失败，请检查权限后重试或关闭扩展。{e}"))
}

pub fn diagnostic() -> String {
    let root = RegKey::predef(HKEY_CURRENT_USER);
    match active(&root) {
        Err(err) => format!("读取缩略图设置失败。{err}"),
        Ok(ext) if ext.is_empty() => "缩略图扩展未启用".into(),
        Ok(ext) => {
            let valid = root.open_subkey(server_key()).ok().is_some_and(|key| {
                key.get_value::<String, _>("Viewer").ok().map(PathBuf::from)
                    == env::current_exe().ok()
                    && key.get_value::<String, _>("").ok().is_some_and(|path| {
                        local_path(&path)
                            && Path::new(&path).is_file()
                            && Some(PathBuf::from(&path))
                                == local_directory().ok().map(|p| p.join("ImageIThumb.dll"))
                    })
            });
            if valid {
                format!("已注册 {} 种格式的缩略图", ext.len())
            } else {
                "组件缺失或程序路径已变化，请重新应用缩略图设置".into()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Sandbox {
        path: String,
        dir: PathBuf,
    }
    impl Sandbox {
        fn new(case: &str) -> Self {
            let name = format!("ImageIThumb-{case}-{}", std::process::id());
            Self {
                path: format!(r"Software\ImageILite\Tests\{name}"),
                dir: env::temp_dir().join(format!("中文 路径 {name}")),
            }
        }
        fn root(&self) -> RegKey {
            RegKey::predef(HKEY_CURRENT_USER)
                .create_subkey(&self.path)
                .unwrap()
                .0
        }
    }
    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(&self.path);
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
    #[test]
    fn registration_preserves_defaults_and_previous_binding_and_move() {
        let scope = Sandbox::new("recover");
        let root = scope.root();
        let classes = root.create_subkey(r"Software\Classes").unwrap().0;
        let old = classes.create_subkey(".psd").unwrap().0;
        old.set_value("", &"Original.Editor").unwrap();
        let key = root.create_subkey(handler("psd")).unwrap().0;
        key.set_value("", &"{Absent-Provider}").unwrap();
        key.set_value("Other", &9u32).unwrap();
        let ext = vec![".PSD".to_string(), "psd".to_string(), "ma".to_string()];
        for name in ["原 文件.exe", "新 位置.exe"] {
            let exe = scope.dir.join(name);
            configure(&root, &classes, &ext, &exe, &scope.dir).unwrap();
            assert_eq!(active(&root).unwrap(), ["ma", "psd"]);
            assert_eq!(default_value(&root, &handler("psd")).unwrap(), ID);
            assert_eq!(
                root.open_subkey(server_key())
                    .unwrap()
                    .get_value::<String, _>("Viewer")
                    .unwrap(),
                exe.to_str().unwrap()
            );
        }
        let other = root
            .open_subkey_with_flags(handler("ma"), KEY_SET_VALUE)
            .unwrap();
        other.set_value("", &"NewProvider").unwrap();
        configure(&root, &classes, &[], Path::new(""), &scope.dir).unwrap();
        assert_eq!(old.get_value::<String, _>("").unwrap(), "Original.Editor");
        assert_eq!(key.get_value::<String, _>("").unwrap(), "{Absent-Provider}");
        assert_eq!(key.get_value::<u32, _>("Other").unwrap(), 9);
        assert_eq!(default_value(&root, &handler("ma")).unwrap(), "NewProvider");
        assert!(root.open_subkey(com_key()).is_err());
        assert!(active(&root).unwrap().is_empty());
        assert!(!scope.dir.join("ImageIThumb.dll").exists());
    }
    #[test]
    fn existing_working_provider_is_skipped_and_unsafe_names_rejected() {
        let scope = Sandbox::new("preserve");
        let root = scope.root();
        let classes = root.create_subkey(r"Software\Classes").unwrap().0;
        let original = root.create_subkey(handler("max")).unwrap().0;
        original.set_value("", &"{Vendor}").unwrap();
        let current = env::current_exe().unwrap();
        classes
            .create_subkey(r"CLSID\{Vendor}\InprocServer32")
            .unwrap()
            .0
            .set_value("", &current.as_os_str())
            .unwrap();
        let apply = |s: &str| configure(&root, &classes, &[s.into()], &current, &scope.dir);
        assert!(apply(".max").unwrap().contains("已有处理器"));
        assert_eq!(original.get_value::<String, _>("").unwrap(), "{Vendor}");
        assert!(apply(r"evil\entry").is_err());
        assert!(apply("").is_err());
        assert!(!scope.dir.exists());
        apply("mb").unwrap();
        configure(&root, &classes, &[], &current, &scope.dir).unwrap();
        assert!(root.open_subkey(handler("mb")).is_err());
        assert!(classes.open_subkey(".mb").is_err());
    }
    #[test]
    #[cfg(debug_assertions)]
    fn com_provider_premultiplies_alpha_in_an_isolated_process() {
        let scope = Sandbox::new("probe");
        let dll = install_dll(&scope.dir).unwrap();
        let sample = scope.dir.join("测试 样图.dds");
        fs::write(&sample, b"dummy").unwrap();
        let probe = scope.dir.join("测试 进程.exe");
        fs::copy(concat!(env!("OUT_DIR"), "/ImageIProbe.exe"), &probe).unwrap();
        let result = std::process::Command::new(probe)
            .arg(dll)
            .arg(sample)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}
