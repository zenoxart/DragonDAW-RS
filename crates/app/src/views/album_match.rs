//! Album mastering › Analysis and Match assistant.
//!
//! **Analysis:** renders the album through the master and measures every song – the figures of Mastering ›
//! Reference (loudness, short-term max, loudness range, RMS, true peak, crest factor, PLR, stereo width,
//! correlation and the six tone ranges) – in one table, against the reference (the one loaded in Mastering ›
//! Reference, its selected region) and the album's median. Values, values before the assistant, or the
//! difference to the target; anything outside the tolerance is marked.
//!
//! **Match assistant:** builds each song its own short chain of stock effects with only what that song needs
//! to come closer to the target (see `dragon_engine::album_match`), with a mode (the reference, the album's
//! median, halfway), a tolerance range, a strength and the aspects it may touch – like auto-balance: one
//! undo step, every change of a setting re-plans at once from the same measurement, songs can be kept.

use crate::state::State;
use crate::theme;
use dragon_engine::album_match::{self as am, Built, Mode, Settings, Song};
use dragon_engine::model::Id;
use dragon_engine::reference::{RegionAnalysis, RANGES, SIDE_FLOOR};
use egui::{Color32, RichText, Ui};
use redhive_contracts::ui::Severity;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// What the table shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TableView {
    /// As measured last.
    #[default]
    Now,
    /// Without the assistant's chains (after a build).
    Before,
    /// Difference to the target.
    Delta,
}

enum Outcome {
    Analysed { songs: Vec<Song>, reference: Option<RegionAnalysis>, now: Vec<RegionAnalysis> },
    Built { songs: Vec<Song>, reference: Option<RegionAnalysis>, built: Option<Built> },
}

struct Job {
    progress: Arc<AtomicU32>,
    result: Arc<Mutex<Option<Outcome>>>,
    building: bool,
}

#[derive(Default)]
pub struct MatchState {
    job: Option<Job>,
    pub songs: Vec<Song>,
    pub reference: Option<RegionAnalysis>,
    /// Latest measurement (one per song) and the project revision it was made at.
    pub now: Vec<RegionAnalysis>,
    now_rev: u64,
    pub built: Option<Built>,
    pub settings: Settings,
    pub keep: Vec<Id>,
    pub view: TableView,
    pub open: bool,
}

impl MatchState {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }
}

/// One column of the table: header, unit, the value of an analysis.
struct Col {
    name: &'static str,
    unit: &'static str,
    get: fn(&RegionAnalysis) -> f32,
    /// Matched by the assistant (target known), and with which aspect.
    target: Option<fn(&am::Target) -> f32>,
}

fn cols() -> Vec<Col> {
    let mut v = vec![
        Col { name: "LUFS", unit: "LUFS", get: |a| a.integrated, target: Some(|t| t.integrated) },
        Col { name: "ST max", unit: "LUFS", get: |a| a.short_term_max, target: None },
        Col { name: "LRA", unit: "LU", get: |a| a.lra, target: None },
        Col { name: "RMS", unit: "dBFS", get: |a| a.rms_db, target: None },
        Col { name: "True peak", unit: "dBTP", get: |a| a.true_peak_db, target: None },
        Col { name: "Crest", unit: "dB", get: |a| a.crest_db, target: Some(|t| t.crest) },
        Col { name: "PLR", unit: "dB", get: |a| a.plr, target: None },
        Col { name: "Side/mid", unit: "dB", get: |a| a.side_db, target: Some(|t| t.side) },
        Col { name: "Corr.", unit: "", get: |a| a.correlation, target: None },
    ];
    // The six tone ranges (dB relative to loudness).
    const R: [fn(&RegionAnalysis) -> f32; 6] = [|a| r(a, 0), |a| r(a, 1), |a| r(a, 2), |a| r(a, 3), |a| r(a, 4), |a| r(a, 5)];
    const T: [fn(&am::Target) -> f32; 6] = [|t| tr(t, 0), |t| tr(t, 1), |t| tr(t, 2), |t| tr(t, 3), |t| tr(t, 4), |t| tr(t, 5)];
    for k in 0..RANGES.len() {
        v.push(Col { name: RANGES[k].0, unit: "dB", get: R[k], target: Some(T[k]) });
    }
    v
}

fn r(a: &RegionAnalysis, k: usize) -> f32 {
    a.ranges.get(k).copied().unwrap_or(-60.0)
}

fn tr(t: &am::Target, k: usize) -> f32 {
    t.ranges.get(k).copied().unwrap_or(-60.0)
}

/// The reference in the project (file and region), analysed – done on the job's thread.
fn reference_of(p: &dragon_engine::model::Project) -> Option<RegionAnalysis> {
    let r = p.reference.as_ref()?;
    let d = dragon_engine::samples::decode(&r.path).ok()?;
    let (a, b) = r.region.unwrap_or((0.0, d.duration()));
    Some(dragon_engine::reference::analyze(&d, a, b))
}

fn pool() -> dragon_engine::render::Pool {
    dragon_engine::render::Pool::with_plugins(Box::new(dragon_engine::plugins::Host))
}

/// Renders the album as it is and measures every song (and the reference).
pub fn start_analysis(st: &mut State) {
    if st.album_match.busy() {
        return;
    }
    st.capture_plugin_states();
    let project = st.session.project.clone();
    let cache = st.session.cache.clone();
    let progress = Arc::new(AtomicU32::new(0));
    let result = Arc::new(Mutex::new(None));
    let (p2, r2) = (progress.clone(), result.clone());
    std::thread::spawn(move || {
        let songs = am::songs(&project);
        let reference = reference_of(&project);
        let now = am::measure(&project, &cache, &songs, pool(), &mut |x| p2.store((x * 1000.0) as u32, Ordering::Relaxed));
        if let Ok(mut r) = r2.lock() {
            *r = Some(Outcome::Analysed { songs, reference, now });
        }
        redhive_client_framework::runtime::request_repaint();
    });
    st.album_match.job = Some(Job { progress, result, building: false });
}

/// Measures, builds every song's chain, checks it by rendering (see `album_match::build`).
pub fn start_build(st: &mut State) {
    if st.album_match.busy() {
        return;
    }
    st.capture_plugin_states();
    let project = st.session.project.clone();
    let cache = st.session.cache.clone();
    let settings = st.album_match.settings.clone();
    let keep = st.album_match.keep.clone();
    let progress = Arc::new(AtomicU32::new(0));
    let result = Arc::new(Mutex::new(None));
    let (p2, r2) = (progress.clone(), result.clone());
    std::thread::spawn(move || {
        let songs = am::songs(&project);
        let reference = reference_of(&project);
        let built = am::build(&project, &cache, &songs, reference.as_ref(), &settings, &keep, &mut pool, &mut |x| p2.store((x * 1000.0) as u32, Ordering::Relaxed));
        if let Ok(mut r) = r2.lock() {
            *r = Some(Outcome::Built { songs, reference, built });
        }
        redhive_client_framework::runtime::request_repaint();
    });
    st.album_match.job = Some(Job { progress, result, building: true });
}

/// Takes a finished job's result (called every frame).
pub fn poll(st: &mut State) {
    let Some(job) = &st.album_match.job else { return };
    let Some(out) = job.result.lock().ok().and_then(|mut r| r.take()) else { return };
    st.album_match.job = None;
    let rev_before = st.session.history.revision;
    match out {
        Outcome::Analysed { songs, reference, now } => {
            let m = &mut st.album_match;
            m.songs = songs;
            m.reference = reference;
            m.now = now;
            m.now_rev = rev_before;
            m.open = true;
            if m.songs.is_empty() {
                st.toast("Album: no song with audio to analyse", Severity::Warning);
            }
        }
        Outcome::Built { songs, reference, built } => {
            let Some(b) = built else {
                st.toast("Album match needs a reference for this mode: load one in Mastering › Reference, or use Album glue", Severity::Warning);
                return;
            };
            let plans = b.plans.clone();
            let bus = b.bus;
            st.session.edit("Album match", |p| am::apply(p, &plans, bus));
            let m = &mut st.album_match;
            m.songs = songs;
            m.reference = reference;
            m.now = b.after.clone();
            m.now_rev = st.session.history.revision;
            let n = b.plans.iter().filter(|(_, pl)| !pl.is_empty()).count();
            m.built = Some(b);
            m.open = true;
            st.toast(format!("Album match: chains for {n} song{} – Ctrl+Z to undo", if n == 1 { "" } else { "s" }), Severity::Info);
        }
    }
}

/// Plans again from the build's measurement with the current settings and puts the chains in (one undo
/// step). The table's "now" values are then from before the change, so they are marked as stale.
fn replan(st: &mut State, label: &str) {
    let m = &st.album_match;
    let Some(b) = &m.built else { return };
    let Some(full) = am::target(&b.raw, m.reference.as_ref(), m.settings.mode) else {
        st.toast("This mode needs a reference: load one in Mastering › Reference", Severity::Warning);
        return;
    };
    let t = am::song_target(&full, &b.raw);
    let plans = am::plan_all(&m.songs, &b.raw, &b.source, &b.learn, &t, &m.settings, &m.keep);
    let bus = am::album_bus(&st.session.project, &m.songs).zip(am::bus_gain(&b.raw, &full, &m.settings, b.bus_learn));
    if let Some(b) = &mut st.album_match.built {
        b.plans = plans.clone();
        b.bus = bus;
    }
    st.session.edit(label, |p| am::apply(p, &plans, bus));
}

/// Takes every chain the assistant built out (one undo step).
fn remove_chains(st: &mut State) {
    st.session.edit("Album match removed", am::strip);
    st.album_match.built = None;
    st.toast("Album match chains removed", Severity::Info);
}

pub fn show(ui: &mut Ui, st: &mut State) {
    poll(st);
    ui.add_space(6.0);
    ui.separator();
    let busy = st.album_match.job.as_ref().map(|j| (j.building, j.progress.load(Ordering::Relaxed) as f32 / 10.0));
    ui.horizontal(|ui| {
        ui.heading("Analysis & match");
        let reference = st.session.project.reference.as_ref().map(|r| r.path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default());
        match reference {
            Some(name) => ui.label(RichText::new(format!("against {name}")).small().color(theme::PLAYHEAD)),
            None => ui.label(RichText::new("no reference – load one in Mastering › Reference (or match the songs to each other with Album glue)").small().color(theme::TEXT_DIM)),
        };
    });
    ui.horizontal(|ui| match busy {
        Some((building, pct)) => {
            ui.spinner();
            ui.label(format!("{} … {pct:.0} %", if building { "Building and checking the chains" } else { "Rendering and measuring" }));
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
        }
        None => {
            let has_songs = !st.session.project.tracks.is_empty();
            if ui.add_enabled(has_songs, egui::Button::new("Analyse album")).on_hover_text("Renders the album through the master and measures every song against the reference and the album's median").clicked() {
                start_analysis(st);
            }
            if !st.album_match.now.is_empty() && st.album_match.now_rev != st.session.history.revision {
                ui.label(RichText::new("the project changed since – analyse again for current figures").small().color(theme::WARN));
            }
        }
    });
    if !st.album_match.now.is_empty() {
        table(ui, st);
    }
    ui.add_space(6.0);
    assistant(ui, st, busy.is_some());
}

fn fmt(v: f32, unit: &str) -> String {
    if unit.is_empty() {
        format!("{v:.2}")
    } else {
        format!("{v:.1}")
    }
}

fn table(ui: &mut Ui, st: &mut State) {
    let m = &st.album_match;
    let s = &m.settings;
    let target = am::target(m.built.as_ref().map(|b| b.raw.as_slice()).unwrap_or(&m.now), m.reference.as_ref(), s.mode).or_else(|| am::album_median(&m.now));
    let median = am::album_median(&m.now);
    let mut view = m.view;
    ui.horizontal(|ui| {
        ui.label(RichText::new("Show").small().color(theme::TEXT_DIM));
        ui.selectable_value(&mut view, TableView::Now, "values").on_hover_text("As measured last");
        ui.add_enabled_ui(m.built.is_some(), |ui| ui.selectable_value(&mut view, TableView::Before, "before matching").on_hover_text("Without the assistant's chains"));
        ui.selectable_value(&mut view, TableView::Delta, "Δ to target").on_hover_text(format!("Difference to the target of “{}”", s.mode.label()));
        ui.label(RichText::new(format!("· marked: more than ±{:.1} dB from the target", s.tolerance)).small().color(theme::TEXT_DIM));
    });
    st.album_match.view = view;
    let m = &st.album_match;
    let rows: Vec<&RegionAnalysis> = match view {
        TableView::Before => m.built.as_ref().map(|b| b.raw.iter().collect()).unwrap_or_else(|| m.now.iter().collect()),
        _ => m.now.iter().collect(),
    };
    let cols = cols();
    egui::ScrollArea::horizontal().id_salt("album.table.scroll").show(ui, |ui| {
        egui::Grid::new("album.table").striped(true).num_columns(cols.len() + 1).spacing([10.0, 3.0]).show(ui, |ui| {
            ui.label("");
            for c in &cols {
                let tone = RANGES.iter().any(|r| r.0 == c.name);
                ui.label(RichText::new(c.name).small().color(if tone { theme::ACCENT_2 } else { theme::TEXT_DIM })).on_hover_text(if c.unit.is_empty() {
                    c.name.to_string()
                } else {
                    format!("{} ({}{})", c.name, c.unit, if tone { " relative to loudness" } else { "" })
                });
            }
            ui.end_row();
            // Reference and album median first.
            let fixed = |ui: &mut Ui, name: &str, color: Color32, a: Option<&RegionAnalysis>, t: Option<&am::Target>| {
                ui.label(RichText::new(name).small().strong().color(color));
                for c in &cols {
                    let v = match (a, t) {
                        (Some(a), _) => Some((c.get)(a)),
                        (None, Some(t)) => c.target.map(|f| f(t)),
                        _ => None,
                    };
                    let txt = v.map(|v| if c.name == "Side/mid" && v <= SIDE_FLOOR { "mono".into() } else { fmt(v, c.unit) }).unwrap_or_else(|| "·".into());
                    ui.label(RichText::new(txt).monospace().color(color));
                }
                ui.end_row();
            };
            if let Some(r) = &m.reference {
                fixed(ui, "Reference", theme::PLAYHEAD, Some(r), None);
            }
            if let Some(t) = &median {
                fixed(ui, "Album median", theme::TEXT_DIM, None, Some(t));
            }
            if view == TableView::Delta {
                if let Some(t) = &target {
                    fixed(ui, "Target", theme::OK, None, Some(t));
                }
            }
            for (k, a) in rows.iter().enumerate() {
                let name = m.songs.get(k).map(|s| s.name.as_str()).unwrap_or("?");
                ui.label(RichText::new(format!("{}. {name}", k + 1)).small());
                for c in &cols {
                    let v = (c.get)(a);
                    let d = c.target.zip(target.as_ref()).map(|(f, t)| v - f(t));
                    let out = d.is_some_and(|d| d.abs() > m.settings.tolerance);
                    let color = match d {
                        Some(_) if out => theme::WARN,
                        Some(_) => theme::OK,
                        None => theme::TEXT,
                    };
                    let txt = match (view, d) {
                        (TableView::Delta, Some(d)) => format!("{d:+.1}"),
                        (TableView::Delta, None) => "".into(),
                        _ if c.name == "Side/mid" && v <= SIDE_FLOOR => "mono".into(),
                        _ => fmt(v, c.unit),
                    };
                    ui.label(RichText::new(txt).monospace().color(color));
                }
                ui.end_row();
            }
        });
    });
}

fn assistant(ui: &mut Ui, st: &mut State, busy: bool) {
    let has_ref = st.session.project.reference.is_some();
    egui::Frame::new().fill(theme::PANEL).corner_radius(egui::CornerRadius::same(6)).inner_margin(egui::Margin::same(8)).show(ui, |ui| {
        ui.label(RichText::new("MATCH ASSISTANT").small().strong().color(theme::TEXT_DIM));
        ui.label(
            RichText::new("Builds each song its own chain – only what it needs to come closer to the target: EQ for tone ranges, a limiter or transient shaper for dynamics, an imager / utility for width, a gain for loudness. The chains go at the end of each song's channel; Ctrl+Z or “Remove chains” takes them out.")
                .small()
                .color(theme::TEXT_DIM),
        );
        let mut changed: Option<&str> = None;
        let mut s = st.album_match.settings.clone();
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Mode").small());
            for mode in Mode::ALL {
                let enabled = has_ref || !mode.needs_reference();
                let hint = if enabled { mode.hint().to_string() } else { format!("{} – needs a reference (Mastering › Reference)", mode.hint()) };
                if ui.add_enabled(enabled, egui::SelectableLabel::new(s.mode == mode, mode.label())).on_hover_text(hint).on_disabled_hover_text("Needs a reference: load one in Mastering › Reference").clicked() && s.mode != mode {
                    s.mode = mode;
                    changed = Some("Album match: mode");
                }
            }
        });
        if !has_ref && s.mode.needs_reference() {
            s.mode = Mode::Album;
        }
        ui.horizontal_wrapped(|ui| {
            let r = ui.add(egui::Slider::new(&mut s.tolerance, 0.25..=4.0).step_by(0.25).suffix(" dB").text("range")).on_hover_text("Values within this many dB (LU) of the target are left alone");
            if r.drag_stopped() || (r.changed() && !r.dragged()) {
                changed = Some("Album match: range");
            }
            let mut pct = s.strength * 100.0;
            let r = ui.add(egui::Slider::new(&mut pct, 10.0..=100.0).step_by(5.0).suffix(" %").text("strength")).on_hover_text("How far towards the target: 100 % = all the way");
            s.strength = pct / 100.0;
            if r.drag_stopped() || (r.changed() && !r.dragged()) {
                changed = Some("Album match: strength");
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("May touch").small());
            for (on, name, hint) in [
                (&mut s.tone, "Tone", "EQ on the six tone ranges (Sub … Air)"),
                (&mut s.dynamics, "Dynamics", "Crest factor: a limiter when a song is more dynamic, a transient shaper when it is flatter"),
                (&mut s.width, "Width", "Stereo width: an imager to widen (bass kept mono), the utility to narrow"),
                (&mut s.level, "Level", "Loudness: a gain at the end of the song's chain"),
            ] {
                if ui.checkbox(on, name).on_hover_text(hint).changed() {
                    changed = Some("Album match: aspects");
                }
            }
        });
        st.album_match.settings = s;
        ui.horizontal(|ui| {
            let can = !busy && !st.session.project.tracks.is_empty();
            if ui
                .add_enabled(can, egui::Button::new(if st.album_match.built.is_some() { "Rebuild chains" } else { "Build chains" }))
                .on_hover_text("Measures the album, builds every song's chain and checks it by rendering (a few renders of the album)")
                .clicked()
            {
                start_build(st);
            }
            if st.album_match.built.is_some() && ui.add_enabled(!busy, egui::Button::new("Remove chains")).clicked() {
                remove_chains(st);
            }
        });
        if let Some(label) = changed {
            if !busy {
                replan(st, label);
            }
        }
        chains(ui, st, busy);
    });
}

/// Per song: its chain (compact), keep as it is.
fn chains(ui: &mut Ui, st: &mut State, busy: bool) {
    let Some(b) = &st.album_match.built else { return };
    let bus = b.bus;
    // When the album still misses the target's loudness after the check, the master chain holds it back.
    let short = am::target(&b.raw, st.album_match.reference.as_ref(), st.album_match.settings.mode)
        .zip(am::album_median(&b.after))
        .map(|(t, m)| t.integrated - m.integrated)
        .filter(|d| bus.is_some() && *d > st.album_match.settings.tolerance);
    let rows: Vec<(Id, String, Vec<String>, bool)> = st
        .album_match
        .songs
        .iter()
        .map(|s| {
            let plan = b.plans.iter().find(|(id, _)| *id == s.mixer).map(|x| x.1.summary()).unwrap_or_default();
            (s.mixer, s.name.clone(), plan, st.album_match.keep.contains(&s.mixer))
        })
        .collect();
    ui.add_space(4.0);
    let mut toggle = None;
    egui::Grid::new("album.chains").striped(true).num_columns(3).spacing([12.0, 3.0]).show(ui, |ui| {
        for (k, (id, name, plan, kept)) in rows.iter().enumerate() {
            ui.label(RichText::new(format!("{}. {name}", k + 1)).small());
            let mut keep = *kept;
            if ui.add_enabled(!busy, egui::Checkbox::new(&mut keep, "keep")).on_hover_text("Leave this song as it is (no chain)").changed() {
                toggle = Some(*id);
            }
            let text = if *kept {
                "kept as it is".to_string()
            } else if plan.is_empty() {
                "nothing needed – within range".to_string()
            } else {
                plan.join("  ·  ")
            };
            ui.label(RichText::new(text).small().color(if plan.is_empty() || *kept { theme::TEXT_DIM } else { theme::TEXT }));
            ui.end_row();
        }
        if let Some((_, gain)) = bus {
            ui.label(RichText::new("Album bus").small());
            ui.label("");
            ui.label(RichText::new(format!("Level {gain:+.1} dB – the whole album towards the reference's loudness, before the master chain")).small());
            ui.end_row();
        }
        if let Some(d) = short {
            ui.label("");
            ui.label("");
            ui.label(RichText::new(format!("Still {d:.1} dB quieter than the target: the master limiter holds it back – drive it harder (its gain) for the rest")).small().color(theme::WARN));
            ui.end_row();
        }
    });
    if let Some(id) = toggle {
        let keep = &mut st.album_match.keep;
        if let Some(i) = keep.iter().position(|x| *x == id) {
            keep.remove(i);
        } else {
            keep.push(id);
        }
        replan(st, "Album match: keep");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A song: a hit every half second over a sustained tone, low-passed at `cutoff`.
    fn song(path: &std::path::Path, hit: f32, decay: f32, pad: f32, cutoff: f32, seed: u64) {
        let rate = 48_000u32;
        let n = rate as usize * 4;
        let mut rng = dragon_engine::dsp::Rng::new(seed);
        let mut lp = dragon_engine::dsp::Biquad::new(dragon_engine::dsp::BiquadKind::LowPass, cutoff, 0.707, 0.0, rate as f32);
        let x: Vec<f32> = (0..n)
            .map(|i| {
                let t = (i % (rate as usize / 2)) as f32 / rate as f32;
                lp.process(rng.bipolar() * hit * (-t / decay).exp() + pad * (std::f32::consts::TAU * 110.0 * i as f32 / rate as f32).sin())
            })
            .collect();
        dragon_engine::samples::write_wav(path, &x, &x, rate, dragon_engine::samples::BitDepth::Float32, false, false).unwrap();
    }

    fn wait(st: &mut State) {
        for _ in 0..6000 {
            poll(st);
            if !st.album_match.busy() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("the album job did not finish");
    }

    fn tagged(st: &State, mixer: Id) -> Vec<String> {
        st.session.project.mixer.get(mixer).map(|c| c.inserts.iter().filter(|i| am::is_tagged(&i.preset)).map(|i| i.effect.clone()).collect()).unwrap_or_default()
    }

    #[test]
    fn analyse_build_replan_keep_and_remove() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("Bright.wav"), dir.path().join("Dark.wav"));
        song(&a, 0.8, 0.04, 0.08, 16000.0, 1);
        song(&b, 0.12, 0.25, 0.05, 3000.0, 2);
        let mut st = State::new(redhive_client_framework::AppContext::new("en"), crate::state::Settings { show_splash: false, ..Default::default() });
        crate::modes::start(&mut st, crate::modes::Mode::Album);
        let album = st.session.project.mixer.channels.iter().find(|c| c.name == crate::modes::ALBUM_BUS).unwrap().id;
        crate::views::album::add_songs(&mut st, &[a, b], album);
        // No reference: the reference modes are not possible, Album glue is.
        st.album_match.settings = Settings { mode: Mode::Album, tolerance: 0.5, strength: 1.0, ..Default::default() };
        start_analysis(&mut st);
        wait(&mut st);
        let m = &st.album_match;
        assert_eq!(m.songs.len(), 2);
        assert_eq!(m.now.len(), 2);
        assert!(m.reference.is_none());
        let spread0 = (m.now[0].integrated - m.now[1].integrated).abs();
        assert!(spread0 > 5.0, "the two songs differ: {spread0}");
        // Build: chains on both songs' channels, one undo step.
        start_build(&mut st);
        wait(&mut st);
        let songs: Vec<Id> = st.album_match.songs.iter().map(|s| s.mixer).collect();
        assert!(!tagged(&st, songs[0]).is_empty() && !tagged(&st, songs[1]).is_empty());
        assert_eq!(st.session.history.labels().last().map(|s| s.as_str()), Some("Album match"));
        let spread1 = (st.album_match.now[0].integrated - st.album_match.now[1].integrated).abs();
        assert!(spread1 < 1.0, "the songs come out equally loud: {spread0} -> {spread1}");
        // Only tone: the chains lose their dynamics, width and level modules at once (no new render).
        st.album_match.settings.dynamics = false;
        st.album_match.settings.level = false;
        st.album_match.settings.width = false;
        replan(&mut st, "Album match: aspects");
        assert!(tagged(&st, songs[0]).iter().all(|e| e == "eq"), "{:?}", tagged(&st, songs[0]));
        // Keep the first song as it is.
        st.album_match.keep.push(songs[0]);
        replan(&mut st, "Album match: keep");
        assert!(tagged(&st, songs[0]).is_empty() && !tagged(&st, songs[1]).is_empty());
        // Undo goes back one setting at a time; removing takes everything out.
        st.session.undo();
        assert!(!tagged(&st, songs[0]).is_empty());
        remove_chains(&mut st);
        assert!(songs.iter().all(|m| tagged(&st, *m).is_empty()));
        assert!(st.album_match.built.is_none());
    }
}
