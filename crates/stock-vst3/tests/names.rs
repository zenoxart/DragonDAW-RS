//! The installer's list of plugin names matches the effects (one bundle per effect is named after it).

#[test]
fn installer_list_is_current() {
    let want: Vec<String> = dragon_stock::all_effects().iter().map(|d| dragon_stock::display_name(d)).collect();
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../packaging/vst3/plugins.txt");
    if std::env::var_os("UPDATE_PLUGIN_LIST").is_some() {
        std::fs::write(path, want.join("\n") + "\n").unwrap();
    }
    let have: Vec<String> = std::fs::read_to_string(path).unwrap_or_default().lines().map(str::to_string).collect();
    assert_eq!(have, want, "run with UPDATE_PLUGIN_LIST=1 to refresh packaging/vst3/plugins.txt");
}
