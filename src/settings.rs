use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use winreg::{enums::HKEY_CURRENT_USER, RegKey};

const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ThemeMode {
    #[default]
    System,
    Dark,
    Light,
}

impl ThemeMode {
    pub(crate) const ALL: [Self; 3] = [Self::System, Self::Dark, Self::Light];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::System => "跟随系统",
            Self::Dark => "深色",
            Self::Light => "日间",
        }
    }

    pub(crate) fn is_light(self) -> bool {
        match self {
            Self::System => system_is_light(),
            Self::Dark => false,
            Self::Light => true,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub(crate) struct Quick {
    pub(crate) follow: bool,
    pub(crate) blur: bool,
    pub(crate) cache: bool,
}

impl Default for Quick {
    fn default() -> Self {
        Self {
            follow: true,
            blur: true,
            cache: true,
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Document {
    schema_version: u32,
    #[serde(default)]
    theme: ThemeMode,
    #[serde(default = "default_thumbnail_strip")]
    thumbnail_strip: bool,
    #[serde(default)]
    quick: Quick,
}

fn default_thumbnail_strip() -> bool {
    true
}

pub(crate) struct Store {
    pub(crate) theme: ThemeMode,
    pub(crate) thumbnail_strip: bool,
    pub(crate) quick: Quick,
    path: PathBuf,
    portable_path: PathBuf,
    fallback_path: Option<PathBuf>,
    pub(crate) notice: Option<String>,
}

impl Default for Store {
    fn default() -> Self {
        let portable_path = std::env::current_exe()
            .ok()
            .and_then(|path| {
                path.parent()
                    .map(|dir| dir.join("ImageI-Lite.settings.json"))
            })
            .unwrap_or_else(|| PathBuf::from("ImageI-Lite.settings.json"));
        let fallback_path = app_data_path();
        let mut store = Self {
            theme: ThemeMode::System,
            thumbnail_strip: true,
            quick: Quick::default(),
            path: portable_path.clone(),
            portable_path,
            fallback_path,
            notice: None,
        };
        store.read_existing();
        store
    }
}

impl Store {
    #[cfg(test)]
    pub(crate) fn isolated(path: PathBuf) -> Self {
        let mut store = Self {
            theme: ThemeMode::System,
            thumbnail_strip: true,
            quick: Quick::default(),
            path: path.clone(),
            portable_path: path,
            fallback_path: None,
            notice: None,
        };
        store.read_existing();
        store
    }

    pub(crate) fn is_light(&self) -> bool {
        self.theme.is_light()
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn set_theme(&mut self, theme: ThemeMode) -> Result<(), String> {
        self.theme = theme;
        self.persist()
    }

    pub(crate) fn set_thumbnail_strip(&mut self, shown: bool) -> Result<(), String> {
        self.thumbnail_strip = shown;
        self.persist()
    }

    pub(crate) fn set_quick(&mut self, options: Quick) -> Result<(), String> {
        let old = std::mem::replace(&mut self.quick, options);
        self.persist().inspect_err(|_| self.quick = old)
    }

    fn persist(&mut self) -> Result<(), String> {
        let document = Document {
            schema_version: SCHEMA_VERSION,
            theme: self.theme,
            thumbnail_strip: self.thumbnail_strip,
            quick: self.quick,
        };
        let bytes = serde_json::to_vec_pretty(&document).map_err(|e| e.to_string())?;
        match write_atomic(&self.portable_path, &bytes) {
            Ok(()) => {
                self.path = self.portable_path.clone();
                self.notice = None;
                Ok(())
            }
            Err(portable_error) => {
                let Some(path) = self.fallback_path.as_ref() else {
                    return Err(format!(
                        "无法保存设置到 {} · {portable_error}",
                        self.portable_path.display()
                    ));
                };
                write_atomic(path, &bytes).map_err(|fallback_error| {
                    format!(
                        "便携目录和用户配置目录都无法保存设置 · {portable_error} · {fallback_error}"
                    )
                })?;
                self.path = path.clone();
                self.notice = Some(format!("便携目录不可写，设置已保存在 {}", path.display()));
                Ok(())
            }
        }
    }

    fn read_existing(&mut self) {
        let candidates = [Some(self.portable_path.clone()), self.fallback_path.clone()];
        for path in candidates.into_iter().flatten() {
            let bytes = match fs::read(&path) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    self.notice = Some(format!("无法读取设置 {} · {error}", path.display()));
                    continue;
                }
            };
            match serde_json::from_slice::<Document>(&bytes) {
                Ok(doc) if doc.schema_version == SCHEMA_VERSION => {
                    self.theme = doc.theme;
                    self.thumbnail_strip = doc.thumbnail_strip;
                    self.quick = doc.quick;
                    self.path = path;
                    return;
                }
                Ok(doc) => {
                    self.notice = Some(format!(
                        "设置版本 {} 暂不支持，已使用默认选项",
                        doc.schema_version
                    ));
                }
                Err(error) => {
                    self.notice = Some(format!("设置文件损坏，已恢复默认选项 · {error}"));
                }
            }
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let backup = path.with_extension(format!("json.corrupt-{stamp}"));
            if let Err(error) = fs::rename(&path, &backup) {
                self.notice = Some(format!(
                    "{}；损坏文件未能备份 · {error}",
                    self.notice.clone().unwrap_or_default()
                ));
            } else {
                self.notice = Some(format!(
                    "{}；原文件已保留为 {}",
                    self.notice.clone().unwrap_or_default(),
                    backup.display()
                ));
            }
            self.path = path;
            return;
        }
    }
}

fn app_data_path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("APPDATA"))
        .map(PathBuf::from)
        .map(|root| root.join("ImageILite").join("settings.json"))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("设置目录无效"))?;
    fs::create_dir_all(parent)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temporary = parent.join(format!(".ImageI-Lite.{}.{}.tmp", std::process::id(), stamp));
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temporary)?;
    if let Err(error) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    drop(file);
    let result = fs::rename(&temporary, path);
    if result.is_err() && path.exists() {
        if let Err(error) = fs::remove_file(path).and_then(|_| fs::rename(&temporary, path)) {
            let _ = fs::remove_file(&temporary);
            Err(error)
        } else {
            Ok(())
        }
    } else {
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }
}

fn system_is_light() -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|key| key.get_value::<u32, _>("AppsUseLightTheme"))
        .is_ok_and(|value| value != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_names_and_json_are_stable() {
        assert_eq!(
            ThemeMode::ALL.map(ThemeMode::label),
            ["跟随系统", "深色", "日间"]
        );
        let encoded = serde_json::to_string(&Document {
            schema_version: SCHEMA_VERSION,
            theme: ThemeMode::Light,
            thumbnail_strip: true,
            quick: Quick::default(),
        })
        .unwrap();
        assert_eq!(
            encoded,
            r#"{"schema_version":1,"theme":"light","thumbnail_strip":true,"quick":{"follow":true,"blur":true,"cache":true}}"#
        );
        let old =
            serde_json::from_str::<Document>(r#"{"schema_version":1,"theme":"dark"}"#).unwrap();
        assert!(old.thumbnail_strip);
        assert!(ThemeMode::Light.is_light());
        assert!(!ThemeMode::Dark.is_light());
    }

    #[test]
    fn portable_settings_round_trip_and_corrupt_copy_are_preserved() {
        let root = std::env::temp_dir().join(format!("imagei-settings-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let path = root.join("settings.json");
        write_atomic(
            &path,
            &serde_json::to_vec(&Document {
                schema_version: SCHEMA_VERSION,
                theme: ThemeMode::Dark,
                thumbnail_strip: false,
                quick: Quick::default(),
            })
            .unwrap(),
        )
        .unwrap();
        let loaded: Document = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(loaded.theme, ThemeMode::Dark);
        assert!(!loaded.thumbnail_strip);
        fs::write(&path, b"not json").unwrap();
        let mut store = Store {
            theme: ThemeMode::System,
            thumbnail_strip: true,
            quick: Quick::default(),
            path: path.clone(),
            portable_path: path.clone(),
            fallback_path: None,
            notice: None,
        };
        store.read_existing();
        assert_eq!(store.theme, ThemeMode::System);
        assert!(store.thumbnail_strip);
        assert!(store.notice.as_deref().unwrap().contains("原文件已保留"));
        assert!(fs::read_dir(&root).unwrap().any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains("corrupt-")));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn thumbnail_visibility_is_persisted_with_theme_settings() {
        let root = std::env::temp_dir().join(format!("imagei-thumbnails-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let path = root.join("settings.json");
        let mut store = Store {
            theme: ThemeMode::System,
            thumbnail_strip: true,
            quick: Quick::default(),
            path: path.clone(),
            portable_path: path.clone(),
            fallback_path: None,
            notice: None,
        };
        store.set_thumbnail_strip(false).unwrap();
        store.set_theme(ThemeMode::Dark).unwrap();
        let loaded: Document = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(loaded.theme, ThemeMode::Dark);
        assert!(!loaded.thumbnail_strip);
        let _ = fs::remove_dir_all(root);
    }
}
