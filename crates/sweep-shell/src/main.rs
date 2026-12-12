//! SweepMac shell: sidebar router + module pages.
//! Operate-mode UI: one accent, neutral sidebar, tabular sizes, teaching empty
//! states. No decorative motion; the progress bar is state, not choreography.
use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver};
use std::thread;

use eframe::egui;
use sweep_core::{
    fmt_bytes, ignore, report, snapshot, trash_paths, CleanResult, JunkItem, Progress, ScanStatus,
};

mod loginitems;
mod tray;
mod updater;

const ACCENT: egui::Color32 = egui::Color32::from_rgb(10, 132, 255);

fn primary_button(label: &str) -> egui::Button<'static> {
    egui::Button::new(egui::RichText::new(label.to_owned()).strong().color(egui::Color32::WHITE))
        .fill(ACCENT)
        .min_size(egui::vec2(120.0, 34.0))
}

/// Bordered panel used for the hero and module cards.
fn card_frame(ui: &egui::Ui) -> egui::Frame {
    egui::Frame::new()
        .fill(ui.visuals().faint_bg_color)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::same(16))
}

/// One look for the app: system light/dark, one accent, roomy spacing, and no
/// animation anywhere (state changes are instant).
fn apply_theme(ctx: &egui::Context) {
    ctx.style_mut(|s| {
        s.animation_time = 0.0;
        s.spacing.item_spacing = egui::vec2(10.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.visuals.selection.bg_fill = ACCENT;
        let r = egui::CornerRadius::same(7);
        s.visuals.widgets.noninteractive.corner_radius = r;
        s.visuals.widgets.inactive.corner_radius = r;
        s.visuals.widgets.hovered.corner_radius = r;
        s.visuals.widgets.active.corner_radius = r;
        use egui::{FontId, TextStyle};
        s.text_styles.insert(TextStyle::Body, FontId::proportional(14.0));
        s.text_styles.insert(TextStyle::Button, FontId::proportional(14.0));
        s.text_styles.insert(TextStyle::Heading, FontId::proportional(24.0));
        s.text_styles.insert(TextStyle::Small, FontId::proportional(12.0));
    });
}

/// Latest update-check outcome, written by the checker thread.
static UPDATE_RESULT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Route {
    Welcome,
    SmartCare,
    Cleanup,
    Applications,
    Privacy,
    Performance,
    Protection,
    Clutter,
    Duplicates,
    SpaceLens,
}

impl Route {
    fn meta() -> &'static [(Route, &'static str, &'static str)] {
        use Route::*;
        &[
            (Welcome, "Welcome", "First-run setup"),
            (SmartCare, "Smart Care", "All systems at a glance"),
            (Cleanup, "Cleanup", "Caches and logs"),
            (Applications, "Applications", "Leftover app data"),
            (Privacy, "Privacy", "Browser data"),
            (Performance, "Performance", "Startup items audit"),
            (Protection, "Protection", "Quarantine + daemon audit"),
            (Clutter, "My Clutter", "Old & large files"),
            (Duplicates, "Duplicates", "Byte-identical duplicates"),
            (SpaceLens, "Space Lens", "Large folders"),
        ]
    }
    fn scanners(&self) -> Vec<Box<dyn sweep_core::Scanner>> {
        match self {
            Route::Welcome | Route::SmartCare => vec![],
            Route::Cleanup => sweep_scanners::all(),
            Route::Applications => sweep_scanners::uninstallers(),
            Route::Privacy => sweep_scanners::privacy(),
            Route::Performance => sweep_scanners::performance(),
            Route::Protection => sweep_scanners::protection(),
            Route::Clutter => sweep_scanners::clutter(),
            Route::Duplicates => sweep_scanners::duplicates(),
            Route::SpaceLens => sweep_scanners::spacelens(),
        }
    }
}

enum WorkerMsg {
    Progress(Progress),
    Done(Vec<JunkItem>, ScanStatus),
    Incomplete(Vec<JunkItem>, String),
    Cleaned(sweep_core::CleanResult),
}

/// One line of the flattened result list: category header or item index.
enum Row {
    Head(String, usize, u64),
    Item(usize),
}

#[derive(Default)]
struct ModulePage {
    items: Vec<JunkItem>,
    rows: Vec<Row>,
    /// Item index shown in the detail panel.
    focus: Option<usize>,
    /// (item count, total bytes) the rows were built from.
    rows_key: (usize, u64),
    busy: bool,
    progress: Progress,
    status: String,
    rx: Option<Receiver<WorkerMsg>>,
    setup_log: Vec<String>,
    setup_rx: Option<Receiver<String>>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl ModulePage {
    /// Rebuild the flattened list only when the items changed, not every frame.
    fn refresh_rows(&mut self) {
        let key = (self.items.len(), self.items.iter().map(|i| i.size).sum::<u64>());
        if key == self.rows_key && (self.items.is_empty() == self.rows.is_empty()) {
            return;
        }
        self.rows_key = key;
        self.rows.clear();
        for (cat, idxs) in report::group_by_category(&self.items) {
            let sub: u64 = idxs.iter().map(|&k| self.items[k].size).sum();
            self.rows.push(Row::Head(cat, idxs.len(), sub));
            self.rows.extend(idxs.into_iter().map(Row::Item));
        }
    }

    fn pump(&mut self) {
        let mut saw_terminal = false;
        if let Some(rx) = &self.rx {
            loop {
                match rx.try_recv() {
                    Ok(msg) => match msg {
                        WorkerMsg::Progress(p) => self.progress = p,
                        WorkerMsg::Done(items, status) => {
                            let items = report::drop_ignored(items, &ignore::load());
                            self.status = report::done_status(status, &items);
                            self.items = items;
                            self.busy = false;
                            saw_terminal = true;
                            break;
                        }
                        WorkerMsg::Incomplete(items, reason) => {
                            let items = report::drop_ignored(items, &ignore::load());
                            self.status = report::incomplete_status(&reason, items.len());
                            self.items = items;
                            self.busy = false;
                            saw_terminal = true;
                            break;
                        }
                        WorkerMsg::Cleaned(r) => {
                            for e in &r.errors {
                                eprintln!("clean error: {e}");
                            }
                            self.status = report::apply_clean_result(&mut self.items, &r);
                            self.busy = false;
                            saw_terminal = true;
                            break;
                        }
                    },
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        if !saw_terminal {
                            self.status = "Scan failed (worker crashed)".into();
                            self.busy = false;
                        }
                        break;
                    }
                }
            }
        }
        // Setup log stream (Protection page first-run flow). Done is the
        // sender dropping: substring-matching lines missed terminal errors
        // ("Cannot write config files.") and left the page busy until restart.
        if let Some(rx) = &self.setup_rx {
            let mut done = false;
            loop {
                match rx.try_recv() {
                    Ok(line) => {
                        self.setup_log.push(line);
                        if self.setup_log.len() > 60 {
                            let excess = self.setup_log.len() - 60;
                            self.setup_log.drain(..excess);
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        done = true;
                        break;
                    }
                }
            }
            if done {
                self.status = cached_clam_status();
                self.busy = false;
                self.setup_rx = None;
            }
        }
        if saw_terminal {
            self.rx = None;
        }
    }

    fn scan(&mut self, scanners: Vec<Box<dyn sweep_core::Scanner>>) {
        let (tx, rx) = mpsc::channel::<WorkerMsg>();
        self.rx = Some(rx);
        self.busy = true;
        self.items.clear();
        self.status = "Scanning…".into();
        let cancel = self.cancel.clone();
        cancel.store(false, std::sync::atomic::Ordering::SeqCst);
        thread::spawn(move || {
            let mut all = Vec::new();
            let mut incomplete_reason: Option<String> = None;
            let mut permission_errors: u64 = 0;
            // Scanners are independent and mostly wait on disk: run them
            // side by side at background priority (efficiency cores), then
            // merge in their original order so results stay stable.
            let outcomes: Vec<sweep_core::ScanOutcome> = thread::scope(|scope| {
                let handles: Vec<_> = scanners
                    .into_iter()
                    .map(|s| {
                        let tx = tx.clone();
                        let cancel = cancel.clone();
                        scope.spawn(move || {
                            sweep_core::background_thread();
                            if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                                return sweep_core::ScanOutcome {
                                    items: Vec::new(),
                                    incomplete: Some("Cancelled".into()),
                                };
                            }
                            let tag = s.name().to_string();
                            s.scan(
                                &|p| {
                                    let _ = tx.send(WorkerMsg::Progress(Progress {
                                        label: format!("{tag}: {}", p.label),
                                        ..p
                                    }));
                                },
                                &|| cancel.load(std::sync::atomic::Ordering::SeqCst),
                            )
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| h.join().unwrap_or_default())
                    .collect()
            });
            for outcome in outcomes {
                for item in outcome.items {
                    all.push(item);
                }
                if let Some(r) = outcome.incomplete {
                    if r.to_lowercase().contains("permission") {
                        permission_errors += 1;
                    }
                    incomplete_reason = Some(report::join_reason(incomplete_reason, r));
                }
            }
            let cancelled = report::run_cancelled(
                cancel.load(std::sync::atomic::Ordering::SeqCst),
                incomplete_reason.as_deref(),
            );
            let status =
                report::run_status(cancelled, incomplete_reason.as_deref(), permission_errors);
            // If cancelled, send Incomplete with "Cancelled" reason so pump
            // labels it Cancelled; otherwise preserve existing reason flow.
            match (cancelled, incomplete_reason) {
                (true, _) => {
                    let _ = tx.send(WorkerMsg::Incomplete(all, "Cancelled".into()));
                }
                (false, Some(reason)) => {
                    let _ = tx.send(WorkerMsg::Incomplete(all, reason));
                }
                (false, None) => {
                    let _ = tx.send(WorkerMsg::Done(all, status));
                }
            }
            let _ = status;
        });
    }

    fn clean(&mut self, disabler: Option<fn(&JunkItem) -> Result<String, String>>) {
        let selected = report::selected(&self.items);
        if selected.is_empty() {
            return;
        }
        // Pre-clean snapshot: never clean what we didn't record.
        let snap_items = report::snapshot_rows(&selected);
        if let Err(e) = snapshot::save(&snap_items) {
            self.status = format!("Snapshot failed ({e}) — clean aborted.");
            self.busy = false;
            return;
        }
        let (tx, rx) = mpsc::channel::<WorkerMsg>();
        self.rx = Some(rx);
        self.busy = true;
        self.status = if disabler.is_some() {
            "Disabling…".into()
        } else {
            "Moving to Trash…".into()
        };
        thread::spawn(move || {
            let mut out = CleanResult::default();
            match disabler {
                Some(d) => {
                    for item in &selected {
                        match d(item) {
                            Ok(note) => {
                                out.removed += 1;
                                if !note.is_empty() {
                                    eprintln!("disable note {}: {note}", item.path.display());
                                }
                            }
                            Err(e) => {
                                out.failed.push(item.path.clone());
                                out.errors.push(format!("{}: {e}", item.path.display()));
                            }
                        }
                    }
                }
                None => {
                    let paths: Vec<std::path::PathBuf> =
                        selected.iter().map(|i| i.path.clone()).collect();
                    out = trash_paths(&paths);
                }
            }
            let _ = tx.send(WorkerMsg::Cleaned(out));
        });
    }
}

/// ClamAV status cached 5s: the check opens a TCP connection, and the
/// Protection banner calls it every frame.
fn cached_clam_status() -> String {
    static CACHE: std::sync::Mutex<Option<(String, std::time::Instant)>> =
        std::sync::Mutex::new(None);
    let mut g = CACHE.lock().unwrap();
    let stale = g
        .as_ref()
        .map(|(_, t)| t.elapsed() > std::time::Duration::from_secs(5))
        .unwrap_or(true);
    if stale {
        *g = Some((
            sweep_scanners::clamsetup::status(),
            std::time::Instant::now(),
        ));
    }
    g.as_ref().unwrap().0.clone()
}

fn frame_cache() -> &'static std::sync::Mutex<BTreeMap<&'static str, (bool, std::time::Instant)>> {
    static C: std::sync::Mutex<BTreeMap<&'static str, (bool, std::time::Instant)>> =
        std::sync::Mutex::new(BTreeMap::new());
    &C
}

/// The sidebar probes (launchctl, config file, disk reads) run on every
/// update() — up to ~120/s while the mouse moves. Cache them 5s like the
/// clam status; toggles invalidate so labels stay honest.
fn cached5(key: &'static str, probe: fn() -> bool) -> bool {
    let mut g = frame_cache().lock().unwrap();
    let stale = g
        .get(key)
        .map(|(_, t)| t.elapsed() > std::time::Duration::from_secs(5))
        .unwrap_or(true);
    if stale {
        g.insert(key, (probe(), std::time::Instant::now()));
    }
    g.get(key).unwrap().0
}

fn invalidate5(key: &'static str) {
    frame_cache().lock().unwrap().remove(key);
}

fn onboarded_file() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    std::path::PathBuf::from(home).join(".sweepmac/onboarded")
}

fn fda_granted() -> bool {
    let home = std::env::var("HOME").unwrap_or_default();
    ["Library/Mail", "Library/Messages"]
        .iter()
        .any(|sub| std::fs::read_dir(format!("{home}/{sub}")).is_ok())
}

fn plist_label(data: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(data);
    let key = "<key>Label</key>";
    let pos = text.find(key)?;
    let rest = &text[pos + key.len()..];
    let open = "<string>";
    let close = "</string>";
    let s = rest.find(open)? + open.len();
    let e = rest[s..].find(close)?;
    Some(rest[s..s + e].trim().to_string())
}

fn disabled_labels() -> Vec<String> {
    let Some(dir) = sweep_core::home().map(|h| h.join(".sweepmac/disabled")) else {
        return Vec::new();
    };
    let mut labels = std::collections::BTreeSet::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.filter_map(|x| x.ok()) {
            let path = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if !name.ends_with(".plist") {
                continue;
            }
            let stem = name.trim_end_matches(".plist");
            let label = std::fs::read(&path)
                .ok()
                .and_then(|d| plist_label(&d))
                .unwrap_or_else(|| stem.to_string());
            labels.insert(label);
        }
    }
    labels.into_iter().collect()
}

struct SweepApp {
    route: Route,
    pages: BTreeMap<u8, ModulePage>,
    totals: BTreeMap<u8, (usize, u64)>,
    bulk_rx: Option<Receiver<(u8, Vec<JunkItem>)>>,
    bulk_busy: bool,
    update_msg: Option<String>,
    update_busy: bool,
    tray_mounted: bool,
    update_failed: bool,
}

impl Default for SweepApp {
    fn default() -> Self {
        let mut pages = BTreeMap::new();
        pages.insert(0, ModulePage::default());
        pages.insert(1, ModulePage::default());
        let start = if onboarded_file().exists() {
            Route::SmartCare
        } else {
            Route::Welcome
        };
        let mut app = Self {
            route: start,
            pages,
            totals: BTreeMap::new(),
            bulk_rx: None,
            bulk_busy: false,
            update_msg: None,
            update_busy: false,
            tray_mounted: false,
            update_failed: false,
        };
        app.page_mut().status = "Press Scan to see what can be reclaimed.".into();
        app
    }
}

impl SweepApp {
    fn key(route: Route) -> u8 {
        match route {
            Route::Welcome => 8,
            Route::SmartCare => 7,
            Route::Cleanup => 0,
            Route::Applications => 1,
            Route::Privacy => 2,
            Route::Performance => 3,
            Route::SpaceLens => 4,
            Route::Protection => 5,
            Route::Clutter => 6,
            Route::Duplicates => 9,
        }
    }
    fn page_mut(&mut self) -> &mut ModulePage {
        self.pages.entry(Self::key(self.route)).or_default()
    }

    fn render_page(&mut self, ui: &mut egui::Ui, title: &str, blurb: &str) {
        let route = self.route;
        ui.label(egui::RichText::new(title).size(28.0).strong());
        ui.add_space(2.0);
        ui.label(egui::RichText::new(blurb).weak());
        ui.add_space(10.0);
        // First-run protection setup banner (Protection page only).
        // Auto-starts once per session when protection isn't ready — the user
        // should never have to touch a terminal.
        if route == Route::Protection {
            card_frame(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(cached_clam_status()).strong());
                let running = self.page_mut().setup_rx.is_some();
                if ui
                    .add_enabled(!running, egui::Button::new("Set up protection"))
                    .clicked()
                {
                    let (tx, rx) = mpsc::channel::<String>();
                    self.page_mut().setup_rx = Some(rx);
                    self.page_mut().setup_log.clear();
                    self.page_mut().busy = true;
                    thread::spawn(move || {
                        sweep_scanners::clamsetup::setup(tx);
                    });
                }
                if ui
                    .add_enabled(!running, egui::Button::new("Update signatures"))
                    .clicked()
                {
                    let (tx, rx) = mpsc::channel::<String>();
                    self.page_mut().setup_rx = Some(rx);
                    self.page_mut().setup_log.clear();
                    self.page_mut().busy = true;
                    self.page_mut().status = "Updating signatures…".into();
                    thread::spawn(move || {
                        match sweep_scanners::clamsetup::freshclam_job() {
                            None => {
                                let _ = tx.send("freshclam not found — reinstall ClamAV.".into());
                            }
                            Some((bin, conf)) => {
                                let conf = conf.to_string_lossy().into_owned();
                                let args = ["--config-file", conf.as_str()];
                                match sweep_scanners::sigupdate::update_signatures(&bin, &args) {
                                    Ok(t) => {
                                        for l in t.lines() {
                                            let _ = tx.send(l.to_string());
                                        }
                                    }
                                    Err(e) => {
                                        let _ = tx.send(format!("freshclam failed: {e}"));
                                    }
                                }
                            }
                        }
                        // tx drops here; pump() ends the busy state on disconnect.
                    });
                }
            });
            let log: Vec<String> = self
                .page_mut()
                .setup_log
                .iter()
                .rev()
                .take(6)
                .rev()
                .cloned()
                .collect();
            for line in log {
                ui.label(egui::RichText::new(line).small().weak());
            }
            });
        }
        ui.add_space(8.0);

        // Actions row.
        let busy = self.page_mut().busy;
        ui.horizontal(|ui| {
            let scan = ui.add_enabled(!busy, primary_button("Scan"));
            if scan.clicked() {
                self.page_mut().scan(route.scanners());
            }
            let has_sel = self.page_mut().items.iter().any(|i| i.selected);
            // SpaceLens lists ~/Library, ~/Documents and friends: informational
            // only, so it never gets a live clean button (one checkbox + click
            // would otherwise trash a user-data root).
            let cleanable = route != Route::SpaceLens;
            let clean_btn = ui.add_enabled(
                !busy && has_sel && cleanable,
                egui::Button::new(
                    egui::RichText::new(if route == Route::Performance {
                        "Disable selected"
                    } else {
                        "Move selected to Trash"
                    })
                    .color(egui::Color32::from_rgb(220, 60, 60)),
                )
                .min_size(egui::vec2(0.0, 30.0)),
            );
            if clean_btn.clicked() {
                let disabler = match route {
                    // Login items are disabled (moved aside + bootout), never trashed.
                    Route::Performance => Some(
                        sweep_scanners::performance::disable
                            as fn(&JunkItem) -> Result<String, String>,
                    ),
                    _ => None,
                };
                self.page_mut().clean(disabler);
            }
            if route == Route::Performance {
                for label in disabled_labels() {
                    if ui.small_button(format!("Restore {label}")).clicked() {
                        let msg = match sweep_scanners::performance::restore(&label) {
                            Ok(m) => m,
                            Err(e) => format!("Restore failed: {e}"),
                        };
                        self.page_mut().status = msg;
                    }
                }
            }
            if route == Route::Cleanup {
                if snapshot::latest().is_some() {
                    if ui.small_button("Restore last clean").clicked() {
                        match snapshot::restore_latest() {
                            Ok(0) => {
                                self.page_mut().status =
                                    "Nothing left to restore from Trash.".into()
                            }
                            Ok(n) => {
                                self.page_mut().status = format!("Restored {n} item(s) from Trash.")
                            }
                            Err(e) => self.page_mut().status = format!("Restore failed: {e}"),
                        }
                    }
                }
            }
            let cancel_btn = ui.add_enabled(busy, egui::Button::new("Cancel"));
            if cancel_btn.clicked() {
                self.page_mut()
                    .cancel
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
        });

        // Progress = state feedback.
        {
            let page = self.page_mut();
            if page.busy && page.progress.total > 0 {
                ui.add(
                    egui::ProgressBar::new(
                        page.progress.done as f32 / page.progress.total.max(1) as f32,
                    )
                    .text(&page.progress.label),
                );
            }
            ui.label(egui::RichText::new(&page.status).weak());
        }
        ui.add_space(6.0);

        // Selection summary + select all/none.
        {
            let page = self.page_mut();
            let sel: u64 = report::selected_bytes(&page.items);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(format!("Selected {}", fmt_bytes(sel))).strong());
                if ui.small_button("All").clicked() {
                    report::select_all(&mut page.items);
                }
                if ui.small_button("None").clicked() {
                    report::select_none(&mut page.items);
                }
            });
        }
        ui.add_space(4.0);

        let page = self.page_mut();
        page.refresh_rows();
        if page.rows.is_empty() && !page.busy {
            ui.label(
                egui::RichText::new(
                    "Nothing here yet. Press Scan. Results are grouped by source, biggest first.",
                )
                .weak(),
            );
        }
        // Only the visible rows are laid out, so 50k results cost the same as 50.
        let mut ignored_drop: Vec<usize> = Vec::new();
        let row_h = ui.text_style_height(&egui::TextStyle::Body) + 10.0;
        // Detail of the clicked row, pinned under the list.
        if let Some(item) = page.focus.and_then(|k| page.items.get(k)) {
            let (path, size, cat) = (item.path.clone(), item.size, item.category.clone());
            egui::TopBottomPanel::bottom("detail")
                .frame(card_frame(ui))
                .show_inside(ui, |ui| {
                    ui.label(egui::RichText::new(path.display().to_string()).strong());
                    ui.label(
                        egui::RichText::new(format!("{} · {cat}", fmt_bytes(size))).weak(),
                    );
                    if ui.button("Show in Finder").clicked() {
                        let _ = std::process::Command::new("open").arg("-R").arg(&path).spawn();
                    }
                });
        }
        let ModulePage { items, rows, focus, .. } = page;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(
            ui,
            row_h,
            rows.len(),
            |ui, range| {
                for r in range {
                    match &rows[r] {
                        Row::Head(cat, n, sub) => {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(cat.as_str()).strong());
                                ui.label(egui::RichText::new(format!("{n}")).weak());
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(egui::RichText::new(fmt_bytes(*sub)).strong());
                                    },
                                );
                            });
                        }
                        Row::Item(k) => {
                            let Some(item) = items.get_mut(*k) else {
                                continue;
                            };
                            ui.horizontal(|ui| {
                                ui.add_enabled(
                                    item.selectable,
                                    egui::Checkbox::new(&mut item.selected, ""),
                                );
                                if ui.small_button("Ignore").clicked() {
                                    let _ = ignore::add(&item.path.display().to_string());
                                    item.selected = false;
                                    ignored_drop.push(*k);
                                }
                                ui.label(
                                    egui::RichText::new(fmt_bytes(item.size)).monospace().weak(),
                                );
                                let on = *focus == Some(*k);
                                if ui
                                    .selectable_label(on, item.path.display().to_string())
                                    .clicked()
                                {
                                    *focus = Some(*k);
                                }
                            });
                        }
                    }
                }
            },
        );
        // Drop ignored rows (persisted above); descending keeps indices valid.
        report::remove_rows(&mut self.page_mut().items, ignored_drop);
    }

    fn scan_all(&mut self) {
        // One bulk run at a time, and never under a manual page scan.
        if self.bulk_busy || self.pages.values().any(|p| p.busy) {
            return;
        }
        let (tx, rx) = mpsc::channel::<(u8, Vec<JunkItem>)>();
        self.bulk_rx = Some(rx);
        self.bulk_busy = true;
        // Per-page cancel flags, reset for the bulk run. A shared flag per page
        // lets the user abort an individual in-flight scan from its page.
        let mut page_cancels: std::collections::BTreeMap<
            u8,
            std::sync::Arc<std::sync::atomic::AtomicBool>,
        > = std::collections::BTreeMap::new();
        for (route, _, _) in Route::meta() {
            // Protection stays opt-in: its scan uploads every binary in
            // /Applications to clamd — minutes behind a bare spinner.
            if matches!(route, Route::SmartCare | Route::Welcome | Route::Protection) {
                continue;
            }
            let key = Self::key(*route);
            let page = self.pages.entry(key).or_default();
            page.cancel
                .store(false, std::sync::atomic::Ordering::SeqCst);
            page.busy = true;
            page_cancels.insert(key, page.cancel.clone());
        }
        thread::spawn(move || {
            sweep_core::background_thread();
            for (route, _, _) in Route::meta() {
                if matches!(route, Route::SmartCare | Route::Welcome | Route::Protection) {
                    continue;
                }
                let key = SweepApp::key(*route);
                let cancel = page_cancels.get(&key).cloned().unwrap_or_else(|| {
                    std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false))
                });
                let scanners = route.scanners();
                let mut all = Vec::new();
                for s in scanners {
                    let c = cancel.clone();
                    let outcome = s.scan(&|_| {}, &|| c.load(std::sync::atomic::Ordering::SeqCst));
                    for item in outcome.items {
                        all.push(item);
                    }
                }
                if tx.send((key, all)).is_err() {
                    break;
                }
            }
        });
    }

    fn render_dashboard(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("Smart Care").size(28.0).strong());
        ui.add_space(14.0);
        let (n, bytes): (usize, u64) = self
            .totals
            .values()
            .fold((0, 0), |(c, b), (cc, bb)| (c + cc, b + bb));
        let any_busy = self.bulk_busy || self.pages.values().any(|p| p.busy);
        // Hero: one number, one action.
        card_frame(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if self.totals.is_empty() {
                ui.label(egui::RichText::new("Ready to check your Mac").size(22.0).strong());
                ui.label(
                    egui::RichText::new("One pass over every module. Nothing changes until you review and confirm.")
                        .weak(),
                );
            } else {
                ui.label(egui::RichText::new(fmt_bytes(bytes)).size(44.0).strong());
                ui.label(egui::RichText::new(format!("can be reclaimed across {n} items")).weak());
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let label = if any_busy { "Scanning…" } else if self.totals.is_empty() { "Scan" } else { "Scan again" };
                if ui.add_enabled(!any_busy, primary_button(label)).clicked() {
                    self.scan_all();
                }
            });
        });
        ui.add_space(14.0);
        let mut open: Option<Route> = None;
        let modules: [(Route, &str, &str); 5] = [
            (Route::Cleanup, "Cleanup", "Caches and logs"),
            (Route::Protection, "Protection", "Quarantine and daemon audit"),
            (Route::Performance, "Performance", "Startup items"),
            (Route::Applications, "Applications", "Leftover app data"),
            (Route::Clutter, "My Clutter", "Old installers and large files"),
        ];
        let w = (ui.available_width() - 12.0) / 2.0;
        egui::Grid::new("modules").spacing([12.0, 12.0]).show(ui, |ui| {
            for (i, (route, label, blurb)) in modules.iter().enumerate() {
                let summary = match self.totals.get(&Self::key(*route)) {
                    Some((c, b)) => format!("{} · {c} items", fmt_bytes(*b)),
                    None => "Not scanned".into(),
                };
                card_frame(ui).show(ui, |ui| {
                    ui.set_width(w - 32.0);
                    ui.label(egui::RichText::new(*label).size(17.0).strong());
                    ui.label(egui::RichText::new(*blurb).weak());
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(summary).strong());
                    ui.add_space(6.0);
                    if ui.button("Review").clicked() {
                        open = Some(*route);
                    }
                });
                if i % 2 == 1 {
                    ui.end_row();
                }
            }
        });
        ui.add_space(14.0);
        ui.label(egui::RichText::new("More tools").weak());
        ui.horizontal(|ui| {
            for (route, label) in [
                (Route::Privacy, "Privacy"),
                (Route::Duplicates, "Duplicates"),
                (Route::SpaceLens, "Space Lens"),
            ] {
                if ui.button(label).clicked() {
                    open = Some(route);
                }
            }
        });
        if let Some(r) = open {
            self.route = r;
        }
    }

    fn render_welcome(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("Welcome to SweepMac").size(28.0).strong());
        ui.label(
            egui::RichText::new(
                "A Mac cleaner that moves things to Trash. Nothing is deleted outright.",
            )
            .weak(),
        );
        ui.add_space(14.0);
        card_frame(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(egui::RichText::new("What it does").size(17.0).strong());
            ui.label("Reclaim space: caches, logs, leftover app data, old downloads.");
            ui.label("Stay private: browser histories and cookies (close browsers first).");
            ui.label("Stay safe: startup and protection areas are audit-first and reversible where possible.");
        });
        ui.add_space(12.0);
        card_frame(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(egui::RichText::new("Permissions").size(17.0).strong());
            ui.label("Privacy and system caches need Full Disk Access. Without it, those scans return less.");
            ui.label(
                egui::RichText::new(format!(
                    "Full Disk Access: {}",
                    if cached5("fda", fda_granted) { "granted" } else { "limited" }
                ))
                .strong(),
            );
        });
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            if ui.button("Open System Settings").clicked() {
                let _ = std::process::Command::new("open")
                    .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")
                    .spawn();
            }
            if ui
                .add(primary_button("Get started"))
                .clicked()
            {
                let f = onboarded_file();
                if let Some(p) = f.parent() {
                    let _ = std::fs::create_dir_all(p);
                }
                let _ = std::fs::write(&f, "1");
                self.route = Route::SmartCare;
            }
        });
    }
}

impl eframe::App for SweepApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        // update() is called from ObjC draw_rect: any panic crossing back
        // into C aborts the process with its message lost. Catch it here.
        if let Err(e) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.update_inner(ctx, frame);
        })) {
            eprintln!("SWEEP UPDATE PANIC: {:?}", e);
            self.update_failed = true;
        }
        if self.update_failed {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.heading("SweepMac hit a rendering bug");
                ui.label("The UI caught a panic and stopped painting to stay alive. Please report what you clicked.");
            });
        }
    }
}

impl SweepApp {
    fn update_inner(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // In-process menu-bar monitor (mounted lazily: eframe owns NSApp by now).
        // Mount failure is non-fatal: the app simply runs without the icon.
        // SWEEP_NO_TRAY=1 disables it (debug bisect).
        if !self.tray_mounted && std::env::var("SWEEP_NO_TRAY").is_err() {
            self.tray_mounted = true;
            if tray::menu_icon_enabled() {
                let _ = tray::mount();
            }
            let _ = ctx;
        }
        for (key, page) in self.pages.iter_mut() {
            page.pump();
            if page.items.is_empty() {
                // Cleared (or never carried anything): drop stale dashboard figures.
                self.totals.remove(key);
            } else {
                let total: u64 = page.items.iter().map(|i| i.size).sum();
                self.totals.insert(*key, (page.items.len(), total));
            }
        }
        if self.bulk_rx.is_some() {
            let (msgs, disconnected) = {
                let rx = self.bulk_rx.as_ref().unwrap();
                let mut msgs: Vec<(u8, Vec<JunkItem>)> = Vec::new();
                let mut disconnected = false;
                loop {
                    match rx.try_recv() {
                        Ok(m) => msgs.push(m),
                        Err(mpsc::TryRecvError::Empty) => break,
                        Err(mpsc::TryRecvError::Disconnected) => {
                            disconnected = true;
                            break;
                        }
                    }
                }
                (msgs, disconnected)
            };
            let ignored = ignore::load();
            for (key, items) in msgs {
                let items: Vec<JunkItem> = items
                    .into_iter()
                    .filter(|i| !ignore::is_ignored(&i.path, &ignored))
                    .collect();
                let total: u64 = items.iter().map(|i| i.size).sum();
                let n = items.len();
                if let Some(page) = self.pages.get_mut(&key) {
                    page.items = items;
                    page.busy = false;
                    page.status = if n == 0 {
                        "Scan complete — nothing found.".into()
                    } else {
                        format!("Found {n} items ({})", fmt_bytes(total))
                    };
                }
                self.totals.insert(key, (n, total));
            }
            if disconnected {
                for (key, page) in self.pages.iter_mut() {
                    if page.busy {
                        page.status = "Scan failed (worker crashed)".into();
                        page.busy = false;
                        self.totals.remove(key);
                    }
                }
                self.bulk_busy = false;
                self.bulk_rx = None;
            } else {
                self.bulk_busy = self.pages.values().any(|p| p.busy);
            }
        }
        if self.pages.values().any(|p| p.busy) {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }

        egui::SidePanel::left("nav")
            .resizable(false)
            .show(ctx, |ui| {
                ui.add_space(6.0);
                ui.label(egui::RichText::new("SweepMac").size(20.0).strong());
                ui.label(egui::RichText::new(concat!("v", env!("CARGO_PKG_VERSION"))).small().weak());
                ui.add_space(10.0);
                // Same five modules as the Smart Care cards, then the extra tools.
                let groups: [(&str, &[Route]); 3] = [
                    ("", &[Route::SmartCare]),
                    (
                        "MODULES",
                        &[
                            Route::Cleanup,
                            Route::Protection,
                            Route::Performance,
                            Route::Applications,
                            Route::Clutter,
                        ],
                    ),
                    ("TOOLS", &[Route::Privacy, Route::Duplicates, Route::SpaceLens]),
                ];
                if self.route == Route::Welcome {
                    ui.label(egui::RichText::new("Welcome").strong());
                }
                for (heading, routes) in groups {
                    if !heading.is_empty() {
                        ui.add_space(8.0);
                        ui.label(egui::RichText::new(heading).small().weak());
                    }
                    for route in routes {
                        let label = Route::meta()
                            .iter()
                            .find(|(r, _, _)| r == route)
                            .map(|(_, l, _)| *l)
                            .unwrap_or("");
                        // Result size next to the name once a scan has run.
                        let text = match self.totals.get(&Self::key(*route)) {
                            Some((_, b)) => format!("{label}   {}", fmt_bytes(*b)),
                            None => label.to_string(),
                        };
                        let resp = ui.add_sized(
                            [ui.available_width(), 28.0],
                            egui::SelectableLabel::new(self.route == *route, text),
                        );
                        if resp.clicked() {
                            self.route = *route;
                            // A fresh route gets a fresh chance: transient render
                            // failures clear instead of bricking the session.
                            self.update_failed = false;
                        }
                    }
                }
                ui.add_space(12.0);
                ui.separator();
                // Start at login (user LaunchAgent — unsigned-friendly).
                {
                    let on = cached5("login", || {
                        matches!(loginitems::status(), loginitems::LoginState::Enabled)
                    });
                    let label = if on {
                        "Start at login: on"
                    } else {
                        "Start at login: off"
                    };
                    if ui.small_button(label).clicked() {
                        match loginitems::set_enabled(!on) {
                            Ok(m) => {
                                invalidate5("login");
                                self.update_msg = Some(m);
                            }
                            Err(e) => self.update_msg = Some(format!("Login item failed: {e}")),
                        }
                    }
                }
                // Menu-bar icon show/hide (persisted, applied live).
                {
                    let on = cached5("menu_icon", tray::menu_icon_enabled);
                    let label = if on {
                        "Menu bar icon: on"
                    } else {
                        "Menu bar icon: off"
                    };
                    if ui.small_button(label).clicked() {
                        tray::set_menu_icon_enabled(!on);
                        invalidate5("menu_icon");
                        if on {
                            tray::unmount();
                        } else {
                            let _ = tray::mount();
                        }
                    }
                }
                // Self-update via GitHub releases (works while FEED is Some).
                if let Some(feed) = updater::FEED {
                    if ui.small_button("Check for updates").clicked() && !self.update_busy {
                        self.update_busy = true;
                        self.update_msg = Some("Checking, then downloading if an update exists…".into());
                        let ctx2 = ctx.clone();
                        thread::spawn(move || {
                            let msg = match updater::check(feed) {
                                Ok(Some(r)) => {
                                    // Download, stage, then quit so the helper can swap
                                    // the bundle and relaunch. Falls back to the release
                                    // page if an in-place install isn't possible.
                                    let fallback = |why: String| {
                                        let _ = std::process::Command::new("/usr/bin/open")
                                            .arg(&r.url)
                                            .spawn();
                                        format!(
                                            "Update {} available — couldn't install in place ({why}); release page opened.",
                                            r.version
                                        )
                                    };
                                    match &r.dmg_url {
                                        Some(d) => match updater::download_and_stage(d) {
                                            Ok(()) => {
                                                UPDATE_RESULT.lock().unwrap().replace(format!(
                                                    "Updated to {} — restarting…",
                                                    r.version
                                                ));
                                                ctx2.request_repaint();
                                                thread::sleep(std::time::Duration::from_millis(800));
                                                std::process::exit(0);
                                            }
                                            Err(e) => fallback(e),
                                        },
                                        None => fallback("no DMG attached".into()),
                                    }
                                }
                                Ok(None) => "You're up to date.".into(),
                                Err(e) => format!("Update check failed: {e}"),
                            };
                            UPDATE_RESULT.lock().unwrap().replace(msg);
                            ctx2.request_repaint();
                        });
                    }
                    if self.update_busy {
                        if let Some(m) = UPDATE_RESULT.lock().unwrap().take() {
                            self.update_msg = Some(m.clone());
                            self.update_busy = false;
                        } else {
                            ctx.request_repaint_after(std::time::Duration::from_millis(100));
                        }
                    }
                }
                if let Some(m) = &self.update_msg {
                    ui.label(egui::RichText::new(m).small().weak());
                }
            });

        egui::CentralPanel::default().show(ctx, |ui| match self.route {
            Route::Welcome => self.render_welcome(ui),
            Route::SmartCare => self.render_dashboard(ui),
            Route::Cleanup => self.render_page(ui, "Cleanup", "Caches and logs. Everything goes to Trash — nothing is deleted outright."),
            Route::Applications => self.render_page(ui, "Applications", "Data left behind by apps. Only flags leftovers of apps no longer installed, plus orphan bundle-id folders over 1 MB."),
            Route::Privacy => self.render_page(ui, "Privacy", "Browser histories and cookies. Close your browsers first for a complete clean."),
            Route::Performance => self.render_page(ui, "Performance", "Startup and login items. Disable moves the entry aside (reversible in ~/.sweepmac/disabled) — loginwindow entries must go via System Settings."),
            Route::Protection => self.render_page(ui, "Protection", "Quarantined downloads, non-Apple daemons, and ClamAV malware scan (needs clamd running — brew install clamav). Infected files are never preselected."),
            Route::Clutter => self.render_page(ui, "My Clutter", "Old installers and stale downloads are preselected; large files are listed for your call."),
            Route::Duplicates => self.render_page(ui, "Duplicates", "Byte-identical duplicates — nothing preselected."),
            Route::SpaceLens => self.render_page(ui, "Space Lens", "Biggest folders per location. Informational — nothing is selected by default."),
        });
    }
}

fn main() -> eframe::Result<()> {
    std::panic::set_hook(Box::new(|info| {
        eprintln!("SWEEP PANIC: {info}");
        if let Some(loc) = info.location() {
            eprintln!("SWEEP PANIC AT: {loc}");
        }
    }));
    // Log any ObjC exception before it crosses into Rust (fatal there).
    unsafe {
        use cocoa::base::{id, nil};
        use objc::runtime::Object;
        use objc::{msg_send, sel, sel_impl};
        extern "C" fn handler(exc: &Object, _cmd: objc::runtime::Sel) {
            unsafe {
                let name: id = msg_send![exc, name];
                let reason: id = msg_send![exc, reason];
                let cs: *const std::os::raw::c_char = msg_send![name, UTF8String];
                let rs: *const std::os::raw::c_char = msg_send![reason, UTF8String];
                eprintln!(
                    "SWEEP OBJC EXCEPTION: {} / {}",
                    std::ffi::CStr::from_ptr(cs).to_string_lossy(),
                    std::ffi::CStr::from_ptr(rs).to_string_lossy()
                );
            }
        }
        // NSSetUncaughtExceptionHandler is a C function, not a method.
        extern "C" {
            fn NSSetUncaughtExceptionHandler(h: extern "C" fn(&Object, objc::runtime::Sel));
        }
        NSSetUncaughtExceptionHandler(handler);
        let _ = nil;
    }
    eframe::run_native(
        "SweepMac",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size([1040.0, 720.0])
                .with_min_inner_size([820.0, 560.0]),
            // No MSAA/depth/stencil: 2D UI on a retina panel doesn't need them
            // and they cost GPU memory and battery.
            multisampling: 0,
            depth_buffer: 0,
            stencil_buffer: 0,
            ..Default::default()
        },
        Box::new(|cc| {
            apply_theme(&cc.egui_ctx);
            Ok(Box::new(SweepApp::default()))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // Setup flow ends when the sender drops — the exact case substring
    // matching missed ("clamd started but not answering yet — retry shortly.").
    #[test]
    fn setup_pump_ends_on_disconnect_without_terminal_line() {
        let (tx, rx) = mpsc::channel::<String>();
        let mut page = ModulePage {
            setup_rx: Some(rx),
            busy: true,
            ..Default::default()
        };
        tx.send("clamd started but not answering yet — retry shortly.".into())
            .unwrap();
        drop(tx); // setup thread ends without ever matching a "done" phrase
        page.pump();
        assert!(!page.busy, "disconnect must clear busy");
        assert!(page.setup_rx.is_none());
        assert_eq!(page.setup_log.len(), 1, "lines still land in the log");
    }

    #[test]
    fn setup_pump_stays_busy_while_sender_alive_then_finishes() {
        let (tx, rx) = mpsc::channel::<String>();
        let mut page = ModulePage {
            setup_rx: Some(rx),
            busy: true,
            ..Default::default()
        };
        tx.send("Downloading signatures…".into()).unwrap();
        page.pump();
        assert!(page.busy && page.setup_rx.is_some(), "still running");
        drop(tx);
        page.pump();
        assert!(!page.busy && page.setup_rx.is_none(), "sender gone = done");
    }

    // After a terminal Done message, a subsequent Disconnected from the
    // dropped sender must NOT overwrite the successful status. (Audit #4 #3)
    #[test]
    fn pump_done_then_disconnect_does_not_overwrite() {
        let (tx, rx) = mpsc::channel::<WorkerMsg>();
        let mut page = ModulePage {
            rx: Some(rx),
            busy: true,
            ..Default::default()
        };
        tx.send(WorkerMsg::Done(vec![], ScanStatus::Complete))
            .unwrap();
        page.pump();
        assert!(!page.busy, "done cleared busy");
        assert_eq!(page.status, "Scan complete — nothing found.");
        // Sender drops -> Disconnected must be ignored (already terminal).
        drop(tx);
        page.pump();
        assert!(!page.busy);
        assert_eq!(page.status, "Scan complete — nothing found.");
    }

    // Partial cleanup retains only failed items. (Audit #4 #7)
    #[test]
    fn pump_cleaned_partial_retains_failed() {
        use std::path::PathBuf;
        let (tx, rx) = mpsc::channel::<WorkerMsg>();
        let mut page = ModulePage {
            rx: Some(rx),
            busy: true,
            items: vec![
                JunkItem::new(PathBuf::from("/a"), 1, "c"),
                JunkItem::new(PathBuf::from("/b"), 2, "c"),
            ],
            ..Default::default()
        };
        let mut r = sweep_core::CleanResult::default();
        r.errors.push("/b: io error".into());
        r.failed.push(PathBuf::from("/b"));
        tx.send(WorkerMsg::Cleaned(r)).unwrap();
        page.pump();
        assert!(!page.busy);
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].path, PathBuf::from("/b"));
    }
}
