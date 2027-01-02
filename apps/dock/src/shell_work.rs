//! Slow shell actions run in disposable processes. File operations already
//! started can finish even if the dock exits; no shell extension runs on its UI.

use std::{
    env,
    io::{Read, Write},
    os::windows::{io::AsRawHandle, process::CommandExt},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        mpsc::{SyncSender, sync_channel},
    },
    thread,
};

use anyhow::{Context, Result, bail};
use muelle_shell::{files, launcher, pins::unpin_from_taskbar, recycle_bin};
use serde::{Deserialize, Serialize};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_TIMEOUT},
    System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    },
    System::Threading::WaitForSingleObject,
    UI::WindowsAndMessaging::AllowSetForegroundWindow,
};

pub const FLAG: &str = "--shell-worker";
const MAX_REQUEST_BYTES: u64 = 4 * 1024 * 1024;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Open {
        id: String,
    },
    /// The dock's own file-manager tile, not a shell parsing name.
    OpenFileManager,
    OpenAsAdmin {
        id: String,
    },
    Reveal {
        path: String,
    },
    OpenWith {
        app: String,
        files: Vec<String>,
    },
    Recycle {
        files: Vec<String>,
    },
    /// Desktop operations take shell *parsing* names (which may be namespace
    /// paths), not plain filesystem paths. They must run here rather than on
    /// the dock's UI thread: `IFileOperation::PerformOperations` pumps messages,
    /// and re-entering `wndproc` while it holds `&mut Desktop` is UB.
    DesktopRecycle {
        parsings: Vec<String>,
    },
    DesktopRename {
        parsing: String,
        new_name: String,
    },
    DesktopNewFolder {
        dir: String,
        name: String,
    },
    DesktopCreateShortcut {
        targets: Vec<String>,
        dest_dir: String,
    },
    Transfer {
        folder: String,
        files: Vec<String>,
        copy: bool,
    },
    EmptyBin,
    Unpin {
        id: String,
    },
    /// Enumerates a shell context menu inside the disposable worker process
    /// and prints a pure-JSON `Vec<ShellMenuNode>` on stdout. No third-party
    /// `IContextMenu` DLL is ever loaded into `winova.exe` for this.
    ShellMenuQuery {
        parsings: Vec<String>,
    },
    /// Invokes a menu command id inside a disposable worker process (re-opens
    /// `IContextMenu` with `QueryContextMenu` so command ids match, then invokes).
    ShellMenuInvoke {
        parsings: Vec<String>,
        id: u32,
    },
    /// Runs the native shell context menu modal loop (`TrackPopupMenu`) inside
    /// the worker and executes the chosen verb there. Blocks the caller's
    /// worker thread until the menu is dismissed; a crashing shell extension
    /// DLL can only kill the worker, never `winova.exe`.
    ShellMenuTrack {
        parsings: Vec<String>,
        x: i32,
        y: i32,
        owner: isize,
    },
}

/// Pure-data JSON mirror of `win_context_menu::MenuItem` so shell menu trees
/// cross the `--shell-worker` stdout pipe without any COM pointers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellMenuNode {
    pub id: u32,
    pub label: String,
    pub label_raw: String,
    pub command_string: Option<String>,
    pub is_separator: bool,
    pub is_disabled: bool,
    pub is_checked: bool,
    pub is_owner_draw: bool,
    pub is_default: bool,
    pub submenu: Option<Vec<ShellMenuNode>>,
}

impl From<&win_context_menu::MenuItem> for ShellMenuNode {
    fn from(m: &win_context_menu::MenuItem) -> Self {
        Self {
            id: m.id,
            label: m.label.clone(),
            label_raw: m.label_raw.clone(),
            command_string: m.command_string.clone(),
            is_separator: m.is_separator,
            is_disabled: m.is_disabled,
            is_checked: m.is_checked,
            is_owner_draw: m.is_owner_draw,
            is_default: m.is_default,
            submenu: m
                .submenu
                .as_ref()
                .map(|kids| kids.iter().map(ShellMenuNode::from).collect()),
        }
    }
}

impl ShellMenuNode {
    pub fn to_menu_item(&self) -> win_context_menu::MenuItem {
        win_context_menu::MenuItem {
            id: self.id,
            label: self.label.clone(),
            label_raw: self.label_raw.clone(),
            command_string: self.command_string.clone(),
            is_separator: self.is_separator,
            is_disabled: self.is_disabled,
            is_checked: self.is_checked,
            is_owner_draw: self.is_owner_draw,
            is_default: self.is_default,
            submenu: self
                .submenu
                .as_ref()
                .map(|kids| kids.iter().map(ShellMenuNode::to_menu_item).collect()),
        }
    }
}

fn shell_menu_items(parsings: &[String]) -> Result<win_context_menu::ShellItems> {
    if parsings.is_empty() {
        let (user, _) = crate::desktop_shell::desktop_dirs()?;
        win_context_menu::ShellItems::folder_background(&user)
            .map_err(|e| anyhow::anyhow!("desktop folder background menu: {e}"))
    } else {
        win_context_menu::ShellItems::from_paths(parsings)
            .map_err(|e| anyhow::anyhow!("shell items for {} paths: {e}", parsings.len()))
    }
}

/// Host-side helper: runs `ShellMenuTrack` in a child process and waits for
/// the menu loop to finish (no 30 s timeout, so leaving the menu open is fine).
pub fn run_shell_menu_modal(parsings: &[String], x: i32, y: i32, owner: isize) -> Result<()> {
    start_helper(Action::ShellMenuTrack {
        parsings: parsings.to_vec(),
        x,
        y,
        owner,
    })
}

/// Host-side helper: queries a shell menu tree as pure JSON in a child process
/// with a bounded wait. Kills the child on timeout so a hung extension cannot
/// wedge the dock's caller thread forever.
pub fn query_shell_menu(parsings: &[String]) -> Result<Vec<ShellMenuNode>> {
    let action = Action::ShellMenuQuery {
        parsings: parsings.to_vec(),
    };
    let input = serde_json::to_vec(&action)?;
    if input.len() as u64 > MAX_REQUEST_BYTES {
        bail!("menu query request too large");
    }
    let mut child = Command::new(env::current_exe()?)
        .arg(FLAG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .context("no se pudo iniciar el auxiliar de menú")?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(&input)?;
    }
    let mut stdout = child.stdout.take().context("child stdout missing")?;
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        use std::io::Read as _;
        let _ = (&mut stdout).take(16 * 1024 * 1024).read_to_end(&mut bytes);
        let _ = tx.send(bytes);
    });
    match rx.recv_timeout(std::time::Duration::from_secs(20)) {
        Ok(bytes) => {
            let status = child.wait()?;
            if !status.success() {
                bail!("menu query helper exited with {status}");
            }
            Ok(serde_json::from_slice(&bytes)?)
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            bail!("menu query helper timed out or crashed");
        }
    }
}

impl Action {
    fn launch_timeout_ms(&self) -> Option<u32> {
        match self {
            Self::Open { .. } | Self::OpenFileManager | Self::OpenWith { .. } | Self::Reveal { .. } => {
                Some(30_000)
            }
            // File progress and UAC can legitimately wait for a user decision.
            _ => None,
        }
    }

    fn modifies_files(&self) -> bool {
        matches!(
            self,
            Self::Recycle { .. }
                | Self::DesktopRecycle { .. }
                | Self::DesktopRename { .. }
                | Self::DesktopNewFolder { .. }
                | Self::DesktopCreateShortcut { .. }
                | Self::Transfer { .. }
                | Self::EmptyBin
        )
    }

    fn run(self) -> Result<()> {
        match self {
            Self::ShellMenuQuery { parsings } => {
                let items = shell_menu_items(&parsings)?;
                let live = win_context_menu::LiveMenu::open(items, false)
                    .map_err(|e| anyhow::anyhow!("LiveMenu::open: {e}"))?;
                let nodes: Vec<ShellMenuNode> =
                    live.items().iter().map(ShellMenuNode::from).collect();
                let bytes = serde_json::to_vec(&nodes)?;
                use std::io::Write as _;
                let mut out = std::io::stdout().lock();
                out.write_all(&bytes)?;
                out.flush()?;
                return Ok(());
            }
            Self::ShellMenuInvoke { parsings, id } => {
                let items = shell_menu_items(&parsings)?;
                let live = win_context_menu::LiveMenu::open(items, false)
                    .map_err(|e| anyhow::anyhow!("LiveMenu::open: {e}"))?;
                live.invoke(id, None)
                    .map_err(|e| anyhow::anyhow!("invoke menu id {id}: {e}"))?;
                return Ok(());
            }
            Self::ShellMenuTrack {
                parsings,
                x,
                y,
                owner,
            } => {
                let items = shell_menu_items(&parsings)?;
                let mut builder = win_context_menu::ContextMenu::new(items)
                    .map_err(|e| anyhow::anyhow!("ContextMenu::new: {e}"))?;
                if owner != 0 {
                    builder = builder.owner(owner);
                }
                if let Ok(Some(selected)) = builder.show_at(x, y) {
                    selected
                        .execute()
                        .map_err(|e| anyhow::anyhow!("execute selected menu item: {e}"))?;
                }
                return Ok(());
            }
            other => other.run_non_menu(),
        }
    }

    fn run_non_menu(self) -> Result<()> {
        // the dock their owner would disable its input during long operations;
        // an *ownerless* dialog never comes forward, so it gets a topmost
        // window of this process to own it (see `desktop_shell::dialog_owner`).
        let owner = crate::desktop_shell::dialog_owner();
        match self {
            Self::Open { id } => {
                if muelle_shell::recycle_bin::is_bin(&id) {
                    crate::file_manager::open_recycle_bin()?;
                } else if !crate::file_manager::open_directory(&id)? {
                    launcher::open(&id)?;
                }
            }
            Self::OpenAsAdmin { id } => launcher::open_as_admin(&id)?,
            Self::OpenFileManager => {
                if crate::file_manager::available() {
                    crate::file_manager::open(None)?;
                } else {
                    launcher::open("explorer.exe")?;
                }
            }
            Self::Reveal { path } => launcher::reveal(&path)?,
            Self::OpenWith { app, files } => launcher::open_with(&app, &files)?,
            Self::Recycle { files: paths } => {
                files::recycle(owner, &paths)?;
            }
            Self::DesktopRecycle { parsings } => {
                crate::desktop_shell::recycle(owner, &parsings)?;
            }
            Self::DesktopRename { parsing, new_name } => {
                crate::desktop_shell::rename(owner, &parsing, &new_name)?;
            }
            Self::DesktopNewFolder { dir, name } => {
                crate::desktop_shell::new_folder(owner, std::path::Path::new(&dir), &name)?;
            }
            Self::DesktopCreateShortcut { targets, dest_dir } => {
                let dir = std::path::Path::new(&dest_dir);
                for target in targets {
                    if let Err(error) = muelle_shell::file_actions::create_shortcut(
                        std::path::Path::new(&target),
                        dir,
                    ) {
                        eprintln!("muelle: crear acceso directo para {target}: {error:#}");
                    }
                }
            }
            Self::Transfer {
                folder,
                files: paths,
                copy,
            } => {
                files::transfer(owner, &paths, &folder, copy)?;
            }
            Self::EmptyBin => recycle_bin::empty(owner),
            Self::Unpin { id } => {
                let _ = unpin_from_taskbar(&id);
            }
            _ => bail!("menu action dispatched outside menu handler"),
        }
        Ok(())
    }
}

/// Fixed worker count and bounded queue; sending never waits for a shell job.
struct Queue<T> {
    sender: SyncSender<T>,
}

impl<T: Send + 'static> Queue<T> {
    fn new(
        workers: usize,
        capacity: usize,
        run: impl Fn(T) + Send + Sync + 'static,
    ) -> Result<Self> {
        let (sender, receiver) = sync_channel::<T>(capacity);
        let receiver = Arc::new(Mutex::new(receiver));
        let run = Arc::new(run);
        for index in 0..workers {
            let receiver = Arc::clone(&receiver);
            let run = Arc::clone(&run);
            thread::Builder::new()
                .name(format!("muelle-shell-{index}"))
                .spawn(move || {
                    loop {
                        let job = {
                            let Ok(receiver) = receiver.lock() else { break };
                            receiver.recv()
                        };
                        let Ok(job) = job else { break };
                        // No shell call or process wait holds the queue lock.
                        run(job);
                    }
                })?;
        }
        Ok(Self { sender })
    }

    fn submit(&self, job: T) -> Result<()> {
        self.sender
            .try_send(job)
            .map_err(|_| anyhow::anyhow!("la cola del shell está llena o no está disponible"))
    }
}

struct Workers {
    launches: Queue<Action>,
    files: Queue<Action>,
}

impl Workers {
    fn new() -> Result<Self> {
        let execute = |action| {
            if let Err(error) = start_helper(action) {
                eprintln!("muelle: operación del shell: {error:#}");
            }
        };
        Ok(Self {
            launches: Queue::new(2, 16, execute)?,
            // Preserve file-operation order and avoid competing transfers.
            files: Queue::new(1, 4, execute)?,
        })
    }
}

pub fn dispatch(action: Action) -> Result<()> {
    static WORKERS: OnceLock<Result<Workers, String>> = OnceLock::new();
    let workers = WORKERS.get_or_init(|| Workers::new().map_err(|error| error.to_string()));
    let workers = workers
        .as_ref()
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    if action.modifies_files() {
        workers.files.submit(action)
    } else {
        workers.launches.submit(action)
    }
}

/// A rejected request must be visible to the user, without blocking the UI
/// or creating a new dialog for every repeated click on a full queue.
pub fn notify_not_started() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONWARNING, MB_OK, MessageBoxW};
    static SHOWING: AtomicBool = AtomicBool::new(false);
    if SHOWING.swap(true, Ordering::AcqRel) {
        return;
    }
    let message = crate::strings::text().shell_operation_failed;
    let shown = thread::Builder::new()
        .name("muelle-shell-notice".into())
        .spawn(move || {
            // SAFETY: Independent native dialog; it never disables the dock.
            unsafe {
                MessageBoxW(
                    None,
                    &windows::core::HSTRING::from(message),
                    windows::core::w!("Winova"),
                    MB_OK | MB_ICONWARNING,
                );
            }
            SHOWING.store(false, Ordering::Release);
        });
    if shown.is_err() {
        SHOWING.store(false, Ordering::Release);
    }
}

fn start_helper(action: Action) -> Result<()> {
    let timeout = action.launch_timeout_ms();
    let input = serde_json::to_vec(&action)?;
    if input.len() as u64 > MAX_REQUEST_BYTES {
        bail!("la operación contiene demasiados datos");
    }
    let mut child = Command::new(env::current_exe()?)
        .arg(FLAG)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        // A launched app may inherit a standard handle. Waiting for a stderr
        // pipe to close could then hold this slot for that app's entire life.
        .stderr(Stdio::inherit())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .context("no se pudo iniciar el auxiliar del shell")?;
    // SAFETY: Give this child the foreground right granted by the dock click.
    unsafe {
        let _ = AllowSetForegroundWindow(child.id());
    }
    if let Some(mut stdin) = child.stdin.take() {
        // Closing the pipe after writing is the helper's end-of-request marker.
        stdin.write_all(&input)?;
    }
    let timed_out = timeout.is_some_and(|milliseconds| {
        // SAFETY: `child` owns this process handle throughout the bounded wait.
        unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), milliseconds) == WAIT_TIMEOUT }
    });
    if timed_out {
        // Ordinary activation must not permanently consume both slots.
        // Transfers and UAC are exempt from this deadline.
        child
            .kill()
            .context("no se pudo cerrar el auxiliar de apertura atascado")?;
    }
    let status = child.wait()?;
    if timed_out {
        bail!("el shell no respondió a la apertura en 30 segundos");
    }
    if !status.success() {
        bail!("el auxiliar del shell terminó con {status}");
    }
    Ok(())
}

fn read_action(input: impl Read) -> Result<Action> {
    let mut bytes = Vec::new();
    input.take(MAX_REQUEST_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_REQUEST_BYTES {
        bail!("la operación contiene demasiados datos");
    }
    Ok(serde_json::from_slice(&bytes)?)
}

pub fn worker_main() -> Result<()> {
    let action = read_action(std::io::stdin().lock())?;
    // SAFETY: The helper owns this apartment and balances it after the native
    // shell action returns. Shell launch calls wait for activation before exit.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
    }
    let result = action.run();
    unsafe { CoUninitialize() };
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{Condvar, mpsc::channel},
        time::Duration,
    };

    #[test]
    fn full_queue_rejects_without_waiting_for_a_blocked_operation() -> Result<()> {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::clone(&gate);
        let (started, waiting) = channel();
        let queue = Queue::new(1, 1, move |_: ()| {
            let _ = started.send(());
            let (lock, wake) = &*gate;
            let open = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            drop(
                wake.wait_while(open, |open| !*open)
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
        })?;
        queue.submit(())?;
        waiting.recv_timeout(Duration::from_secs(2))?;
        queue.submit(())?;
        assert!(queue.submit(()).is_err());
        drop(queue);
        *release
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        release.1.notify_all();
        Ok(())
    }

    #[test]
    fn file_actions_use_the_serial_queue() {
        assert!(
            Action::Transfer {
                folder: "x".into(),
                files: vec![],
                copy: true
            }
            .modifies_files()
        );
        assert!(Action::EmptyBin.modifies_files());
        assert!(!Action::Open { id: "x".into() }.modifies_files());
    }

    #[test]
    fn malformed_requests_are_rejected_before_any_shell_call() {
        assert!(read_action(br#"{"operation":"unknown"}"#.as_slice()).is_err());
        assert!(read_action(br#"{"operation":"open","id":5}"#.as_slice()).is_err());
    }

    #[test]
    fn deadlines_exempt_file_operations_and_explicit_admin_launches() {
        assert!(
            Action::Open { id: "x".into() }
                .launch_timeout_ms()
                .is_some()
        );
        assert!(
            Action::Transfer {
                folder: "x".into(),
                files: vec![],
                copy: true
            }
            .launch_timeout_ms()
            .is_none()
        );
        assert!(Action::EmptyBin.launch_timeout_ms().is_none());
        assert!(
            Action::OpenAsAdmin { id: "x".into() }
                .launch_timeout_ms()
                .is_none()
        );
    }

    #[test]
    fn shell_menu_actions_roundtrip_json_and_skip_deadlines() -> Result<()> {
        let track = Action::ShellMenuTrack {
            parsings: vec![],
            x: 10,
            y: 20,
            owner: 0,
        };
        assert!(track.launch_timeout_ms().is_none());
        let invoke = Action::ShellMenuInvoke {
            parsings: vec!["C:\\a.txt".into()],
            id: 7,
        };
        let bytes = serde_json::to_vec(&invoke)?;
        let parsed = read_action(bytes.as_slice())?;
        assert!(matches!(parsed, Action::ShellMenuInvoke { id: 7, .. }));
        Ok(())
    }

    #[test]
    fn shell_menu_nodes_convert_preserving_hierarchy_and_flags() {
        let node = ShellMenuNode {
            id: 3,
            label: "Open".into(),
            label_raw: "&Open".into(),
            command_string: Some("open".into()),
            is_separator: false,
            is_disabled: true,
            is_checked: true,
            is_owner_draw: false,
            is_default: true,
            submenu: Some(vec![ShellMenuNode {
                id: 4,
                label: "Sub".into(),
                label_raw: "Sub".into(),
                command_string: None,
                is_separator: false,
                is_disabled: false,
                is_checked: false,
                is_owner_draw: false,
                is_default: false,
                submenu: None,
            }]),
        };
        let item = node.to_menu_item();
        let back = ShellMenuNode::from(&item);
        assert_eq!(back, node);
        let json = serde_json::to_string(&node).unwrap();
        assert_eq!(serde_json::from_str::<ShellMenuNode>(&json).unwrap(), node);
    }

    #[test]
    fn oversized_requests_are_rejected_before_any_shell_call() {
        assert!(read_action(std::io::repeat(0).take(MAX_REQUEST_BYTES + 2)).is_err());
    }

    #[test]
    fn request_pipe_preserves_unicode_paths_spaces_and_copy_mode() -> Result<()> {
        let action = Action::Transfer {
            folder: r"C:\Destino con espacios\á".into(),
            files: vec![r"C:\Origen\diseño final.txt".into()],
            copy: true,
        };
        let bytes = serde_json::to_vec(&action)?;
        let parsed = read_action(bytes.as_slice())?;
        match parsed {
            Action::Transfer {
                folder,
                files,
                copy,
            } => {
                assert_eq!(folder, r"C:\Destino con espacios\á");
                assert_eq!(files, [r"C:\Origen\diseño final.txt"]);
                assert!(copy);
            }
            _ => bail!("la operación de copia cambió durante el transporte"),
        }
        Ok(())
    }
}
