//! The shell's write-back card exposes live conflict copies after a
//! write-back pass registers the domain's cards.

use std::fs;
use std::sync::atomic::Ordering;

use crate::files_drives::tests::{device, wb, World, DOMAIN, DRIVE};

use super::{track_cards, write_back_card};

#[test]
fn s1193_ac3_write_back_card_lists_the_conflict_copy() {
    let world = World::new();
    world.file("10-notes/a.md", b"base");
    let a = device(&world, "ana.1", true);
    let b = device(&world, "ana.2", true);
    let mut wb_a = wb();
    let mut wb_b = wb();
    a.pass(&mut wb_a);
    b.pass(&mut wb_b);

    a.replica.set_online(false);
    b.replica.set_online(false);
    fs::write(a.path("10-notes/a.md"), b"written on a").expect("a edits");
    fs::write(b.path("10-notes/a.md"), b"written on b").expect("b edits");
    a.pass(&mut wb_a);
    b.pass(&mut wb_b);

    a.replica.set_online(true);
    a.pass(&mut wb_a);

    b.replica.set_online(true);
    let stamp = keeper_paths::conflict_stamp(b.now.load(Ordering::SeqCst));
    b.pass(&mut wb_b);

    a.follow();
    a.pass(&mut wb_a);
    b.follow();
    b.pass(&mut wb_b);

    track_cards(DOMAIN, &wb_b);
    b.pass(&mut wb_b);

    let expected = format!("10-notes/a.sync-conflict-{stamp}-ana.2.md");
    let card = write_back_card(DOMAIN, DRIVE).expect("card");
    assert_eq!(
        card.conflicts,
        vec![expected],
        "the shell's write-back card lists the conflict copy"
    );
    assert_eq!(
        write_back_card(DOMAIN, "other"),
        None,
        "an unknown drive has no write-back card"
    );
}
