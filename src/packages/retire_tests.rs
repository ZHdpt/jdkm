use super::*;

#[test]
fn retirement_needs_separate_authority() {
    assert!(Retirement::Disabled.approve("product").is_err());
    assert!(
        Retirement::Interactive(&|_| Ok(false))
            .approve("product")
            .is_err()
    );
    assert!(
        Retirement::Interactive(&|s| Ok(s == "specific"))
            .approve("specific")
            .is_ok()
    );
    assert!(Retirement::Full.approve("product").is_ok());
}

#[test]
fn an_extended_vendor_deadline_or_lost_successor_stops_dispatch() {
    for vendor in ["oracle", "temurin"] {
        let t = Transition {
            predecessor: Key::new(26, vendor),
            successor: Key::new(27, vendor),
            product_code: "fixture".into(),
            verified_at: 100,
            eol_at: Some(90),
        };
        let mut fresh = Support::default();
        fresh.ended.insert(t.predecessor.clone(), 90);
        assert!(refreshed(&t, &fresh).is_err());
        fresh.lines.insert(t.successor.clone(), false);
        refreshed(&t, &fresh).unwrap();
        fresh.ended.insert(t.predecessor.clone(), 110);
        assert_eq!(refreshed(&t, &fresh).is_ok(), vendor == "temurin");
        fresh.ended.clear();
        assert!(refreshed(&t, &fresh).is_err());
    }
}
