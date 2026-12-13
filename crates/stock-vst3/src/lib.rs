//! Dragon DAW's stock effects as one VST3 bundle ("Dragon Stock.vst3"), so they load in other hosts.
//!
//! Every effect of the engine's registry becomes one VST3 class (an "Audio Module Class", vendor
//! ZenoxArt): same DSP, same parameters (with their names, units and value texts), automation, state
//! saved with the host's project, tempo and song position for synced effects, latency reported to the
//! host, a sidechain input for effects that use one. The host shows its generic parameter editor; the
//! DAW's own drawn panels are not part of the bundle.
//!
//! Each instance is processor and controller in one object (single component), the way small VST3
//! effects are built. Effects that need a file of the project (the convolver's impulse response) are left
//! out.

#![allow(non_snake_case, non_upper_case_globals)]
#![allow(clippy::missing_safety_doc, clippy::unnecessary_cast, clippy::type_complexity)]

use dragon_engine::effects::{self, Effect, EffectDef, ParamKind};
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComRef, ComWrapper};

/// Effects that can't run outside a project.
const LEFT_OUT: &[&str] = &["convolver"];

/// The effects in the bundle, in registry order.
pub fn effects() -> Vec<&'static EffectDef> {
    effects::registry().iter().filter(|d| !LEFT_OUT.contains(&d.id)).collect()
}

/// Stable class id per effect: "DRAGSTCK" + a hash of the effect id (FNV-1a, 64 bit).
pub fn class_id(id: &str) -> TUID {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in id.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    vst3::uid(0x44524147, 0x5354434B, (h >> 32) as u32, h as u32)
}

fn cstring(src: &str, dst: &mut [c_char]) {
    let n = dst.len().saturating_sub(1);
    for (d, s) in dst.iter_mut().zip(src.bytes().take(n).chain(std::iter::once(0))) {
        *d = s as c_char;
    }
}

fn wstring(src: &str, dst: &mut [TChar]) {
    let n = dst.len().saturating_sub(1);
    for (d, s) in dst.iter_mut().zip(src.encode_utf16().take(n).chain(std::iter::once(0))) {
        *d = s as TChar;
    }
}

fn read_wstring(src: *const TChar) -> String {
    let mut v = Vec::new();
    unsafe {
        let mut p = src;
        while !p.is_null() && *p != 0 && v.len() < 256 {
            v.push(*p as u16);
            p = p.add(1);
        }
    }
    String::from_utf16_lossy(&v)
}

/// Display name in the host: the effect's name without the explanation in brackets
/// ("Prism (parametric EQ)" → "Dragon Prism").
pub fn display_name(def: &EffectDef) -> String {
    let base = def.name.split(" (").next().unwrap_or(def.name).trim();
    format!("Dragon {base}")
}

/// Normalized parameter values shared by the controller side (host UI thread) and the processor (audio
/// thread), as f64 bits.
struct Values(Vec<AtomicU64>);

impl Values {
    fn get(&self, i: usize) -> f64 {
        self.0.get(i).map(|v| f64::from_bits(v.load(Ordering::Relaxed))).unwrap_or(0.0)
    }
    fn set(&self, i: usize, v: f64) {
        if let Some(a) = self.0.get(i) {
            a.store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        }
    }
}

struct Plugin {
    def: &'static EffectDef,
    values: Values,
    /// The running effect (created at the host's sample rate) and the values it last got.
    dsp: Mutex<Option<(Box<dyn Effect>, Vec<f64>)>>,
    rate: Mutex<f64>,
    handler: Mutex<Option<ComPtr<IComponentHandler>>>,
}

unsafe impl Send for Plugin {}
unsafe impl Sync for Plugin {}

impl Plugin {
    fn new(def: &'static EffectDef) -> Self {
        let values = Values(def.params.iter().map(|p| AtomicU64::new((p.normalize(p.default) as f64).to_bits())).collect());
        Plugin { def, values, dsp: Mutex::new(None), rate: Mutex::new(44100.0), handler: Mutex::new(None) }
    }

    fn plain(&self, i: usize, n: f64) -> f32 {
        let p = &self.def.params[i];
        let v = p.denormalize(n as f32);
        match p.kind {
            ParamKind::Choice(_) | ParamKind::Toggle => v.round(),
            _ => v,
        }
    }

    fn steps(&self, i: usize) -> i32 {
        match self.def.params[i].kind {
            ParamKind::Choice(o) => o.len().saturating_sub(1) as i32,
            ParamKind::Toggle => 1,
            _ => 0,
        }
    }

    /// (Re)creates the effect with the current values.
    fn build(&self) {
        let rate = *self.rate.lock().unwrap() as f32;
        let params = self.def.params.iter().enumerate().map(|(i, p)| (p.id.to_string(), self.plain(i, self.values.get(i)))).collect();
        let e = effects::create(self.def.id, rate, &params);
        let sent = (0..self.def.params.len()).map(|i| self.values.get(i)).collect();
        *self.dsp.lock().unwrap() = e.map(|e| (e, sent));
    }

    /// State: "DRG1", count, then (normalized value as f64) per parameter, in the effect's order.
    fn write_state(&self, s: *mut IBStream) -> tresult {
        let Some(s) = (unsafe { ComRef::from_raw(s) }) else { return kInvalidArgument };
        let mut b = b"DRG1".to_vec();
        b.extend((self.def.params.len() as u32).to_le_bytes());
        for i in 0..self.def.params.len() {
            b.extend(self.values.get(i).to_le_bytes());
        }
        let mut written = 0;
        unsafe { s.write(b.as_mut_ptr() as *mut c_void, b.len() as i32, &mut written) }
    }

    fn read_state(&self, s: *mut IBStream) -> tresult {
        let Some(s) = (unsafe { ComRef::from_raw(s) }) else { return kInvalidArgument };
        let read = |n: usize| -> Option<Vec<u8>> {
            let mut b = vec![0u8; n];
            let mut got = 0;
            (unsafe { s.read(b.as_mut_ptr() as *mut c_void, n as i32, &mut got) } == kResultOk && got as usize == n).then_some(b)
        };
        let Some(head) = read(8) else { return kResultFalse };
        if &head[..4] != b"DRG1" {
            return kResultFalse;
        }
        let n = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        for i in 0..n {
            let Some(b) = read(8) else { break };
            self.values.set(i, f64::from_le_bytes(b.try_into().unwrap()));
        }
        kResultOk
    }
}

impl Class for Plugin {
    type Interfaces = (IComponent, IAudioProcessor, IEditController);
}

impl IPluginBaseTrait for Plugin {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        *self.dsp.lock().unwrap() = None;
        *self.handler.lock().unwrap() = None;
        kResultOk
    }
}

impl IComponentTrait for Plugin {
    unsafe fn getControllerClassId(&self, _class_id: *mut TUID) -> tresult {
        kNotImplemented
    }
    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }
    unsafe fn getBusCount(&self, media: MediaType, dir: BusDirection) -> int32 {
        if media != MediaTypes_::kAudio as MediaType {
            return 0;
        }
        if dir == BusDirections_::kInput as BusDirection {
            if self.def.uses_sidechain {
                2
            } else {
                1
            }
        } else {
            1
        }
    }
    unsafe fn getBusInfo(&self, media: MediaType, dir: BusDirection, index: int32, bus: *mut BusInfo) -> tresult {
        let input = dir == BusDirections_::kInput as BusDirection;
        if media != MediaTypes_::kAudio as MediaType || index < 0 || index >= self.getBusCount(media, dir) {
            return kInvalidArgument;
        }
        let bus = &mut *bus;
        bus.mediaType = media;
        bus.direction = dir;
        bus.channelCount = 2;
        let aux = input && index == 1;
        wstring(
            if aux {
                "Sidechain"
            } else if input {
                "Input"
            } else {
                "Output"
            },
            &mut bus.name,
        );
        bus.busType = if aux { BusTypes_::kAux as BusType } else { BusTypes_::kMain as BusType };
        bus.flags = if aux { 0 } else { BusInfo_::BusFlags_::kDefaultActive as uint32 };
        kResultOk
    }
    unsafe fn getRoutingInfo(&self, _i: *mut RoutingInfo, _o: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }
    unsafe fn activateBus(&self, _m: MediaType, _d: BusDirection, _i: int32, _s: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setActive(&self, state: TBool) -> tresult {
        if state != 0 {
            self.build();
        } else {
            *self.dsp.lock().unwrap() = None;
        }
        kResultOk
    }
    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        let r = self.read_state(state);
        if r == kResultOk && self.dsp.lock().unwrap().is_some() {
            self.build();
        }
        r
    }
    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        self.write_state(state)
    }
}

const STEREO: SpeakerArrangement = 3;

impl IAudioProcessorTrait for Plugin {
    unsafe fn setBusArrangements(&self, inputs: *mut SpeakerArrangement, n_in: int32, outputs: *mut SpeakerArrangement, n_out: int32) -> tresult {
        let ok_in = n_in >= 1 && (0..n_in as usize).all(|i| *inputs.add(i) == STEREO);
        let ok_out = n_out == 1 && *outputs == STEREO;
        if ok_in && ok_out && n_in <= self.getBusCount(MediaTypes_::kAudio as MediaType, BusDirections_::kInput as BusDirection) {
            kResultTrue
        } else {
            kResultFalse
        }
    }
    unsafe fn getBusArrangement(&self, dir: BusDirection, index: int32, arr: *mut SpeakerArrangement) -> tresult {
        if index < 0 || index >= self.getBusCount(MediaTypes_::kAudio as MediaType, dir) {
            return kInvalidArgument;
        }
        *arr = STEREO;
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, size: int32) -> tresult {
        if size == SymbolicSampleSizes_::kSample32 as int32 {
            kResultOk
        } else {
            kNotImplemented
        }
    }
    unsafe fn getLatencySamples(&self) -> uint32 {
        self.dsp.lock().unwrap().as_ref().map(|(e, _)| e.latency() as u32).unwrap_or(0)
    }
    unsafe fn setupProcessing(&self, setup: *mut ProcessSetup) -> tresult {
        if let Some(s) = setup.as_ref() {
            if s.symbolicSampleSize != SymbolicSampleSizes_::kSample32 as int32 {
                return kResultFalse;
            }
            *self.rate.lock().unwrap() = s.sampleRate.max(8000.0);
        }
        self.build();
        kResultOk
    }
    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let d = &*data;
        // Parameter changes: the last point of each block (the effect smooths between blocks).
        if let Some(changes) = ComRef::from_raw(d.inputParameterChanges) {
            for i in 0..changes.getParameterCount() {
                if let Some(q) = ComRef::from_raw(changes.getParameterData(i)) {
                    let (mut off, mut v) = (0, 0.0);
                    let n = q.getPointCount();
                    if n > 0 && q.getPoint(n - 1, &mut off, &mut v) == kResultTrue {
                        self.values.set(q.getParameterId() as usize, v);
                    }
                }
            }
        }
        let Ok(mut guard) = self.dsp.try_lock() else { return kResultOk };
        let Some((fx, sent)) = guard.as_mut() else { return kResultOk };
        for (i, last) in sent.iter_mut().enumerate() {
            let v = self.values.get(i);
            if v != *last {
                *last = v;
                fx.set_param(self.def.params[i].id, self.plain(i, v));
            }
        }
        if let Some(ctx) = d.processContext.as_ref() {
            if ctx.state & ProcessContext_::StatesAndFlags_::kTempoValid as u32 != 0 {
                fx.set_tempo(ctx.tempo);
            }
            let playing = ctx.state & ProcessContext_::StatesAndFlags_::kPlaying as u32 != 0;
            if ctx.state & ProcessContext_::StatesAndFlags_::kProjectTimeMusicValid as u32 != 0 {
                fx.set_position(ctx.projectTimeMusic, playing);
            }
        }
        let n = d.numSamples.max(0) as usize;
        if n == 0 || d.numInputs < 1 || d.numOutputs < 1 || d.inputs.is_null() || d.outputs.is_null() {
            return kResultOk;
        }
        let inb = &*d.inputs;
        let outb = &*d.outputs;
        if inb.numChannels < 1 || outb.numChannels < 1 {
            return kResultOk;
        }
        let ch_in = |k: usize| std::slice::from_raw_parts(*inb.__field0.channelBuffers32.add(k.min(inb.numChannels as usize - 1)), n);
        let (l_in, r_in) = (ch_in(0), ch_in(1));
        let l = std::slice::from_raw_parts_mut(*outb.__field0.channelBuffers32, n);
        // In place is allowed by VST3 (input and output may be the same buffers): copy first.
        if l.as_ptr() != l_in.as_ptr() {
            l.copy_from_slice(l_in);
        }
        let mut mono_r = Vec::new();
        let r: &mut [f32] = if outb.numChannels >= 2 {
            let r = std::slice::from_raw_parts_mut(*outb.__field0.channelBuffers32.add(1), n);
            if r.as_ptr() != r_in.as_ptr() {
                r.copy_from_slice(r_in);
            }
            r
        } else {
            mono_r.extend_from_slice(l);
            &mut mono_r
        };
        let sc = (d.numInputs >= 2 && self.def.uses_sidechain).then(|| &*d.inputs.add(1)).filter(|b| b.numChannels >= 1 && !b.__field0.channelBuffers32.is_null()).map(|b| {
            let a = std::slice::from_raw_parts(*b.__field0.channelBuffers32, n);
            let c = if b.numChannels >= 2 { std::slice::from_raw_parts(*b.__field0.channelBuffers32.add(1), n) } else { a };
            (a, c)
        });
        fx.process(l, r, sc);
        kResultOk
    }
    unsafe fn getTailSamples(&self) -> uint32 {
        kInfiniteTail
    }
}

impl IEditControllerTrait for Plugin {
    unsafe fn setComponentState(&self, s: *mut IBStream) -> tresult {
        self.read_state(s)
    }
    unsafe fn setState(&self, _s: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getState(&self, _s: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getParameterCount(&self) -> int32 {
        self.def.params.len() as int32
    }
    unsafe fn getParameterInfo(&self, index: int32, info: *mut ParameterInfo) -> tresult {
        let Some(p) = self.def.params.get(index as usize) else { return kInvalidArgument };
        let info = &mut *info;
        info.id = index as ParamID;
        wstring(p.name, &mut info.title);
        wstring(p.name, &mut info.shortTitle);
        wstring(p.unit, &mut info.units);
        info.stepCount = self.steps(index as usize);
        info.defaultNormalizedValue = p.normalize(p.default) as f64;
        info.unitId = 0;
        let mut flags = ParameterInfo_::ParameterFlags_::kCanAutomate;
        if matches!(p.kind, ParamKind::Choice(_)) {
            flags |= ParameterInfo_::ParameterFlags_::kIsList;
        }
        info.flags = flags;
        kResultOk
    }
    unsafe fn getParamStringByValue(&self, id: ParamID, v: ParamValue, s: *mut String128) -> tresult {
        let i = id as usize;
        let Some(p) = self.def.params.get(i) else { return kInvalidArgument };
        wstring(&p.format(self.plain(i, v)), &mut *s);
        kResultOk
    }
    unsafe fn getParamValueByString(&self, id: ParamID, s: *mut TChar, v: *mut ParamValue) -> tresult {
        let i = id as usize;
        let Some(p) = self.def.params.get(i) else { return kInvalidArgument };
        let text = read_wstring(s);
        let t = text.trim();
        if let ParamKind::Choice(names) = p.kind {
            if let Some(k) = names.iter().position(|n| n.eq_ignore_ascii_case(t)) {
                *v = p.normalize(k as f32) as f64;
                return kResultOk;
            }
        }
        let num: String = t.chars().take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+')).collect();
        let Ok(mut x) = num.parse::<f32>() else { return kResultFalse };
        if t.to_ascii_lowercase().contains("khz") {
            x *= 1000.0;
        }
        *v = p.normalize(x) as f64;
        kResultOk
    }
    unsafe fn normalizedParamToPlain(&self, id: ParamID, v: ParamValue) -> ParamValue {
        if (id as usize) < self.def.params.len() {
            self.plain(id as usize, v) as f64
        } else {
            v
        }
    }
    unsafe fn plainParamToNormalized(&self, id: ParamID, v: ParamValue) -> ParamValue {
        self.def.params.get(id as usize).map(|p| p.normalize(v as f32) as f64).unwrap_or(v)
    }
    unsafe fn getParamNormalized(&self, id: ParamID) -> ParamValue {
        self.values.get(id as usize)
    }
    unsafe fn setParamNormalized(&self, id: ParamID, v: ParamValue) -> tresult {
        self.values.set(id as usize, v);
        kResultOk
    }
    unsafe fn setComponentHandler(&self, h: *mut IComponentHandler) -> tresult {
        *self.handler.lock().unwrap() = ComRef::from_raw(h).map(|h| h.to_com_ptr());
        kResultOk
    }
    unsafe fn createView(&self, _name: FIDString) -> *mut IPlugView {
        std::ptr::null_mut()
    }
}

struct Factory;

impl Class for Factory {
    type Interfaces = (IPluginFactory, IPluginFactory2);
}

impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
        let info = &mut *info;
        cstring("ZenoxArt", &mut info.vendor);
        cstring("https://github.com/zenoxart", &mut info.url);
        cstring("", &mut info.email);
        info.flags = PFactoryInfo_::FactoryFlags_::kUnicode as int32;
        kResultOk
    }
    unsafe fn countClasses(&self) -> int32 {
        effects().len() as int32
    }
    unsafe fn getClassInfo(&self, index: int32, info: *mut PClassInfo) -> tresult {
        let Some(def) = effects().get(index as usize).copied() else { return kInvalidArgument };
        let info = &mut *info;
        info.cid = class_id(def.id);
        info.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as int32;
        cstring("Audio Module Class", &mut info.category);
        cstring(&display_name(def), &mut info.name);
        kResultOk
    }
    unsafe fn createInstance(&self, cid: FIDString, iid: FIDString, obj: *mut *mut c_void) -> tresult {
        let want = *(cid as *const TUID);
        let Some(def) = effects().into_iter().find(|d| class_id(d.id) == want) else { return kInvalidArgument };
        let instance = ComWrapper::new(Plugin::new(def)).to_com_ptr::<FUnknown>().unwrap();
        let ptr = instance.as_ptr();
        ((*(*ptr).vtbl).queryInterface)(ptr, iid as *mut TUID, obj)
    }
}

/// VST3 sub-category per effect (the host sorts its browser by it).
fn sub_category(def: &EffectDef) -> &'static str {
    match def.category {
        "EQ" | "Filter" => "Fx|EQ",
        "Dynamics" => "Fx|Dynamics",
        "Reverb" | "Space" => "Fx|Reverb",
        "Delay" => "Fx|Delay",
        "Modulation" => "Fx|Modulation",
        "Distortion" | "Color" | "Saturation" => "Fx|Distortion",
        "Pitch" | "Vocal" => "Fx|Pitch Shift",
        "Analysis" | "Meter" => "Fx|Analyzer",
        _ => "Fx",
    }
}

impl IPluginFactory2Trait for Factory {
    unsafe fn getClassInfo2(&self, index: int32, info: *mut PClassInfo2) -> tresult {
        let Some(def) = effects().get(index as usize).copied() else { return kInvalidArgument };
        let info = &mut *info;
        info.cid = class_id(def.id);
        info.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as int32;
        cstring("Audio Module Class", &mut info.category);
        cstring(&display_name(def), &mut info.name);
        info.classFlags = 0;
        cstring(sub_category(def), &mut info.subCategories);
        cstring("ZenoxArt", &mut info.vendor);
        cstring(env!("CARGO_PKG_VERSION"), &mut info.version);
        cstring("VST 3.7.0", &mut info.sdkVersion);
        kResultOk
    }
}

#[cfg(target_os = "linux")]
#[no_mangle]
extern "system" fn ModuleEntry(_h: *mut c_void) -> bool {
    true
}
#[cfg(target_os = "linux")]
#[no_mangle]
extern "system" fn ModuleExit() -> bool {
    true
}
#[cfg(target_os = "windows")]
#[no_mangle]
extern "system" fn InitDll() -> bool {
    true
}
#[cfg(target_os = "windows")]
#[no_mangle]
extern "system" fn ExitDll() -> bool {
    true
}
#[cfg(target_os = "macos")]
#[no_mangle]
extern "system" fn BundleEntry(_b: *mut c_void) -> bool {
    true
}
#[cfg(target_os = "macos")]
#[no_mangle]
extern "system" fn BundleExit() -> bool {
    true
}

#[no_mangle]
extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    ComWrapper::new(Factory).to_com_ptr::<IPluginFactory>().unwrap().into_raw()
}
