//! Current-user Windows login startup. Reading state never changes the registry.
use std::{io, path::Path};
use winreg::{
    enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE},
    RegKey,
};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "ImageILite";
const QUICK: &str = "ImageILite.QuickPreview";

pub(crate) fn quick_status() -> Result<State, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    read_named(&RegKey::predef(HKEY_CURRENT_USER), RUN_KEY, &exe, QUICK).map_err(|e| e.to_string())
}
pub(crate) fn quick_enabled(enabled: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    write_named(
        &RegKey::predef(HKEY_CURRENT_USER),
        RUN_KEY,
        &exe,
        enabled,
        QUICK,
    )
    .map_err(|e| e.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Disabled,
    Enabled,
    Stale,
}

pub(crate) fn status() -> Result<State, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    read_at(&RegKey::predef(HKEY_CURRENT_USER), RUN_KEY, &exe).map_err(|e| e.to_string())
}

pub(crate) fn set_enabled(enabled: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    write_at(&RegKey::predef(HKEY_CURRENT_USER), RUN_KEY, &exe, enabled).map_err(|e| e.to_string())
}

#[cfg(test)]
fn command(exe: &Path) -> io::Result<String> {
    startup_command(exe, VALUE_NAME)
}
fn startup_command(exe: &Path, name: &str) -> io::Result<String> {
    let text = exe.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "程序路径包含无效的 Unicode 字符",
        )
    })?;
    if !exe.is_absolute() || text.contains('"') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "无效的程序路径",
        ));
    }
    let flag = if name == QUICK {
        "--quick-listen"
    } else {
        "--autostart"
    };
    let command = format!("\"{text}\" {flag}");
    Ok(command)
}

fn read_at(root: &RegKey, key: &str, exe: &Path) -> io::Result<State> {
    read_named(root, key, exe, VALUE_NAME)
}

fn read_named(root: &RegKey, key: &str, exe: &Path, name: &str) -> io::Result<State> {
    let key = match root.open_subkey_with_flags(key, KEY_READ) {
        Ok(key) => key,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(State::Disabled),
        Err(e) => return Err(e),
    };
    let value: String = match key.get_value(name) {
        Ok(value) => value,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(State::Disabled),
        Err(e) => return Err(e),
    };
    let expected = startup_command(exe, name)?;
    Ok(if value.trim().eq_ignore_ascii_case(&expected) {
        State::Enabled
    } else {
        State::Stale
    })
}

fn write_at(root: &RegKey, key: &str, exe: &Path, enabled: bool) -> io::Result<()> {
    write_named(root, key, exe, enabled, VALUE_NAME)
}

fn write_named(root: &RegKey, key: &str, exe: &Path, enabled: bool, name: &str) -> io::Result<()> {
    if enabled {
        let command = startup_command(exe, name)?;
        let (key, _) = root.create_subkey(key)?;
        key.set_value(name, &command)
    } else {
        let key = match root.open_subkey_with_flags(key, KEY_SET_VALUE) {
            Ok(key) => key,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        match key.delete_value(name) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_command_quotes_spaces_and_chinese_paths() {
        assert_eq!(
            command(Path::new(r"G:\工具 目录\ImageI-Lite.exe")).unwrap(),
            "\"G:\\工具 目录\\ImageI-Lite.exe\" --autostart"
        );
        assert!(command(Path::new("relative.exe")).is_err());
        assert!(command(Path::new(r#"G:\bad"path.exe"#)).is_err());
        assert!(command(Path::new(&format!(r"G:\{}\app.exe", "中".repeat(260)))).is_ok());
    }

    #[test]
    fn isolated_registry_toggle_move_and_unrelated_value_are_preserved() {
        // Exercise the same implementation using a private key, never the user's Run key.
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let test_key = format!(r"Software\ImageILite\Tests\Startup-{}", std::process::id());
        struct Cleanup<'a>(&'a RegKey, &'a str);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let _ = self.0.delete_subkey_all(self.1);
            }
        }
        let _cleanup = Cleanup(&hkcu, &test_key);
        let exe = Path::new(r"G:\工具 目录\ImageI-Lite.exe");
        let moved = Path::new(r"G:\新位置\ImageI-Lite.exe");
        assert_eq!(read_at(&hkcu, &test_key, exe).unwrap(), State::Disabled);
        write_at(&hkcu, &test_key, exe, false).unwrap();
        write_at(&hkcu, &test_key, exe, true).unwrap();
        let key = hkcu
            .open_subkey_with_flags(&test_key, winreg::enums::KEY_ALL_ACCESS)
            .unwrap();
        write_named(&hkcu, &test_key, exe, true, QUICK).unwrap();
        assert_eq!(
            read_named(&hkcu, &test_key, exe, QUICK).unwrap(),
            State::Enabled
        );
        assert!(key
            .get_value::<String, _>(QUICK)
            .unwrap()
            .ends_with(" --quick-listen"));
        assert_eq!(
            read_named(&hkcu, &test_key, moved, QUICK).unwrap(),
            State::Stale
        );
        write_named(&hkcu, &test_key, exe, false, QUICK).unwrap();
        assert_eq!(
            read_named(&hkcu, &test_key, exe, QUICK).unwrap(),
            State::Disabled
        );
        key.set_value("UnrelatedTool", &"leave unchanged").unwrap();
        assert_eq!(
            key.get_value::<String, _>(VALUE_NAME).unwrap(),
            command(exe).unwrap()
        );
        assert_eq!(read_at(&hkcu, &test_key, exe).unwrap(), State::Enabled);
        assert_eq!(read_at(&hkcu, &test_key, moved).unwrap(), State::Stale);
        write_at(&hkcu, &test_key, moved, true).unwrap();
        assert_eq!(read_at(&hkcu, &test_key, moved).unwrap(), State::Enabled);
        write_at(&hkcu, &test_key, moved, false).unwrap();
        assert_eq!(read_at(&hkcu, &test_key, moved).unwrap(), State::Disabled);
        assert_eq!(
            key.get_value::<String, _>("UnrelatedTool").unwrap(),
            "leave unchanged"
        );
        write_at(&hkcu, &test_key, moved, false).unwrap();
    }
}
