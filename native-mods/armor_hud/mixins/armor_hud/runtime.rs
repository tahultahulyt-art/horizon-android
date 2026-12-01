// Premium Armor HUD: the worn armor (helmet, chestplate, leggings, boots),
// each as its vanilla icon with the durability it has left, in a row or a
// column on a dark panel. Options > Mods > Premium Armor HUD changes
// everything; it is saved to config/armor_hud.cfg.
// Adapted from Nirokx/horizon-durability-hud (MIT, (c) 2026 Nirokx):
// armor only, Premium palette, touch-first settings (no keys, no command).
// This file is both the mod's Cargo library (its tests) and the module the
// bundle adds to the game: no game types here, the hook adapters bring plain
// values in and take draws out.
use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;

/// The mod's id: its settings folder and its lines.
pub const ID: &str = "armor_hud";
pub const NAME: &str = "Premium Armor HUD";
pub const VERSION: &str = "1.0.0";
pub const DESCRIPTION: &str =
    "Helmet, chestplate, leggings and boots with the durability they have left, on a dark \
     panel. Place it, scale it and style it here; also in config/armor_hud.cfg.";
/// The config file, in the game's `config/` folder.
pub const CONFIG_FILE: &str = "armor_hud.cfg";
/// A line of the game's font, in GUI pixels.
const FONT_HEIGHT: f32 = 8.0;
/// An item icon's side.
const ICON: f32 = 16.0;
/// Between an icon and its text.
const ICON_GAP: f32 = 3.0;
/// The scale the settings page steps through.
const SCALES: [f32; 7] = [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0];
/// The warn thresholds the settings page steps through (0: never).
const WARN_STEPS: [f32; 9] = [0.0, 5.0, 10.0, 15.0, 20.0, 25.0, 30.0, 40.0, 50.0];
/// One nudge button's step, in GUI pixels.
const NUDGE: f32 = 4.0;

// The Premium look: dark translucent panel with a violet frame, lavender
// numbers, amber warning, muted red critical.
const PANEL: u32 = 0xE018_1426;
const PANEL_EDGE: u32 = 0xFF3C_2E56;
const ACCENT: u32 = 0xFF00_0000 | 0xCF_C2F0;
const AMBER: u32 = 0xFF00_0000 | 0xE8_A33D;
const MUTED_RED: u32 = 0xFF00_0000 | 0xC4_5C54;
const FIELD: u32 = 0xFF00_0000;

/// Where the HUD goes on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Position {
    TopLeft,
    TopCenter,
    TopRight,
    MiddleLeft,
    MiddleRight,
    BottomLeft,
    BottomRight,
    /// Beside the hotbar, left of the off hand slot.
    HotbarLeft,
    /// Beside the hotbar, right of the attack indicator.
    HotbarRight,
}

impl Position {
    const ALL: [Position; 9] = [
        Position::TopLeft,
        Position::TopCenter,
        Position::TopRight,
        Position::MiddleLeft,
        Position::MiddleRight,
        Position::BottomLeft,
        Position::BottomRight,
        Position::HotbarLeft,
        Position::HotbarRight,
    ];
    fn key(self) -> &'static str {
        match self {
            Position::TopLeft => "top_left",
            Position::TopCenter => "top_center",
            Position::TopRight => "top_right",
            Position::MiddleLeft => "middle_left",
            Position::MiddleRight => "middle_right",
            Position::BottomLeft => "bottom_left",
            Position::BottomRight => "bottom_right",
            Position::HotbarLeft => "hotbar_left",
            Position::HotbarRight => "hotbar_right",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Position::TopLeft => "Top left",
            Position::TopCenter => "Top center",
            Position::TopRight => "Top right",
            Position::MiddleLeft => "Middle left",
            Position::MiddleRight => "Middle right",
            Position::BottomLeft => "Bottom left",
            Position::BottomRight => "Bottom right",
            Position::HotbarLeft => "Left of hotbar",
            Position::HotbarRight => "Right of hotbar",
        }
    }
    /// The HUD corner it stacks in with other mods' boxes, as an index into
    /// the game's `Corner::ALL` (top left, top right, bottom left, bottom right).
    pub fn corner(self) -> Option<usize> {
        match self {
            Position::TopLeft => Some(0),
            Position::TopRight => Some(1),
            Position::BottomLeft => Some(2),
            Position::BottomRight => Some(3),
            _ => None,
        }
    }
    /// In a column, the text goes on the icons' left (towards the middle of
    /// the screen) on the right side.
    fn text_left(self) -> bool {
        matches!(
            self,
            Position::TopRight | Position::MiddleRight | Position::BottomRight | Position::HotbarLeft
        )
    }
}

/// How the pieces line up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Side by side, the text under each icon.
    Horizontal,
    /// One under the other, the text beside each icon.
    Vertical,
}

impl Layout {
    const ALL: [Layout; 2] = [Layout::Horizontal, Layout::Vertical];
    fn key(self) -> &'static str {
        match self {
            Layout::Horizontal => "horizontal",
            Layout::Vertical => "vertical",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Layout::Horizontal => "Horizontal",
            Layout::Vertical => "Vertical",
        }
    }
}

/// How the durability is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Text {
    /// `87%`.
    Percent,
    /// `217/250`.
    Value,
    /// `217`.
    Remaining,
    /// Only the icon (and its bar).
    None,
}

impl Text {
    const ALL: [Text; 4] = [Text::Percent, Text::Value, Text::Remaining, Text::None];
    fn key(self) -> &'static str {
        match self {
            Text::Percent => "percent",
            Text::Value => "value",
            Text::Remaining => "remaining",
            Text::None => "none",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Text::Percent => "Percent",
            Text::Value => "Left / max",
            Text::Remaining => "Left",
            Text::None => "None",
        }
    }
}

/// What is drawn behind the pieces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Background {
    /// The Premium panel: dark, with a 1 px slate frame.
    Panel,
    /// Vanilla's tooltip: a dark box with a coloured frame.
    Tooltip,
    /// A plain box in the background colour.
    Flat,
    None,
}

impl Background {
    const ALL: [Background; 4] =
        [Background::Panel, Background::Tooltip, Background::Flat, Background::None];
    fn key(self) -> &'static str {
        match self {
            Background::Panel => "panel",
            Background::Tooltip => "tooltip",
            Background::Flat => "flat",
            Background::None => "none",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Background::Panel => "Panel",
            Background::Tooltip => "Tooltip",
            Background::Flat => "Flat",
            Background::None => "None",
        }
    }
}

/// The on/off settings, in the order the settings page lists them: config
/// key, settings label. The first four are the slots, in `Slot` order.
const FLAGS: [(&str, &str); 9] = [
    ("show_helmet", "Helmet"),
    ("show_chestplate", "Chestplate"),
    ("show_leggings", "Leggings"),
    ("show_boots", "Boots"),
    ("show_bar", "Durability bar"),
    ("only_damaged", "Only damaged"),
    ("hide_full", "Hide text at 100%"),
    ("text_shadow", "Text shadow"),
    ("hide_when_debug", "Hide with F3"),
];

/// The colours: config key, what it colours. Text ignores the alpha.
const COLORS: [(&str, &str); 5] = [
    ("color_background", "panel fill (alpha matters: E0 is nearly opaque)"),
    ("color_border", "panel frame"),
    ("color_text", "the durability text (the teal accent)"),
    ("color_warn", "the durability under warn_below (amber)"),
    ("color_crit", "the durability under crit_below (muted red)"),
];

/// Every setting. Saved whole to `config/armor_hud.cfg`, comments and all.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub shown: bool,
    pub layout: Layout,
    pub position: Position,
    /// Moves the HUD from where `position` puts it, in GUI pixels.
    pub offset: [f32; 2],
    pub scale: f32,
    pub text: Text,
    pub background: Background,
    /// Inside the box, around the pieces.
    pub padding: f32,
    /// Between pieces.
    pub spacing: f32,
    /// Under this percentage left the durability turns amber (0: never).
    pub warn_below: f32,
    /// Under this percentage left the durability turns muted red (0: never).
    pub crit_below: f32,
    /// Which slots show, in `Slot` order.
    pub slots: [bool; 4],
    pub bar: bool,
    pub only_damaged: bool,
    /// No text on a piece at full durability.
    pub hide_full: bool,
    pub shadow: bool,
    pub hide_when_debug: bool,
    /// ARGB, in `COLORS` order.
    pub colors: [u32; 5],
}

impl Default for Config {
    fn default() -> Self {
        Self {
            shown: true,
            layout: Layout::Vertical,
            position: Position::BottomRight,
            offset: [0.0, 0.0],
            scale: 1.0,
            text: Text::Remaining,
            background: Background::Panel,
            padding: 4.0,
            spacing: 4.0,
            warn_below: 25.0,
            crit_below: 8.0,
            slots: [true; 4],
            bar: true,
            only_damaged: false,
            hide_full: false,
            shadow: true,
            hide_when_debug: true,
            colors: [PANEL, PANEL_EDGE, ACCENT, AMBER, MUTED_RED],
        }
    }
}

impl Config {
    fn flag(&mut self, key: &str) -> Option<&mut bool> {
        if let Some(i) = FLAGS.iter().take(4).position(|f| f.0 == key) {
            return Some(&mut self.slots[i]);
        }
        Some(match key {
            "shown" => &mut self.shown,
            "show_bar" => &mut self.bar,
            "only_damaged" => &mut self.only_damaged,
            "hide_full" => &mut self.hide_full,
            "text_shadow" => &mut self.shadow,
            "hide_when_debug" => &mut self.hide_when_debug,
            _ => return None,
        })
    }
    fn flag_value(&self, key: &str) -> bool {
        self.clone().flag(key).is_some_and(|v| *v)
    }
    fn color(&self, key: &str) -> u32 {
        COLORS
            .iter()
            .position(|c| c.0 == key)
            .map_or(0xFFFF_FFFF, |i| self.colors[i])
    }

    /// Sets `key` from its text, as the config file writes it.
    pub fn apply(&mut self, key: &str, value: &str) -> Result<(), String> {
        let value = value.trim();
        let bad = || format!("{key}: \"{value}\" is not a valid value");
        let number = |min: f32, max: f32| -> Result<f32, String> {
            let v: f32 = value.parse().map_err(|_| bad())?;
            (v.is_finite() && (min..=max).contains(&v))
                .then_some(v)
                .ok_or_else(|| format!("{key}: {value} is outside {min}..{max}"))
        };
        if let Some(flag) = self.flag(key) {
            *flag = parse_bool(value).ok_or_else(bad)?;
            return Ok(());
        }
        if let Some(i) = COLORS.iter().position(|c| c.0 == key) {
            self.colors[i] = parse_color(value).ok_or_else(bad)?;
            return Ok(());
        }
        let v = value.to_ascii_lowercase();
        match key {
            "layout" => self.layout = *Layout::ALL.iter().find(|l| l.key() == v).ok_or_else(bad)?,
            "position" => {
                self.position = *Position::ALL.iter().find(|p| p.key() == v).ok_or_else(bad)?
            }
            "text" => self.text = *Text::ALL.iter().find(|t| t.key() == v).ok_or_else(bad)?,
            "background" => {
                self.background =
                    *Background::ALL.iter().find(|b| b.key() == v).ok_or_else(bad)?
            }
            "offset_x" => self.offset[0] = number(-4096.0, 4096.0)?,
            "offset_y" => self.offset[1] = number(-4096.0, 4096.0)?,
            "scale" => self.scale = number(0.25, 4.0)?,
            "padding" => self.padding = number(0.0, 32.0)?,
            "spacing" => self.spacing = number(0.0, 32.0)?,
            "warn_below" => self.warn_below = number(0.0, 100.0)?,
            "crit_below" => self.crit_below = number(0.0, 100.0)?,
            _ => return Err(format!("{key}: no such setting")),
        }
        Ok(())
    }

    /// Reads a config file's text: every line it understands, and a note
    /// for each it doesn't (those keep their default).
    pub fn parse(text: &str) -> (Self, Vec<String>) {
        let mut config = Self::default();
        let mut notes = Vec::new();
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                notes.push(format!("line {}: expected key = value", n + 1));
                continue;
            };
            // A comment after the value starts at a `#` after a space (a
            // colour's own `#` comes first).
            let value = value.trim();
            let value = value.find(" #").map_or(value, |end| &value[..end]);
            if let Err(e) = config.apply(&key.trim().to_ascii_lowercase(), value) {
                notes.push(format!("line {}: {e}", n + 1));
            }
        }
        (config, notes)
    }

    /// The config file, every setting with what it does.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        let mut line = |s: String| {
            out.push_str(&s);
            out.push('\n');
        };
        line(format!("# {NAME} {VERSION}: your armor, with its durability."));
        line("# Saved by Options > Mods > Premium Armor HUD; edit it by hand and use".into());
        line("# the page's Reload button.".into());
        line(String::new());
        line("# Whether the HUD shows.".into());
        line(format!("shown = {}", self.shown));
        line(String::new());
        line("# horizontal (a row, text under) or vertical (a column, text beside).".into());
        line(format!("layout = {}", self.layout.key()));
        line("# top_left, top_center, top_right, middle_left, middle_right, bottom_left,".into());
        line("# bottom_right, hotbar_left or hotbar_right.".into());
        line(format!("position = {}", self.position.key()));
        line("# Moves the HUD from there, in GUI pixels (negative is left / up).".into());
        line(format!("offset_x = {}", self.offset[0]));
        line(format!("offset_y = {}", self.offset[1]));
        line("# 0.25 to 4.".into());
        line(format!("scale = {}", self.scale));
        line("# percent (87%), value (217/250), remaining (217) or none.".into());
        line(format!("text = {}", self.text.key()));
        line("# panel (dark with a slate frame), tooltip (vanilla's frame), flat or none.".into());
        line(format!("background = {}", self.background.key()));
        line(format!("padding = {}", self.padding));
        line(format!("spacing = {}", self.spacing));
        line("# Under these percentages left the text turns amber, then muted red (0: never).".into());
        line(format!("warn_below = {}", self.warn_below));
        line(format!("crit_below = {}", self.crit_below));
        line(String::new());
        line("# What shows: true or false.".into());
        for (key, label) in FLAGS {
            line(format!("{key} = {}   # {label}", self.flag_value(key)));
        }
        line(String::new());
        line("# Colours: #RRGGBB or #AARRGGBB.".into());
        for (i, (key, what)) in COLORS.iter().enumerate() {
            line(format!("{key} = #{:08X}   # {what}", self.colors[i]));
        }
        out
    }

    /// The settings page's buttons.
    pub fn labels(&self) -> Vec<String> {
        let mut labels = vec![
            format!("Shown: {}", on_off(self.shown)),
            format!("Layout: {}", self.layout.label()),
            format!("Position: {}", self.position.label()),
            format!("Text: {}", self.text.label()),
            format!("Scale: {}x", self.scale),
            format!("Background: {}", self.background.label()),
            format!("Nudge left (x {:+})", self.offset[0]),
            format!("Nudge right (x {:+})", self.offset[0]),
            format!("Nudge up (y {:+})", self.offset[1]),
            format!("Nudge down (y {:+})", self.offset[1]),
        ];
        for (key, label) in FLAGS {
            labels.push(format!("{label}: {}", on_off(self.flag_value(key))));
        }
        labels.push(format!("Amber under: {}%", self.warn_below));
        labels.push("Reload config file".into());
        labels.push("Reset to defaults".into());
        labels
    }

    /// A click on button `i` of `labels`.
    pub fn click(&mut self, i: usize) -> Click {
        const FIXED: usize = 10;
        match i {
            0 => self.shown = !self.shown,
            1 => self.layout = next(&Layout::ALL, self.layout),
            2 => self.position = next(&Position::ALL, self.position),
            3 => self.text = next(&Text::ALL, self.text),
            4 => {
                self.scale = SCALES
                    .iter()
                    .copied()
                    .find(|s| *s > self.scale + 0.01)
                    .unwrap_or(SCALES[0])
            }
            5 => self.background = next(&Background::ALL, self.background),
            6 => self.offset[0] -= NUDGE,
            7 => self.offset[0] += NUDGE,
            8 => self.offset[1] -= NUDGE,
            9 => self.offset[1] += NUDGE,
            i if i - FIXED < FLAGS.len() => {
                if let Some(flag) = self.flag(FLAGS[i - FIXED].0) {
                    *flag = !*flag;
                }
            }
            i if i == FIXED + FLAGS.len() => {
                self.warn_below = WARN_STEPS
                    .iter()
                    .copied()
                    .find(|w| *w > self.warn_below + 0.01)
                    .unwrap_or(WARN_STEPS[0])
            }
            i if i == FIXED + FLAGS.len() + 1 => return Click::Reload,
            i if i == FIXED + FLAGS.len() + 2 => *self = Self::default(),
            _ => return Click::Nothing,
        }
        Click::Changed
    }
}

/// What a settings click asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    Changed,
    Reload,
    Nothing,
}

fn next<T: Copy + PartialEq>(all: &[T], now: T) -> T {
    let i = all.iter().position(|v| *v == now).unwrap_or(0);
    all[(i + 1) % all.len()]
}

fn on_off(on: bool) -> &'static str {
    if on { "ON" } else { "OFF" }
}

fn parse_bool(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" | "1" => Some(true),
        "false" | "off" | "no" | "0" => Some(false),
        _ => None,
    }
}

/// `#RRGGBB` (opaque), `#AARRGGBB`, or the same with `0x`.
fn parse_color(v: &str) -> Option<u32> {
    let hex = v.strip_prefix('#').or_else(|| v.strip_prefix("0x"))?;
    let n = u32::from_str_radix(hex, 16).ok()?;
    match hex.len() {
        6 => Some(0xFF00_0000 | n),
        8 => Some(n),
        _ => None,
    }
}

/// Which armor slot a piece is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Head,
    Chest,
    Legs,
    Feet,
}

impl Slot {
    fn index(self) -> usize {
        self as usize
    }
}

/// A stack the player wears, as the hook adapter read it.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub slot: Slot,
    pub damage: u32,
    /// 0 for an item without durability (or an unbreakable one).
    pub max_damage: u32,
}

impl Piece {
    /// The durability left, 0 to 1; None without durability.
    pub fn left(&self) -> Option<f32> {
        (self.max_damage > 0).then(|| {
            (self.max_damage.saturating_sub(self.damage)) as f32 / self.max_damage as f32
        })
    }
}

/// What a piece's text says, and its colour (RGB).
fn label(cfg: &Config, p: &Piece) -> (String, u32) {
    let text_rgb = cfg.color("color_text") & 0xFF_FFFF;
    let Some(left) = p.left() else {
        return (String::new(), text_rgb);
    };
    let remaining = p.max_damage.saturating_sub(p.damage);
    let percent = left * 100.0;
    if cfg.hide_full && remaining == p.max_damage {
        return (String::new(), text_rgb);
    }
    let text = match cfg.text {
        // Never 0% while it still has a use in it.
        Text::Percent => format!("{}%", if remaining > 0 { percent.floor().max(1.0) } else { 0.0 }),
        Text::Value => format!("{remaining}/{}", p.max_damage),
        Text::Remaining => remaining.to_string(),
        Text::None => String::new(),
    };
    let rgb = if cfg.crit_below > 0.0 && percent < cfg.crit_below {
        cfg.color("color_crit") & 0xFF_FFFF
    } else if cfg.warn_below > 0.0 && percent < cfg.warn_below {
        cfg.color("color_warn") & 0xFF_FFFF
    } else {
        text_rgb
    };
    (text, rgb)
}

/// The pieces the config shows, as indices into `pieces`, in their order.
fn shown(cfg: &Config, pieces: &[Piece]) -> Vec<usize> {
    (0..pieces.len())
        .filter(|&i| {
            let p = &pieces[i];
            cfg.slots[p.slot.index()]
                && (p.left().is_none() || !cfg.only_damaged || p.damage > 0)
        })
        .collect()
}

/// A drawing in GUI pixels: a rectangle (ARGB) or text (RGB, shadow).
#[derive(Clone, Debug, PartialEq)]
pub enum Draw {
    Fill([f32; 4], u32),
    Text(String, [f32; 2], u32, bool),
}

/// The HUD laid out with its top left at 0, 0, unscaled. Drawn in order:
/// `draws`, the icons, then `overlay` (the bars, over the icons).
#[derive(Clone, Debug, PartialEq)]
pub struct Panel {
    pub size: [f32; 2],
    pub draws: Vec<Draw>,
    /// Each icon: its piece (an index into the pieces given) and top left.
    pub icons: Vec<(usize, [f32; 2])>,
    pub overlay: Vec<Draw>,
}

/// Lays the HUD out: the pieces the config shows, in a row or a column.
/// None when there is nothing to show.
pub fn panel(cfg: &Config, pieces: &[Piece], measure: &dyn Fn(&str) -> f32) -> Option<Panel> {
    let order = shown(cfg, pieces);
    if order.is_empty() {
        return None;
    }
    let labels: Vec<(String, u32)> = order.iter().map(|&i| label(cfg, &pieces[i])).collect();
    let widths: Vec<f32> = labels.iter().map(|(t, _)| measure(t)).collect();
    let text_w = widths.iter().copied().fold(0.0, f32::max);
    let has_text = text_w > 0.0;
    let (pad, gap) = (cfg.padding, cfg.spacing);
    let n = order.len() as f32;
    let mut text = Vec::new();
    let mut icons = Vec::new();
    let (w, h) = match cfg.layout {
        Layout::Vertical => {
            let left = cfg.position.text_left();
            let text_room = if has_text { ICON_GAP + text_w } else { 0.0 };
            let icon_x = pad + if left { text_room } else { 0.0 };
            for (row, &i) in order.iter().enumerate() {
                let y = pad + row as f32 * (ICON + gap);
                icons.push((i, [icon_x, y]));
                let tw = widths[row];
                let x = if left { pad + text_w - tw } else { icon_x + ICON + ICON_GAP };
                text.push((row, [x, y + ((ICON - FONT_HEIGHT) / 2.0).floor()]));
            }
            (pad * 2.0 + ICON + text_room, pad * 2.0 + n * ICON + (n - 1.0) * gap)
        }
        Layout::Horizontal => {
            let mut x = pad;
            for (col, &i) in order.iter().enumerate() {
                let cw = ICON.max(widths[col]);
                icons.push((i, [x + ((cw - ICON) / 2.0).floor(), pad]));
                let tx = x + ((cw - widths[col]) / 2.0).floor();
                text.push((col, [tx, pad + ICON + 2.0]));
                x += cw + gap;
            }
            let text_room = if has_text { 2.0 + FONT_HEIGHT } else { 0.0 };
            (x - gap + pad, pad * 2.0 + ICON + text_room)
        }
    };
    let (w, h) = (w.ceil(), h.ceil());
    let mut draws = background(cfg, w, h);
    for (k, at) in text {
        let (t, rgb) = &labels[k];
        if !t.is_empty() {
            draws.push(Draw::Text(t.clone(), at, *rgb, cfg.shadow));
        }
    }
    // As the game's own decorations: a black 13 x 2 strip at the icon's
    // foot, its top row filled in the wear colour.
    let mut overlay = Vec::new();
    if cfg.bar {
        for &(i, [x, y]) in &icons {
            let p = &pieces[i];
            if let Some(left) = p.left().filter(|_| p.damage > 0) {
                overlay.push(Draw::Fill([x + 2.0, y + 13.0, 13.0, 2.0], FIELD));
                let rgb = 0xFF00_0000 | wear_rgb(left);
                overlay.push(Draw::Fill([x + 2.0, y + 13.0, bar_width(p), 1.0], rgb));
            }
        }
    }
    Some(Panel { size: [w, h], draws, icons, overlay })
}

fn background(cfg: &Config, w: f32, h: f32) -> Vec<Draw> {
    let fill = cfg.color("color_background");
    match cfg.background {
        Background::None => Vec::new(),
        Background::Flat => vec![Draw::Fill([0.0, 0.0, w, h], fill)],
        Background::Panel => vec![
            Draw::Fill([0.0, 0.0, w, h], cfg.color("color_border")),
            Draw::Fill([1.0, 1.0, w - 2.0, h - 2.0], fill),
        ],
        Background::Tooltip => {
            // TooltipRenderUtil: the fill with its corners cut, then a 1 px
            // frame inside it, its sides fading from the top colour down.
            let frame = cfg.color("color_border");
            let half = ((h - 4.0) / 2.0).max(0.0);
            vec![
                Draw::Fill([1.0, 0.0, w - 2.0, h], fill),
                Draw::Fill([0.0, 1.0, 1.0, h - 2.0], fill),
                Draw::Fill([w - 1.0, 1.0, 1.0, h - 2.0], fill),
                Draw::Fill([1.0, 1.0, w - 2.0, 1.0], frame),
                Draw::Fill([1.0, h - 2.0, w - 2.0, 1.0], frame),
                Draw::Fill([1.0, 2.0, 1.0, half], frame),
                Draw::Fill([w - 2.0, 2.0, 1.0, half], frame),
                Draw::Fill([1.0, 2.0 + half, 1.0, h - 4.0 - half], frame),
                Draw::Fill([w - 2.0, 2.0 + half, 1.0, h - 4.0 - half], frame),
            ]
        }
    }
}

/// The HUD's top left on a `screen`-sized GUI for the positions that are not
/// a corner, `size` already scaled; kept on the screen.
pub fn place(cfg: &Config, size: [f32; 2], screen: [f32; 2]) -> [f32; 2] {
    let [w, h] = size;
    let [sw, sh] = screen;
    let mid = sw / 2.0;
    let [x, y] = match cfg.position {
        Position::TopCenter => [(sw - w) / 2.0, 2.0],
        Position::MiddleLeft => [2.0, (sh - h) / 2.0],
        Position::MiddleRight => [sw - w - 2.0, (sh - h) / 2.0],
        // The hotbar is 182 wide; the off hand slot takes 29 on its left,
        // the attack indicator 24 on its right.
        Position::HotbarLeft => [mid - 91.0 - 29.0 - 4.0 - w, sh - h - 2.0],
        Position::HotbarRight => [mid + 91.0 + 28.0, sh - h - 2.0],
        // Every corner the adapter gets from the game's corners; these are
        // only their fallback.
        Position::TopLeft => [2.0, 2.0],
        Position::TopRight => [sw - w - 2.0, 2.0],
        Position::BottomLeft => [2.0, sh - h - 2.0],
        Position::BottomRight => [sw - w - 2.0, sh - h - 2.0],
    };
    clamp([x + cfg.offset[0], y + cfg.offset[1]], size, screen)
}

/// `at` moved so a `size` box stays on the screen.
pub fn clamp(at: [f32; 2], size: [f32; 2], screen: [f32; 2]) -> [f32; 2] {
    [0, 1].map(|i| at[i].min(screen[i] - size[i]).max(0.0).round())
}

/// `Mth.hsvToRgb` with full saturation and value, `hue` 0 to 1: as RGB.
fn hue_rgb(hue: f32) -> u32 {
    let h = hue.rem_euclid(1.0) * 6.0;
    let f = h - h.floor();
    let (q, t) = (1.0 - f, f);
    let (r, g, b) = match h as u32 % 6 {
        0 => (1.0, t, 0.0),
        1 => (q, 1.0, 0.0),
        2 => (0.0, 1.0, t),
        3 => (0.0, q, 1.0),
        4 => (t, 0.0, 1.0),
        _ => (1.0, 0.0, q),
    };
    let c = |v: f32| ((v * 255.0) as u32).min(255);
    (c(r) << 16) | (c(g) << 8) | c(b)
}

/// `Item.getBarColor`: green when new, through yellow, red when worn out.
pub fn wear_rgb(left: f32) -> u32 {
    hue_rgb(left.clamp(0.0, 1.0) / 3.0)
}

/// `Item.getBarWidth`: 0 to 13 pixels.
fn bar_width(p: &Piece) -> f32 {
    let max = p.max_damage.max(1) as f32;
    (13.0 - p.damage as f32 * 13.0 / max).round().clamp(0.0, 13.0)
}

/// The mod's state on the window's thread.
#[derive(Default)]
pub struct State {
    config: Option<Config>,
    path: Option<PathBuf>,
    /// Lines for chat the next time a hook can write there.
    notes: Vec<String>,
}

impl State {
    /// The config, read from `path` the first time (and written there with
    /// the defaults when it is missing).
    pub fn config(&mut self, path: Option<PathBuf>) -> &mut Config {
        if self.config.is_none() {
            self.path = path;
            self.load();
        }
        self.config.get_or_insert_with(Config::default)
    }
    fn load(&mut self) {
        let text = self.path.as_ref().and_then(|p| fs::read_to_string(p).ok());
        let config = match text {
            Some(text) => {
                let (config, notes) = Config::parse(&text);
                self.notes
                    .extend(notes.into_iter().map(|n| format!("{NAME} config, {n}")));
                config
            }
            None => {
                let config = Config::default();
                self.config = Some(config.clone());
                self.save();
                config
            }
        };
        self.config = Some(config);
    }
    /// Reads the file again.
    pub fn reload(&mut self) {
        self.load();
        self.notes.push(format!("{NAME}: config reloaded"));
    }
    /// Writes the config to its file.
    pub fn save(&mut self) {
        let (Some(path), Some(config)) = (&self.path, &self.config) else {
            return;
        };
        let written = path
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| fs::write(path, config.to_text()));
        if let Err(e) = written {
            self.notes.push(format!("{NAME}: can't save {}: {e}", path.display()));
        }
    }
    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// Runs `f` with the mod's state.
pub fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece(slot: Slot, damage: u32, max_damage: u32) -> Piece {
        Piece { slot, damage, max_damage }
    }

    fn full_set() -> Vec<Piece> {
        vec![
            piece(Slot::Head, 0, 363),
            piece(Slot::Chest, 100, 528),
            piece(Slot::Legs, 400, 495),
            piece(Slot::Feet, 0, 429),
        ]
    }

    fn measure(t: &str) -> f32 {
        t.chars().count() as f32 * 6.0
    }

    #[test]
    fn nothing_without_armor() {
        assert!(panel(&Config::default(), &[], &measure).is_none());
    }

    #[test]
    fn horizontal_row_of_four() {
        let cfg = Config { layout: Layout::Horizontal, ..Config::default() };
        let p = panel(&cfg, &full_set(), &measure).unwrap();
        assert_eq!(p.icons.len(), 4);
        // A row: every icon on the same y, left to right in slot order.
        let y = p.icons[0].1[1];
        assert!(p.icons.iter().all(|(_, at)| at[1] == y));
        assert!(p.icons.windows(2).all(|w| w[0].1[0] < w[1].1[0]));
    }

    #[test]
    fn percent_labels_and_warning_colours() {
        let cfg = Config { text: Text::Percent, ..Config::default() };
        // 100%: the lavender accent.
        let (t, rgb) = label(&cfg, &piece(Slot::Head, 0, 363));
        assert_eq!(t, "100%");
        assert_eq!(rgb, 0xCF_C2F0);
        // ~19% left: amber (under warn_below 25).
        let (t, rgb) = label(&cfg, &piece(Slot::Legs, 400, 495));
        assert_eq!(t, "19%");
        assert_eq!(rgb, 0xE8_A33D);
        // 2% left: muted red (under crit_below 8).
        let (t, rgb) = label(&cfg, &piece(Slot::Feet, 420, 429));
        assert_eq!(t, "2%");
        assert_eq!(rgb, 0xC4_5C54);
        // Never 0% while a use is left.
        let (t, _) = label(&cfg, &piece(Slot::Feet, 428, 429));
        assert_eq!(t, "1%");
    }

    #[test]
    fn hide_full_hides_only_full_text() {
        let cfg = Config { hide_full: true, text: Text::Percent, ..Config::default() };
        assert_eq!(label(&cfg, &piece(Slot::Head, 0, 363)).0, "");
        assert_eq!(label(&cfg, &piece(Slot::Chest, 100, 528)).0, "81%");
    }

    #[test]
    fn only_damaged_skips_new_pieces() {
        let cfg = Config { only_damaged: true, ..Config::default() };
        let p = panel(&cfg, &full_set(), &measure).unwrap();
        assert_eq!(p.icons.len(), 2);
    }

    #[test]
    fn slot_switches() {
        let cfg = Config { slots: [false, true, true, true], ..Config::default() };
        let p = panel(&cfg, &full_set(), &measure).unwrap();
        assert_eq!(p.icons.len(), 3);
        assert!(p.icons.iter().all(|&(i, _)| full_set()[i].slot != Slot::Head));
    }

    #[test]
    fn no_durability_no_text() {
        let (t, _) = label(&Config::default(), &piece(Slot::Head, 0, 0));
        assert_eq!(t, "");
    }

    #[test]
    fn config_roundtrip() {
        let cfg = Config {
            layout: Layout::Vertical,
            position: Position::HotbarRight,
            offset: [8.0, -12.0],
            scale: 1.5,
            warn_below: 30.0,
            ..Config::default()
        };
        let (read, notes) = Config::parse(&cfg.to_text());
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(read, cfg);
    }

    #[test]
    fn bad_lines_are_notes_not_errors() {
        let (cfg, notes) = Config::parse("scale = 99\nwat\nposition = the_moon\n");
        assert_eq!(cfg.scale, 1.0);
        assert_eq!(notes.len(), 3);
    }

    #[test]
    fn clicks_cycle_and_nudge() {
        let mut cfg = Config::default();
        let start = cfg.layout;
        assert_eq!(cfg.click(1), Click::Changed);
        assert_ne!(cfg.layout, start);
        assert_eq!(cfg.click(1), Click::Changed);
        assert_eq!(cfg.layout, start);
        cfg.click(7);
        assert_eq!(cfg.offset[0], NUDGE);
        cfg.click(6);
        cfg.click(6);
        assert_eq!(cfg.offset[0], -NUDGE);
        // The warn stepper wraps to 0 after 50.
        cfg.warn_below = 50.0;
        let i = 10 + FLAGS.len();
        cfg.click(i);
        assert_eq!(cfg.warn_below, 0.0);
        // Reload and reset sit after it.
        assert_eq!(cfg.click(i + 1), Click::Reload);
        cfg.shown = false;
        assert_eq!(cfg.click(i + 2), Click::Changed);
        assert!(cfg.shown);
    }

    #[test]
    fn labels_match_clicks() {
        let cfg = Config::default();
        assert_eq!(cfg.labels().len(), 10 + FLAGS.len() + 3);
    }

    #[test]
    fn clamped_on_screen() {
        let cfg = Config { offset: [9999.0, 9999.0], ..Config::default() };
        let at = place(&cfg, [50.0, 30.0], [320.0, 240.0]);
        assert_eq!(at, [270.0, 210.0]);
    }
}
