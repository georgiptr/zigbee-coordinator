use super::{Status, firewall, registry, remote, wide, wide_os, win, worker};
use crate::icon;
use std::{
    cell::{Cell, RefCell},
    fs, io,
    mem::{size_of, zeroed},
    net::Ipv4Addr,
    panic::{self, AssertUnwindSafe},
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{Arc, Mutex, PoisonError},
    thread::{self, JoinHandle},
};
use windows_sys::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM},
        Graphics::Gdi::{BITMAPINFO, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};
use zigbee_coordinator::{
    APP_NAME, VERSION,
    config::{Command, Config},
    control::{Control, Input, Mode},
};

const CALLBACK: u32 = WM_APP + 1;
const STATUS_CHANGED: u32 = WM_APP + 2;
const KEY_SELECT: u32 = NIN_SELECT | 1;
const PAUSE: usize = 1;
const STARTUP: usize = 2;
const LOG: usize = 3;
const FOLDER: usize = 4;
const EXIT: usize = 5;
const SINGLE: usize = 6;
const DOUBLE: usize = 7;
const LONG: usize = 8;
const REMOTE: usize = 9;
const FIREWALL_TIMER: usize = 1;

const NORMAL_CLASS: *const u16 = w!("ZigbeeCoordinator.Tray");
const DEVELOPMENT_CLASS: *const u16 = w!("ZigbeeCoordinator.Development.Tray");

struct Icon(HICON);

impl Icon {
    fn new(size: i32, rgb: [u8; 3], development: bool) -> io::Result<Self> {
        let pixels = icon::pixels(size as usize, rgb, development);
        // SAFETY: the DIB is sized for pixels.len() and both bitmaps are
        // released after CreateIconIndirect makes independent copies.
        unsafe {
            let mut info: BITMAPINFO = zeroed();
            info.bmiHeader.biSize = size_of_val(&info.bmiHeader) as u32;
            info.bmiHeader.biWidth = size;
            info.bmiHeader.biHeight = -size;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            let mut bits = null_mut();
            let bitmap =
                CreateDIBSection(null_mut(), &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bitmap.is_null() {
                return Err(io::Error::last_os_error());
            }
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast(), pixels.len());
            let mask = CreateBitmap(size, size, 1, 1, null());
            if mask.is_null() {
                let error = io::Error::last_os_error();
                DeleteObject(bitmap);
                return Err(error);
            }
            let image = CreateIconIndirect(&ICONINFO {
                fIcon: 1,
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: mask,
                hbmColor: bitmap,
            });
            DeleteObject(mask);
            DeleteObject(bitmap);
            if image.is_null() {
                Err(io::Error::last_os_error())
            } else {
                Ok(Self(image))
            }
        }
    }
}

impl Drop for Icon {
    fn drop(&mut self) {
        // SAFETY: the icon came from CreateIconIndirect and is owned here.
        unsafe { DestroyIcon(self.0) };
    }
}

struct Menu(HMENU);

impl Drop for Menu {
    fn drop(&mut self) {
        // SAFETY: this menu owns the CreatePopupMenu handle.
        unsafe { DestroyMenu(self.0) };
    }
}

struct Tray {
    exe: PathBuf,
    root: PathBuf,
    log: PathBuf,
    development: bool,
    explorer_restart: u32,
    icons: RefCell<[Icon; 4]>,
    status: RefCell<Status>,
    pending: Arc<Mutex<Option<Status>>>,
    config: Result<Arc<Config>, String>,
    control: Arc<Control>,
    listener: Arc<remote::Listener>,
    approval: RefCell<Option<firewall::Approval>>,
    requesting_firewall: Cell<bool>,
    visible: Cell<bool>,
    menu_open: Cell<bool>,
}

impl Tray {
    fn title(&self) -> String {
        let mode = if self.development {
            " (Development)"
        } else {
            ""
        };
        format!("{APP_NAME} {VERSION}{mode}")
    }

    fn icon_data(&self, window: HWND) -> NOTIFYICONDATAW {
        let status = self.status.borrow();
        let icon = self.icons.borrow()[status.color()].0;
        let text = format!("{} — {}", self.title(), status.status_text());
        let mut tip = [0; 128];
        for (slot, unit) in tip[..127].iter_mut().zip(text.encode_utf16()) {
            *slot = unit;
        }
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: window,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: CALLBACK,
            hIcon: icon,
            szTip: tip,
            ..NOTIFYICONDATAW::default()
        }
    }

    fn install(&self, window: HWND) -> io::Result<()> {
        let mut icon = self.icon_data(window);
        // SAFETY: icon references this live window and live icon handles.
        unsafe {
            win(Shell_NotifyIconW(NIM_ADD, &icon))?;
            self.visible.set(true);
            icon.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            win(Shell_NotifyIconW(NIM_SETVERSION, &icon))
        }
    }

    fn update(&self, window: HWND, status: Status) {
        *self.status.borrow_mut() = status;
        if self.visible.get() {
            let data = self.icon_data(window);
            // SAFETY: the notification icon is owned by this window.
            unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
        }
    }

    fn show_menu(&self, window: HWND) -> io::Result<()> {
        if self.menu_open.replace(true) {
            return Ok(());
        }
        let result = self.track_menu(window);
        self.menu_open.set(false);
        result
    }

    fn track_menu(&self, window: HWND) -> io::Result<()> {
        // SAFETY: all strings are NUL terminated and live for the calls.
        // Return-command mode prevents reentrant command delivery from this menu.
        unsafe {
            let menu = Menu(CreatePopupMenu());
            if menu.0.is_null() {
                return Err(io::Error::last_os_error());
            }
            let add =
                |flags, id, text: &str| win(AppendMenuW(menu.0, flags, id, wide(text).as_ptr()));
            let separator = || win(AppendMenuW(menu.0, MF_SEPARATOR, 0, null()));
            add(MF_GRAYED, 0, &self.title())?;
            add(MF_GRAYED, 0, &self.status.borrow().status_text())?;
            separator()?;
            let paused = self.control.snapshot().0 == Mode::Paused;
            let pausing = *self.status.borrow() == Status::Pausing;
            let label = if pausing {
                "Releasing serial port…"
            } else if paused {
                "Resume"
            } else {
                "Pause for maintenance"
            };
            let flags = if self.config.is_err() || pausing {
                MF_GRAYED
            } else {
                0
            };
            add(flags, PAUSE, label)?;
            if self.development {
                add(flags, SINGLE, "Simulate single press")?;
                add(flags, DOUBLE, "Simulate double press")?;
                add(flags, LONG, "Simulate long press")?;
                add(
                    MF_GRAYED,
                    STARTUP,
                    "Start with Windows (off in development)",
                )?;
            } else {
                let flags = if self.startup_enabled() {
                    MF_CHECKED
                } else {
                    0
                };
                add(flags, STARTUP, "Start with Windows")?;
                let enabled = if self.listener.enabled() {
                    MF_CHECKED
                } else {
                    0
                };
                let busy = self.requesting_firewall.get() || self.approval.borrow().is_some();
                let flags = if self.config.is_err() || busy {
                    MF_GRAYED
                } else {
                    0
                };
                add(flags | enabled, REMOTE, "Remote mode (stop rules)")?;
                if busy {
                    add(MF_GRAYED, 0, "Waiting for Windows Firewall approval…")?;
                }
            }
            separator()?;
            add(0, LOG, "Log")?;
            add(0, FOLDER, "Open app folder")?;
            add(0, EXIT, "Exit")?;
            let mut cursor = POINT::default();
            win(GetCursorPos(&mut cursor))?;
            SetForegroundWindow(window);
            let selected = TrackPopupMenu(
                menu.0,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                cursor.x,
                cursor.y,
                0,
                window,
                null(),
            );
            PostMessageW(window, WM_NULL, 0, 0);
            if selected != 0 {
                self.command(window, selected as usize)?;
            }
        }
        Ok(())
    }

    fn command(&self, window: HWND, command: usize) -> io::Result<()> {
        match command {
            PAUSE => {
                if self.control.snapshot().0 == Mode::Paused {
                    self.control.apply(Input::Resume);
                    self.update(window, Status::Connecting);
                } else {
                    self.control.apply(Input::Pause);
                    self.update(window, Status::Pausing);
                }
            }
            STARTUP => self.toggle_startup(window),
            REMOTE if !self.development => {
                if let Err(error) = self.toggle_remote(window) {
                    self.remote_error(window, &error);
                }
            }
            LOG | FOLDER => {
                let path = if command == LOG {
                    &self.log
                } else {
                    &self.root
                };
                let path = wide_os(path.as_os_str());
                // SAFETY: path is NUL terminated and valid through this call.
                let result = unsafe {
                    ShellExecuteW(
                        window,
                        w!("open"),
                        path.as_ptr(),
                        null(),
                        null(),
                        SW_SHOWNORMAL,
                    )
                };
                if result as isize <= 32 {
                    return Err(io::Error::other(format!(
                        "Windows could not open the item ({})",
                        result as isize
                    )));
                }
            }
            EXIT => {
                // SAFETY: called by the owning window thread.
                unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
            }
            SINGLE | DOUBLE | LONG
                if self.development && self.control.snapshot().0 == Mode::Active =>
            {
                if let Ok(config) = &self.config {
                    let command = match command {
                        SINGLE => Command::Toggle,
                        DOUBLE => Command::On,
                        _ => Command::Off,
                    };
                    worker::simulate(config, &self.log, command)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn toggle_remote(&self, window: HWND) -> io::Result<()> {
        if self.approval.borrow().is_some() || self.requesting_firewall.get() {
            return Ok(());
        }
        if self.listener.enabled() {
            match fs::remove_file(self.root.join("remote.enabled")) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            self.listener.set(None);
            let _ = worker::append(&self.log, "Remote maintenance disabled");
            return Ok(());
        }
        remote::Server::read_key(&self.root).map_err(|error| {
            io::Error::other(format!(
                "Place the shared remote.key beside Zigbee Coordinator: {error}"
            ))
        })?;
        self.requesting_firewall.set(true);
        let request = firewall::Approval::request(window, &self.exe);
        self.requesting_firewall.set(false);
        let approval = request?;
        // SAFETY: this timer only posts WM_TIMER to the owning tray window.
        if unsafe { SetTimer(window, FIREWALL_TIMER, 150, None) } == 0 {
            return Err(io::Error::last_os_error());
        }
        *self.approval.borrow_mut() = Some(approval);
        Ok(())
    }

    fn start_remote(&self, remember: bool) -> io::Result<()> {
        let config = self
            .config
            .as_ref()
            .map_err(|error| io::Error::other(error.clone()))?;
        let address = config.remote_listen.unwrap_or(Ipv4Addr::UNSPECIFIED);
        let server = remote::Server::open(address, remote::Server::read_key(&self.root)?)?;
        if remember {
            fs::write(self.root.join("remote.enabled"), b"enabled\n")?;
        }
        self.listener.set(Some(server));
        let _ = worker::append(
            &self.log,
            &format!(
                "Remote maintenance listening on {address}:{}",
                zigbee_coordinator::remote_protocol::PORT
            ),
        );
        Ok(())
    }

    fn check_approval(&self, window: HWND) {
        let result = self
            .approval
            .borrow()
            .as_ref()
            .map(firewall::Approval::completed);
        if matches!(result, None | Some(Ok(false))) {
            return;
        }
        self.approval.borrow_mut().take();
        // SAFETY: the timer belongs to this tray window.
        unsafe { KillTimer(window, FIREWALL_TIMER) };
        let result = result
            .expect("pending approval")
            .and_then(|_| self.start_remote(true));
        if let Err(error) = result {
            self.remote_error(window, &error);
        }
    }

    /// Start with Windows for the menu; a read failure is logged and shown as off.
    fn startup_enabled(&self) -> bool {
        let Some(startup) = registry::Startup::normal(&self.exe, self.development) else {
            return false;
        };
        startup.enabled().unwrap_or_else(|error| {
            let _ = worker::append(&self.log, &format!("Start with Windows: {error}"));
            false
        })
    }

    fn toggle_startup(&self, window: HWND) {
        let Some(startup) = registry::Startup::normal(&self.exe, self.development) else {
            return;
        };
        let result = startup.enabled().and_then(|on| startup.set(!on));
        let message = match &result {
            Ok(outcome) => {
                if let Some(other) = &outcome.replaced {
                    let _ = worker::append(
                        &self.log,
                        &format!("Start with Windows: replacing another entry: {other}"),
                    );
                }
                let state = if outcome.on { "on" } else { "off" };
                format!("Start with Windows: {state} ({})", self.exe.display())
            }
            Err(error) => format!("Start with Windows: {error}"),
        };
        let _ = worker::append(&self.log, &message);
        if result.is_err() {
            self.error_box(window, &message);
        }
    }

    fn remote_error(&self, window: HWND, error: &io::Error) {
        let message = format!("Remote listener: {error}");
        let _ = worker::append(&self.log, &message);
        self.error_box(window, &message);
    }

    fn error_box(&self, window: HWND, message: &str) {
        let title = wide(&self.title());
        let message = wide(message);
        // SAFETY: the strings and owning window remain valid through the call.
        unsafe { MessageBoxW(window, message.as_ptr(), title.as_ptr(), MB_ICONERROR) };
    }

    fn remove(&self, window: HWND) {
        if self.visible.replace(false) {
            let data = self.icon_data(window);
            // SAFETY: this removes only the icon owned by this window.
            unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
        }
    }
}

fn make_icons(development: bool, size: i32) -> io::Result<[Icon; 4]> {
    Ok([
        Icon::new(size, [85, 92, 102], development)?,
        Icon::new(size, [0, 120, 71], development)?,
        Icon::new(size, [145, 94, 0], development)?,
        Icon::new(size, [173, 36, 44], development)?,
    ])
}

unsafe extern "system" fn callback(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: WM_NCCREATE receives the pointer to the live Tray owned by
    // run(), which remains valid until the window is destroyed. The pointer
    // is read only on this thread. No RefCell borrow spans a reentrant call.
    unsafe {
        if message == WM_NCCREATE {
            let create = &*(lparam as *const CREATESTRUCTW);
            SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        let state = GetWindowLongPtrW(window, GWLP_USERDATA) as *const Tray;
        let Some(tray) = state.as_ref() else {
            return DefWindowProcW(window, message, wparam, lparam);
        };
        match message {
            CALLBACK => {
                let event = lparam as u32 & 0xffff;
                if matches!(event, WM_LBUTTONUP | WM_CONTEXTMENU | KEY_SELECT)
                    && let Err(error) = tray.show_menu(window)
                {
                    tray.update(window, Status::Failed(format!("Tray: {error}")));
                }
                0
            }
            STATUS_CHANGED => {
                let status = tray.pending.lock().expect("status mutex").take();
                if let Some(status) = status {
                    // A status computed just before Pause must not advertise
                    // that maintenance can start while the worker owns the port.
                    if tray.control.snapshot().0 != Mode::Paused || status == Status::Paused {
                        tray.update(window, status);
                    }
                }
                0
            }
            WM_TIMER if wparam == FIREWALL_TIMER => {
                tray.check_approval(window);
                0
            }
            WM_POWERBROADCAST => {
                match wparam as u32 {
                    PBT_APMSUSPEND => tray.control.apply(Input::Sleep),
                    PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => {
                        tray.control.apply(Input::Wake)
                    }
                    _ => {}
                }
                1
            }
            WM_DPICHANGED => {
                let size = (16 * ((wparam & 0xffff) as i32) / 96).clamp(16, 64);
                if let Ok(icons) = make_icons(tray.development, size) {
                    let previous = tray.icons.replace(icons);
                    if tray.visible.get() {
                        Shell_NotifyIconW(NIM_MODIFY, &tray.icon_data(window));
                    }
                    drop(previous);
                }
                0
            }
            WM_ENDSESSION if wparam != 0 => {
                tray.control.apply(Input::Exit);
                0
            }
            WM_CLOSE => {
                if tray.requesting_firewall.get() {
                    return 0;
                }
                tray.listener.set(None);
                tray.control.apply(Input::Exit);
                tray.remove(window);
                DestroyWindow(window);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                DefWindowProcW(window, message, wparam, lparam)
            }
            other if other == tray.explorer_restart => {
                tray.visible.set(false);
                let _ = tray.install(window);
                0
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }
}

pub fn close_existing() -> bool {
    // SAFETY: the class string is static and NUL terminated. A stale handle
    // only makes PostMessageW fail.
    unsafe {
        let window = FindWindowW(NORMAL_CLASS, null());
        !window.is_null() && PostMessageW(window, WM_CLOSE, 0, 0) != 0
    }
}

pub fn run(
    exe: PathBuf,
    root: PathBuf,
    log: PathBuf,
    config: Result<Arc<Config>, String>,
    development: bool,
) -> Result<(), String> {
    // SAFETY: this is a hidden top-level window so it receives shell and
    // power broadcasts. All class/window resources are owned by this thread.
    unsafe {
        let module: HINSTANCE = GetModuleHandleW(null());
        let class = if development {
            DEVELOPMENT_CLASS
        } else {
            NORMAL_CLASS
        };
        let state = Tray {
            exe,
            root,
            log,
            development,
            config,
            explorer_restart: RegisterWindowMessageW(w!("TaskbarCreated")),
            icons: RefCell::new(
                make_icons(development, GetSystemMetrics(SM_CXSMICON).clamp(16, 64))
                    .map_err(|error| error.to_string())?,
            ),
            status: RefCell::new(Status::Starting),
            pending: Arc::new(Mutex::new(None)),
            control: Arc::new(Control::default()),
            listener: Arc::new(remote::Listener::default()),
            approval: RefCell::new(None),
            requesting_firewall: Cell::new(false),
            visible: Cell::new(false),
            menu_open: Cell::new(false),
        };
        if let Some(startup) = registry::Startup::normal(&state.exe, development) {
            let note = match startup.migrate_legacy() {
                Ok(true) => {
                    Some("Start with Windows: moved the entry to its new value name".into())
                }
                Ok(false) => None,
                Err(error) => Some(format!("Start with Windows: {error}")),
            };
            if let Some(note) = note {
                let _ = worker::append(&state.log, &note);
            }
        }
        let window_class = WNDCLASSW {
            hInstance: module,
            lpszClassName: class,
            lpfnWndProc: Some(callback),
            ..WNDCLASSW::default()
        };
        if RegisterClassW(&window_class) == 0 {
            return Err(format!(
                "Register tray window: {}",
                io::Error::last_os_error()
            ));
        }
        let title = wide(&state.title());
        let window = CreateWindowExW(
            0,
            class,
            title.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            module,
            (&state as *const Tray).cast(),
        );
        if window.is_null() {
            return Err(format!(
                "Create tray window: {}",
                io::Error::last_os_error()
            ));
        }
        let result = event_loop(&state, window);
        state.control.apply(Input::Exit);
        if IsWindow(window) != 0 {
            state.remove(window);
            DestroyWindow(window);
        }
        UnregisterClassW(class, module);
        result.map_err(|error| error.to_string())
    }
}

fn start_worker(tray: &Tray, window: HWND) -> io::Result<Option<JoinHandle<()>>> {
    match &tray.config {
        Ok(config) => {
            let control = tray.control.clone();
            let config = config.clone();
            let log = tray.log.clone();
            let pending = tray.pending.clone();
            let development = tray.development;
            let listener = tray.listener.clone();
            let target = window as usize;
            thread::Builder::new()
                .name("zigbee-radio".into())
                .spawn(move || {
                    let show = |status| {
                        let mut slot = pending.lock().unwrap_or_else(PoisonError::into_inner);
                        let wake = slot.is_none();
                        *slot = Some(status);
                        if wake {
                            // SAFETY: PostMessageW copies scalar values and the
                            // worker is joined before application shutdown.
                            unsafe { PostMessageW(target as HWND, STATUS_CHANGED, 0, 0) };
                        }
                    };
                    let run =
                        || worker::run(control, config, log.clone(), development, listener, &show);
                    // Panics unwind: the port is released and the tray shows the
                    // failure instead of a stale status.
                    if panic::catch_unwind(AssertUnwindSafe(run)).is_err() {
                        let reason = "Radio worker stopped unexpectedly".to_string();
                        let _ = worker::append(&log, &reason);
                        show(Status::Failed(reason));
                    }
                })
                .map(Some)
        }
        Err(error) => {
            worker::append(&tray.log, error)?;
            tray.update(window, Status::Failed(error.clone()));
            Ok(None)
        }
    }
}

fn event_loop(tray: &Tray, window: HWND) -> io::Result<()> {
    tray.install(window)?;
    if !tray.development
        && tray.config.is_ok()
        && tray.root.join("remote.enabled").is_file()
        && let Err(error) = tray.start_remote(false)
    {
        tray.remote_error(window, &error);
    }
    let worker = start_worker(tray, window)?;
    let mut message = MSG::default();
    // SAFETY: GetMessageW initializes message before successful dispatch.
    let result = unsafe {
        loop {
            let read = GetMessageW(&mut message, null_mut(), 0, 0);
            if read < 0 {
                break Err(io::Error::last_os_error());
            }
            if read == 0 {
                break Ok(());
            }
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    };
    tray.control.apply(Input::Exit);
    if let Some(worker) = worker {
        worker
            .join()
            .map_err(|_| io::Error::other("radio worker stopped unexpectedly"))?;
    }
    result
}
