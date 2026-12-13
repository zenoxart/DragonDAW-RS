//! Loads the bundle through Dragon DAW's own VST3 host, as another DAW would.

use dragon_engine::effects::Effect;
use dragon_engine::model::PluginFormat;
use dragon_engine::plugins::{scan_file, vst3::Vst3Plugin};
use std::path::{Path, PathBuf};

fn built_library() -> PathBuf {
    let name = if cfg!(target_os = "windows") {
        "dragon_stock.dll"
    } else if cfg!(target_os = "macos") {
        "libdragon_stock.dylib"
    } else {
        "libdragon_stock.so"
    };
    let exe = std::env::current_exe().unwrap();
    let found = exe.ancestors().skip(1).flat_map(|a| [a.join("deps").join(name), a.join(name)]).find(|p| p.exists());
    found.unwrap_or_else(|| panic!("cdylib {name} not found above {}", exe.display()))
}

fn install(tmp: &Path) -> PathBuf {
    let bundle = tmp.join("Dragon Stock.vst3");
    let (arch, file) = if cfg!(target_os = "windows") {
        ("x86_64-win".to_string(), "Dragon Stock.vst3")
    } else if cfg!(target_os = "macos") {
        ("MacOS".to_string(), "Dragon Stock")
    } else {
        (format!("{}-linux", std::env::consts::ARCH), "Dragon Stock.so")
    };
    let dir = bundle.join("Contents").join(arch);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(built_library(), dir.join(file)).unwrap();
    bundle
}

#[test]
fn every_stock_effect_loads_and_processes() {
    let tmp = tempfile::tempdir().unwrap();
    let bundle = install(tmp.path());
    let infos = scan_file(PluginFormat::Vst3, &bundle).unwrap();
    let defs = dragon_stock::effects();
    assert_eq!(infos.len(), defs.len());
    for (info, def) in infos.iter().zip(&defs) {
        assert_eq!(info.name, dragon_stock::display_name(def));
        let mut p = Vst3Plugin::load(&info.to_ref(), 48000.0, 512, false).unwrap_or_else(|e| panic!("{}: {e}", info.name));
        assert_eq!(Effect::plugin_params(&p).len(), def.params.len(), "{}", info.name);
        for _ in 0..4 {
            let mut l: Vec<f32> = (0..512).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
            let mut r = l.clone();
            Effect::process(&mut p, &mut l, &mut r, None);
            assert!(l.iter().chain(&r).all(|x| x.is_finite()), "{} produced non-finite samples", info.name);
        }
    }
}

#[test]
fn utility_gain_param_and_state() {
    let tmp = tempfile::tempdir().unwrap();
    let bundle = install(tmp.path());
    let defs = dragon_stock::effects();
    let k = defs.iter().position(|d| d.id == "utility").unwrap();
    let def = defs[k];
    let gi = def.params.iter().position(|p| p.id == "gain").unwrap();
    let info = scan_file(PluginFormat::Vst3, &bundle).unwrap().remove(k);
    let mut p = Vst3Plugin::load(&info.to_ref(), 48000.0, 512, false).unwrap();
    let run = |p: &mut Vst3Plugin| {
        let mut out = 0.0;
        for _ in 0..40 {
            let (mut l, mut r) = (vec![0.25f32; 512], vec![0.25f32; 512]);
            Effect::process(p, &mut l, &mut r, None);
            out = l[511];
        }
        out
    };
    assert!((run(&mut p) - 0.25).abs() < 1e-3, "default gain is unity");
    // +6 dB.
    let n = def.params[gi].normalize(6.0) as f32;
    Effect::set_param(&mut p, &gi.to_string(), n);
    let louder = run(&mut p);
    assert!((louder / 0.25 - 2.0f32.sqrt().powi(2)).abs() < 0.05, "+6 dB ≈ ×2, got {louder}");
    let state = Effect::save_state(&mut p).unwrap();
    let mut r2 = info.to_ref();
    r2.state = state;
    let mut q = Vst3Plugin::load(&r2, 48000.0, 512, false).unwrap();
    assert!((run(&mut q) - louder).abs() < 1e-3, "state restores the gain");
}
