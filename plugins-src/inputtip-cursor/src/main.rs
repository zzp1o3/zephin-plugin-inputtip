//! Zephin 插件示例：输入法光标（Input Tip）
//!
//! 行为对齐旧版 PowerToys「输入法光标」扩展：
//! 轮询当前焦点窗口的输入法状态（大写锁定 > 中文 > 英文），按状态把 17 个系统光标角色
//! 替换为对应素材目录中的 .cur/.ani；停用/退出时调用 SystemParametersInfo(SPI_SETCURSORS)
//! 让 Windows 按注册表重载用户原本的整套光标。
//!
//! 同时支持两种运行方式：
//! - 无参数：作为 Zephin 插件子进程，通过 stdin/stdout 的 JSON-RPC 2.0（每行一条 JSON）通信；
//! - `--selftest` / `--apply CN|EN|Caps` / `--restore`：排障与验收用的一次性命令。

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use serde_json::{json, Value};

// ───────────────────────────── 输入法状态

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputState {
    Chinese,
    English,
    CapsLock,
}

impl InputState {
    fn name(self) -> &'static str {
        match self {
            InputState::Chinese => "中文输入",
            InputState::English => "英文输入",
            InputState::CapsLock => "大写锁定",
        }
    }
}

fn probe_state() -> InputState {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Input::Ime::ImmGetDefaultIMEWnd;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, GetKeyboardLayout, VK_CAPITAL,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, SendMessageTimeoutW,
        GUITHREADINFO, GUITHREADINFO_FLAGS, SMTO_ABORTIFHUNG, WM_IME_CONTROL,
    };
    unsafe {
        if (GetKeyState(VK_CAPITAL.0 as i32) & 1) != 0 {
            return InputState::CapsLock;
        }
        let foreground = GetForegroundWindow();
        if foreground.0.is_null() {
            return InputState::English;
        }
        let mut focus = HWND::default();
        let thread_id = GetWindowThreadProcessId(foreground, None);
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            flags: GUITHREADINFO_FLAGS::default(),
            ..Default::default()
        };
        if GetGUIThreadInfo(thread_id, &mut info).is_ok() && !info.hwndFocus.0.is_null() {
            focus = info.hwndFocus;
        }
        if focus.0.is_null() {
            focus = foreground;
        }
        let layout = GetKeyboardLayout(thread_id);
        if (layout.0 as usize & 0xFF) != 0x04 {
            return InputState::English;
        }
        let ime = ImmGetDefaultIMEWnd(focus);
        if ime.0.is_null() {
            return InputState::English;
        }
        let query = |command: usize| -> i32 {
            let mut result: usize = 0;
            let ok = SendMessageTimeoutW(
                ime,
                WM_IME_CONTROL,
                windows::Win32::Foundation::WPARAM(command),
                windows::Win32::Foundation::LPARAM(0),
                SMTO_ABORTIFHUNG,
                200,
                Some(&mut result as *mut usize),
            );
            if ok.0 == 0 { 0 } else { result as i32 }
        };
        let opened = query(0x0005); // IMC_GETOPENSTATUS
        let conversion = query(0x0001); // IMC_GETCONVERSIONMODE
        if conversion == 0 {
            return if opened != 0 { InputState::Chinese } else { InputState::English };
        }
        if opened == 0 {
            return InputState::English;
        }
        if (conversion & 1) != 0 { InputState::Chinese } else { InputState::English }
    }
}

// ───────────────────────────── 系统光标角色与切换

const ROLES: &[(&str, i32, &[&str])] = &[
    ("Arrow", 32512, &["ARROW"]),
    ("IBeam", 32513, &["IBEAM"]),
    ("Wait", 32514, &["WAIT"]),
    ("Crosshair", 32515, &["CROSSHAIR", "CROSS"]),
    ("UpArrow", 32516, &["UPARROW"]),
    ("NWPen", 32631, &["NWPEN", "PEN"]),
    ("SizeNWSE", 32642, &["SIZENWSE", "SIZENW"]),
    ("SizeNESW", 32643, &["SIZENESW", "SIZENES"]),
    ("SizeWE", 32644, &["SIZEWE"]),
    ("SizeNS", 32645, &["SIZENS"]),
    ("SizeAll", 32646, &["SIZEALL"]),
    ("No", 32648, &["NO"]),
    ("Hand", 32649, &["HAND"]),
    ("AppStarting", 32650, &["APPSTARTING"]),
    ("Help", 32651, &["HELP"]),
    ("Pin", 32671, &["PIN"]),
    ("Person", 32672, &["PERSON"]),
];

fn scan_directory(directory: &Path) -> HashMap<i32, PathBuf> {
    let mut result = HashMap::new();
    let Ok(read) = std::fs::read_dir(directory) else {
        return result;
    };
    for entry in read.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let upper = stem.to_uppercase();
        for (_, id, stems) in ROLES {
            if stems.iter().any(|candidate| *candidate == upper) {
                result.insert(*id, path.clone());
                break;
            }
        }
    }
    result
}

fn expand_env(value: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = value.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '%' {
            if let Some(end) = chars[i + 1..].iter().position(|c| *c == '%') {
                let name: String = chars[i + 1..i + 1 + end].iter().collect();
                if let Some(v) = std::env::var_os(&name) {
                    out.push_str(&v.to_string_lossy());
                    i = i + end + 2;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// 单次应用素材的结果：计数只按素材真实命中/成功替换统计，回退注册表原路径单独记录。
#[derive(Clone, Debug, Default)]
struct ApplyReport {
    dir_exists: bool,
    material_files: usize,
    applied: usize,
    fallback: usize,
    failed: usize,
    failed_roles: Vec<String>,
    fallback_roles: Vec<String>,
}

impl ApplyReport {
    fn to_json(&self) -> Value {
        json!({
            "dir_exists": self.dir_exists,
            "material_files": self.material_files,
            "applied": self.applied,
            "fallback": self.fallback,
            "failed": self.failed,
            "failed_roles": self.failed_roles,
            "fallback_roles": self.fallback_roles,
        })
    }
}

fn cursor_file_loadable(path: &Path) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{DestroyCursor, LoadCursorFromFileW};
    use windows::core::PCWSTR;
    if !path.is_file() {
        return false;
    }
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide_compat()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        match LoadCursorFromFileW(PCWSTR(wide.as_ptr())) {
            Ok(handle) => {
                // 未交给 SetSystemCursor 接管，需要自行释放。
                let _ = DestroyCursor(handle);
                true
            }
            Err(_) => false,
        }
    }
}

struct CursorSwitcher {
    origin_paths: HashMap<i32, PathBuf>,
}

impl CursorSwitcher {
    fn new() -> Self {
        let mut origin_paths = HashMap::new();
        let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
        if let Ok(key) = hkcu.open_subkey(r"Control Panel\Cursors") {
            for (name, id, _) in ROLES {
                if let Ok(value) = key.get_value::<String, _>(*name) {
                    if !value.trim().is_empty() {
                        let path = PathBuf::from(expand_env(value.trim()));
                        if path.is_file() {
                            origin_paths.insert(*id, path);
                        }
                    }
                }
            }
        }
        Self { origin_paths }
    }

    fn origin_count(&self) -> usize {
        self.origin_paths.len()
    }

    fn apply(&self, directory: &Path) -> ApplyReport {
        let dir_exists = directory.is_dir();
        let files = if dir_exists {
            scan_directory(directory)
        } else {
            HashMap::new()
        };
        let mut report = ApplyReport {
            dir_exists,
            material_files: files.len(),
            ..Default::default()
        };
        for (name, id, _) in ROLES {
            if let Some(path) = files.get(id) {
                if set_cursor_from_file(*id, path) {
                    report.applied += 1;
                } else {
                    report.failed += 1;
                    report.failed_roles.push((*name).to_string());
                }
            } else if let Some(path) = self.origin_paths.get(id) {
                // 素材缺少该角色时回退到注册表原光标，避免留下上一次状态的残留角色；
                // 但这不算素材命中/替换成功。
                if set_cursor_from_file(*id, path) {
                    report.fallback += 1;
                    report.fallback_roles.push((*name).to_string());
                } else {
                    report.failed += 1;
                    report.failed_roles.push((*name).to_string());
                }
            } else {
                report.failed += 1;
                report.failed_roles.push((*name).to_string());
            }
        }
        report
    }

    fn restore(&self) -> bool {
        use windows::Win32::UI::WindowsAndMessaging::{
            SystemParametersInfoW, SPI_SETCURSORS, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
        };
        unsafe {
            SystemParametersInfoW(
                SPI_SETCURSORS,
                0,
                None::<*mut std::ffi::c_void>,
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
            .is_ok()
        }
    }
}

fn set_cursor_from_file(id: i32, path: &Path) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        DestroyCursor, LoadCursorFromFileW, SetSystemCursor, SYSTEM_CURSOR_ID,
    };
    use windows::core::PCWSTR;
    if !path.is_file() {
        return false;
    }
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide_compat()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let Ok(handle) = LoadCursorFromFileW(PCWSTR(wide.as_ptr())) else {
            return false;
        };
        // 成功后句柄归系统所有，仅失败时释放（每条角色都重新 Load，避免重复使用已被接管的句柄）。
        if SetSystemCursor(handle, SYSTEM_CURSOR_ID(id as u32)).is_err() {
            let _ = DestroyCursor(handle);
            return false;
        }
        true
    }
}

trait OsStrWide {
    fn encode_wide_compat(&self) -> std::os::windows::ffi::EncodeWide<'_>;
}

impl OsStrWide for std::ffi::OsStr {
    fn encode_wide_compat(&self) -> std::os::windows::ffi::EncodeWide<'_> {
        use std::os::windows::ffi::OsStrExt;
        self.encode_wide()
    }
}

// ───────────────────────────── 设置与核心

#[derive(Clone)]
struct Settings {
    enabled: bool,
    cursor_root: String,
    cursor_cn: String,
    cursor_en: String,
    cursor_caps: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            cursor_root: String::new(),
            cursor_cn: "绿色-24px".into(),
            cursor_en: "蓝色-24px".into(),
            cursor_caps: "红色-24px".into(),
        }
    }
}

impl Settings {
    /// 容错解析：缺失/为 null/类型不对的字段回落默认值，忽略未知字段（面向未来兼容）。
    fn from_value(value: &Value) -> Self {
        let mut s = Settings::default();
        let get_bool = |key: &str| value.get(key).and_then(Value::as_bool);
        let get_str = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
        if let Some(v) = get_bool("enabled") {
            s.enabled = v;
        }
        if let Some(v) = get_str("cursor_root") {
            s.cursor_root = v;
        }
        if let Some(v) = get_str("cursor_cn").filter(|v| !v.trim().is_empty()) {
            s.cursor_cn = v;
        }
        if let Some(v) = get_str("cursor_en").filter(|v| !v.trim().is_empty()) {
            s.cursor_en = v;
        }
        if let Some(v) = get_str("cursor_caps").filter(|v| !v.trim().is_empty()) {
            s.cursor_caps = v;
        }
        s
    }

    fn root(&self, plugin_dir: &Path) -> PathBuf {
        if !self.cursor_root.trim().is_empty() {
            PathBuf::from(self.cursor_root.trim())
        } else {
            plugin_dir.join("assets").join("cursors")
        }
    }

    fn directory(&self, state: InputState, plugin_dir: &Path) -> PathBuf {
        let sub = match state {
            InputState::Chinese => &self.cursor_cn,
            InputState::English => &self.cursor_en,
            InputState::CapsLock => &self.cursor_caps,
        };
        let sub_path = PathBuf::from(sub.trim());
        if sub_path.is_absolute() {
            sub_path
        } else {
            self.root(plugin_dir).join(sub_path)
        }
    }
}

/// 上次应用光标的残留标记文件：正常还原后删除；强杀/崩溃残留时下次启动据此恢复。
fn residue_marker_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(std::env::temp_dir);
    base.join("Zephin").join("inputtip-cursor.applied")
}

struct Core {
    settings: Settings,
    plugin_dir: PathBuf,
    active: bool,
    applied: Option<InputState>,
    switcher: CursorSwitcher,
    /// 是否维护残留标记（服务模式开启；一次性 --apply/selftest 不写标记）。
    track_residue: bool,
    last_report: Option<(InputState, ApplyReport)>,
}

impl Core {
    fn new(plugin_dir: PathBuf, settings: Settings, track_residue: bool) -> Self {
        let mut core = Self {
            settings,
            plugin_dir,
            active: false,
            applied: None,
            switcher: CursorSwitcher::new(),
            track_residue,
            last_report: None,
        };
        if track_residue {
            core.recover_stale_residue();
        }
        core
    }

    fn mark_applied(&self) {
        if !self.track_residue {
            return;
        }
        let path = residue_marker_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let content = format!(
            "{{\"pid\":{},\"applied\":true}}",
            std::process::id()
        );
        if let Err(err) = std::fs::write(&path, content) {
            eprintln!(
                "[inputtip] 写入光标应用标记失败（{}）：{err}",
                path.display()
            );
        }
    }

    fn clear_marker(&self) {
        if !self.track_residue {
            return;
        }
        let path = residue_marker_path();
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => eprintln!(
                "[inputtip] 清理光标应用标记失败（{}）：{err}",
                path.display()
            ),
        }
    }

    /// 启动时检查上次异常退出残留：标记存在说明上次应用后没有执行还原（强杀/崩溃/panic=abort）。
    fn recover_stale_residue(&mut self) {
        let path = residue_marker_path();
        if !path.is_file() {
            return;
        }
        let ok = self.switcher.restore();
        if ok {
            eprintln!(
                "[inputtip] 检测到上次异常退出遗留的光标状态（{}），已按注册表还原系统光标",
                path.display()
            );
            self.clear_marker();
        } else {
            eprintln!(
                "[inputtip] 检测到上次异常退出遗留的光标状态，但还原失败，将在后续操作时重试"
            );
        }
    }

    /// 执行 SPI_SETCURSORS 还原；仅在成功时清除 applied 与残留标记，失败则保留状态以便重试。
    fn restore_cursors(&mut self) -> bool {
        let ok = self.switcher.restore();
        if ok {
            self.applied = None;
            self.clear_marker();
            eprintln!("[inputtip] 已按注册表还原系统光标");
        } else {
            eprintln!("[inputtip] 还原系统光标失败，保留状态以便重试");
        }
        ok
    }

    fn restore_if_needed(&mut self) -> bool {
        if self.applied.is_none() {
            return false;
        }
        self.restore_cursors()
    }

    fn apply_state(&mut self, state: InputState) {
        let dir = self.settings.directory(state, &self.plugin_dir);
        let report = self.switcher.apply(&dir);
        self.applied = Some(state);
        self.mark_applied();
        if !report.dir_exists {
            eprintln!(
                "[inputtip] 错误：素材目录不存在：{}（状态 {}）",
                dir.display(),
                state.name()
            );
        } else if report.material_files == 0 {
            eprintln!(
                "[inputtip] 错误：素材目录中没有可识别的光标文件：{}（状态 {}）",
                dir.display(),
                state.name()
            );
        }
        if report.failed > 0 {
            eprintln!(
                "[inputtip] 警告：{} 个光标角色替换失败：{}",
                report.failed,
                report.failed_roles.join("、")
            );
        }
        if !report.fallback_roles.is_empty() {
            eprintln!(
                "[inputtip] 提示：素材缺少 {} 个角色，已回退注册表原光标：{}",
                report.fallback,
                report.fallback_roles.join("、")
            );
        }
        eprintln!(
            "[inputtip] 状态切换：{} -> {}（素材命中 {}/{}，替换 {} 个角色，回退 {}，失败 {}）",
            state.name(),
            dir.display(),
            report.applied,
            report.material_files,
            report.applied,
            report.fallback,
            report.failed
        );
        self.last_report = Some((state, report));
    }

    /// 使用已缓存的状态轮询（探测在独立线程执行，避免 RPC 线程被 SendMessageTimeout 阻塞）。
    fn poll_cached(&mut self, cached: Option<InputState>) {
        if !self.active {
            return;
        }
        if !self.settings.enabled {
            if self.applied.is_some() {
                self.restore_if_needed();
            }
            return;
        }
        let Some(state) = cached else {
            return;
        };
        if self.applied != Some(state) {
            self.apply_state(state);
        }
    }

    fn deactivate(&mut self) {
        self.active = false;
        self.restore_if_needed();
    }
}

// ───────────────────────────── JSON-RPC 服务循环

fn write_json(value: &Value) {
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{}", value);
    let _ = stdout.flush();
}

fn respond_result(id: &Value, result: Value) {
    write_json(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
}

fn respond_error(id: &Value, code: i32, message: &str) {
    write_json(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    }));
}

fn default_plugin_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn cached_input_state(raw: u8) -> Option<InputState> {
    match raw {
        0 => Some(InputState::Chinese),
        1 => Some(InputState::English),
        2 => Some(InputState::CapsLock),
        _ => None,
    }
}

fn run_server() -> i32 {
    let exe_dir = default_plugin_dir();
    let mut core = Core::new(exe_dir.clone(), Settings::default(), true);
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            match line {
                Ok(l) => {
                    if tx.send(l).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
    // 前台窗口/输入法探测放到独立线程：RPC 线程只读原子缓存，不再调用同步 SendMessageTimeout。
    let probe_shared = Arc::new(AtomicU8::new(u8::MAX));
    let probe_stop = Arc::new(AtomicBool::new(false));
    let probe_value = probe_shared.clone();
    let probe_stop_thread = probe_stop.clone();
    let probe_thread = std::thread::Builder::new()
        .name("inputtip-probe".into())
        .spawn(move || {
            while !probe_stop_thread.load(Ordering::SeqCst) {
                let state = probe_state();
                probe_value.store(state as u8, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(50));
            }
        })
        .ok();
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let Ok(msg) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
                let id = msg.get("id").cloned().unwrap_or(Value::Null);
                let params = msg.get("params").cloned().unwrap_or(Value::Null);
                let has_id = msg.get("id").is_some();
                match method {
                    "initialize" => {
                        if let Some(dir) = params.get("plugin_dir").and_then(Value::as_str) {
                            if !dir.trim().is_empty() {
                                core.plugin_dir = PathBuf::from(dir);
                            }
                        }
                        if let Some(settings) = params.get("settings") {
                            core.settings = Settings::from_value(settings);
                        }
                        core.active = false;
                        // 先还原已应用的光标，再清空状态；还原失败时保留 applied 供后续重试。
                        core.restore_if_needed();
                        if has_id {
                            respond_result(
                                &id,
                                json!({
                                    "ok": true,
                                    "protocol_version": 1,
                                    "plugin_id": "com.zephin.inputtip-cursor",
                                    "version": env!("CARGO_PKG_VERSION")
                                }),
                            );
                        }
                    }
                    "activate" => {
                        // 重复 activate 前若仍处于已应用状态，先还原旧状态再重新开始。
                        core.restore_if_needed();
                        core.active = true;
                        if has_id {
                            respond_result(&id, json!({ "ok": true }));
                        }
                    }
                    "deactivate" => {
                        core.deactivate();
                        if has_id {
                            respond_result(&id, json!({ "ok": true }));
                        }
                    }
                    "settings_changed" => {
                        let previous = core.settings.clone();
                        if let Some(settings) = params.get("settings") {
                            core.settings = Settings::from_value(settings);
                        }
                        let config_changed = previous.enabled != core.settings.enabled
                            || previous.cursor_root != core.settings.cursor_root
                            || previous.cursor_cn != core.settings.cursor_cn
                            || previous.cursor_en != core.settings.cursor_en
                            || previous.cursor_caps != core.settings.cursor_caps;
                        if !core.settings.enabled {
                            // 关闭总开关：立即还原系统光标（先还原，成功后再清空 applied）。
                            core.restore_if_needed();
                        } else if config_changed {
                            // 配置变化：先还原旧状态，再清空 applied 让下一轮按新配置重新应用。
                            core.restore_if_needed();
                            core.applied = None;
                        }
                        if has_id {
                            respond_result(&id, json!({ "ok": true }));
                        }
                    }
                    "invoke" => {
                        let command = params
                            .get("command")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let result = match command {
                            "restore" => {
                                let ok = core.restore_cursors();
                                json!({
                                    "ok": ok,
                                    "message": if ok { "已还原系统光标" } else { "还原系统光标失败" }
                                })
                            }
                            "open_cursor_root" => {
                                let root = core.settings.root(&core.plugin_dir);
                                let result = std::fs::create_dir_all(&root)
                                    .map_err(|e| format!("创建素材根目录失败: {e}"))
                                    .and_then(|_| {
                                        std::process::Command::new("explorer.exe")
                                            .arg(&root)
                                            .spawn()
                                            .map(|_| ())
                                            .map_err(|e| format!("打开素材根目录失败: {e}"))
                                    });
                                match result {
                                    Ok(()) => json!({
                                        "ok": true,
                                        "path": root.display().to_string(),
                                        "message": format!("已打开素材根目录：{}", root.display())
                                    }),
                                    Err(err) => json!({ "ok": false, "message": err }),
                                }
                            }
                            "selftest" => selftest_json(&core),
                            other => json!({ "ok": false, "message": format!("未知命令: {other}") }),
                        };
                        if has_id {
                            respond_result(&id, result);
                        }
                    }
                    "shutdown" => {
                        core.deactivate();
                        if has_id {
                            respond_result(&id, json!({ "ok": true }));
                        }
                        break;
                    }
                    _ => {
                        if has_id {
                            respond_error(&id, -32601, &format!("Method not found: {method}"));
                        }
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let cached = cached_input_state(probe_shared.load(Ordering::SeqCst));
                core.poll_cached(cached);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                core.deactivate();
                break;
            }
        }
    }
    core.deactivate();
    probe_stop.store(true, Ordering::SeqCst);
    if let Some(thread) = probe_thread {
        let _ = thread.join();
    }
    0
}

fn selftest_json(core: &Core) -> Value {
    let state = probe_state();
    let mut states = serde_json::Map::new();
    let mut missing = 0u32;
    for st in [InputState::Chinese, InputState::English, InputState::CapsLock] {
        let dir = core.settings.directory(st, &core.plugin_dir);
        let files = scan_directory(&dir);
        let count = files.len();
        let loadable = files.values().filter(|p| cursor_file_loadable(p)).count();
        if count == 0 || loadable == 0 {
            missing += 1;
        }
        states.insert(
            format!("{st:?}"),
            json!({
                "directory": dir.display().to_string(),
                "dir_exists": dir.is_dir(),
                "files": count,
                "loadable": loadable,
                "total_roles": ROLES.len(),
            }),
        );
    }
    let last_apply = core.last_report.as_ref().map(|(st, report)| {
        json!({
            "state": format!("{st:?}"),
            "report": report.to_json(),
        })
    });
    json!({
        "current_state": format!("{state:?}"),
        "origin_cursors": core.switcher.origin_count(),
        "total_roles": ROLES.len(),
        "missing_states": missing,
        "states": states,
        "applied_state": core.applied.map(|s| format!("{s:?}")),
        "last_apply": last_apply,
        "residue_marker_present": residue_marker_path().is_file(),
    })
}

fn selftest_cli() -> i32 {
    let plugin_dir = default_plugin_dir();
    let core = Core::new(plugin_dir, Settings::default(), false);
    println!("当前检测到的状态：{:?}", probe_state());
    println!(
        "注册表原光标：{}/{}（还原时按注册表整套重载）",
        core.switcher.origin_count(),
        ROLES.len()
    );
    let mut missing = 0;
    for st in [InputState::Chinese, InputState::English, InputState::CapsLock] {
        let dir = core.settings.directory(st, &core.plugin_dir);
        let files = scan_directory(&dir);
        let count = files.len();
        let loadable = files.values().filter(|p| cursor_file_loadable(p)).count();
        println!(
            "{st:?} -> {}（目录存在={}，认出 {count}/{} 个光标文件，可加载 {loadable} 个）",
            dir.display(),
            dir.is_dir(),
            ROLES.len()
        );
        if count == 0 || loadable == 0 {
            missing += 1;
        }
    }
    if missing == 0 { 0 } else { 2 }
}

fn apply_once(state_text: &str) -> i32 {
    let state = match state_text.to_uppercase().as_str() {
        "CN" => InputState::Chinese,
        "EN" => InputState::English,
        "CAPS" => InputState::CapsLock,
        _ => {
            eprintln!("--apply 不认识的状态：{state_text}（可选 CN / EN / Caps）");
            return 1;
        }
    };
    let plugin_dir = default_plugin_dir();
    let mut core = Core::new(plugin_dir, Settings::default(), false);
    core.apply_state(state);
    let applied = core
        .last_report
        .as_ref()
        .map(|(_, report)| report.applied)
        .unwrap_or(0);
    let report_count = core
        .last_report
        .as_ref()
        .map(|(_, report)| report.material_files)
        .unwrap_or(0);
    println!("{state:?} 已应用（素材 {report_count} 个角色，成功替换 {applied} 个）");
    if applied > 0 { 0 } else { 2 }
}

fn restore_once() -> i32 {
    let switcher = CursorSwitcher::new();
    let ok = switcher.restore();
    println!("{}", if ok { "已按注册表重载系统光标" } else { "还原失败" });
    if ok { 0 } else { 2 }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("--selftest") => selftest_cli(),
        Some("--apply") => args.get(1).map(|s| apply_once(s)).unwrap_or(1),
        Some("--restore") => restore_once(),
        _ => run_server(),
    };
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_tolerates_missing_and_invalid_fields() {
        let s = Settings::from_value(&json!({
            "enabled": false,
            "cursor_root": "C:/cursors",
            "cursor_cn": "  ",
            "cursor_en": 123
        }));
        assert!(!s.enabled);
        assert_eq!(s.cursor_root, "C:/cursors");
        // 空字符串/类型错误回落默认值。
        assert_eq!(s.cursor_cn, "绿色-24px");
        assert_eq!(s.cursor_en, "蓝色-24px");
        assert_eq!(s.cursor_caps, "红色-24px");
    }

    #[test]
    fn cached_state_mapping_handles_unknown() {
        assert_eq!(cached_input_state(0), Some(InputState::Chinese));
        assert_eq!(cached_input_state(1), Some(InputState::English));
        assert_eq!(cached_input_state(2), Some(InputState::CapsLock));
        assert_eq!(cached_input_state(u8::MAX), None);
    }
}
