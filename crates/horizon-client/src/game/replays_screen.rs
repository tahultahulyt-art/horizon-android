//! Stage D: the button GUI for the replay mod. A recordings picker
//! screen (opened from the pause menu's Replays button) with per-row
//! Play and Export buttons, a 60/120 fps chooser, and drag scrolling
//! like the Options screen. Everything here calls the same engine
//! methods the /replay commands use; the commands stay as a backup.

use horizon_client::{hud::HudBatch, text::Text, ui};

use super::{Game, Screen};

/// The screen's state: list scroll, the in-progress drag, and the
/// recording the fps chooser is open for.
#[derive(Default)]
pub(super) struct ReplaysUi {
    pub scroll: f32,
    /// (last y, total drag) while a finger is down on the list.
    drag: Option<(f32, f32)>,
    pub export_pick: Option<String>,
}

/// One row: the recording's file name (without .hrec) and its size.
struct RecEntry {
    name: String,
    size: String,
}

const HEADER: f32 = 33.0;
const FOOTER: f32 = 33.0;
/// One list row: a 20-high button pair and a 4 pixel gap.
const ROW: f32 = 24.0;
/// The list's full width; rows split it into name (Play) and Export.
const LIST_W: f32 = 310.0;
const NAME_W: f32 = 240.0;

fn list_height(n: usize) -> f32 {
    n as f32 * ROW
}

fn scroll_limit(h: f32, n: usize) -> f32 {
    (list_height(n) - (h - HEADER - FOOTER)).max(0.0)
}

fn size_label(bytes: u64) -> String {
    if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
    } else {
        format!("{} KB", bytes / 1_000)
    }
}

impl Game<'_> {
    /// The recordings on disk, newest first (same folder /replay lists).
    fn replays_entries(&self) -> Vec<RecEntry> {
        let dir = match std::env::current_dir() {
            Ok(dir) => dir.join("recordings"),
            Err(_) => return Vec::new(),
        };
        let mut entries: Vec<(std::time::SystemTime, RecEntry)> = std::fs::read_dir(&dir)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .filter_map(|e| {
                        let name = e.file_name().to_str()?.strip_suffix(".hrec")?.to_owned();
                        let meta = e.metadata().ok()?;
                        Some((
                            meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH),
                            RecEntry {
                                name,
                                size: size_label(meta.len()),
                            },
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        entries.sort_by(|a, b| b.0.cmp(&a.0));
        entries.into_iter().map(|(_, e)| e).collect()
    }

    fn replays_row_layout(&self, w: f32) -> (f32, f32, f32) {
        let x = ((w - LIST_W) / 2.0).floor();
        (x, x + NAME_W + 4.0, x + LIST_W + 4.0)
    }

    /// The Replays screen: title, the scrollable recordings list with a
    /// Play and Export button per row, Back, and the fps chooser when an
    /// Export was tapped.
    pub(super) fn draw_replays_screen(&mut self, batch: &mut HudBatch) {
        horizon_client::widgets::begin_screen(|| {
            horizon_client::widgets::ScreenInfo::new("replays", Text::literal("Replays"))
        });
        let atlas = &self.gui.atlas;
        let (w, h) = (batch.width, batch.height);
        ui::menu_background(batch, atlas, 0.0, 0.0, w, h, true);
        let entries = self.replays_entries();
        self.replays_ui.scroll = self
            .replays_ui
            .scroll
            .clamp(0.0, scroll_limit(h, entries.len()));
        let scroll = self.replays_ui.scroll;
        let title = Text::literal("Replays");
        let tw = HudBatch::text_width(atlas, "Replays");
        batch.text_styled(atlas, &title, ((w - tw) / 2.0).floor(), 12.0, u32::MAX, true);
        if entries.is_empty() {
            let empty = "No recordings yet.";
            let ew = HudBatch::text_width(atlas, empty);
            batch.text(atlas, empty, (w - ew) / 2.0, h / 2.0 - 10.0, u32::MAX, true);
            let hint = "Pause the game and tap Record to make one.";
            let hw = HudBatch::text_width(atlas, hint);
            batch.text(
                atlas,
                hint,
                (w - hw) / 2.0,
                h / 2.0 + 4.0,
                horizon_client::hud::rgba(170, 170, 170, 255),
                true,
            );
        }
        let (name_x, export_x, bar_x) = self.replays_row_layout(w);
        let top = HEADER - scroll.trunc();
        let first = batch.vertices.len();
        for (i, entry) in entries.iter().enumerate() {
            let y = top + i as f32 * ROW;
            if y + 20.0 < HEADER || y > h - FOOTER {
                continue;
            }
            let label = fit_label(atlas, &format!("{} · {}", entry.name, entry.size), NAME_W - 8.0);
            let hover = ui::hovered(self.cursor, name_x, y, NAME_W, 20.0);
            ui::button(batch, atlas, name_x, y, NAME_W, 20.0, &label, true, hover);
            let hover = ui::hovered(self.cursor, export_x, y, 66.0, 20.0);
            ui::button(
                batch,
                atlas,
                export_x,
                y,
                66.0,
                20.0,
                &Text::literal("Export"),
                true,
                hover,
            );
        }
        batch.clip_since(first, 0.0, HEADER, w, h - FOOTER);
        ui::scrollbar(
            batch,
            atlas,
            bar_x,
            HEADER,
            h - FOOTER,
            list_height(entries.len()),
            scroll.trunc(),
        );
        let (bx, by) = (((w - 200.0) / 2.0).floor(), h - 26.0);
        let hover = ui::hovered(self.cursor, bx, by, 200.0, 20.0);
        ui::button(
            batch,
            atlas,
            bx,
            by,
            200.0,
            20.0,
            &Text::translate("gui.back", &[]),
            true,
            hover,
        );
        if let Some(name) = self.replays_ui.export_pick.clone() {
            self.draw_export_chooser(batch, &name);
        }
    }

    /// The 60/120 fps chooser over the list after an Export tap.
    fn draw_export_chooser(&mut self, batch: &mut HudBatch, name: &str) {
        let atlas = &self.gui.atlas;
        let (w, h) = (batch.width, batch.height);
        let (pw, ph) = (220.0, 96.0);
        let (px, py) = ((w - pw) / 2.0, (h - ph) / 2.0);
        batch.fill(atlas, px, py, pw, ph, horizon_client::hud::rgba(16, 16, 20, 240));
        let title = format!("Export {name} at:");
        let tw = HudBatch::text_width(atlas, &title).min(pw - 16.0);
        batch.text(atlas, &title, (w - tw) / 2.0, py + 8.0, u32::MAX, true);
        let hover60 = ui::hovered(self.cursor, px + 8.0, py + 26.0, 100.0, 20.0);
        ui::button(
            batch,
            atlas,
            px + 8.0,
            py + 26.0,
            100.0,
            20.0,
            &Text::literal("60 FPS"),
            true,
            hover60,
        );
        let hover120 = ui::hovered(self.cursor, px + 112.0, py + 26.0, 100.0, 20.0);
        ui::button(
            batch,
            atlas,
            px + 112.0,
            py + 26.0,
            100.0,
            20.0,
            &Text::literal("120 FPS"),
            true,
            hover120,
        );
        let hover_back = ui::hovered(self.cursor, px + 8.0, py + 62.0, pw - 16.0, 20.0);
        ui::button(
            batch,
            atlas,
            px + 8.0,
            py + 62.0,
            pw - 16.0,
            20.0,
            &Text::translate("gui.back", &[]),
            true,
            hover_back,
        );
    }

    /// Mouse press on the Replays screen: the chooser answers at once;
    /// list rows wait for the release so a drag scrolls instead.
    pub(super) fn replays_press(&mut self) {
        let (w, h) = self.gui_size();
        if let Some(name) = self.replays_ui.export_pick.clone() {
            let (pw, ph) = (220.0, 96.0);
            let (px, py) = ((w - pw) / 2.0, (h - ph) / 2.0);
            let fps = if ui::hovered(self.cursor, px + 8.0, py + 26.0, 100.0, 20.0) {
                Some(60)
            } else if ui::hovered(self.cursor, px + 112.0, py + 26.0, 100.0, 20.0) {
                Some(120)
            } else {
                None
            };
            if let Some(fps) = fps {
                self.audio.play_button_click();
                self.replays_ui.export_pick = None;
                self.replay_export_start(&name, fps);
                if self.replay.is_some() {
                    self.pause_focus = None;
                    self.screen = Screen::Playing;
                    self.capture(true);
                }
            } else if ui::hovered(self.cursor, px + 8.0, py + 62.0, pw - 16.0, 20.0) {
                self.audio.play_button_click();
                self.replays_ui.export_pick = None;
            }
            return;
        }
        self.replays_ui.drag = Some((self.cursor.1, 0.0));
    }

    /// Release after a press: a tap (under 6 pixels of drag) activates
    /// the row or Back under the finger; a drag only scrolled.
    pub(super) fn replays_release(&mut self) {
        let Some((_, dragged)) = self.replays_ui.drag.take() else {
            return;
        };
        if dragged >= 6.0 {
            return;
        }
        let (w, h) = self.gui_size();
        // Back lives in the footer and never scrolls.
        let (bx, by) = (((w - 200.0) / 2.0).floor(), h - 26.0);
        if ui::hovered(self.cursor, bx, by, 200.0, 20.0) {
            self.audio.play_button_click();
            self.screen = Screen::Paused;
            return;
        }
        if self.cursor.1 < HEADER || self.cursor.1 >= h - FOOTER {
            return;
        }
        let entries = self.replays_entries();
        let (name_x, export_x, _) = self.replays_row_layout(w);
        let scroll = self.replays_ui.scroll.trunc();
        let top = HEADER - scroll;
        for (i, entry) in entries.iter().enumerate() {
            let y = top + i as f32 * ROW;
            if ui::hovered(self.cursor, name_x, y, NAME_W, 20.0) {
                self.audio.play_button_click();
                let name = entry.name.clone();
                self.replay_start_named(&name);
                if self.replay.is_some() {
                    self.pause_focus = None;
                    self.screen = Screen::Playing;
                    self.capture(true);
                }
                return;
            }
            if ui::hovered(self.cursor, export_x, y, 66.0, 20.0) {
                self.audio.play_button_click();
                self.replays_ui.export_pick = Some(entry.name.clone());
                return;
            }
        }
    }

    /// Cursor drag with a finger down: scroll the list.
    pub(super) fn replays_drag(&mut self) {
        let Some((last_y, dragged)) = self.replays_ui.drag else {
            return;
        };
        let dy = last_y - self.cursor.1;
        let (_, h) = self.gui_size();
        let n = self.replays_entries().len();
        self.replays_ui.scroll = (self.replays_ui.scroll + dy).clamp(0.0, scroll_limit(h, n));
        self.replays_ui.drag = Some((self.cursor.1, dragged + dy.abs()));
    }

    /// The mouse wheel over the list.
    pub(super) fn replays_scroll(&mut self, delta: f32) {
        let (_, h) = self.gui_size();
        let n = self.replays_entries().len();
        self.replays_ui.scroll =
            (self.replays_ui.scroll - delta * 10.0).clamp(0.0, scroll_limit(h, n));
    }
}

/// The row label, shortened with an ellipsis until it fits the button.
fn fit_label(atlas: &horizon_client::hud::HudAtlas, text: &str, width: f32) -> Text {
    if HudBatch::text_width(atlas, text) <= width {
        return Text::literal(text);
    }
    let mut cut = text.chars().count();
    while cut > 1 {
        cut -= 1;
        let candidate: String = text.chars().take(cut).collect();
        let shown = format!("{candidate}...");
        if HudBatch::text_width(atlas, &shown) <= width {
            return Text::literal(shown);
        }
    }
    Text::literal("...")
}
