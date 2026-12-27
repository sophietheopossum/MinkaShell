//! Shared shell state: IPC view, menu routing, settings, update counts and
//! sys usage. What the compositor says is folded in as each event arrives
//! (`on_news`); one service ticker, each second, polls the rest. Mirrors the QML
//! singletons (`ShojiIpc`, `MenuState`, `ShellLayout`, `SyuState`) plus
//! `SysUsage`'s /proc sampler (read directly here instead of spawning `sh`).

use crate::ipc::{IpcController, IpcNews, WorkspaceView};
use crate::settings::{self, Settings, SyuState};
use crate::tray_rescue;
use anti_webui::prelude::*;
use anti_webui::shell::prelude::*;
use minka_ipc::IpcClient;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

/// AntiWebUI disposes signal owners before running cleanups, so writes from
/// cleanup hooks can hit dead nodes. Swallow that specific panic there.
pub fn cleanup_write(f: impl FnOnce()) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
}

pub fn set_if_alive<T: 'static>(sig: Signal<T>, value: T) {
    if sig.is_alive() {
        sig.set(value);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuKind {
    Start,
    Calendar,
    Status,
    Battery,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReorderOutcome {
    pub window_id: String,
    pub ok: bool,
    pub changed: bool,
    pub error: Option<String>,
}

#[derive(Clone)]
pub struct AppState {
    pub ipc: Rc<IpcController>,
    pub view: Signal<WorkspaceView>,
    pub ipc_ready: Signal<bool>,
    pub ipc_connected: Signal<bool>,
    /// The window list has arrived once, or has been waited for long enough.
    /// Until then it is not known whether there is a dock to put the Duo
    /// side column under, and the column waits.
    pub windows_known: Signal<bool>,
    pub settings: Signal<Settings>,
    pub syu: Signal<SyuState>,
    /// At most one menu open shell-wide: (screen name, kind).
    pub open_menu: Signal<Option<(String, MenuKind)>>,
    /// (cpu %, mem %) sampled from /proc every 3s.
    pub sys_usage: Signal<(f64, f64)>,
    pub reorder_seq: Signal<u64>,
    /// The "needs a newer ShojiWM" notify-send fires once per shell run.
    pub reorder_hint_shown: Rc<Cell<bool>>,
    notifs: Rc<RefCell<Option<NotificationServer>>>,
    reorder_last: Rc<RefCell<Option<ReorderOutcome>>>,
    tick: Rc<Cell<u64>>,
    settings_mtime: Rc<Cell<Option<SystemTime>>>,
    syu_mtime: Rc<Cell<Option<SystemTime>>>,
    prev_cpu: Rc<Cell<Option<(u64, u64)>>>,
    /// The tray items written down for the next shell (see `tray_rescue`).
    tray_saved: Rc<RefCell<tray_rescue::Saved>>,
    /// Until when, after the start menu closed, the last focused window
    /// stays marked (see `IpcNews::View`).
    focus_hold_until: Rc<Cell<Option<Instant>>>,
}

impl AppState {
    pub fn new() -> Self {
        Self::with(Settings::load(), SyuState::load())
    }

    /// The state over these settings and updates: `new` reads them from
    /// their files, and a test makes them up.
    pub(crate) fn with(settings: Settings, syu: SyuState) -> Self {
        Self {
            ipc: IpcController::new(),
            view: signal(WorkspaceView::default()),
            ipc_ready: signal(false),
            ipc_connected: signal(false),
            windows_known: signal(false),
            settings: signal(settings),
            syu: signal(syu),
            open_menu: signal(None),
            sys_usage: signal((0.0, 0.0)),
            reorder_seq: signal(0),
            reorder_hint_shown: Rc::new(Cell::new(false)),
            notifs: Rc::new(RefCell::new(None)),
            reorder_last: Rc::new(RefCell::new(None)),
            tick: Rc::new(Cell::new(0)),
            settings_mtime: Rc::new(Cell::new(None)),
            syu_mtime: Rc::new(Cell::new(None)),
            prev_cpu: Rc::new(Cell::new(None)),
            tray_saved: Rc::new(RefCell::new(Vec::new())),
            focus_hold_until: Rc::new(Cell::new(None)),
        }
    }

    // ---- MenuState.qml routing ----

    pub fn is_open(&self, kind: MenuKind, screen: &str) -> bool {
        self.open_menu
            .with(|open| open.as_ref() == Some(&(screen.to_owned(), kind)))
    }

    pub fn dropdown_open(&self) -> bool {
        self.open_menu
            .with(|open| matches!(open, Some((_, kind)) if *kind != MenuKind::Start))
    }

    fn resolve_target(&self, kind: MenuKind, connector: Option<&str>) -> String {
        let all = screens();
        let settings = self.settings.get_untracked();
        if kind != MenuKind::Start
            && settings::duo_mode(&settings, &all)
            && let Some(pad) = all.iter().find(|o| settings::is_screenpad(o))
        {
            return pad.name.clone();
        }
        if let Some(name) = connector
            && all.iter().any(|o| o.name == name)
        {
            return name.to_owned();
        }
        all.first().map_or_else(String::new, |o| o.name.clone())
    }

    /// `action`: `"open"`, `"toggle"`/None, anything else closes.
    pub fn toggle_menu(&self, kind: MenuKind, connector: Option<&str>, action: Option<&str>) {
        let target = self.resolve_target(kind, connector);
        let was_open = self.is_open(kind, &target);
        let open = match action {
            Some("open") => true,
            None | Some("toggle") => !was_open,
            Some(_) => false,
        };
        self.set_open_menu(open.then_some((target, kind)));
    }

    pub fn close_all_menus(&self) {
        self.set_open_menu(None);
    }

    pub fn start_menu_open(&self) -> bool {
        self.open_menu
            .with_untracked(|open| matches!(open, Some((_, MenuKind::Start))))
    }

    fn set_open_menu(&self, next: Option<(String, MenuKind)>) {
        let was_start = self.start_menu_open();
        self.open_menu.set_if_changed(next);
        if was_start && !self.start_menu_open() {
            // While the start menu was open the view kept its last focused
            // window (see `IpcNews::View` below). An answer the compositor
            // gave before the keyboard is back can still arrive, so the mark
            // is held a moment longer: until a view says who has the keyboard,
            // or a second has gone. Then ask, in case no window got it back.
            self.focus_hold_until
                .set(Some(Instant::now() + Duration::from_secs(1)));
            let ipc = Rc::clone(&self.ipc);
            set_timeout(Duration::from_millis(1100), move || ipc.refresh());
        }
    }

    /// Whether a view with no focused window should keep the last one marked.
    fn holding_focus(&self) -> bool {
        self.start_menu_open()
            || self
                .focus_hold_until
                .get()
                .is_some_and(|until| Instant::now() < until)
    }

    pub fn last_reorder(&self) -> Option<ReorderOutcome> {
        self.reorder_last.borrow().clone()
    }

    // ---- Service ticker ----

    /// The notification daemon handle, once claimed in `start_services`.
    /// `None` while another daemon owns the bus name (e.g. the QML shell
    /// during side-by-side testing).
    pub fn notifs(&self) -> Option<NotificationServer> {
        self.notifs.borrow().clone()
    }

    pub fn start_services(&self) {
        match notification_server() {
            Ok(server) => *self.notifs.borrow_mut() = Some(server),
            Err(e) => crate::note(format_args!("notifications unavailable: {e}")),
        }
        self.start_ipc(IpcClient::socket_path());
        // Before the first tick can write the file: what the last shell
        // showed, for the watcher that inherited its name to be told of.
        let saved = tray_rescue::load();
        *self.tray_saved.borrow_mut() = saved.clone();
        tray_rescue::rescue_in_background(saved);
        self.poll_settings(true);
        self.poll_syu(true);
        self.sample_sys_usage();
        schedule(self.clone());
    }

    /// Starts the link to the compositor's socket at `socket`: from then on
    /// what the compositor says is folded into the state as each event
    /// arrives (`on_news`). Called from `start_services`, and so from the
    /// shell's root, whose owner the link's channel then lives under: for
    /// as long as the shell runs, whichever layers come and go.
    fn start_ipc(&self, socket: Option<PathBuf>) {
        let state = self.clone();
        self.ipc.start(socket, move |news| state.on_news(news));
    }

    /// Folds one piece of news from the compositor into the state. It runs
    /// on the UI thread as the event arrives, before the next frame, and
    /// several that arrived together run one after another in the order
    /// they came.
    fn on_news(&self, news: IpcNews) {
        if !self.view.is_alive() {
            return;
        }
        match news {
            IpcNews::Connected => {
                self.ipc_connected.set_if_changed(true);
                self.ipc.refresh();
            }
            IpcNews::Disconnected => {
                self.ipc_connected.set_if_changed(false);
                self.ipc_ready.set_if_changed(false);
            }
            IpcNews::View(mut view) => {
                // The start menu takes the keyboard, so no window has
                // it while it is open: the one that had it stays marked.
                if view.has_focused_window() {
                    self.focus_hold_until.set(None);
                } else if self.holding_focus() {
                    view.keep_focus_of(&self.view.get_untracked());
                }
                self.view.set_if_changed(view);
                self.ipc_ready.set_if_changed(true);
                self.windows_known.set_if_changed(true);
            }
            IpcNews::UiStartMenu { connector, action } => {
                self.toggle_menu(MenuKind::Start, connector.as_deref(), Some(&action));
            }
            IpcNews::ReorderResult {
                window_id,
                ok,
                changed,
                error,
            } => {
                *self.reorder_last.borrow_mut() = Some(ReorderOutcome {
                    window_id,
                    ok,
                    changed,
                    error,
                });
                self.reorder_seq.update(|n| *n += 1);
            }
        }
    }

    /// What is periodic, every second (`TICK`). The compositor's events are
    /// not: they are handled as they arrive (`on_news`).
    fn service_tick(&self) {
        let tick = self.tick.get() + 1;
        self.tick.set(tick);

        if tick.is_multiple_of(2) {
            self.ipc.probe_if_idle();
            // Two seconds without a window list: the compositor's socket is
            // not answering, and the shell does without knowing.
            self.windows_known.set_if_changed(true);
        }
        self.poll_settings(false);
        self.poll_syu(false);
        self.save_tray_items();
        if tick.is_multiple_of(3) {
            self.sample_sys_usage();
        }
    }

    /// Writes down the tray's items when there is one the file lacks.
    fn save_tray_items(&self) {
        let now = tray_rescue::snapshot(&tray().items());
        let mut saved = self.tray_saved.borrow_mut();
        let merged = tray_rescue::merge(&saved, now);
        // Only once it is in the file: a write that failed is tried again
        // at the next tick, where `merged` comes out the same.
        if merged != *saved && tray_rescue::store(&merged) {
            *saved = merged;
        }
    }

    fn poll_settings(&self, force: bool) {
        let Some(path) = minka_settings::path() else {
            return;
        };
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if !force && mtime == self.settings_mtime.get() {
            return;
        }
        self.settings_mtime.set(mtime);
        self.settings.set_if_changed(Settings::load());
    }

    fn poll_syu(&self, force: bool) {
        let Some(path) = settings::syu_state_path() else {
            return;
        };
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if !force && mtime == self.syu_mtime.get() {
            return;
        }
        self.syu_mtime.set(mtime);
        self.syu.set_if_changed(SyuState::load());
    }

    fn sample_sys_usage(&self) {
        let mut cpu_pct = self.sys_usage.get_untracked().0;
        if let Ok(stat) = std::fs::read_to_string("/proc/stat")
            && let Some(line) = stat.lines().next()
        {
            let nums: Vec<u64> = line
                .split_whitespace()
                .skip(1)
                .filter_map(|t| t.parse().ok())
                .collect();
            if nums.len() >= 5 {
                let idle = nums[3] + nums[4];
                let total: u64 = nums.iter().sum();
                if let Some((prev_idle, prev_total)) = self.prev_cpu.get() {
                    let d_total = total.saturating_sub(prev_total);
                    let d_idle = idle.saturating_sub(prev_idle);
                    if d_total > 0 {
                        cpu_pct = 100.0 * (1.0 - d_idle as f64 / d_total as f64);
                    }
                }
                self.prev_cpu.set(Some((idle, total)));
            }
        }
        let mut mem_pct = self.sys_usage.get_untracked().1;
        if let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") {
            let mut total: Option<f64> = None;
            let mut available: Option<f64> = None;
            for line in meminfo.lines() {
                if let Some(rest) = line.strip_prefix("MemTotal:") {
                    total = rest.split_whitespace().next().and_then(|v| v.parse().ok());
                }
                if let Some(rest) = line.strip_prefix("MemAvailable:") {
                    available = rest.split_whitespace().next().and_then(|v| v.parse().ok());
                }
            }
            if let (Some(t), Some(a)) = (total, available)
                && t > 0.0
            {
                mem_pct = 100.0 * (1.0 - a / t);
            }
        }
        self.sys_usage.set_if_changed((cpu_pct, mem_pct));
    }
}

/// The step of the service ticker. Each one wakes the shell, so it is as long
/// as the shortest thing it is for.
const TICK: Duration = Duration::from_secs(1);

fn schedule(state: AppState) {
    set_timeout(TICK, move || {
        if !state.view.is_alive() {
            return;
        }
        state.service_tick();
        schedule(state);
    });
}

/// The outputs there are now. The toolkit makes a Wayland connection of its
/// own the first time it is asked for them, so a test is given the ones it
/// names instead (`tests::SCREENS`) and never opens one.
#[cfg(not(test))]
pub(crate) fn screens() -> Vec<Output> {
    outputs()
}

#[cfg(test)]
pub(crate) fn screens() -> Vec<Output> {
    tests::SCREENS.with(|screens| screens.borrow().clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::tests::{ARRIVED, wait};
    use anti_webui::app::headless::start_root_with;
    use anti_webui::core::Ui;
    use anti_webui::core::window::{WindowId, in_window, roots_deadline, take_opens};
    use minka_ipc::fake::Fake;
    use serde_json::{Value, json};

    thread_local! {
        /// The outputs of this thread's shell: none until a test names some.
        pub(super) static SCREENS: RefCell<Vec<Output>> = const { RefCell::new(Vec::new()) };
    }

    /// A shell as `Shell::run` starts one, with no surface: a root that
    /// lives as long as the shell, and in it the state and its link to the
    /// compositor.
    struct Running {
        state: AppState,
        /// The root, which is a window with no surface to the toolkit.
        root: WindowId,
    }

    /// Starts a root as the toolkit's `run_shell` does and, in it, what
    /// `shell_root` starts through `start_services`, less what wants a
    /// session: the notification daemon and the tray's names (D-Bus), and
    /// the settings and updates files, which are the defaults here. The
    /// link is to `fake`. The ticker is set up as in the shell and never
    /// fires: a test runs the channel and no timer (`wait`).
    fn shell(fake: &Fake) -> Running {
        let socket = fake.socket.clone();
        let (state, root) = start_root_with(move || {
            let state = AppState::with(Settings::default(), SyuState::default());
            state.start_ipc(Some(socket));
            schedule(state.clone());
            state
        });
        Running { state, root }
    }

    /// A `workspaces.get` result: one monitor with one workspace, and on it
    /// windows of these ids, the first of them focused.
    fn view(ids: &[&str]) -> Value {
        let windows: Vec<Value> = ids
            .iter()
            .enumerate()
            .map(|(at, id)| {
                json!({
                    "id": id,
                    "title": format!("window {id}"),
                    "appId": "app",
                    "focused": at == 0,
                    "minimized": false,
                    "maximized": false,
                })
            })
            .collect();
        json!({
            "currentMonitor": "eDP-1",
            "monitors": [{
                "name": "eDP-1",
                "workspaces": [{
                    "index": 1,
                    "active": true,
                    "isTiled": false,
                    "windowCount": ids.len(),
                    "windows": windows,
                }],
            }],
        })
    }

    /// A session with windows of these ids, which takes the reorder of
    /// every window but "old": for that one it answers as a compositor from
    /// before `windows.reorder` does.
    fn session(ids: &'static [&'static str]) -> impl Fn(&Value) -> Option<Value> + Send + 'static {
        move |request| match request["method"].as_str() {
            Some("workspaces.get") => Some(json!({ "result": view(ids) })),
            Some("windows.reorder") if request["params"]["windowId"] == "old" => {
                Some(json!({ "error": "unknown method: windows.reorder" }))
            }
            Some("windows.reorder") => Some(json!({ "result": { "ok": true, "changed": true } })),
            _ => None,
        }
    }

    /// The ids of the windows the state holds, in the view's order.
    fn shown(state: &AppState) -> Vec<String> {
        state.view.with_untracked(|view| {
            view.monitors
                .iter()
                .flat_map(|monitor| &monitor.workspaces)
                .flat_map(|workspace| &workspace.windows)
                .map(|window| window.id.clone())
                .collect()
        })
    }

    fn output(name: &str) -> Output {
        Output {
            name: name.to_owned(),
            ..Output::default()
        }
    }

    #[test]
    fn on_connecting_the_windows_are_asked_for_and_shown() {
        let fake = Fake::new("shell-connect", session(&["a", "b"]));
        let Running { state, .. } = shell(&fake);
        // As the shell starts: nothing has come yet.
        assert!(!state.ipc_connected.get_untracked());
        assert!(!state.ipc_ready.get_untracked());
        assert!(!state.windows_known.get_untracked());
        assert_eq!(shown(&state), [""; 0]);

        wait("the windows", || state.ipc_ready.get_untracked());
        assert!(state.ipc_connected.get_untracked());
        assert!(state.windows_known.get_untracked());
        assert_eq!(shown(&state), ["a", "b"]);
        assert!(state.view.with_untracked(|view| view.has_focused_window()));
        // One thing was asked, on connecting: the windows.
        let received = fake.received();
        assert_eq!(received.len(), 1, "{received:?}");
        assert_eq!(
            received[0].1,
            json!({ "id": received[0].1["id"], "method": "workspaces.get", "params": null })
        );
        // It took no tick: the ticker has not fired.
        assert_eq!(state.tick.get(), 0);
    }

    #[test]
    fn at_rest_the_shell_is_woken_once_a_second() {
        let fake = Fake::new("shell-rest", session(&["a"]));
        let before = Instant::now();
        let Running { state, .. } = shell(&fake);
        let first = roots_deadline().expect("the ticker is set up");
        assert!(first >= before + Duration::from_secs(1));
        // Nor does what the compositor says bring it any nearer.
        wait("the windows", || state.ipc_ready.get_untracked());
        assert_eq!(roots_deadline(), Some(first));
    }

    #[test]
    fn a_view_the_compositor_broadcasts_is_shown_with_no_timer_firing() {
        let fake = Fake::new("shell-broadcast", session(&["a"]));
        let Running { state, .. } = shell(&fake);
        wait("the first windows", || shown(&state) == ["a"]);

        fake.broadcast("workspaces.changed", view(&["a", "b", "c"]));
        wait("the broadcast windows", || shown(&state) == ["a", "b", "c"]);
        // Only the channel ran. The ticker is set up, as in the shell, and
        // has not fired once: the view changed without it.
        assert_eq!(state.tick.get(), 0);
        // A view that is broadcast asks nothing of the compositor.
        assert_eq!(fake.methods(), ["workspaces.get"]);
    }

    #[test]
    fn the_answer_to_a_reorder_reaches_the_dock() {
        let fake = Fake::new("shell-reorder", session(&["a", "b", "old"]));
        let Running { state, .. } = shell(&fake);
        wait("the windows", || state.ipc_ready.get_untracked());
        assert_eq!(state.last_reorder(), None);
        assert_eq!(state.reorder_seq.get_untracked(), 0);

        // What the dock asks when a button is dropped before another.
        state.ipc.reorder_window("a", Some("b"));
        wait("the reorder's answer", || {
            state.reorder_seq.get_untracked() == 1
        });
        assert_eq!(
            state.last_reorder(),
            Some(ReorderOutcome {
                window_id: "a".into(),
                ok: true,
                changed: true,
                error: None,
            })
        );
        let asked = fake.asked("windows.reorder");
        assert_eq!(
            asked[0].1["params"],
            json!({ "windowId": "a", "beforeId": "b" })
        );

        // An error for an answer is an outcome too, with the window it was
        // for: the dock's hint about an older compositor reads it.
        state.ipc.reorder_window("old", None);
        wait("the second answer", || {
            state.reorder_seq.get_untracked() == 2
        });
        assert_eq!(
            state.last_reorder(),
            Some(ReorderOutcome {
                window_id: "old".into(),
                ok: false,
                changed: false,
                error: Some("unknown method: windows.reorder".into()),
            })
        );
        assert_eq!(state.tick.get(), 0);
    }

    #[test]
    fn a_start_menu_broadcast_reaches_the_menu() {
        SCREENS.with(|screens| *screens.borrow_mut() = vec![output("eDP-1"), output("DP-1")]);
        let fake = Fake::new("shell-menu", session(&["a"]));
        let Running { state, .. } = shell(&fake);
        wait("the windows", || state.ipc_ready.get_untracked());
        assert_eq!(state.open_menu.get_untracked(), None);

        // The compositor's Super key: open, on the output it names.
        fake.broadcast(
            "ui.startMenu",
            json!({ "connector": "DP-1", "action": "open" }),
        );
        wait("the menu to open", || state.start_menu_open());
        assert_eq!(
            state.open_menu.get_untracked(),
            Some(("DP-1".to_owned(), MenuKind::Start))
        );
        // With no action it toggles, which closes the menu that is open.
        fake.broadcast("ui.startMenu", json!({ "connector": "DP-1" }));
        wait("the menu to close", || !state.start_menu_open());
        assert_eq!(state.open_menu.get_untracked(), None);
        // A connector that is no output of the shell's: the first output.
        fake.broadcast(
            "ui.startMenu",
            json!({ "connector": "HDMI-A-9", "action": "toggle" }),
        );
        wait("the menu to open again", || state.start_menu_open());
        assert_eq!(
            state.open_menu.get_untracked(),
            Some(("eDP-1".to_owned(), MenuKind::Start))
        );
        // Any other action closes.
        fake.broadcast("ui.startMenu", json!({ "action": "close" }));
        wait("the menu to close again", || !state.start_menu_open());
        assert_eq!(state.tick.get(), 0);
    }

    #[test]
    fn a_session_that_goes_clears_connected_and_ready() {
        let fake = Fake::new("shell-gone", session(&["a"]));
        let Running { state, .. } = shell(&fake);
        wait("the windows", || state.ipc_ready.get_untracked());
        assert!(state.ipc_connected.get_untracked());

        // The session goes, and stays away until this test has looked.
        fake.leave();
        wait("the disconnect", || !state.ipc_connected.get_untracked());
        assert!(!state.ipc_ready.get_untracked());
        // The windows it last told of stay as they were shown, and it is
        // still known whether there are any.
        assert_eq!(shown(&state), ["a"]);
        assert!(state.windows_known.get_untracked());

        // A session is there again: MinkaIPC finds it within a second, and
        // the windows are asked for again, on the new connection.
        fake.come_back();
        wait("the new session's windows", || {
            state.ipc_ready.get_untracked()
        });
        assert!(state.ipc_connected.get_untracked());
        let asked = fake.asked("workspaces.get");
        assert_eq!(asked.len(), 2, "{asked:?}");
        assert_eq!((asked[0].0, asked[1].0), (1, 2));
        assert_eq!(state.tick.get(), 0);
    }

    #[test]
    fn a_broadcast_the_shell_does_not_handle_never_reaches_the_ui_thread() {
        let fake = Fake::new("shell-unhandled", session(&["a"]));
        let Running { state, .. } = shell(&fake);
        wait("the first windows", || shown(&state) == ["a"]);
        // Two events have reached this thread: "connected", and the answer.
        assert_eq!(ARRIVED.get(), 2);

        // Three broadcasts in one write: two the shell has no use for (the
        // compositor sends every client every broadcast), then one it
        // handles. They come down one connection in order, so once the last
        // has arrived the first two have been through MinkaIPC's thread.
        fake.say(format!(
            "{}\n{}\n{}",
            json!({ "event": "snap.preview", "payload": { "monitor": "eDP-1" } }),
            json!({ "event": "windows.rects", "payload": { "windows": [] } }),
            json!({ "event": "workspaces.changed", "payload": view(&["a", "b"]) }),
        ));
        wait("the broadcast windows", || shown(&state) == ["a", "b"]);
        assert_eq!(ARRIVED.get(), 3, "only workspaces.changed came through");
    }

    #[test]
    fn events_still_arrive_after_a_window_made_later_has_closed() {
        let fake = Fake::new("shell-later", session(&["a"]));
        let Running { state, root } = shell(&fake);
        wait("the first windows", || shown(&state) == ["a"]);

        // A layer, as the bar and the dock are: opened from the root after
        // the link was started, a window of its own with an owner of its
        // own, whose body asks the compositor as a click in a layer does.
        let asking = state.clone();
        in_window(root, || {
            open_window(WindowOptions::new().title("later"), move || {
                asking.ipc.refresh();
                div()
            });
        });
        let mut opens = take_opens();
        assert_eq!(opens.len(), 1, "one window was asked for");
        let mut layer = Ui::open(opens.remove(0));
        layer.update();
        assert_ne!(layer.window(), root);
        assert_eq!(fake.wait_for(2)[1].1["method"], "workspaces.get");

        // The layer goes, as a bar does when its output is unplugged: what
        // its root owns is disposed, and its window is forgotten.
        layer.close();

        // The link was made in the shell's root, not in that layer, so it
        // is still there: a broadcast changes the view,
        fake.broadcast("workspaces.changed", view(&["a", "b"]));
        wait("the windows after the layer closed", || {
            shown(&state) == ["a", "b"]
        });
        // and a request is still sent and its answer handled.
        state.ipc.reorder_window("a", None);
        wait("the reorder's answer", || {
            state.reorder_seq.get_untracked() == 1
        });
        assert_eq!(state.tick.get(), 0);
    }
}
