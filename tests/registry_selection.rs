use ludusavi::{resource::config::ToggledRegistry, scan::registry::RegistryItem};

#[test]
fn value_override_preserves_inherited_key_exclusion() {
    let parent = RegistryItem::from("HKEY_CURRENT_USER/Software/Game");
    let child = RegistryItem::from("HKEY_CURRENT_USER/Software/Game/Settings");
    let grandchild = RegistryItem::from("HKEY_CURRENT_USER/Software/Game/Settings/Other");
    let mut toggled = ToggledRegistry::default();
    toggled.toggle("Game", &parent, None);
    assert!(toggled.is_ignored("Game", &grandchild, None));
    toggled.toggle("Game", &child, Some("volume"));
    assert!(!toggled.is_ignored("Game", &child, Some("volume")));
    assert!(toggled.is_ignored("Game", &child, Some("other")));
    println!("Exclude Game; enable Settings/volume");
    println!(
        "Settings/Other excluded: {}",
        toggled.is_ignored("Game", &grandchild, None)
    );
    assert!(toggled.is_ignored("Game", &grandchild, None));
    assert!(toggled.is_ignored("Game", &grandchild, Some("value")));
    toggled.toggle("Game", &child, None);
    assert!(!toggled.is_ignored("Game", &grandchild, None));
    toggled.toggle("Game", &child, None);
    assert!(toggled.is_ignored("Game", &grandchild, None));
}
