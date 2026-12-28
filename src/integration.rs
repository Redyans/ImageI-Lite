//! Background actions for the two independent Windows integrations.
use crate::{platform::startup, preview, shell};
use std::{
    process::Command,
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

#[derive(Default)]
pub(crate) struct Panel {
    pub selected: Vec<String>,
    pub registered: Vec<String>,
    pub diagnostic: String,
    pub message: String,
    pub conflict: bool,
    pub login: Option<Result<startup::State, String>>,
    pub initialized: bool,
    task: Option<Receiver<Report>>,
    launch: Option<Receiver<Result<(), String>>>,
    restart_pending: bool,
}
struct Report {
    result: Result<String, String>,
    conflict: bool,
    diagnostic: String,
    login: Result<startup::State, String>,
    enabled: Vec<String>,
    reset: bool,
}
pub enum Action {
    Inspect,
    Shell(Vec<String>),
    Service(bool),
    Login(bool),
    Restart,
}

fn quicklook() -> bool {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
        System::Diagnostics::ToolHelp::*,
    };
    // Only check the process name, without accessing arguments, memory or files.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut row: PROCESSENTRY32W = std::mem::zeroed();
        row.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut row);
        while ok != 0 {
            let end = row
                .szExeFile
                .iter()
                .position(|&n| n == 0)
                .unwrap_or(row.szExeFile.len());
            if String::from_utf16_lossy(&row.szExeFile[..end]).eq_ignore_ascii_case("QuickLook.exe")
            {
                break;
            }
            ok = Process32NextW(snap, &mut row);
        }
        CloseHandle(snap);
        ok != 0
    }
}
fn service(enabled: bool) -> Result<String, String> {
    if !enabled {
        preview::stop();
        return if preview::running() {
            Err("服务仍在退出，请稍后重新检测".into())
        } else {
            Ok("已退出空格预览服务。开机启动由下方选项单独控制".into())
        };
    }
    if !preview::running() {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut child = Command::new(exe)
            .arg("--quick-listen")
            .spawn()
            .map_err(|e| format!("无法启动空格预览 · {e}"))?;
        for _ in 0..60 {
            thread::sleep(Duration::from_millis(40));
            if let Ok(Some(status)) = child.try_wait() {
                if !status.success() {
                    return Err("启动失败，请检查通知区域和键盘监听权限".into());
                }
                break;
            }
            if preview::running() {
                break;
            }
        }
    }
    if preview::running() {
        Ok("空格预览已启动，可右击托盘图标退出".into())
    } else {
        Err("没有检测到预览服务，请重新检测或重试".into())
    }
}
impl Panel {
    pub fn busy(&self) -> bool {
        self.task.is_some()
    }
    pub fn submit(&mut self, ctx: &egui::Context, action: Action) {
        if self.busy() {
            self.restart_pending |= matches!(action, Action::Restart);
            return;
        }
        let reset = matches!(action, Action::Inspect | Action::Shell(_));
        let ctx = ctx.clone();
        let (send, recv) = mpsc::channel();
        self.task = Some(recv);
        self.message = "正在处理…".into();
        thread::spawn(move || {
            let result = match action {
                Action::Inspect => Ok(String::new()),
                Action::Shell(exts) => shell::apply(&exts),
                Action::Service(value) => service(value),
                Action::Restart => service(false).and_then(|_| service(true)),
                Action::Login(value) => startup::quick_enabled(value).map(|_| {
                    if value {
                        "已启用空格预览开机启动"
                    } else {
                        "已关闭空格预览开机启动"
                    }
                    .into()
                }),
            };
            let _ = send.send(Report {
                result,
                conflict: quicklook(),
                diagnostic: shell::diagnostic(),
                login: startup::quick_status(),
                enabled: shell::enabled(),
                reset,
            });
            ctx.request_repaint();
        });
    }
    pub fn launch_file(&mut self, ctx: &egui::Context, file: std::path::PathBuf) {
        if self.launch.is_some() {
            return;
        }
        let (send, receive) = mpsc::channel();
        self.launch = Some(receive);
        let ctx = ctx.clone();
        thread::spawn(move || {
            let result = std::env::current_exe()
                .and_then(|exe| Command::new(exe).arg("--preview").arg(file).spawn())
                .map(|_| ())
                .map_err(|e| format!("无法启动预览窗口 · {e}"));
            let _ = send.send(result);
            ctx.request_repaint();
        });
    }
    pub fn poll(&mut self, ctx: &egui::Context, notice: &mut String) {
        if let Some(rx) = &self.launch {
            let outcome = match rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => Some(Err("预览启动中断，请重试".into())),
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(outcome) = outcome {
                self.launch = None;
                if let Err(message) = outcome {
                    self.message.clone_from(&message);
                    *notice = message;
                } else if notice == "正在启动快速预览…" {
                    notice.clear();
                }
            }
        }
        let Some(rx) = &self.task else { return };
        let report = match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Err(_) => {
                self.task = None;
                self.message = "操作未完成，请重新检测".into();
                return;
            }
            Ok(r) => r,
        };
        self.task = None;
        self.message = report.result.unwrap_or_else(|e| e);
        self.login = Some(report.login);
        self.conflict = report.conflict;
        self.diagnostic = report.diagnostic;
        self.registered = report.enabled;
        if report.reset {
            self.selected.clone_from(&self.registered);
        }
        self.initialized = true;
        if std::mem::take(&mut self.restart_pending) && preview::running() {
            self.submit(ctx, Action::Restart);
        }
    }
}
impl Drop for Panel {
    fn drop(&mut self) {
        // Finish a pending registry change before terminating our process.
        if let Some(rx) = self.task.take() {
            let _ = rx.recv();
        }
    }
}
