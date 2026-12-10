//! Album match: measures every song of an album (as it comes out of the master) against a reference –
//! loudness, dynamics, stereo width and tonal balance, the same figures as Mastering › Reference – and
//! builds each song its own short chain of stock effects that moves it towards the target.
//!
//! Only what a song needs goes into its chain: a value within the **tolerance** of the target is left
//! alone; outside it, the song moves the **strength** share of the way:
//!
//! | out of range | module |
//! |---|---|
//! | a tone range (Sub … Air) | Prism EQ – one band per range, the bands fitted together so each range moves by its amount |
//! | crest factor too high (more dynamic) | Lodestone limiter (true peak) – the song's peaks driven that many dB into the ceiling; the crest factor counts sample peaks, which only a limiter reliably holds |
//! | crest factor too low (squashed) | Talon transient shaper – attack up |
//! | wider than the target | Phial utility – width below 1 |
//! | narrower | Wingspan imager – side up, the bass kept mono |
//! | a song's loudness against the others | Phial utility – gain |
//! | the album's loudness against the reference | Phial utility on the album bus – one gain before the master chain for all songs |
//!
//! The **mode** sets the target: the reference, the album's own median (songs move towards each other, no
//! reference needed), or halfway between the two. The chains sit at the end of each song's channel, named
//! "Album match · …", so building again replaces them and Undo takes them out; a song can be kept as it is.
//!
//! The master chain (limiter, compressor) answers non-linearly, so the chains are checked by rendering: a
//! first check corrects the dynamics settings by what is still missing, a second the level, and a last
//! render gives the figures the report shows.

use crate::effects::eq::ParametricEq;
use crate::export::{render_mix, ExportOptions, ExportRange};
use crate::model::{Id, Insert, Project};
use crate::reference::{self as refa, RegionAnalysis, RANGES, SIDE_FLOOR};
use crate::render::Pool;
use crate::samples::SampleCache;
use crate::time::TempoMap;
use std::collections::BTreeMap;

/// Preset name prefix of the inserts album match places: how it finds its own.
pub const TAG: &str = "Album match";

/// Whether an insert's preset name marks it as album match's.
pub fn is_tagged(preset: &str) -> bool {
    preset.starts_with(TAG)
}

/// What the songs are matched to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// The reference song.
    #[default]
    Reference,
    /// The album's own median: the songs move towards each other.
    Album,
    /// Halfway between the reference and the album's median.
    Blend,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Reference, Mode::Album, Mode::Blend];
    pub fn label(self) -> &'static str {
        match self {
            Mode::Reference => "Match the reference",
            Mode::Album => "Album glue",
            Mode::Blend => "Halfway",
        }
    }
    pub fn hint(self) -> &'static str {
        match self {
            Mode::Reference => "Every song moves towards the reference's loudness, dynamics, width and tone",
            Mode::Album => "The songs move towards each other (the album's median) – the album sounds of one piece; no reference needed",
            Mode::Blend => "Targets halfway between the reference and the album's median: closer to the reference, with more of the album's own character",
        }
    }
    pub fn needs_reference(self) -> bool {
        self != Mode::Album
    }
}

/// The assistant's settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub mode: Mode,
    /// Values within this many dB (LU) of the target are left alone.
    pub tolerance: f32,
    /// Share of the way to the target a song moves, 0 … 1.
    pub strength: f32,
    pub tone: bool,
    pub dynamics: bool,
    pub width: bool,
    pub level: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { mode: Mode::Reference, tolerance: 1.0, strength: 0.75, tone: true, dynamics: true, width: true, level: true }
    }
}

/// The values the songs are moved towards.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Target {
    pub integrated: f32,
    pub crest: f32,
    pub side: f32,
    pub ranges: Vec<f32>,
}

fn median(mut v: Vec<f32>) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f32::total_cmp);
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) * 0.5
    }
}

/// The album's median of every figure the assistant matches (silent songs left out).
pub fn album_median(songs: &[RegionAnalysis]) -> Option<Target> {
    let s: Vec<&RegionAnalysis> = songs.iter().filter(|a| a.integrated > -60.0).collect();
    if s.is_empty() {
        return None;
    }
    let col = |f: &dyn Fn(&RegionAnalysis) -> f32| median(s.iter().map(|a| f(a)).collect());
    Some(Target { integrated: col(&|a| a.integrated), crest: col(&|a| a.crest_db), side: col(&|a| a.side_db), ranges: (0..RANGES.len()).map(|k| col(&|a| a.ranges.get(k).copied().unwrap_or(-60.0))).collect() })
}

/// The target for `mode`; None when it needs a reference and there is none (or no song has sound).
pub fn target(songs: &[RegionAnalysis], reference: Option<&RegionAnalysis>, mode: Mode) -> Option<Target> {
    let of_ref = |r: &RegionAnalysis| Target { integrated: r.integrated, crest: r.crest_db, side: r.side_db, ranges: r.ranges.clone() };
    match mode {
        Mode::Reference => reference.map(of_ref),
        Mode::Album => album_median(songs),
        Mode::Blend => {
            let (r, a) = (of_ref(reference?), album_median(songs)?);
            let mid = |x: f32, y: f32| (x + y) * 0.5;
            Some(Target { integrated: mid(r.integrated, a.integrated), crest: mid(r.crest, a.crest), side: mid(r.side, a.side), ranges: r.ranges.iter().zip(&a.ranges).map(|(x, y)| mid(*x, *y)).collect() })
        }
    }
}

/// A song's level at the end of its own chain (pre-fader, bus and master chains bypassed): what the
/// compressor will see.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Source {
    pub rms_db: f32,
    pub peak_db: f32,
}

/// What the songs' own level stages aim at: the album's median loudness. Each song only evens out against
/// the others; the album as a whole is brought to the target's loudness by one gain on the album bus
/// ([`bus_gain`]) – songs pushing themselves into the master limiter would get louder far less than they
/// are turned up, and lose their peaks.
pub fn song_target(t: &Target, raw: &[RegionAnalysis]) -> Target {
    let mut st = t.clone();
    if let Some(m) = album_median(raw) {
        st.integrated = m.integrated;
    }
    st
}

/// The album bus gain (dB) that brings the album's median loudness to the target's: None when the mode
/// matches the songs to each other, level is off, or the album is within the tolerance. `learned` is
/// what the check renders added.
pub fn bus_gain(raw: &[RegionAnalysis], t: &Target, s: &Settings, learned: f32) -> Option<f32> {
    if !s.level || s.mode == Mode::Album {
        return None;
    }
    let median = album_median(raw)?.integrated;
    let d = outside(t.integrated - median, s.tolerance);
    if d == 0.0 {
        return None;
    }
    Some((d * s.strength.clamp(0.0, 1.0) + learned).clamp(-12.0, 12.0))
}

/// The channel all songs play into right before the master (the album bus): followed from the first
/// song's channel along the outputs.
pub fn album_bus(p: &Project, songs: &[Song]) -> Option<Id> {
    let mut id = songs.first()?.mixer;
    for _ in 0..16 {
        match p.mixer.get(id)?.output {
            Some(next) if p.mixer.get(next).is_some() => id = next,
            _ => break,
        }
    }
    (id != songs[0].mixer).then_some(id)
}

/// Corrections learned from checking a pass by rendering.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Learn {
    /// dB added to the level change the plan asks for.
    pub level: f32,
    /// dB added to the limiter's crest reduction.
    pub crest: f32,
    /// How many dB of crest factor one % of transient-shaper attack gave (0: not measured yet).
    pub punch: f32,
}

/// dB of crest factor per % of attack, before a check pass has measured it.
const PUNCH_DB_PER_PERCENT: f32 = 1.0 / 12.0;

/// The limiter for a song that is more dynamic than the target: its input gain drives the song's peaks
/// `reduce` dB into the ceiling.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limit {
    pub gain: f32,
    pub ceiling: f32,
    /// Crest-factor reduction it is set for (dB).
    pub reduce: f32,
}

/// What one song gets.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SongPlan {
    /// Tone corrections: (range index into [`RANGES`], dB).
    pub eq: Vec<(usize, f32)>,
    pub limit: Option<Limit>,
    /// Transient shaper attack (%) and the crest-factor gain it is set for (dB).
    pub punch: Option<(f32, f32)>,
    /// Stereo width factor (side gain, 1 = unchanged).
    pub width: Option<f32>,
    /// Level change (dB).
    pub gain_db: Option<f32>,
}

impl SongPlan {
    pub fn is_empty(&self) -> bool {
        self.eq.is_empty() && self.limit.is_none() && self.punch.is_none() && self.width.is_none() && self.gain_db.is_none()
    }

    /// One short line per module, for the report.
    pub fn summary(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.eq.is_empty() {
            let bands: Vec<String> = self.eq.iter().map(|(k, g)| format!("{} {:+.1}", RANGES[*k].0, g)).collect();
            out.push(format!("EQ {}", bands.join(", ")));
        }
        if let Some(c) = self.limit {
            out.push(format!("Limiter −{:.1} dB peaks", c.reduce));
        }
        if let Some((a, g)) = self.punch {
            out.push(format!("Punch +{a:.0} % (crest +{g:.1})"));
        }
        if let Some(w) = self.width {
            out.push(format!("Width {:.0} %", w * 100.0));
        }
        if let Some(g) = self.gain_db {
            out.push(format!("Level {g:+.1} dB"));
        }
        out
    }
}

/// How far a figure is out of range: 0 inside the tolerance, else the whole difference.
fn outside(d: f32, tol: f32) -> f32 {
    if d.abs() <= tol {
        0.0
    } else {
        d
    }
}

/// Plans one song from its measurement without album-match chains (`raw`), its level at the end of its
/// own chain (`src`) and what earlier passes learned.
pub fn plan(raw: &RegionAnalysis, src: &Source, t: &Target, s: &Settings, learn: &Learn) -> SongPlan {
    let mut p = SongPlan::default();
    if raw.integrated <= -60.0 {
        return p;
    }
    let k = s.strength.clamp(0.0, 1.0);
    if s.tone {
        for (r, (have, want)) in raw.ranges.iter().zip(&t.ranges).enumerate() {
            let d = outside(have - want, s.tolerance);
            if d != 0.0 {
                p.eq.push((r, (-d * k).clamp(-9.0, 9.0)));
            }
        }
    }
    if s.dynamics {
        let d = outside(raw.crest_db - t.crest, s.tolerance);
        if d > 0.0 {
            let reduce = (d * k + learn.crest).clamp(0.3, 12.0);
            // Peaks at `src.peak_db`, driven by `gain` into the ceiling, come down by peak + gain − ceiling:
            // a −1 dBTP ceiling and the gain that makes that `reduce`; for songs that already peak high, no
            // gain and a lower ceiling.
            let (gain, ceiling) = if src.peak_db + 1.0 <= reduce { (reduce - 1.0 - src.peak_db, -1.0) } else { (0.0, src.peak_db - reduce) };
            p.limit = Some(Limit { gain: gain.clamp(0.0, 24.0), ceiling: ceiling.clamp(-12.0, 0.0), reduce });
        } else if d < 0.0 {
            let gain = (-d * k).clamp(0.3, 8.0);
            let slope = if learn.punch > 1e-3 { learn.punch } else { PUNCH_DB_PER_PERCENT };
            p.punch = Some(((gain / slope).clamp(3.0, 100.0), gain));
        }
    }
    if s.width && raw.side_db > SIDE_FLOOR + 3.0 {
        let d = outside(raw.side_db - t.side, s.tolerance);
        if d != 0.0 {
            p.width = Some(crate::dsp::db_to_gain(-d * k).clamp(0.3, 2.0));
        }
    }
    if s.level {
        let d = outside(raw.integrated - t.integrated, s.tolerance);
        // The EQ changes the loudness too: the level stage makes up for it in advance.
        let g = -d * k + if d != 0.0 { learn.level - eq_loudness(&raw.ranges, &p.eq) } else { 0.0 };
        if d != 0.0 && g.abs() > 0.05 {
            p.gain_db = Some(g.clamp(-24.0, 24.0));
        }
    }
    p
}

/// A stock effect's default parameters.
fn defaults(id: &str) -> BTreeMap<String, f32> {
    crate::effects::find(id).map(|d| d.defaults()).unwrap_or_default()
}

/// About how much louder (dB) the tone corrections make a song whose ranges sit at `ranges` (dB relative
/// to its loudness): the power-weighted change over the ranges, with the bass ranges counting less (as
/// loudness weighting does).
pub fn eq_loudness(ranges: &[f32], eq: &[(usize, f32)]) -> f32 {
    if eq.is_empty() {
        return 0.0;
    }
    const WEIGHT: [f32; 6] = [0.25, 0.6, 1.0, 1.0, 1.2, 1.0];
    let (mut before, mut after) = (0.0f64, 0.0f64);
    for (k, r) in ranges.iter().enumerate().take(WEIGHT.len()) {
        let g = eq.iter().find(|(i, _)| *i == k).map(|x| x.1).unwrap_or(0.0);
        let w = WEIGHT[k] as f64;
        before += w * 10f64.powf(*r as f64 / 10.0);
        after += w * 10f64.powf((*r + g) as f64 / 10.0);
    }
    if before <= 0.0 {
        0.0
    } else {
        (10.0 * (after / before).log10()) as f32
    }
}

/// Prism EQ band per tone range: (type index, frequency, Q).
const EQ_BANDS: [(f32, f32, f32); 6] = [(1.0, 55.0, 0.7), (0.0, 120.0, 0.7), (0.0, 500.0, 0.7), (0.0, 2000.0, 0.7), (0.0, 5600.0, 1.0), (2.0, 9000.0, 0.7)];

/// The EQ's average effect (dB) over a tone range, on its third-octave grid.
fn range_effect(params: &BTreeMap<String, f32>, k: usize) -> f32 {
    let (_, lo, hi) = RANGES[k];
    let fs: Vec<f32> = refa::BANDS.iter().copied().filter(|f| *f >= lo && *f <= hi).collect();
    let fs = if fs.is_empty() { vec![(lo * hi).sqrt()] } else { fs };
    fs.iter().map(|f| ParametricEq::curve(params, *f, 48000.0)).sum::<f32>() / fs.len() as f32
}

/// Prism EQ settings that move each listed range by its amount: one band per range, the gains fitted
/// together (neighbouring bands overlap) so each range's average change comes out as asked.
pub fn eq_params(corr: &[(usize, f32)]) -> BTreeMap<String, f32> {
    let mut p = defaults("eq");
    for n in 1..=7 {
        p.insert(format!("b{n}_on"), 0.0);
    }
    for (k, _) in corr {
        let n = k + 1;
        let (ty, f, q) = EQ_BANDS[*k];
        p.insert(format!("b{n}_on"), 1.0);
        p.insert(format!("b{n}_type"), ty);
        p.insert(format!("b{n}_freq"), f);
        p.insert(format!("b{n}_q"), q);
        p.insert(format!("b{n}_gain"), 0.0);
    }
    for _ in 0..12 {
        for (k, want) in corr {
            let key = format!("b{}_gain", k + 1);
            let got = range_effect(&p, *k);
            let g = p[&key] + (want - got);
            p.insert(key, g.clamp(-12.0, 12.0));
        }
    }
    p
}

/// The inserts for a plan, in chain order (dynamics, EQ, width, level), with ids from `next_id`. Dynamics
/// come first so the limiter sees exactly the peaks its settings were made from.
pub fn inserts(plan: &SongPlan, next_id: &mut dyn FnMut() -> Id) -> Vec<Insert> {
    let mut out = Vec::new();
    let mut add = |effect: &str, what: &str, params: BTreeMap<String, f32>, next_id: &mut dyn FnMut() -> Id| {
        out.push(Insert { id: next_id(), effect: effect.into(), enabled: true, mix: 1.0, params, sidechain: None, plugin: None, preset: format!("{TAG} · {what}"), mods: Vec::new(), file: None });
    };
    if let Some(c) = plan.limit {
        let mut p = defaults("limiter");
        let style = crate::effects::dynamics::LIMITER_STYLES.iter().position(|s| *s == "Transparent").unwrap_or(0) as f32;
        for (k, v) in [("gain", c.gain), ("ceiling", c.ceiling), ("release", 80.0), ("true_peak", 1.0), ("style", style)] {
            p.insert(k.into(), v);
        }
        add("limiter", "Dynamics", p, next_id);
    }
    if let Some((attack, _)) = plan.punch {
        let mut p = defaults("transient");
        p.insert("attack".into(), attack);
        add("transient", "Punch", p, next_id);
    }
    if !plan.eq.is_empty() {
        add("eq", "Tone", eq_params(&plan.eq), next_id);
    }
    // Widening: the imager (the bass stays mono). Narrowing goes into the utility, with the level.
    let narrow = plan.width.filter(|w| *w < 1.0);
    if let Some(w) = plan.width.filter(|w| *w > 1.0) {
        let mut p = defaults("imager");
        p.insert("width".into(), w);
        p.insert("mono_below".into(), 120.0);
        add("imager", "Width", p, next_id);
    }
    if narrow.is_some() || plan.gain_db.is_some() {
        let mut p = defaults("utility");
        p.insert("gain".into(), plan.gain_db.unwrap_or(0.0));
        p.insert("width".into(), narrow.unwrap_or(1.0));
        add("utility", if plan.gain_db.is_some() { "Level" } else { "Width" }, p, next_id);
    }
    out
}

/// One song of the album: its mixer channel and where it plays (beats).
#[derive(Debug, Clone, PartialEq)]
pub struct Song {
    pub mixer: Id,
    pub name: String,
    pub start: f64,
    pub end: f64,
}

/// The songs of an album project: every track with clips, by its mixer channel, in time order.
pub fn songs(p: &Project) -> Vec<Song> {
    let mut v: Vec<Song> = p
        .tracks
        .iter()
        .filter(|t| !t.clips.is_empty())
        .map(|t| Song { mixer: t.mixer, name: t.name.clone(), start: t.clips.iter().map(|c| c.start).fold(f64::MAX, f64::min).max(0.0), end: t.clips.iter().map(|c| c.end()).fold(0.0, f64::max) })
        .collect();
    v.sort_by(|a, b| a.start.total_cmp(&b.start));
    v
}

/// Removes album match's inserts from every channel.
pub fn strip(p: &mut Project) {
    for c in p.mixer.channels.iter_mut() {
        c.inserts.retain(|i| !is_tagged(&i.preset));
    }
}

/// Puts the plans into the songs' channels (after their own effects) and the album gain first on the
/// album bus – replacing earlier album-match inserts; a song without a plan (kept, or nothing out of
/// range) ends up without any.
pub fn apply(p: &mut Project, plans: &[(Id, SongPlan)], bus: Option<(Id, f32)>) {
    strip(p);
    if let Some((bus, gain)) = bus {
        let mut u = defaults("utility");
        u.insert("gain".into(), gain);
        let ins = Insert { id: p.next_id(), effect: "utility".into(), enabled: true, mix: 1.0, params: u, sidechain: None, plugin: None, preset: format!("{TAG} · Album level"), mods: Vec::new(), file: None };
        if let Some(c) = p.mixer.get_mut(bus) {
            c.inserts.insert(0, ins);
        }
    }
    for (mixer, plan) in plans {
        let mut fresh = Vec::new();
        {
            let mut next = || p.next_id();
            fresh.extend(inserts(plan, &mut next));
        }
        if let Some(c) = p.mixer.get_mut(*mixer) {
            c.inserts.extend(fresh);
        }
    }
}

/// Renders the album once and measures every song's part of it.
pub fn measure(p: &Project, cache: &SampleCache, songs: &[Song], pool: Pool, progress: &mut dyn FnMut(f32)) -> Vec<RegionAnalysis> {
    let mut pool = pool;
    let opts = ExportOptions { range: ExportRange::Song, tail: 0.0, dither: false, ..Default::default() };
    let d = render_mix(p, cache, &opts, &mut pool, progress);
    let tm = TempoMap::from_project(p);
    songs.iter().map(|s| refa::analyze(&d, tm.beat_to_seconds(s.start), tm.beat_to_seconds(s.end))).collect()
}

/// The songs at the end of their own chains: album-match inserts out, every other channel's chain (group
/// buses, the album bus) and the master chain bypassed, faders at 0 dB.
fn source_project(p: &Project, songs: &[Song]) -> Project {
    let mut q = p.clone();
    strip(&mut q);
    for c in q.mixer.channels.iter_mut() {
        if !songs.iter().any(|s| s.mixer == c.id) {
            c.inserts.clear();
        }
        c.volume = 1.0;
    }
    q.mixer.master.inserts.clear();
    q.mixer.master.volume = 1.0;
    q
}

/// Everything a build measured and decided.
#[derive(Debug, Clone, PartialEq)]
pub struct Built {
    /// Per song (same order as the songs): level at the end of its own chain.
    pub source: Vec<Source>,
    /// Per song: measured through the master without album-match chains.
    pub raw: Vec<RegionAnalysis>,
    /// Per song: what the check renders learned.
    pub learn: Vec<Learn>,
    /// Per song: measured with the built chains.
    pub after: Vec<RegionAnalysis>,
    /// The chains (mixer channel, plan); kept songs have empty plans.
    pub plans: Vec<(Id, SongPlan)>,
    /// The album bus and the gain on it (dB), when the album as a whole moves to the target's loudness.
    pub bus: Option<(Id, f32)>,
    /// What the check renders added to the album gain.
    pub bus_learn: f32,
}

/// The plans for every song from a measurement (`keep`: songs left as they are).
pub fn plan_all(songs: &[Song], raw: &[RegionAnalysis], source: &[Source], learn: &[Learn], t: &Target, s: &Settings, keep: &[Id]) -> Vec<(Id, SongPlan)> {
    songs
        .iter()
        .enumerate()
        .map(|(k, song)| {
            let p = if keep.contains(&song.mixer) { SongPlan::default() } else { plan(&raw[k], &source[k], t, s, &learn.get(k).copied().unwrap_or_default()) };
            (song.mixer, p)
        })
        .collect()
}

/// Measures the album, builds every song's chain, checks it by rendering and corrects level and
/// dynamics once by what is still missing. `make_pool` gives a fresh render pool (plugins included) per
/// render. None when the mode's target can't be formed (no reference, no song with sound).
#[allow(clippy::too_many_arguments)]
pub fn build(p: &Project, cache: &SampleCache, songs: &[Song], reference: Option<&RegionAnalysis>, s: &Settings, keep: &[Id], make_pool: &mut dyn FnMut() -> Pool, progress: &mut dyn FnMut(f32)) -> Option<Built> {
    const STEPS: f32 = 5.0;
    let src = measure(&source_project(p, songs), cache, songs, make_pool(), &mut |x| progress(x / STEPS));
    let source: Vec<Source> = src.iter().map(|a| Source { rms_db: a.rms_db, peak_db: a.peak_db }).collect();
    let mut bare = p.clone();
    strip(&mut bare);
    let raw = measure(&bare, cache, songs, make_pool(), &mut |x| progress((1.0 + x) / STEPS));
    let full = target(&raw, reference, s.mode)?;
    let t = song_target(&full, &raw);
    let bus_id = album_bus(p, songs);
    let mut bus_learn = 0.0f32;
    let bus = |learned: f32| bus_id.zip(bus_gain(&raw, &full, s, learned));
    let album_level = |a: &[RegionAnalysis]| album_median(a).map(|m| m.integrated).unwrap_or(-70.0);
    let mut learn = vec![Learn::default(); songs.len()];
    let mut q = p.clone();
    // What the plan aims a song's loudness at.
    let level_goal = |r: &RegionAnalysis| r.integrated - outside(r.integrated - t.integrated, s.tolerance) * s.strength.clamp(0.0, 1.0);
    // Check 1: dynamics (and a first level correction).
    let plans = plan_all(songs, &raw, &source, &learn, &t, s, keep);
    apply(&mut q, &plans, bus(bus_learn));
    let first = measure(&q, cache, songs, make_pool(), &mut |x| progress((2.0 + x) / STEPS));
    // The album gain aims at the target's loudness (as far as strength and tolerance say).
    let album_goal = |raw: &[RegionAnalysis]| album_level(raw) + bus_gain(raw, &full, s, 0.0).unwrap_or(0.0);
    if bus(bus_learn).is_some() {
        bus_learn += (album_goal(&raw) - album_level(&first)).clamp(-12.0, 12.0);
    }
    for (k, (_, pl)) in plans.iter().enumerate() {
        let (r, f) = (&raw[k], &first[k]);
        if let Some(c) = pl.limit {
            learn[k].crest = (f.crest_db - (r.crest_db - c.reduce)).clamp(-6.0, 6.0);
        }
        if let Some((attack, _)) = pl.punch {
            learn[k].punch = ((f.crest_db - r.crest_db) / attack).clamp(0.005, 0.5);
        }
        if pl.gain_db.is_some() {
            // Measured after the album gain: the song's own goal moves with it.
            let shift = album_level(&first) - album_level(&raw);
            learn[k].level += (level_goal(r) + shift - f.integrated).clamp(-12.0, 12.0);
        }
    }
    // Check 2: with the dynamics settled, the level stage (last in the song's chain) takes what is left.
    let plans = plan_all(songs, &raw, &source, &learn, &t, s, keep);
    apply(&mut q, &plans, bus(bus_learn));
    let second = measure(&q, cache, songs, make_pool(), &mut |x| progress((3.0 + x) / STEPS));
    if bus(bus_learn).is_some() {
        bus_learn += (album_goal(&raw) - album_level(&second)).clamp(-12.0, 12.0);
    }
    let shift = album_level(&second) - album_level(&raw);
    for (k, (_, pl)) in plans.iter().enumerate() {
        if pl.gain_db.is_some() {
            learn[k].level += (level_goal(&raw[k]) + shift - second[k].integrated).clamp(-12.0, 12.0);
        }
    }
    let plans = plan_all(songs, &raw, &source, &learn, &t, s, keep);
    apply(&mut q, &plans, bus(bus_learn));
    let after = measure(&q, cache, songs, make_pool(), &mut |x| progress((4.0 + x) / STEPS));
    let bus = bus(bus_learn);
    Some(Built { source, raw, learn, after, plans, bus, bus_learn })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn analysis(integrated: f32, crest: f32, side: f32, ranges: [f32; 6]) -> RegionAnalysis {
        RegionAnalysis { integrated, crest_db: crest, side_db: side, ranges: ranges.to_vec(), rms_db: integrated - 3.0, peak_db: integrated - 3.0 + crest, ..Default::default() }
    }

    #[test]
    fn only_what_is_out_of_range_gets_a_module() {
        let reference = analysis(-9.0, 8.0, -12.0, [-20.0, -10.0, -12.0, -14.0, -20.0, -26.0]);
        // Close everywhere except: 3 dB too little air, 4 dB more dynamic, 3 LU quieter.
        let song = analysis(-12.0, 12.0, -12.5, [-20.5, -10.0, -12.4, -14.0, -20.0, -29.0]);
        let s = Settings { strength: 1.0, ..Default::default() };
        let t = target(std::slice::from_ref(&song), Some(&reference), Mode::Reference).unwrap();
        let p = plan(&song, &Source { rms_db: -16.0, peak_db: -4.0 }, &t, &s, &Learn::default());
        assert_eq!(p.eq, vec![(5, 3.0)], "only Air: the others are inside ±1 dB");
        let c = p.limit.expect("more dynamic than the reference: a limiter");
        // Peaks at −4 dBFS driven 7 dB into a −1 dBTP ceiling: 4 dB come off them.
        assert!((c.reduce - 4.0).abs() < 1e-4 && (c.gain - 7.0).abs() < 1e-4 && c.ceiling == -1.0, "{c:?}");
        // A song peaking near 0 dBFS that needs only a little: no gain, the ceiling just under its peaks.
        let light = Settings { strength: 0.1, ..s.clone() };
        let hot = plan(&song, &Source { rms_db: -10.0, peak_db: -0.5 }, &t, &light, &Learn::default()).limit.unwrap();
        assert!(hot.gain == 0.0 && (hot.ceiling + 0.9).abs() < 1e-4, "{hot:?}");
        assert!(p.punch.is_none() && p.width.is_none(), "width is within range");
        // 3 LU up, less what the Air boost already adds.
        let eq_gain = eq_loudness(&song.ranges, &p.eq);
        assert!(eq_gain > 0.0 && eq_gain < 0.5, "{eq_gain}");
        assert!((p.gain_db.unwrap() - (3.0 - eq_gain)).abs() < 1e-4);
        // Half strength: half the way; a wide tolerance: nothing at all.
        let half = plan(&song, &Source { rms_db: -16.0, peak_db: -4.0 }, &t, &Settings { strength: 0.5, ..s.clone() }, &Learn::default());
        assert!((half.eq[0].1 - 1.5).abs() < 1e-4 && (half.gain_db.unwrap() - (1.5 - eq_loudness(&song.ranges, &half.eq))).abs() < 1e-4);
        assert!(plan(&song, &Source::default(), &t, &Settings { tolerance: 5.0, ..s.clone() }, &Learn::default()).is_empty());
        // Aspects switched off are left alone.
        let tone_only = plan(&song, &Source::default(), &t, &Settings { dynamics: false, level: false, width: false, ..s.clone() }, &Learn::default());
        assert!(tone_only.limit.is_none() && tone_only.gain_db.is_none() && !tone_only.eq.is_empty());
        // Squashed: the transient shaper, not the compressor; too wide: narrowing.
        let squashed = analysis(-9.0, 4.0, -6.0, reference.ranges.clone().try_into().unwrap());
        let q = plan(&squashed, &Source::default(), &t, &s, &Learn::default());
        assert!(q.limit.is_none() && q.punch.is_some(), "{q:?}");
        assert!(q.width.unwrap() < 1.0);
    }

    #[test]
    fn targets_by_mode() {
        let songs = vec![analysis(-10.0, 9.0, -12.0, [0.0; 6]), analysis(-14.0, 11.0, -14.0, [2.0; 6]), analysis(-12.0, 13.0, -10.0, [4.0; 6])];
        let reference = analysis(-8.0, 7.0, -11.0, [6.0; 6]);
        let a = target(&songs, None, Mode::Album).unwrap();
        assert_eq!((a.integrated, a.crest, a.side, a.ranges[0]), (-12.0, 11.0, -12.0, 2.0));
        assert!(target(&songs, None, Mode::Reference).is_none() && target(&songs, None, Mode::Blend).is_none());
        let b = target(&songs, Some(&reference), Mode::Blend).unwrap();
        assert_eq!((b.integrated, b.crest, b.ranges[0]), (-10.0, 9.0, 4.0));
    }

    /// The fitted EQ moves each range by its amount even though neighbouring bands overlap.
    #[test]
    fn eq_bands_are_fitted_together() {
        let want = [(1usize, 3.0f32), (2, -2.0), (3, 2.5), (5, -4.0)];
        let p = eq_params(&want);
        for (k, g) in want {
            let got = range_effect(&p, k);
            assert!((got - g).abs() < 0.3, "{}: {got} vs {g}", RANGES[k].0);
        }
        assert_eq!(p["b1_on"], 0.0, "Sub not asked for: its band stays off");
        assert_eq!(p["b7_on"], 0.0);
    }

    #[test]
    fn inserts_are_tagged_and_in_order() {
        let plan = SongPlan { eq: vec![(0, 2.0)], limit: Some(Limit { gain: 3.0, ceiling: -1.0, reduce: 2.0 }), punch: None, width: Some(0.8), gain_db: Some(1.5) };
        let mut n = 100;
        let ins = inserts(&plan, &mut || {
            n += 1;
            n
        });
        let kinds: Vec<&str> = ins.iter().map(|i| i.effect.as_str()).collect();
        assert_eq!(kinds, ["limiter", "eq", "utility"], "dynamics first; narrowing and level share the utility");
        assert!(ins.iter().all(|i| is_tagged(&i.preset)));
        assert_eq!(ins[2].params["width"], 0.8);
        assert_eq!(ins[0].params["gain"], 3.0);
        assert_eq!(ins[2].params["gain"], 1.5);
        let wide = inserts(&SongPlan { width: Some(1.3), ..Default::default() }, &mut || 1);
        assert_eq!(wide.len(), 1);
        assert_eq!(wide[0].effect, "imager");
        assert_eq!(plan.summary().len(), 4);
    }

    /// A whole build on a small album: two noise "songs", one dark and quiet, one bright and loud,
    /// matched to the album median – afterwards they are closer to each other in tone and level.
    #[test]
    fn a_build_brings_songs_closer() {
        use crate::model::{AudioClip, Clip, ClipKind};
        let rate = 48_000u32;
        let dir = tempfile::tempdir().unwrap();
        let mut rng = crate::dsp::Rng::new(5);
        let secs = 6.0;
        let n = (secs * rate as f32) as usize;
        // A "song": a hit every half second (a decaying noise burst) over a sustained tone.
        let mut song = |hit: f32, decay: f32, pad: f32, cutoff: f32| -> Vec<f32> {
            let mut lp = crate::dsp::Biquad::new(crate::dsp::BiquadKind::LowPass, cutoff, 0.707, 0.0, rate as f32);
            (0..n)
                .map(|i| {
                    let t = (i % (rate as usize / 2)) as f32 / rate as f32;
                    let x = rng.bipolar() * hit * (-t / decay).exp() + pad * (std::f32::consts::TAU * 110.0 * i as f32 / rate as f32).sin();
                    lp.process(x)
                })
                .collect()
        };
        // Bright, loud and punchy; darker, quieter and flatter.
        let bright = song(0.8, 0.04, 0.08, 16000.0);
        let dark = song(0.12, 0.25, 0.05, 3000.0);
        let mut p = Project::empty();
        let cache = SampleCache::default();
        for (name, sig, at) in [("Bright", &bright, 0.0), ("Dark", &dark, 16.0)] {
            let path = dir.path().join(format!("{name}.wav"));
            crate::samples::write_wav(&path, sig, sig, rate, crate::samples::BitDepth::Float32, false, false).unwrap();
            let t = p.add_track(name);
            let id = p.next_id();
            let len = TempoMap::from_project(&p).seconds_to_beat(secs as f64);
            p.track_mut(t).unwrap().clips.push(Clip {
                id,
                name: name.into(),
                start: at,
                length: len,
                muted: false,
                color: crate::model::Rgb(200, 120, 60),
                kind: ClipKind::Audio(AudioClip { source: path, ..Default::default() }),
            });
        }
        let songs = songs(&p);
        assert_eq!(songs.len(), 2);
        let s = Settings { mode: Mode::Album, strength: 1.0, tolerance: 0.5, width: false, ..Default::default() };
        let b = build(&p, &cache, &songs, None, &s, &[], &mut Pool::new, &mut |_| {}).unwrap();
        let spread = |a: &[RegionAnalysis], f: &dyn Fn(&RegionAnalysis) -> f32| (f(&a[0]) - f(&a[1])).abs();
        let air = |a: &RegionAnalysis| a.ranges[5];
        let loud = |a: &RegionAnalysis| a.integrated;
        assert!(spread(&b.after, &air) < spread(&b.raw, &air) * 0.5, "tone: {} -> {}", spread(&b.raw, &air), spread(&b.after, &air));
        let crest = |a: &RegionAnalysis| a.crest_db;
        assert!(spread(&b.after, &loud) < 1.0, "level: {} -> {}", spread(&b.raw, &loud), spread(&b.after, &loud));
        assert!(spread(&b.after, &crest) < spread(&b.raw, &crest), "dynamics: {} -> {}", spread(&b.raw, &crest), spread(&b.after, &crest));
        assert!(b.plans.iter().all(|(_, pl)| !pl.is_empty()));
        // Kept songs get nothing.
        let kept = plan_all(&songs, &b.raw, &b.source, &b.learn, &album_median(&b.raw).unwrap(), &s, &[songs[0].mixer]);
        assert!(kept[0].1.is_empty() && !kept[1].1.is_empty());
        // Applying twice replaces, never stacks.
        let mut q = p.clone();
        apply(&mut q, &b.plans, b.bus);
        let count = |q: &Project| q.mixer.channels.iter().flat_map(|c| c.inserts.iter()).filter(|i| is_tagged(&i.preset)).count();
        let once = count(&q);
        apply(&mut q, &b.plans, b.bus);
        assert_eq!(count(&q), once);
        strip(&mut q);
        assert_eq!(count(&q), 0);
    }
}
