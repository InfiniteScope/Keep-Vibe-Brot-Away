use super::quit_slot;

#[test]
fn quit_uses_the_native_label_and_never_guesses_from_menu_order() {
    // Custom items (including ones with the same caption) have no predefined label.
    for title in ["退出 KVBA", "Quit KVBA Preview", "Quit"] {
        let mut labels = [None, Some(title.into()), Some("隐藏 KVBA".into())];
        assert_eq!(quit_slot(&labels, title).unwrap(), 1);
        assert!(quit_slot(&labels, "Quit Other").is_err());
        labels[0] = labels[1].clone();
        assert!(quit_slot(&labels, title).is_err());
    }
    assert!(quit_slot(&[], "Quit KVBA").is_err());
}
