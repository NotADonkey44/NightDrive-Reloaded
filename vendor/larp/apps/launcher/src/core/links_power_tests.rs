use super::*;

#[test]
fn power_settings_uses_a_fixed_non_web_uri() {
    assert_eq!(POWER_SETTINGS_URI, "ms-settings:powersleep");
    assert!(check_web_url(POWER_SETTINGS_URI).is_err());
    let pages = [
        WindowsPage::About,
        WindowsPage::Power,
        WindowsPage::Storage,
        WindowsPage::Update,
        WindowsPage::Developers,
    ];
    for (i, page) in pages.into_iter().enumerate() {
        let name = page.uri().strip_prefix("ms-settings:").expect("a page of Windows' settings");
        assert!(!name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase()), "{name}");
        assert!(pages[..i].iter().all(|other| other.uri() != page.uri()));
        assert!(!page.label().is_empty());
    }
}
